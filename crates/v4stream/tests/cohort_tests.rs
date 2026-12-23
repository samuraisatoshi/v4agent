use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use v4stream::{
    compress_stream, diff_cohort_footers, CompressOptions, CompressionProfile,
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

fn rand_dna(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed ^ 0x1234_5678_9abc_def0;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        out.push(b"ACGT"[((x >> 32) & 3) as usize]);
    }
    out
}

fn to_fasta(acc: &str, seq: &[u8]) -> Vec<u8> {
    let mut out = format!(">{acc}\n").into_bytes();
    for row in seq.chunks(80) {
        out.extend_from_slice(row);
        out.push(b'\n');
    }
    out
}

#[test]
fn cohort_three_archive_matrix_and_cli() {
    let seq_a = rand_dna(77, 120_000);
    let mut seq_c = seq_a.clone();
    seq_c[60_000] = if seq_c[60_000] == b'A' { b'G' } else { b'A' };

    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 16 * 1024,
        keyframe_interval: 1,
        cdc: true,
    };

    let mut arc_a = Vec::new();
    let mut arc_b = Vec::new();
    let mut arc_c = Vec::new();
    let fa = compress_stream(to_fasta("chr1", &seq_a).as_slice(), &mut arc_a, &opts).unwrap();
    let fb = compress_stream(to_fasta("chr1", &seq_a).as_slice(), &mut arc_b, &opts).unwrap();
    let fc = compress_stream(to_fasta("chr1", &seq_c).as_slice(), &mut arc_c, &opts).unwrap();

    let summary = diff_cohort_footers(
        &[
            ("a", &fa, arc_a.len() as u64, 512),
            ("b", &fb, arc_b.len() as u64, 512),
            ("c", &fc, arc_c.len() as u64, 512),
        ],
        false,
    )
    .unwrap();
    assert_eq!(summary.archive_count, 3);
    assert_eq!(summary.pairwise.len(), 3);
    assert!(summary.core_frames_all >= 2);
    assert_eq!(summary.pairwise[0].frame_jaccard, 1.0);
    assert!(summary.pairwise[1].estimated_ani_pct.unwrap() > 99.0);

    let tmp = TempDirGuard::new("v4stream_cohort_cli");
    let pa = tmp.path.join("a.v4z");
    let pb = tmp.path.join("b.v4z");
    let pc = tmp.path.join("c.v4z");
    fs::write(&pa, &arc_a).unwrap();
    fs::write(&pb, &arc_b).unwrap();
    fs::write(&pc, &arc_c).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_v4stream"))
        .args([
            "diff-cohort",
            "-i",
            pa.to_str().unwrap(),
            "-i",
            pb.to_str().unwrap(),
            "-i",
            pc.to_str().unwrap(),
            "--json",
        ])
        .output()
        .expect("run diff-cohort");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["archiveCount"], 3);
    assert_eq!(json["pairwise"].as_array().unwrap().len(), 3);
}
