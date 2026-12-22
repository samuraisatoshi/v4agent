use v4stream::{
    compress_stream, diff_archives, jaccard_similarity, mash_ani_pct, sketch_sequence,
    CompressOptions, CompressionProfile, DiffOptions, MemoryRangeSource, SKETCH_K,
};

fn make_seq(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed ^ 0x9e37_79b9_7f4a_7c15;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        out.push(b"ACGT"[((x >> 32) & 3) as usize]);
    }
    out
}

fn revcomp(seq: &[u8]) -> Vec<u8> {
    seq.iter()
        .rev()
        .map(|&b| match b {
            b'A' => b'T',
            b'C' => b'G',
            b'G' => b'C',
            b'T' => b'A',
            other => other,
        })
        .collect()
}

#[test]
fn sketch_identical_revcomp_and_unrelated() {
    let s1 = make_seq(50_000, 42);
    let rc = revcomp(&s1);
    let s2 = make_seq(50_000, 999);

    let k1 = sketch_sequence(&s1);
    let k_rc = sketch_sequence(&rc);
    let k2 = sketch_sequence(&s2);
    assert_eq!(k1, k_rc);
    let j_same = jaccard_similarity(&k1, &k_rc).expect("j same");
    assert!((j_same - 1.0).abs() < 1e-9);
    assert!((mash_ani_pct(j_same, SKETCH_K) - 100.0).abs() < 1e-9);

    let j_diff = jaccard_similarity(&k1, &k2).expect("j diff");
    assert!(j_diff < 0.05);
}

#[test]
fn heterozygous_pair_footer_ani_without_reading_dna() {
    let seq_a = make_seq(500_000, 12345);
    let mut seq_b = seq_a.clone();
    for pos in (500..seq_b.len()).step_by(1000) {
        seq_b[pos] = match seq_b[pos] {
            b'A' => b'G',
            b'G' => b'A',
            b'C' => b'T',
            _ => b'C',
        };
    }

    let mut fa = Vec::new();
    fa.extend_from_slice(b">chr1\n");
    for row in seq_a.chunks(80) {
        fa.extend_from_slice(row);
        fa.push(b'\n');
    }
    let mut fb = Vec::new();
    fb.extend_from_slice(b">chr1\n");
    for row in seq_b.chunks(80) {
        fb.extend_from_slice(row);
        fb.push(b'\n');
    }

    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 32 * 1024,
        keyframe_interval: 1,
        cdc: true,
    };
    let mut arc_a = Vec::new();
    let mut arc_b = Vec::new();
    compress_stream(fa.as_slice(), &mut arc_a, &opts).expect("compress a");
    compress_stream(fb.as_slice(), &mut arc_b, &opts).expect("compress b");

    let summary = diff_archives(
        MemoryRangeSource::new(arc_a),
        MemoryRangeSource::new(arc_b),
        &DiffOptions::default(),
    )
    .expect("diff");
    let ani = summary.estimated_ani_pct.expect("ani present");
    assert!(
        (99.4..=100.0).contains(&ani),
        "expected ANI in [99.4, 100.0], got {ani}"
    );
    assert!(summary.stage1_read_pct_a < 10.0);
    assert_eq!(summary.record_diffs.len(), 1);
    let rec_ani = summary.record_diffs[0].estimated_ani_pct.expect("rec ani");
    assert!((99.4..=100.0).contains(&rec_ani));
}
