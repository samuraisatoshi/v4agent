use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use v4stream::{
    decompress_stream, CompressOptions, CompressionProfile, GenomicRegion, IndexedArchive,
    MemoryRangeSource, StreamEncoder,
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

fn gen_fasta(records: usize, bases: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for r in 0..records {
        out.extend_from_slice(format!(">chr{}\n", r + 1).as_bytes());
        let mut seq = Vec::with_capacity(bases);
        for i in 0..bases {
            seq.push(b"ACGT"[(i * 7 + r * 13 + (i / 19)) % 4]);
        }
        for row in seq.chunks(80) {
            out.extend_from_slice(row);
            out.push(b'\n');
        }
    }
    out
}

fn encode_with(input: &[u8], opts: CompressOptions) -> Vec<u8> {
    let mut enc = StreamEncoder::new(opts).expect("new encoder");
    let mut out = Vec::new();
    for chunk in input.chunks(4096) {
        enc.push(chunk).expect("push");
        out.extend_from_slice(&enc.pull());
    }
    out.extend_from_slice(&enc.finish().expect("finish"));
    out
}

#[test]
fn streaming_parallel_matches_single_thread_across_modes() {
    let fasta = gen_fasta(6, 12_000);
    let configs = [
        (CompressionProfile::MaxCompression, false, 1, false),
        (CompressionProfile::MaxCompression, false, 4, true),
        (CompressionProfile::StreamOptimized, false, 1, true),
        (CompressionProfile::MaxCompression, true, 1, false),
    ];

    for (profile, fast_mode, kfi, cdc) in configs {
        let opts1 = CompressOptions {
            fastq: false,
            fast_mode,
            profile,
            threads: 1,
            frame_size_bytes: 4096,
            keyframe_interval: kfi,
            cdc,
        };
        let opts4 = CompressOptions {
            threads: 4,
            ..opts1.clone()
        };
        let arc1 = encode_with(&fasta, opts1);
        let arc4 = encode_with(&fasta, opts4);
        assert_eq!(arc1, arc4);

        let mut dec = Vec::new();
        decompress_stream(arc4.as_slice(), &mut dec, 4, usize::MAX).expect("dec");
        assert_eq!(dec, fasta);

        let idx = IndexedArchive::open(MemoryRangeSource::new(arc4)).expect("open");
        assert_eq!(idx.footer().records.len(), 6);
        let reg = idx
            .extract_region(&GenomicRegion::parse("chr3:1001-1200").unwrap())
            .expect("region");
        let rec3 = idx.extract_record(2).expect("record 3");
        let rec3_seq: String = String::from_utf8(rec3)
            .unwrap()
            .lines()
            .filter(|l| !l.starts_with('>'))
            .collect();
        let reg_seq: String = String::from_utf8(reg)
            .unwrap()
            .lines()
            .filter(|l| !l.starts_with('>'))
            .collect();
        assert_eq!(reg_seq, &rec3_seq[1000..1200]);
    }
}

#[test]
fn streaming_parallel_fastq_and_cli() {
    let mut fq = Vec::new();
    for i in 0..80usize {
        let mut seq = Vec::with_capacity(120);
        for j in 0..120usize {
            seq.push(b"ACGT"[(i * 5 + j * 3) % 4]);
        }
        fq.extend_from_slice(format!("@R_{i:04}\n").as_bytes());
        fq.extend_from_slice(&seq);
        fq.extend_from_slice(b"\n+\n");
        fq.extend_from_slice(&vec![b'I'; 120]);
        fq.push(b'\n');
    }

    let opts = CompressOptions {
        fastq: true,
        fast_mode: false,
        profile: CompressionProfile::StreamOptimized,
        threads: 4,
        frame_size_bytes: 2048,
        keyframe_interval: 1,
        cdc: true,
    };
    let enc = StreamEncoder::new(opts.clone()).expect("enc");
    assert!(enc.batch_window() >= 2);
    drop(enc);

    let arc = encode_with(&fq, opts);
    let mut dec = Vec::new();
    decompress_stream(arc.as_slice(), &mut dec, 4, usize::MAX).expect("dec fq");
    assert_eq!(dec, fq);

    let tmp = TempDirGuard::new("v4stream_par_cli");
    let inp = tmp.path.join("in.fa");
    let out = tmp.path.join("out.v4z");
    let restored = tmp.path.join("restored.fa");
    let fasta = gen_fasta(4, 8000);
    fs::write(&inp, &fasta).unwrap();

    let s1 = Command::new(env!("CARGO_BIN_EXE_v4stream"))
        .args([
            "compress",
            "--streaming",
            "-t",
            "4",
            "--frame-size",
            "4K",
            "-i",
            inp.to_str().unwrap(),
            "-o",
            out.to_str().unwrap(),
        ])
        .status()
        .expect("compress streaming");
    assert!(s1.success());

    let s2 = Command::new(env!("CARGO_BIN_EXE_v4stream"))
        .args([
            "decompress",
            "--streaming",
            "-i",
            out.to_str().unwrap(),
            "-o",
            restored.to_str().unwrap(),
        ])
        .status()
        .expect("decompress streaming");
    assert!(s2.success());
    assert_eq!(fs::read(&restored).unwrap(), fasta);
}
