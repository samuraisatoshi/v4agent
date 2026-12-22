use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use v4stream::{
    compress_stream, summarize_divergent_edits, write_paired_divergent_fasta, CompressOptions,
    EditSummaryOptions, IndexedArchive, MemoryRangeSource,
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
    let mut x = seed ^ 0x517c_c1b7_2722_0a95;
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
fn edits_snp_ins_del_and_structural_skip() {
    let base = rand_dna(101, 120_000);
    let mut mod_snp = base.clone();
    mod_snp[50_000] = if mod_snp[50_000] == b'A' { b'G' } else { b'A' };

    let mut mod_ins = Vec::with_capacity(base.len() + 12);
    mod_ins.extend_from_slice(&base[..50_000]);
    mod_ins.extend_from_slice(b"ACGTTGCATGCA");
    mod_ins.extend_from_slice(&base[50_000..]);

    let mut mod_del = Vec::with_capacity(base.len() - 15);
    mod_del.extend_from_slice(&base[..50_000]);
    mod_del.extend_from_slice(&base[50_015..]);

    let mut mod_sv = base.clone();
    let replacement = rand_dna(999, 10_000);
    mod_sv[50_000..60_000].copy_from_slice(&replacement);

    let opts = CompressOptions {
        frame_size_bytes: 16 * 1024,
        keyframe_interval: 1,
        cdc: true,
        ..Default::default()
    };

    let mut arc_base = Vec::new();
    compress_stream(to_fasta("chr1", &base).as_slice(), &mut arc_base, &opts).unwrap();
    let idx_base = IndexedArchive::open(MemoryRangeSource::new(arc_base.clone())).unwrap();

    let mut arc_snp = Vec::new();
    compress_stream(to_fasta("chr1", &mod_snp).as_slice(), &mut arc_snp, &opts).unwrap();
    let idx_snp = IndexedArchive::open(MemoryRangeSource::new(arc_snp.clone())).unwrap();
    let s_snp = summarize_divergent_edits(&idx_base, &idx_snp, &EditSummaryOptions::default()).unwrap();
    assert_eq!(s_snp.total_substitutions, 1);
    assert_eq!(s_snp.total_insertions, 0);
    assert_eq!(s_snp.total_deletions, 0);
    assert_eq!(s_snp.blocks[0].events[0].kind, "SNP");
    assert_eq!(s_snp.blocks[0].events[0].pos_a, 50_001);

    let mut arc_ins = Vec::new();
    compress_stream(to_fasta("chr1", &mod_ins).as_slice(), &mut arc_ins, &opts).unwrap();
    let idx_ins = IndexedArchive::open(MemoryRangeSource::new(arc_ins)).unwrap();
    let s_ins = summarize_divergent_edits(&idx_base, &idx_ins, &EditSummaryOptions::default()).unwrap();
    assert_eq!(s_ins.total_insertions, 12);
    assert!(s_ins.blocks[0].events.iter().any(|e| e.kind == "INS"));

    let mut arc_del = Vec::new();
    compress_stream(to_fasta("chr1", &mod_del).as_slice(), &mut arc_del, &opts).unwrap();
    let idx_del = IndexedArchive::open(MemoryRangeSource::new(arc_del)).unwrap();
    let s_del = summarize_divergent_edits(&idx_base, &idx_del, &EditSummaryOptions::default()).unwrap();
    assert_eq!(s_del.total_deletions, 15);
    assert!(s_del.blocks[0].events.iter().any(|e| e.kind == "DEL"));

    let mut arc_sv = Vec::new();
    compress_stream(to_fasta("chr1", &mod_sv).as_slice(), &mut arc_sv, &opts).unwrap();
    let idx_sv = IndexedArchive::open(MemoryRangeSource::new(arc_sv)).unwrap();
    let s_sv = summarize_divergent_edits(&idx_base, &idx_sv, &EditSummaryOptions::default()).unwrap();
    assert_eq!(s_sv.structural_blocks_skipped, 1);
    assert!(!s_sv.blocks[0].exact_edit_computed);

    let mut wa = Vec::new();
    let mut wb = Vec::new();
    let n_blocks =
        write_paired_divergent_fasta(&idx_base, &idx_snp, false, &mut wa, &mut wb).unwrap();
    assert_eq!(n_blocks, 1);
    assert!(String::from_utf8(wa).unwrap().starts_with(">chr1__block0__start="));
    assert!(String::from_utf8(wb).unwrap().starts_with(">chr1__block0__start="));

    let tmp = TempDirGuard::new("v4stream_edits_cli");
    let pa = tmp.path.join("a.v4z");
    let pb = tmp.path.join("b.v4z");
    let pfx = tmp.path.join("paired");
    fs::write(&pa, &arc_base).unwrap();
    fs::write(&pb, &arc_snp).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_v4stream"))
        .args([
            "diff",
            "-a",
            pa.to_str().unwrap(),
            "-b",
            pb.to_str().unwrap(),
            "--emit-edits",
            "--json",
            "--paired-prefix",
            pfx.to_str().unwrap(),
        ])
        .output()
        .expect("run diff --emit-edits");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["edits"]["totalSubstitutions"], 1);
    assert!(tmp.path.join("paired.a.fa").exists());
    assert!(tmp.path.join("paired.b.fa").exists());
}
