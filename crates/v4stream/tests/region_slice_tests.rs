use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use v4stream::{
    compress_stream, parse_bed_regions, CompressOptions, CompressionProfile, FileRangeSource,
    GenomicRegion, IndexedArchive, MemoryRangeSource,
};

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("{}_{}_{}", prefix, std::process::id(), nanos));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn synthetic_seq(len: usize, seed: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        out.push(b"ACGT"[(i * 5 + seed * 11 + (i / 17) * 3) % 4]);
    }
    out
}

fn strip_fasta_seq(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec())
        .expect("utf8")
        .lines()
        .filter(|l| !l.starts_with('>'))
        .collect()
}

#[test]
fn parse_regions_and_bed_intervals() {
    let r = GenomicRegion::parse("chr17:1,000-2,500").expect("parse");
    assert_eq!(r.accession, "chr17");
    assert_eq!(r.start_base, 1000);
    assert_eq!(r.end_base, 2500);
    assert!(GenomicRegion::parse("chr1:0-10").is_err());
    assert!(GenomicRegion::parse("chr1:50-10").is_err());

    let bed = "# comment\ntrack name=demo\nchr1\t0\t10\tfeat1\nchr2\t99\t150\n";
    let parsed = parse_bed_regions(bed).expect("bed");
    assert_eq!(parsed.len(), 2);
    assert_eq!(
        parsed[0],
        GenomicRegion {
            accession: "chr1".to_string(),
            start_base: 1,
            end_base: 10
        }
    );
    assert_eq!(
        parsed[1],
        GenomicRegion {
            accession: "chr2".to_string(),
            start_base: 100,
            end_base: 150
        }
    );
}

#[test]
fn multi_frame_cdc_and_fixed_region_slicing_exact() {
    let seq1 = synthetic_seq(40_000, 1);
    let seq2 = synthetic_seq(12_000, 2);
    let mut fasta = Vec::new();
    fasta.extend_from_slice(b">chr1\n");
    for row in seq1.chunks(60) {
        fasta.extend_from_slice(row);
        fasta.push(b'\n');
    }
    fasta.extend_from_slice(b">chr2\n");
    for row in seq2.chunks(60) {
        fasta.extend_from_slice(row);
        fasta.push(b'\n');
    }

    for cdc in [false, true] {
        let mut archive_bytes = Vec::new();
        let opts = CompressOptions {
            fastq: false,
            fast_mode: false,
            profile: CompressionProfile::MaxCompression,
            threads: 2,
            frame_size_bytes: 4096,
            keyframe_interval: 4,
            cdc,
        };
        compress_stream(fasta.as_slice(), &mut archive_bytes, &opts).expect("compress");
        let idx = IndexedArchive::open(MemoryRangeSource::new(archive_bytes)).expect("open");

        let single = GenomicRegion::parse("chr1:12345-12345").unwrap();
        let got_single = idx.extract_region(&single).expect("single");
        assert_eq!(strip_fasta_seq(&got_single).as_bytes(), &seq1[12344..12345]);

        let span = GenomicRegion::parse("chr1:3500-11500").unwrap();
        let resolved = idx.resolve_region(&span).expect("resolve");
        assert!(resolved.frame_indices.len() < idx.footer().frames.len());
        let got_span = idx.extract_region(&span).expect("span");
        assert_eq!(strip_fasta_seq(&got_span).as_bytes(), &seq1[3499..11500]);

        let chr2_mid = GenomicRegion::parse("chr2:2001-9000").unwrap();
        let got_chr2 = idx.extract_region(&chr2_mid).expect("chr2");
        assert_eq!(strip_fasta_seq(&got_chr2).as_bytes(), &seq2[2000..9000]);
    }
}

#[test]
fn fastq_and_cli_region_bed_slice() {
    let seq = synthetic_seq(200, 3);
    let qual = vec![b'I'; 200];
    let mut fastq = Vec::new();
    fastq.extend_from_slice(b"@READ_001\n");
    fastq.extend_from_slice(&seq);
    fastq.extend_from_slice(b"\n+\n");
    fastq.extend_from_slice(&qual);
    fastq.push(b'\n');

    let mut fq_arc = Vec::new();
    let fq_opts = CompressOptions {
        fastq: true,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 1,
        frame_size_bytes: 4096,
        keyframe_interval: 1,
        cdc: false,
    };
    compress_stream(fastq.as_slice(), &mut fq_arc, &fq_opts).expect("compress fastq");
    let fq_idx = IndexedArchive::open(MemoryRangeSource::new(fq_arc)).expect("open fq");
    let fq_slice = fq_idx
        .extract_region(&GenomicRegion::parse("READ_001:11-30").unwrap())
        .expect("fq slice");
    let fq_text = String::from_utf8(fq_slice).expect("utf8");
    let lines: Vec<&str> = fq_text.lines().collect();
    assert_eq!(lines[0], "@READ_001:11-30");
    assert_eq!(lines[1].as_bytes(), &seq[10..30]);
    assert_eq!(lines[2], "+");
    assert_eq!(lines[3].as_bytes(), &qual[10..30]);

    let tmp = TempDirGuard::new("v4stream_region_cli");
    let arc_path = tmp.path.join("g.v4z");
    let bed_path = tmp.path.join("roi.bed");
    let out_path = tmp.path.join("out.fa");
    let long_seq = synthetic_seq(10_000, 9);
    let mut fa = Vec::new();
    fa.extend_from_slice(b">chr1\n");
    fa.extend_from_slice(&long_seq);
    fa.push(b'\n');
    let mut fa_arc = Vec::new();
    compress_stream(
        fa.as_slice(),
        &mut fa_arc,
        &CompressOptions {
            frame_size_bytes: 2048,
            cdc: true,
            ..Default::default()
        },
    )
    .expect("compress fa");
    fs::write(&arc_path, &fa_arc).expect("write arc");
    fs::write(&bed_path, "chr1\t500\t700\n").expect("write bed");

    let status = Command::new(env!("CARGO_BIN_EXE_v4stream"))
        .args([
            "slice",
            "-i",
            arc_path.to_str().unwrap(),
            "--bed",
            bed_path.to_str().unwrap(),
            "-o",
            out_path.to_str().unwrap(),
        ])
        .status()
        .expect("run v4stream slice --bed");
    assert!(status.success());
    let sliced = fs::read(&out_path).expect("read out");
    assert_eq!(strip_fasta_seq(&sliced).as_bytes(), &long_seq[500..700]);

    let q_out = Command::new(env!("CARGO_BIN_EXE_v4stream"))
        .args([
            "query",
            "-i",
            arc_path.to_str().unwrap(),
            "--region",
            "chr1:501-700",
        ])
        .output()
        .expect("run v4stream query --region");
    assert!(q_out.status.success());
    let q_json: serde_json::Value = serde_json::from_slice(&q_out.stdout).expect("query json");
    assert_eq!(q_json[0]["startBase"], 501);
    assert_eq!(q_json[0]["endBase"], 700);
    let _ = FileRangeSource::open(&arc_path).expect("reopen");
}
