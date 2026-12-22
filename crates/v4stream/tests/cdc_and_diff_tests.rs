use std::cell::RefCell;
use std::fs;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use v4stream::{
    compress_stream, decompress_stream, diff_archives, diff_footers, ByteRangeSource,
    CompressOptions, CompressionProfile, DiffOptions, IndexedArchive, StreamDecoder, StreamEncoder,
    StreamError,
};

struct CountingSource {
    data: Vec<u8>,
    bytes_read: RefCell<u64>,
}

impl CountingSource {
    fn new(data: Vec<u8>) -> Self {
        Self {
            data,
            bytes_read: RefCell::new(0),
        }
    }

    fn bytes_read(&self) -> u64 {
        *self.bytes_read.borrow()
    }
}

impl ByteRangeSource for CountingSource {
    fn total_len(&self) -> Result<u64, StreamError> {
        Ok(self.data.len() as u64)
    }

    fn read_range(&self, offset: u64, len: u64) -> Result<Vec<u8>, StreamError> {
        *self.bytes_read.borrow_mut() += len;
        let start = offset as usize;
        let end = start + len as usize;
        if end > self.data.len() {
            return Err(StreamError::InvalidArgument("range out of bounds".to_string()));
        }
        Ok(self.data[start..end].to_vec())
    }
}

fn sha256_bytes(data: &[u8]) -> Vec<u8> {
    Sha256::digest(data).to_vec()
}

fn make_random_dna(seed: u64, len: usize) -> Vec<u8> {
    const BASES: [u8; 4] = *b"ACGT";
    let mut state = seed;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        out.push(BASES[((state >> 33) & 3) as usize]);
    }
    out
}

fn wrap_fasta(records: &[(&str, &[u8])], width: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for (header, seq) in records {
        out.push(b'>');
        out.extend_from_slice(header.as_bytes());
        out.push(b'\n');
        for line in seq.chunks(width) {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
    }
    out
}

#[test]
fn cdc_lossless_roundtrip_and_stream_encoder_parity() {
    let chr1 = make_random_dna(0x1111_2222_3333_4444, 180_000);
    let chr2 = make_random_dna(0x5555_6666_7777_8888, 120_000);
    let fasta = wrap_fasta(&[("chr1", &chr1), ("chr2", &chr2)], 60);
    let expected_sha = sha256_bytes(&fasta);

    for profile in [
        CompressionProfile::MaxCompression,
        CompressionProfile::StreamOptimized,
    ] {
        for kf in [1usize, 8usize] {
            let opts = CompressOptions {
                fastq: false,
                fast_mode: false,
                profile,
                threads: 2,
                frame_size_bytes: 32 * 1024,
                keyframe_interval: kf,
                cdc: true,
            };

            let mut batch_archive = Vec::new();
            let batch_footer =
                compress_stream(fasta.as_slice(), &mut batch_archive, &opts).expect("batch cdc");
            assert_eq!(batch_footer.archive_sha256, expected_sha);
            assert!(batch_footer.frames.len() >= 6);
            for f in &batch_footer.frames {
                assert_eq!(f.original_sha256.len(), 32);
                assert_eq!(f.sequence_sha256.len(), 32);
            }

            let mut restored_batch = Vec::new();
            let dec_sha =
                decompress_stream(batch_archive.as_slice(), &mut restored_batch, 2, usize::MAX)
                    .expect("decompress batch cdc");
            assert_eq!(dec_sha, expected_sha);
            assert_eq!(restored_batch, fasta);

            let mut enc = StreamEncoder::new(opts).expect("stream encoder cdc");
            let mut stream_archive = Vec::new();
            for piece in fasta.chunks(1999) {
                enc.push(piece).expect("push");
                stream_archive.extend_from_slice(&enc.pull());
            }
            stream_archive.extend_from_slice(&enc.finish().expect("finish"));

            let mut dec = StreamDecoder::new(usize::MAX);
            dec.push(&stream_archive);
            let restored_stream = dec.pull().expect("stream decode cdc");
            assert!(dec.is_footer_verified());
            assert_eq!(restored_stream, fasta);
        }
    }
}

#[test]
fn cdc_resynchronizes_after_indels_and_skips_identical_frames() {
    let chr1_a = make_random_dna(0xAAAA_BBBB_CCCC_DDDD, 1_500_000);
    let chr2 = make_random_dna(0x1234_5678_9ABC_DEF0, 500_000);

    let mut chr1_b = Vec::with_capacity(chr1_a.len() + 200);
    chr1_b.extend_from_slice(&chr1_a[..20_000]);
    chr1_b.push(b'G');
    chr1_b.extend_from_slice(&chr1_a[20_000..40_000]);
    chr1_b.extend_from_slice(&chr1_a[40_013..60_000]);
    chr1_b.extend_from_slice(&make_random_dna(0x9999, 100));
    chr1_b.extend_from_slice(&chr1_a[60_000..]);

    let fasta_a = wrap_fasta(&[("chr1", &chr1_a), ("chr2", &chr2)], 60);
    let fasta_b = wrap_fasta(&[("chr1", &chr1_b), ("chr2", &chr2)], 60);

    let cdc_opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::StreamOptimized,
        threads: 4,
        frame_size_bytes: 64 * 1024,
        keyframe_interval: 1,
        cdc: true,
    };
    let mut cdc_a = Vec::new();
    let mut cdc_b = Vec::new();
    compress_stream(fasta_a.as_slice(), &mut cdc_a, &cdc_opts).expect("compress cdc a");
    compress_stream(fasta_b.as_slice(), &mut cdc_b, &cdc_opts).expect("compress cdc b");

    let src_a = CountingSource::new(cdc_a.clone());
    let src_b = CountingSource::new(cdc_b.clone());
    let summary = diff_archives(src_a, src_b, &DiffOptions::default()).expect("diff cdc");

    assert_eq!(summary.fingerprint_mode, "sequence-sha256");
    assert_eq!(summary.total_records_a, 2);
    assert_eq!(summary.total_records_b, 2);
    assert_eq!(summary.matched_records, 2);
    assert_eq!(summary.identical_records, 1);
    assert_eq!(summary.changed_records, 1);
    assert_eq!(summary.founder_frames_needed_a, 0);
    assert_eq!(summary.founder_frames_needed_b, 0);
    assert!(
        summary.bytes_skipped_pct_a > 75.0,
        "expected >75% skipped on A, got {:.2}%",
        summary.bytes_skipped_pct_a
    );
    assert!(
        summary.bytes_skipped_pct_b > 75.0,
        "expected >75% skipped on B, got {:.2}%",
        summary.bytes_skipped_pct_b
    );

    let indexed_a = IndexedArchive::open(CountingSource::new(cdc_a.clone())).expect("open a");
    let _ = indexed_a
        .extract_frames(&summary.divergent_frame_indices_a)
        .expect("extract divergent a");
    let actual_read_pct_a = (indexed_a.source().bytes_read() as f64 / cdc_a.len() as f64) * 100.0;
    assert!(
        actual_read_pct_a < 25.0,
        "expected <25% actual read on A, got {:.2}%",
        actual_read_pct_a
    );

    let fixed_opts = CompressOptions {
        cdc: false,
        ..cdc_opts
    };
    let mut fixed_a = Vec::new();
    let mut fixed_b = Vec::new();
    compress_stream(fasta_a.as_slice(), &mut fixed_a, &fixed_opts).expect("compress fixed a");
    compress_stream(fasta_b.as_slice(), &mut fixed_b, &fixed_opts).expect("compress fixed b");
    let fixed_summary = diff_archives(
        CountingSource::new(fixed_a),
        CountingSource::new(fixed_b),
        &DiffOptions::default(),
    )
    .expect("diff fixed");
    assert!(
        summary.bytes_skipped_pct_a > fixed_summary.bytes_skipped_pct_a + 40.0,
        "CDC skipped {:.2}% vs fixed {:.2}%",
        summary.bytes_skipped_pct_a,
        fixed_summary.bytes_skipped_pct_a
    );
}

#[test]
fn diff_accounts_for_deduplicated_one_hop_founders() {
    let chr1_a = make_random_dna(0xCAFE_BABE_0001, 600_000);
    let mut chr1_b = chr1_a.clone();
    chr1_b[350_000] = if chr1_b[350_000] == b'A' { b'T' } else { b'A' };

    let fasta_a = wrap_fasta(&[("chr1", &chr1_a)], 60);
    let fasta_b = wrap_fasta(&[("chr1", &chr1_b)], 60);
    let opts = CompressOptions {
        fastq: false,
        fast_mode: false,
        profile: CompressionProfile::MaxCompression,
        threads: 2,
        frame_size_bytes: 32 * 1024,
        keyframe_interval: 8,
        cdc: true,
    };
    let mut arch_a = Vec::new();
    let mut arch_b = Vec::new();
    compress_stream(fasta_a.as_slice(), &mut arch_a, &opts).expect("compress a");
    compress_stream(fasta_b.as_slice(), &mut arch_b, &opts).expect("compress b");

    let summary = diff_archives(
        CountingSource::new(arch_a),
        CountingSource::new(arch_b),
        &DiffOptions::default(),
    )
    .expect("diff 1-hop");
    assert!(summary.divergent_frames_a >= 1);
    assert!(summary.stage2_required_frame_indices_a.len() >= summary.divergent_frames_a);
    assert_eq!(
        summary.stage2_required_frame_indices_a.len(),
        summary.divergent_frames_a + summary.founder_frames_needed_a
    );
    assert!(summary.bytes_skipped_pct_a > 50.0);
}

#[test]
fn diff_legacy_crc32_fallback_and_normalized_record_matching() {
    let chr1 = make_random_dna(0xDEAD_BEEF, 200_000);
    let chr2 = make_random_dna(0xFEED_FACE, 60_000);
    let fasta_a = wrap_fasta(&[("chr1_MATERNAL", &chr1), ("chrOnlyA", &chr2)], 60);
    let fasta_b = wrap_fasta(&[("chr1_PATERNAL", &chr1)], 60);
    let opts = CompressOptions {
        frame_size_bytes: 32 * 1024,
        keyframe_interval: 1,
        cdc: true,
        ..CompressOptions::default()
    };
    let mut arch_a = Vec::new();
    let mut arch_b = Vec::new();
    let mut fa = compress_stream(fasta_a.as_slice(), &mut arch_a, &opts).expect("compress a");
    let mut fb = compress_stream(fasta_b.as_slice(), &mut arch_b, &opts).expect("compress b");
    for f in &mut fa.frames {
        f.original_sha256.clear();
        f.sequence_sha256.clear();
    }
    for f in &mut fb.frames {
        f.original_sha256.clear();
        f.sequence_sha256.clear();
    }

    let summary = diff_footers(
        &fa,
        arch_a.len() as u64,
        256,
        &fb,
        arch_b.len() as u64,
        256,
        &DiffOptions::default(),
    );
    assert_eq!(summary.fingerprint_mode, "crc32-fallback");
    assert_eq!(summary.matched_records, 1);
    assert!(summary.identical_frames >= 2);
    assert_eq!(summary.only_in_a_records, 1);
    assert_eq!(summary.only_in_b_records, 0);
}

#[test]
fn v4stream_diff_cli_json_and_extract_divergent() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("v4stream_diff_cli_{}_{}", std::process::id(), nanos));
    fs::create_dir_all(&dir).expect("mkdir");

    let chr1_a = make_random_dna(0x4242, 400_000);
    let mut chr1_b = Vec::with_capacity(chr1_a.len() + 1);
    chr1_b.extend_from_slice(&chr1_a[..10_000]);
    chr1_b.push(b'C');
    chr1_b.extend_from_slice(&chr1_a[10_000..]);

    let fa = dir.join("a.fa");
    let fb = dir.join("b.fa");
    let va = dir.join("a.v4z");
    let vb = dir.join("b.v4z");
    let da = dir.join("div_a.fa");
    let db = dir.join("div_b.fa");
    fs::write(&fa, wrap_fasta(&[("chr1", &chr1_a)], 60)).expect("write fa");
    fs::write(&fb, wrap_fasta(&[("chr1", &chr1_b)], 60)).expect("write fb");

    let bin = env!("CARGO_BIN_EXE_v4stream");
    for (inp, out) in [(&fa, &va), (&fb, &vb)] {
        let res = Command::new(bin)
            .args([
                "compress",
                "--profile",
                "stream-optimized",
                "--cdc",
                "--frame-size",
                "64K",
                "--keyframe-interval",
                "1",
                "-i",
                inp.to_str().unwrap(),
                "-o",
                out.to_str().unwrap(),
            ])
            .output()
            .expect("compress cli");
        assert!(res.status.success(), "{}", String::from_utf8_lossy(&res.stderr));
    }

    let diff_out = Command::new(bin)
        .args([
            "diff",
            "-a",
            va.to_str().unwrap(),
            "-b",
            vb.to_str().unwrap(),
            "--json",
            "--extract-divergent-a",
            da.to_str().unwrap(),
            "--extract-divergent-b",
            db.to_str().unwrap(),
        ])
        .output()
        .expect("diff cli");
    assert!(diff_out.status.success(), "{}", String::from_utf8_lossy(&diff_out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&diff_out.stdout).expect("parse json");
    assert_eq!(json["fingerprintMode"], "sequence-sha256");
    assert!(json["bytesSkippedPctA"].as_f64().unwrap() > 50.0);
    assert!(fs::metadata(&da).unwrap().len() > 0);
    assert!(fs::metadata(&db).unwrap().len() > 0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn diff_pairs_bare_genbank_accessions_via_sketch_and_fingerprint() {
    let seq1 = make_random_dna(0xAAAA_1111, 200_000);
    let seq2 = make_random_dna(0xBBBB_2222, 180_000);
    let mut seq1_het = seq1.clone();
    for pos in (500..seq1_het.len()).step_by(1000) {
        seq1_het[pos] = match seq1_het[pos] {
            b'A' => b'G',
            b'G' => b'A',
            b'C' => b'T',
            _ => b'C',
        };
    }
    let mut seq2_het = seq2.clone();
    for pos in (500..seq2_het.len()).step_by(1000) {
        seq2_het[pos] = match seq2_het[pos] {
            b'A' => b'G',
            b'G' => b'A',
            b'C' => b'T',
            _ => b'C',
        };
    }

    let opts = CompressOptions {
        frame_size_bytes: 32 * 1024,
        keyframe_interval: 1,
        cdc: true,
        ..CompressOptions::default()
    };

    let fa_het = wrap_fasta(&[("CP139546.2", &seq1), ("CP139547.2", &seq2)], 60);
    let fb_het = wrap_fasta(&[("CP139511.2", &seq2_het), ("CP139512.2", &seq1_het)], 60);
    let mut arc_a = Vec::new();
    let mut arc_b = Vec::new();
    let footer_a = compress_stream(fa_het.as_slice(), &mut arc_a, &opts).expect("comp a");
    let footer_b = compress_stream(fb_het.as_slice(), &mut arc_b, &opts).expect("comp b");
    let summary_sk = diff_footers(
        &footer_a,
        arc_a.len() as u64,
        1024,
        &footer_b,
        arc_b.len() as u64,
        1024,
        &DiffOptions::default(),
    );
    assert_eq!(summary_sk.matched_records, 2);
    assert_eq!(summary_sk.content_matched_records, 2);
    let pair1 = summary_sk
        .record_diffs
        .iter()
        .find(|d| d.accession_a.as_deref() == Some("CP139546.2"))
        .expect("pair 1");
    assert_eq!(pair1.accession_b.as_deref(), Some("CP139512.2"));
    assert_eq!(pair1.pairing_method, "kmer-sketch");
    assert!(pair1.estimated_ani_pct.unwrap() >= 99.4);
    let pair2 = summary_sk
        .record_diffs
        .iter()
        .find(|d| d.accession_a.as_deref() == Some("CP139547.2"))
        .expect("pair 2");
    assert_eq!(pair2.accession_b.as_deref(), Some("CP139511.2"));
    assert_eq!(pair2.pairing_method, "kmer-sketch");

    let fa_id = wrap_fasta(&[("CP139546.2", &seq1), ("CP139547.2", &seq2)], 60);
    let mut seq1_mut = seq1.clone();
    seq1_mut[100] = if seq1_mut[100] == b'A' { b'T' } else { b'A' };
    let fb_id = wrap_fasta(&[("CP139511.2", &seq2), ("CP139512.2", &seq1_mut)], 60);
    let mut arc_c = Vec::new();
    let mut arc_d = Vec::new();
    let mut fc = compress_stream(fa_id.as_slice(), &mut arc_c, &opts).expect("comp c");
    let mut fd = compress_stream(fb_id.as_slice(), &mut arc_d, &opts).expect("comp d");
    for r in &mut fc.records {
        r.kmer_sketch.clear();
    }
    for r in &mut fd.records {
        r.kmer_sketch.clear();
    }
    let summary_fp = diff_footers(
        &fc,
        arc_c.len() as u64,
        1024,
        &fd,
        arc_d.len() as u64,
        1024,
        &DiffOptions::default(),
    );
    assert_eq!(summary_fp.matched_records, 2);
    assert_eq!(summary_fp.content_matched_records, 2);
    let seq2_pair = summary_fp
        .record_diffs
        .iter()
        .find(|d| d.accession_a.as_deref() == Some("CP139547.2"))
        .expect("seq2 fp pair");
    assert_eq!(seq2_pair.accession_b.as_deref(), Some("CP139511.2"));
    assert_eq!(seq2_pair.pairing_method, "frame-fingerprint");
    assert!(seq2_pair.identical_frames >= 2);
    let changed = summary_fp
        .record_diffs
        .iter()
        .find(|d| d.accession_a.as_deref() == Some("CP139546.2"))
        .expect("changed fp pair");
    assert_eq!(changed.accession_b.as_deref(), Some("CP139512.2"));
    assert_eq!(changed.pairing_method, "frame-fingerprint");
}
