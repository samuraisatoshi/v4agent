use std::fs;
use std::io::Write;
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use v4proto::{read_footer_from_archive, validate_one_hop_keyframes};
use v4stream::{compress_stream, decompress_stream, CompressOptions};

fn make_fasta_dataset(records: usize, bases_per_record: usize) -> Vec<u8> {
    let pattern = b"ACGTACGTACGTTTGCAACCGGTTAAACCCGGGTTTACGT";
    let mut out = Vec::with_capacity(records * (bases_per_record + 64));
    for r in 0..records {
        let header = format!(">ACC_{:05} [gene=GENE_{:02}] [panel=ACVC]\n", r, r % 11);
        out.extend_from_slice(header.as_bytes());
        let mut written = 0usize;
        while written < bases_per_record {
            let line_len = (bases_per_record - written).min(80);
            for c in 0..line_len {
                let idx = (r * 3 + written + c) % pattern.len();
                out.push(pattern[idx]);
            }
            out.push(b'\n');
            written += line_len;
        }
    }
    out
}

fn make_fastq_dataset(reads: usize, read_len: usize) -> Vec<u8> {
    let seq_pat = b"ACGTACGTACGTACGTNNNNTTTTCCCCGGGGACGTACGT";
    let qual_pat = b"IIIIIIIIIIIIHHHHGGGGFFFFEEEEDDDDCCCCBBBB";
    let mut out = Vec::with_capacity(reads * (read_len * 2 + 64));
    for r in 0..reads {
        let header = format!("@INST:1:FC1:1:1101:{}:{} [gene=TP53]\n", 1000 + r, r % 97);
        out.extend_from_slice(header.as_bytes());
        for c in 0..read_len {
            out.push(seq_pat[(r + c) % seq_pat.len()]);
        }
        out.extend_from_slice(b"\n+\n");
        for c in 0..read_len {
            out.push(qual_pat[(r + c) % qual_pat.len()]);
        }
        out.push(b'\n');
    }
    out
}

fn sha256_bytes(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

#[test]
fn stdin_gzip_and_stdout_roundtrip() {
    let fasta = make_fasta_dataset(60, 512);
    let mut gz_encoder = GzEncoder::new(Vec::new(), Compression::fast());
    gz_encoder.write_all(&fasta).expect("gz write");
    let gz_bytes = gz_encoder.finish().expect("gz finish");

    let mut archive = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        threads: 2,
        frame_size_bytes: 8 * 1024,
        keyframe_interval: 1,
    };
    let footer = compress_stream(gz_bytes.as_slice(), &mut archive, &opts).expect("compress gz");
    assert_eq!(footer.archive_sha256, sha256_bytes(&fasta));
    assert!(footer.frames.len() >= 3);

    let mut restored = Vec::new();
    let dec_sha = decompress_stream(archive.as_slice(), &mut restored, 2, usize::MAX)
        .expect("decompress fasta");
    assert_eq!(restored, fasta);
    assert_eq!(dec_sha, sha256_bytes(&fasta));

    let fastq = make_fastq_dataset(80, 120);
    let mut gz_q = GzEncoder::new(Vec::new(), Compression::fast());
    gz_q.write_all(&fastq).expect("gz fastq");
    let gz_q_bytes = gz_q.finish().expect("gz fastq finish");

    let mut fq_archive = Vec::new();
    let fq_opts = CompressOptions {
        fastq: true,
        fast_mode: false,
        threads: 2,
        frame_size_bytes: 8 * 1024,
        keyframe_interval: 1,
    };
    let fq_footer =
        compress_stream(gz_q_bytes.as_slice(), &mut fq_archive, &fq_opts).expect("compress fastq");
    assert_eq!(fq_footer.archive_sha256, sha256_bytes(&fastq));

    let mut fq_restored = Vec::new();
    let fq_dec_sha = decompress_stream(fq_archive.as_slice(), &mut fq_restored, 2, usize::MAX)
        .expect("decompress fastq");
    assert_eq!(fq_restored, fastq);
    assert_eq!(fq_dec_sha, sha256_bytes(&fastq));
}

#[test]
fn multithread_rayon_parallel_roundtrip() {
    let fasta = make_fasta_dataset(90, 640);
    for threads in [1usize, 4usize] {
        let mut archive = Vec::new();
        let opts = CompressOptions {
            fastq: false,
            fast_mode: false,
            threads,
            frame_size_bytes: 12 * 1024,
            keyframe_interval: 4,
        };
        let footer = compress_stream(fasta.as_slice(), &mut archive, &opts).expect("compress");
        assert!(footer.frames.len() >= 5);

        let mut restored = Vec::new();
        let dec_sha = decompress_stream(archive.as_slice(), &mut restored, threads, usize::MAX)
            .expect("decompress");
        assert_eq!(restored, fasta);
        assert_eq!(dec_sha, sha256_bytes(&fasta));
    }
}

#[test]
fn one_hop_keyframe_bounded_decode() {
    let fasta = make_fasta_dataset(120, 720);
    let mut archive = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        threads: 2,
        frame_size_bytes: 8 * 1024,
        keyframe_interval: 4,
    };
    let footer = compress_stream(fasta.as_slice(), &mut archive, &opts).expect("compress 1-hop");
    assert!(footer.frames.len() >= 10);
    validate_one_hop_keyframes(&footer).expect("validate 1-hop");

    let (_, parsed_footer) = read_footer_from_archive(&archive).expect("read footer");
    assert_eq!(parsed_footer.frames.len(), footer.frames.len());

    let delta_frame_entry = parsed_footer
        .frames
        .iter()
        .find(|f| f.frame_index == 3)
        .expect("frame 3 exists");
    assert!(delta_frame_entry.has_founder);
    assert_eq!(delta_frame_entry.founder_frame_index, 0);

    let founder_entry = &parsed_footer.frames[0];
    let founder_slice = &archive[founder_entry.byte_offset as usize
        ..(founder_entry.byte_offset + founder_entry.compressed_bytes) as usize];
    let target_slice = &archive[delta_frame_entry.byte_offset as usize
        ..(delta_frame_entry.byte_offset + delta_frame_entry.compressed_bytes) as usize];

    let restored_frame_3 = v4zip_sys::decompress_frame_with_founder(
        founder_slice,
        target_slice,
        delta_frame_entry.original_bytes as usize,
    )
    .expect("bounded 2-frame decode");

    let expected_records: Vec<_> = parsed_footer
        .records
        .iter()
        .filter(|r| r.first_frame_index == 3)
        .collect();
    assert!(!expected_records.is_empty());
    let total_expected_bytes: usize = expected_records.iter().map(|r| r.record_bytes as usize).sum();
    assert_eq!(restored_frame_3.len(), total_expected_bytes);

    let mut full_restored = Vec::new();
    decompress_stream(archive.as_slice(), &mut full_restored, 2, usize::MAX)
        .expect("full 1-hop stream decompress");
    assert_eq!(full_restored, fasta);
}

#[test]
fn fast_mode_throughput_and_sha256_lossless() {
    let data = make_fasta_dataset(8000, 4096);
    let expected_sha = sha256_bytes(&data);

    let mut archive = Vec::new();
    let opts = CompressOptions {
        fastq: false,
        fast_mode: true,
        threads: 4,
        frame_size_bytes: 512 * 1024,
        keyframe_interval: 1,
    };
    let footer = compress_stream(data.as_slice(), &mut archive, &opts).expect("fast compress");
    assert_eq!(footer.archive_sha256, expected_sha);

    let mut restored = Vec::with_capacity(data.len());
    let start = Instant::now();
    let dec_sha = decompress_stream(archive.as_slice(), &mut restored, 4, usize::MAX)
        .expect("fast decompress");
    let elapsed = start.elapsed().as_secs_f64();
    let throughput_mb_s = (restored.len() as f64 / (1024.0 * 1024.0)) / elapsed.max(1e-9);

    assert_eq!(dec_sha, expected_sha);
    assert_eq!(restored.len(), data.len());
    assert!(restored == data);
    if !cfg!(debug_assertions) {
        assert!(
            throughput_mb_s > 300.0,
            "fast mode decode throughput {throughput_mb_s:.1} MB/s below 300 MB/s"
        );
    }
}

#[test]
fn cli_streaming_inspect_query_and_slice() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("v4stream_cli_test_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("mkdir");
    let fasta_path = dir.join("input.fa");
    let v4z_path = dir.join("archive.v4z");
    let restored_path = dir.join("restored.fa");
    let slice_path = dir.join("slice.fa");

    let fasta = make_fasta_dataset(24, 512);
    fs::write(&fasta_path, &fasta).expect("write fasta");

    let bin = env!("CARGO_BIN_EXE_v4stream");
    let cmp_out = Command::new(bin)
        .args([
            "compress",
            "--streaming",
            "--frame-size",
            "4096",
            "--keyframe-interval",
            "4",
            "-i",
            fasta_path.to_str().unwrap(),
            "-o",
            v4z_path.to_str().unwrap(),
        ])
        .output()
        .expect("run compress --streaming");
    assert!(
        cmp_out.status.success(),
        "compress failed: {}",
        String::from_utf8_lossy(&cmp_out.stderr)
    );

    let inspect_out = Command::new(bin)
        .args(["inspect", "-i", v4z_path.to_str().unwrap()])
        .output()
        .expect("run inspect");
    assert!(inspect_out.status.success());
    let footer_json: serde_json::Value =
        serde_json::from_slice(&inspect_out.stdout).expect("parse inspect json");
    assert_eq!(footer_json["records"].as_array().map(|a| a.len()), Some(24));

    let query_out = Command::new(bin)
        .args(["query", "-i", v4z_path.to_str().unwrap(), "--tag", "gene=GENE_00"])
        .output()
        .expect("run query");
    assert!(query_out.status.success());
    let hits_json: serde_json::Value =
        serde_json::from_slice(&query_out.stdout).expect("parse query json");
    assert_eq!(hits_json.as_array().map(|a| a.len()), Some(3));

    let slice_out = Command::new(bin)
        .args([
            "slice",
            "-i",
            v4z_path.to_str().unwrap(),
            "--tag",
            "gene=GENE_00",
            "-o",
            slice_path.to_str().unwrap(),
        ])
        .output()
        .expect("run slice");
    assert!(slice_out.status.success());
    let sliced = fs::read_to_string(&slice_path).expect("read slice");
    assert!(sliced.starts_with(">ACC_00000 [gene=GENE_00]"));
    assert_eq!(sliced.matches('>').count(), 3);

    let dec_out = Command::new(bin)
        .args([
            "decompress",
            "--streaming",
            "-i",
            v4z_path.to_str().unwrap(),
            "-o",
            restored_path.to_str().unwrap(),
        ])
        .output()
        .expect("run decompress --streaming");
    assert!(dec_out.status.success());
    let restored = fs::read(&restored_path).expect("read restored");
    assert_eq!(restored, fasta);

    let _ = fs::remove_dir_all(&dir);
}
