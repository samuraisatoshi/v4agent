use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use v4proto::container::v1::{FrameEntry, RecordIndexEntry, V4FooterIndex};

use crate::error::StreamError;
use crate::index::{ByteRangeSource, IndexedArchive};
use crate::sketch::{jaccard_similarity, mash_ani_pct, merge_sketches, SKETCH_K, SKETCH_SIZE};

#[derive(Debug, Clone, Default)]
pub struct DiffOptions {
    pub strict_bytes: bool,
    pub max_record_diffs: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RecordDiffEntry {
    pub accession_a: Option<String>,
    pub accession_b: Option<String>,
    pub status: String,
    pub pairing_method: String,
    pub frames_a: usize,
    pub frames_b: usize,
    pub identical_frames: usize,
    pub divergent_frames_a: usize,
    pub divergent_frames_b: usize,
    pub bases_a: u64,
    pub bases_b: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sketch_jaccard: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_ani_pct: Option<f64>,
    pub divergent_frame_indices_a: Vec<u32>,
    pub divergent_frame_indices_b: Vec<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveDiffSummary {
    pub fingerprint_mode: String,
    pub archive_bytes_a: u64,
    pub archive_bytes_b: u64,
    pub footer_io_bytes_a: u64,
    pub footer_io_bytes_b: u64,
    pub stage1_read_pct_a: f64,
    pub stage1_read_pct_b: f64,
    pub total_records_a: usize,
    pub total_records_b: usize,
    pub matched_records: usize,
    pub content_matched_records: usize,
    pub identical_records: usize,
    pub changed_records: usize,
    pub only_in_a_records: usize,
    pub only_in_b_records: usize,
    pub total_frames_a: usize,
    pub total_frames_b: usize,
    pub identical_frames: usize,
    pub exact_byte_identical_frames: usize,
    pub sequence_identical_frames: usize,
    pub divergent_frames_a: usize,
    pub divergent_frames_b: usize,
    pub founder_frames_needed_a: usize,
    pub founder_frames_needed_b: usize,
    pub stage2_frame_io_bytes_a: u64,
    pub stage2_frame_io_bytes_b: u64,
    pub stage2_total_io_bytes_a: u64,
    pub stage2_total_io_bytes_b: u64,
    pub stage2_read_pct_a: f64,
    pub stage2_read_pct_b: f64,
    pub bytes_skipped_pct_a: f64,
    pub bytes_skipped_pct_b: f64,
    pub divergent_frame_indices_a: Vec<u32>,
    pub divergent_frame_indices_b: Vec<u32>,
    pub stage2_required_frame_indices_a: Vec<u32>,
    pub stage2_required_frame_indices_b: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sketch_jaccard: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_ani_pct: Option<f64>,
    pub truncated_record_diffs: bool,
    pub record_diffs: Vec<RecordDiffEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum FrameFingerprint {
    Sha256([u8; 32]),
    CrcFallback {
        original_bytes: u64,
        original_crc32: u32,
        dna_bases: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FingerprintMode {
    SequenceSha256,
    OriginalSha256,
    Crc32Fallback,
}

impl FingerprintMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::SequenceSha256 => "sequence-sha256",
            Self::OriginalSha256 => "original-sha256",
            Self::Crc32Fallback => "crc32-fallback",
        }
    }
}

fn select_fingerprint_mode(
    fa: &V4FooterIndex,
    fb: &V4FooterIndex,
    strict_bytes: bool,
) -> FingerprintMode {
    let all_orig_sha = fa.frames.iter().all(|f| f.original_sha256.len() == 32)
        && fb.frames.iter().all(|f| f.original_sha256.len() == 32);
    if strict_bytes {
        return if all_orig_sha {
            FingerprintMode::OriginalSha256
        } else {
            FingerprintMode::Crc32Fallback
        };
    }
    let all_seq_sha = fa.frames.iter().all(|f| f.sequence_sha256.len() == 32)
        && fb.frames.iter().all(|f| f.sequence_sha256.len() == 32);
    if all_seq_sha {
        FingerprintMode::SequenceSha256
    } else if all_orig_sha {
        FingerprintMode::OriginalSha256
    } else {
        FingerprintMode::Crc32Fallback
    }
}

fn frame_fingerprint(frame: &FrameEntry, mode: FingerprintMode) -> FrameFingerprint {
    match mode {
        FingerprintMode::SequenceSha256 => {
            let mut h = [0u8; 32];
            h.copy_from_slice(&frame.sequence_sha256);
            FrameFingerprint::Sha256(h)
        }
        FingerprintMode::OriginalSha256 => {
            let mut h = [0u8; 32];
            h.copy_from_slice(&frame.original_sha256);
            FrameFingerprint::Sha256(h)
        }
        FingerprintMode::Crc32Fallback => FrameFingerprint::CrcFallback {
            original_bytes: frame.original_bytes,
            original_crc32: frame.original_crc32,
            dna_bases: frame.dna_bases,
        },
    }
}

fn frames_byte_identical(a: &FrameEntry, b: &FrameEntry) -> bool {
    if a.original_sha256.len() == 32 && b.original_sha256.len() == 32 {
        a.original_sha256 == b.original_sha256
    } else {
        a.original_bytes == b.original_bytes && a.original_crc32 == b.original_crc32
    }
}

fn normalize_accession(acc: &str) -> String {
    let lower = acc.to_ascii_lowercase();
    for suffix in [
        "_maternal",
        "_paternal",
        "_hap1",
        "_hap2",
        "_h1",
        "_h2",
        ".mat",
        ".pat",
    ] {
        if let Some(stem) = lower.strip_suffix(suffix) {
            if !stem.is_empty() {
                return stem.to_string();
            }
        }
    }
    lower
}

fn extract_chr_token(header: &str) -> Option<String> {
    let lower = header.to_ascii_lowercase();
    if let Some(pos) = lower.find("chromosome ") {
        let rest = &lower[pos + "chromosome ".len()..];
        let tok: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric())
            .collect();
        if !tok.is_empty() && is_valid_chr_id(&tok) {
            return Some(format!("chr{tok}"));
        }
    }
    let bytes = lower.as_bytes();
    let mut i = 0usize;
    while i + 3 < bytes.len() {
        if &bytes[i..i + 3] == b"chr" {
            let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            if prev_ok {
                let mut end = i + 3;
                while end < bytes.len() && bytes[end].is_ascii_alphanumeric() {
                    end += 1;
                }
                let tok = &lower[i + 3..end];
                if !tok.is_empty() && is_valid_chr_id(tok) {
                    return Some(format!("chr{tok}"));
                }
                i = end;
                continue;
            }
        }
        i += 1;
    }
    None
}

fn is_valid_chr_id(tok: &str) -> bool {
    if tok == "x" || tok == "y" || tok == "m" || tok == "mt" {
        return true;
    }
    if let Ok(n) = tok.parse::<u32>() {
        return (1..=100).contains(&n);
    }
    false
}

fn match_records(
    recs_a: &[RecordIndexEntry],
    recs_b: &[RecordIndexEntry],
    lookup_a: &BTreeMap<u32, &FrameEntry>,
    lookup_b: &BTreeMap<u32, &FrameEntry>,
    mode: FingerprintMode,
) -> (Vec<(usize, usize, &'static str)>, Vec<usize>, Vec<usize>) {
    let mut matched_a = vec![false; recs_a.len()];
    let mut matched_b = vec![false; recs_b.len()];
    let mut pairs: Vec<(usize, usize, &'static str)> = Vec::new();

    let mut b_exact: BTreeMap<&str, VecDeque<usize>> = BTreeMap::new();
    for (bi, rec) in recs_b.iter().enumerate() {
        b_exact.entry(rec.accession.as_str()).or_default().push_back(bi);
    }
    for (ai, rec) in recs_a.iter().enumerate() {
        if let Some(q) = b_exact.get_mut(rec.accession.as_str()) {
            if let Some(bi) = q.pop_front() {
                matched_a[ai] = true;
                matched_b[bi] = true;
                pairs.push((ai, bi, "exact-accession"));
            }
        }
    }

    let mut a_norm: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut b_norm: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (ai, rec) in recs_a.iter().enumerate() {
        if !matched_a[ai] {
            a_norm
                .entry(normalize_accession(&rec.accession))
                .or_default()
                .push(ai);
        }
    }
    for (bi, rec) in recs_b.iter().enumerate() {
        if !matched_b[bi] {
            b_norm
                .entry(normalize_accession(&rec.accession))
                .or_default()
                .push(bi);
        }
    }
    for (key, a_list) in a_norm {
        if a_list.len() == 1 {
            if let Some(b_list) = b_norm.get(&key) {
                if b_list.len() == 1 {
                    let ai = a_list[0];
                    let bi = b_list[0];
                    matched_a[ai] = true;
                    matched_b[bi] = true;
                    pairs.push((ai, bi, "normalized-accession"));
                }
            }
        }
    }

    let mut a_chr: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut b_chr: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (ai, rec) in recs_a.iter().enumerate() {
        if !matched_a[ai] {
            if let Some(tok) = extract_chr_token(&rec.header) {
                a_chr.entry(tok).or_default().push(ai);
            }
        }
    }
    for (bi, rec) in recs_b.iter().enumerate() {
        if !matched_b[bi] {
            if let Some(tok) = extract_chr_token(&rec.header) {
                b_chr.entry(tok).or_default().push(bi);
            }
        }
    }
    for (tok, a_list) in a_chr {
        if a_list.len() == 1 {
            if let Some(b_list) = b_chr.get(&tok) {
                if b_list.len() == 1 {
                    let ai = a_list[0];
                    let bi = b_list[0];
                    matched_a[ai] = true;
                    matched_b[bi] = true;
                    pairs.push((ai, bi, "chromosome-token"));
                }
            }
        }
    }

    let mut fp_to_b: BTreeMap<FrameFingerprint, Vec<usize>> = BTreeMap::new();
    for (bi, rec) in recs_b.iter().enumerate() {
        if !matched_b[bi] {
            let unique_fps: BTreeSet<FrameFingerprint> = record_frames(rec, lookup_b)
                .into_iter()
                .map(|f| frame_fingerprint(f, mode))
                .collect();
            for fp in unique_fps {
                fp_to_b.entry(fp).or_default().push(bi);
            }
        }
    }
    let mut fp_candidates: Vec<(usize, u64, usize, usize)> = Vec::new();
    for (ai, rec) in recs_a.iter().enumerate() {
        if !matched_a[ai] {
            let mut counts: BTreeMap<usize, usize> = BTreeMap::new();
            let unique_fps: BTreeSet<FrameFingerprint> = record_frames(rec, lookup_a)
                .into_iter()
                .map(|f| frame_fingerprint(f, mode))
                .collect();
            for fp in unique_fps {
                if let Some(bs) = fp_to_b.get(&fp) {
                    for &bi in bs {
                        *counts.entry(bi).or_insert(0) += 1;
                    }
                }
            }
            for (bi, shared) in counts {
                let diff_bases = rec.base_count.abs_diff(recs_b[bi].base_count);
                fp_candidates.push((shared, diff_bases, ai, bi));
            }
        }
    }
    fp_candidates.sort_by(|x, y| {
        y.0.cmp(&x.0)
            .then_with(|| x.1.cmp(&y.1))
            .then_with(|| x.2.cmp(&y.2))
            .then_with(|| x.3.cmp(&y.3))
    });
    for (_, _, ai, bi) in fp_candidates {
        if !matched_a[ai] && !matched_b[bi] {
            matched_a[ai] = true;
            matched_b[bi] = true;
            pairs.push((ai, bi, "frame-fingerprint"));
        }
    }

    let mut sk_candidates: Vec<(f64, usize, usize)> = Vec::new();
    for (ai, ra) in recs_a.iter().enumerate() {
        if matched_a[ai] || ra.kmer_sketch.is_empty() {
            continue;
        }
        for (bi, rb) in recs_b.iter().enumerate() {
            if matched_b[bi] || rb.kmer_sketch.is_empty() {
                continue;
            }
            if let Some(j) = jaccard_similarity(&ra.kmer_sketch, &rb.kmer_sketch) {
                let min_b = ra.base_count.min(rb.base_count) as f64;
                let max_b = ra.base_count.max(rb.base_count).max(1) as f64;
                if j >= 0.2 || (j >= 0.05 && (min_b / max_b) >= 0.1) {
                    sk_candidates.push((j, ai, bi));
                }
            }
        }
    }
    sk_candidates.sort_by(|x, y| {
        y.0.partial_cmp(&x.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| x.1.cmp(&y.1))
            .then_with(|| x.2.cmp(&y.2))
    });
    for (_, ai, bi) in sk_candidates {
        if !matched_a[ai] && !matched_b[bi] {
            matched_a[ai] = true;
            matched_b[bi] = true;
            pairs.push((ai, bi, "kmer-sketch"));
        }
    }

    pairs.sort_by_key(|&(ai, _, _)| ai);
    let only_a = matched_a
        .iter()
        .enumerate()
        .filter_map(|(i, &m)| if !m { Some(i) } else { None })
        .collect();
    let only_b = matched_b
        .iter()
        .enumerate()
        .filter_map(|(i, &m)| if !m { Some(i) } else { None })
        .collect();
    (pairs, only_a, only_b)
}

fn lcs_dp(a: &[FrameFingerprint], b: &[FrameFingerprint]) -> Vec<(usize, usize)> {
    let n = a.len();
    let m = b.len();
    if n == 0 || m == 0 {
        return Vec::new();
    }
    let width = m + 1;
    let mut dp = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let val = if a[i] == b[j] {
                dp[(i + 1) * width + (j + 1)] + 1
            } else {
                dp[(i + 1) * width + j].max(dp[i * width + (j + 1)])
            };
            dp[i * width + j] = val;
        }
    }
    let mut pairs = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if a[i] == b[j] {
            pairs.push((i, j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * width + j] >= dp[i * width + (j + 1)] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

fn greedy_monotonic_match(a: &[FrameFingerprint], b: &[FrameFingerprint]) -> Vec<(usize, usize)> {
    let mut b_positions: BTreeMap<FrameFingerprint, VecDeque<usize>> = BTreeMap::new();
    for (j, &fp) in b.iter().enumerate() {
        b_positions.entry(fp).or_default().push_back(j);
    }
    let mut pairs = Vec::new();
    let mut min_j = 0usize;
    for (i, &fp) in a.iter().enumerate() {
        if let Some(q) = b_positions.get_mut(&fp) {
            while let Some(&front) = q.front() {
                if front < min_j {
                    q.pop_front();
                } else {
                    break;
                }
            }
            if let Some(j) = q.pop_front() {
                pairs.push((i, j));
                min_j = j + 1;
            }
        }
    }
    pairs
}

fn patience_anchors(a: &[FrameFingerprint], b: &[FrameFingerprint]) -> Vec<(usize, usize)> {
    let mut count_a: BTreeMap<FrameFingerprint, (usize, usize)> = BTreeMap::new();
    for (i, &fp) in a.iter().enumerate() {
        count_a
            .entry(fp)
            .and_modify(|e| e.0 += 1)
            .or_insert((1, i));
    }
    let mut count_b: BTreeMap<FrameFingerprint, (usize, usize)> = BTreeMap::new();
    for (j, &fp) in b.iter().enumerate() {
        count_b
            .entry(fp)
            .and_modify(|e| e.0 += 1)
            .or_insert((1, j));
    }

    let mut uniques: Vec<(usize, usize)> = Vec::new();
    for (fp, (ca, ia)) in count_a {
        if ca == 1 {
            if let Some(&(cb, ib)) = count_b.get(&fp) {
                if cb == 1 {
                    uniques.push((ia, ib));
                }
            }
        }
    }
    if uniques.is_empty() {
        return Vec::new();
    }
    uniques.sort_by_key(|&(ia, _)| ia);

    let mut tails: Vec<usize> = Vec::new();
    let mut tail_idx: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = vec![None; uniques.len()];

    for (u_idx, &(_, ib)) in uniques.iter().enumerate() {
        let pos = tails.partition_point(|&val| val < ib);
        if pos > 0 {
            prev[u_idx] = Some(tail_idx[pos - 1]);
        }
        if pos == tails.len() {
            tails.push(ib);
            tail_idx.push(u_idx);
        } else {
            tails[pos] = ib;
            tail_idx[pos] = u_idx;
        }
    }

    let mut lis = Vec::with_capacity(tail_idx.len());
    let mut cur = tail_idx.last().copied();
    while let Some(idx) = cur {
        lis.push(uniques[idx]);
        cur = prev[idx];
    }
    lis.reverse();
    lis
}

fn align_range(
    a: &[FrameFingerprint],
    b: &[FrameFingerprint],
    off_a: usize,
    off_b: usize,
    out: &mut Vec<(usize, usize)>,
) {
    let mut pre = 0usize;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        out.push((off_a + pre, off_b + pre));
        pre += 1;
    }
    let rem_a = a.len() - pre;
    let rem_b = b.len() - pre;
    let mut suf = 0usize;
    while suf < rem_a && suf < rem_b && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }

    let mid_a = &a[pre..a.len() - suf];
    let mid_b = &b[pre..b.len() - suf];
    if !mid_a.is_empty() && !mid_b.is_empty() {
        let anchors = patience_anchors(mid_a, mid_b);
        if anchors.is_empty() {
            let gap = if mid_a.len().saturating_mul(mid_b.len()) <= 65_536 {
                lcs_dp(mid_a, mid_b)
            } else {
                greedy_monotonic_match(mid_a, mid_b)
            };
            for (ia, ib) in gap {
                out.push((off_a + pre + ia, off_b + pre + ib));
            }
        } else {
            let mut cur_a = 0usize;
            let mut cur_b = 0usize;
            for (aa, ab) in anchors {
                if aa > cur_a && ab > cur_b {
                    align_range(
                        &mid_a[cur_a..aa],
                        &mid_b[cur_b..ab],
                        off_a + pre + cur_a,
                        off_b + pre + cur_b,
                        out,
                    );
                }
                out.push((off_a + pre + aa, off_b + pre + ab));
                cur_a = aa + 1;
                cur_b = ab + 1;
            }
            if cur_a < mid_a.len() && cur_b < mid_b.len() {
                align_range(
                    &mid_a[cur_a..],
                    &mid_b[cur_b..],
                    off_a + pre + cur_a,
                    off_b + pre + cur_b,
                    out,
                );
            }
        }
    }

    for k in (1..=suf).rev() {
        out.push((off_a + a.len() - k, off_b + b.len() - k));
    }
}

fn align_frame_fingerprints(
    a: &[FrameFingerprint],
    b: &[FrameFingerprint],
) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    align_range(a, b, 0, 0, &mut out);
    out.sort_unstable();
    out
}

fn record_frames<'a>(
    rec: &RecordIndexEntry,
    frame_lookup: &BTreeMap<u32, &'a FrameEntry>,
) -> Vec<&'a FrameEntry> {
    let span = rec.frame_span.max(1);
    let mut out = Vec::with_capacity(span as usize);
    for d in 0..span {
        if let Some(&f) = frame_lookup.get(&rec.first_frame_index.saturating_add(d)) {
            out.push(f);
        }
    }
    out
}

fn compute_stage2_io(
    footer: &V4FooterIndex,
    frame_lookup: &BTreeMap<u32, &FrameEntry>,
    divergent: &BTreeSet<u32>,
    archive_bytes: u64,
    footer_io_bytes: u64,
) -> (usize, u64, u64, f64, f64, Vec<u32>) {
    let mut required: BTreeSet<u32> = divergent.clone();
    let mut extra_founders: BTreeSet<u32> = BTreeSet::new();
    for &f_idx in divergent {
        if let Some(&f) = frame_lookup.get(&f_idx) {
            if f.has_founder && !divergent.contains(&f.founder_frame_index) {
                extra_founders.insert(f.founder_frame_index);
                required.insert(f.founder_frame_index);
            }
        }
    }
    let mut frame_io = 0u64;
    for &f_idx in &required {
        if let Some(&f) = frame_lookup.get(&f_idx) {
            frame_io = frame_io.saturating_add(f.compressed_bytes);
        }
    }
    let total_io = footer_io_bytes.saturating_add(frame_io);
    let denom = if archive_bytes == 0 {
        footer.total_compressed_frame_bytes.max(1)
    } else {
        archive_bytes
    };
    let read_pct = ((total_io as f64 / denom as f64) * 100.0).clamp(0.0, 100.0);
    let skipped_pct = (100.0 - read_pct).clamp(0.0, 100.0);
    (
        extra_founders.len(),
        frame_io,
        total_io,
        read_pct,
        skipped_pct,
        required.into_iter().collect(),
    )
}

pub(crate) struct DivergentFrameRun {
    pub accession_a: String,
    pub accession_b: String,
    pub record_a: RecordIndexEntry,
    pub record_b: RecordIndexEntry,
    pub frame_indices_a: Vec<u32>,
    pub frame_indices_b: Vec<u32>,
    pub start_base_a: u64,
    pub start_base_b: u64,
}

fn frame_base_prefix_in_record(
    rec: &RecordIndexEntry,
    frame_list: &[&FrameEntry],
    lookup: &BTreeMap<u32, &FrameEntry>,
    footer: &V4FooterIndex,
) -> Vec<u64> {
    let mut offsets = Vec::with_capacity(frame_list.len());
    let mut running = 0u64;
    for (idx, f) in frame_list.iter().enumerate() {
        offsets.push(running);
        let here = if frame_list.len() == 1 {
            rec.base_count
        } else if idx == 0 {
            let mut earlier = 0u64;
            if f.fasta_continuation && f.first_record_index < rec.record_index {
                if let Some(prev) = footer
                    .records
                    .iter()
                    .find(|r| r.record_index == f.first_record_index)
                {
                    let prev_frames = record_frames(prev, lookup);
                    let prev_offs = frame_base_prefix_in_record(prev, &prev_frames, lookup, footer);
                    if let Some(pos) = prev_frames.iter().position(|pf| pf.frame_index == f.frame_index) {
                        let used = prev_offs[pos];
                        earlier = earlier.saturating_add(prev.base_count.saturating_sub(used));
                    }
                }
            }
            let same_earlier: u64 = footer
                .records
                .iter()
                .filter(|o| o.first_frame_index == f.frame_index && o.record_index < rec.record_index)
                .map(|o| o.base_count)
                .sum();
            f.dna_bases.saturating_sub(earlier.saturating_add(same_earlier))
        } else if idx + 1 == frame_list.len() {
            rec.base_count.saturating_sub(running)
        } else {
            f.dna_bases
        };
        running = running.saturating_add(here);
    }
    offsets
}

pub(crate) fn compute_divergent_runs(
    footer_a: &V4FooterIndex,
    footer_b: &V4FooterIndex,
    strict_bytes: bool,
) -> Vec<DivergentFrameRun> {
    let mode = select_fingerprint_mode(footer_a, footer_b, strict_bytes);
    let lookup_a: BTreeMap<u32, &FrameEntry> = footer_a
        .frames
        .iter()
        .map(|f| (f.frame_index, f))
        .collect();
    let lookup_b: BTreeMap<u32, &FrameEntry> = footer_b
        .frames
        .iter()
        .map(|f| (f.frame_index, f))
        .collect();
    let (pairs, _, _) =
        match_records(&footer_a.records, &footer_b.records, &lookup_a, &lookup_b, mode);

    let mut runs = Vec::new();
    for (ai, bi, _) in pairs {
        let ra = &footer_a.records[ai];
        let rb = &footer_b.records[bi];
        let fa_list = record_frames(ra, &lookup_a);
        let fb_list = record_frames(rb, &lookup_b);
        let fps_a: Vec<FrameFingerprint> =
            fa_list.iter().map(|f| frame_fingerprint(f, mode)).collect();
        let fps_b: Vec<FrameFingerprint> =
            fb_list.iter().map(|f| frame_fingerprint(f, mode)).collect();
        let aligned = align_frame_fingerprints(&fps_a, &fps_b);
        let offs_a = frame_base_prefix_in_record(ra, &fa_list, &lookup_a, footer_a);
        let offs_b = frame_base_prefix_in_record(rb, &fb_list, &lookup_b, footer_b);

        let mut prev_a = 0usize;
        let mut prev_b = 0usize;
        for (aa, ab) in aligned
            .into_iter()
            .chain(std::iter::once((fa_list.len(), fb_list.len())))
        {
            if aa > prev_a || ab > prev_b {
                let idxs_a: Vec<u32> = fa_list[prev_a..aa].iter().map(|f| f.frame_index).collect();
                let idxs_b: Vec<u32> = fb_list[prev_b..ab].iter().map(|f| f.frame_index).collect();
                let start_base_a = if prev_a < offs_a.len() {
                    offs_a[prev_a] + 1
                } else {
                    ra.base_count + 1
                };
                let start_base_b = if prev_b < offs_b.len() {
                    offs_b[prev_b] + 1
                } else {
                    rb.base_count + 1
                };
                runs.push(DivergentFrameRun {
                    accession_a: ra.accession.clone(),
                    accession_b: rb.accession.clone(),
                    record_a: ra.clone(),
                    record_b: rb.clone(),
                    frame_indices_a: idxs_a,
                    frame_indices_b: idxs_b,
                    start_base_a,
                    start_base_b,
                });
            }
            prev_a = aa.saturating_add(1);
            prev_b = ab.saturating_add(1);
        }
    }
    runs
}

pub fn diff_footers(
    footer_a: &V4FooterIndex,
    archive_bytes_a: u64,
    footer_io_bytes_a: u64,
    footer_b: &V4FooterIndex,
    archive_bytes_b: u64,
    footer_io_bytes_b: u64,
    opts: &DiffOptions,
) -> ArchiveDiffSummary {
    let mode = select_fingerprint_mode(footer_a, footer_b, opts.strict_bytes);
    let lookup_a: BTreeMap<u32, &FrameEntry> = footer_a
        .frames
        .iter()
        .map(|f| (f.frame_index, f))
        .collect();
    let lookup_b: BTreeMap<u32, &FrameEntry> = footer_b
        .frames
        .iter()
        .map(|f| (f.frame_index, f))
        .collect();

    let (pairs, only_a, only_b) =
        match_records(&footer_a.records, &footer_b.records, &lookup_a, &lookup_b, mode);
    let content_matched_records = pairs
        .iter()
        .filter(|&&(_, _, method)| method == "frame-fingerprint" || method == "kmer-sketch")
        .count();
    let mut identical_records = 0usize;
    let mut changed_records = 0usize;
    let mut identical_frames = 0usize;
    let mut exact_byte_identical_frames = 0usize;

    let mut divergent_set_a: BTreeSet<u32> = BTreeSet::new();
    let mut divergent_set_b: BTreeSet<u32> = BTreeSet::new();
    let mut matched_set_a: BTreeSet<u32> = BTreeSet::new();
    let mut matched_set_b: BTreeSet<u32> = BTreeSet::new();
    let mut record_diffs: Vec<RecordDiffEntry> = Vec::new();
    let mut truncated_record_diffs = false;
    let max_diffs = opts.max_record_diffs.unwrap_or(usize::MAX);

    let mut push_diff = |entry: RecordDiffEntry| {
        if record_diffs.len() < max_diffs {
            record_diffs.push(entry);
        } else {
            truncated_record_diffs = true;
        }
    };

    for &(ai, bi, method) in &pairs {
        let ra = &footer_a.records[ai];
        let rb = &footer_b.records[bi];
        let fa_list = record_frames(ra, &lookup_a);
        let fb_list = record_frames(rb, &lookup_b);
        let fps_a: Vec<FrameFingerprint> =
            fa_list.iter().map(|f| frame_fingerprint(f, mode)).collect();
        let fps_b: Vec<FrameFingerprint> =
            fb_list.iter().map(|f| frame_fingerprint(f, mode)).collect();

        let aligned = align_frame_fingerprints(&fps_a, &fps_b);
        let mut is_matched_a = vec![false; fa_list.len()];
        let mut is_matched_b = vec![false; fb_list.len()];

        for (ia, ib) in &aligned {
            is_matched_a[*ia] = true;
            is_matched_b[*ib] = true;
            matched_set_a.insert(fa_list[*ia].frame_index);
            matched_set_b.insert(fb_list[*ib].frame_index);
            if frames_byte_identical(fa_list[*ia], fb_list[*ib]) {
                exact_byte_identical_frames += 1;
            }
        }
        identical_frames += aligned.len();

        let div_a: Vec<u32> = fa_list
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                if !is_matched_a[i] {
                    Some(f.frame_index)
                } else {
                    None
                }
            })
            .collect();
        let div_b: Vec<u32> = fb_list
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                if !is_matched_b[i] {
                    Some(f.frame_index)
                } else {
                    None
                }
            })
            .collect();

        divergent_set_a.extend(div_a.iter().copied());
        divergent_set_b.extend(div_b.iter().copied());

        if div_a.is_empty() && div_b.is_empty() {
            identical_records += 1;
        } else {
            changed_records += 1;
            let sk_j = jaccard_similarity(&ra.kmer_sketch, &rb.kmer_sketch);
            let sk_ani = sk_j.map(|j| mash_ani_pct(j, SKETCH_K));
            push_diff(RecordDiffEntry {
                accession_a: Some(ra.accession.clone()),
                accession_b: Some(rb.accession.clone()),
                status: "changed".to_string(),
                pairing_method: method.to_string(),
                frames_a: fa_list.len(),
                frames_b: fb_list.len(),
                identical_frames: aligned.len(),
                divergent_frames_a: div_a.len(),
                divergent_frames_b: div_b.len(),
                bases_a: ra.base_count,
                bases_b: rb.base_count,
                sketch_jaccard: sk_j,
                estimated_ani_pct: sk_ani,
                divergent_frame_indices_a: div_a,
                divergent_frame_indices_b: div_b,
            });
        }
    }

    for &ai in &only_a {
        let ra = &footer_a.records[ai];
        let fa_list = record_frames(ra, &lookup_a);
        let div_a: Vec<u32> = fa_list.iter().map(|f| f.frame_index).collect();
        divergent_set_a.extend(div_a.iter().copied());
        push_diff(RecordDiffEntry {
            accession_a: Some(ra.accession.clone()),
            accession_b: None,
            status: "only_in_a".to_string(),
            pairing_method: "only-in-a".to_string(),
            frames_a: fa_list.len(),
            frames_b: 0,
            identical_frames: 0,
            divergent_frames_a: div_a.len(),
            divergent_frames_b: 0,
            bases_a: ra.base_count,
            bases_b: 0,
            sketch_jaccard: None,
            estimated_ani_pct: None,
            divergent_frame_indices_a: div_a,
            divergent_frame_indices_b: Vec::new(),
        });
    }

    for &bi in &only_b {
        let rb = &footer_b.records[bi];
        let fb_list = record_frames(rb, &lookup_b);
        let div_b: Vec<u32> = fb_list.iter().map(|f| f.frame_index).collect();
        divergent_set_b.extend(div_b.iter().copied());
        push_diff(RecordDiffEntry {
            accession_a: None,
            accession_b: Some(rb.accession.clone()),
            status: "only_in_b".to_string(),
            pairing_method: "only-in-b".to_string(),
            frames_a: 0,
            frames_b: fb_list.len(),
            identical_frames: 0,
            divergent_frames_a: 0,
            divergent_frames_b: div_b.len(),
            bases_a: 0,
            bases_b: rb.base_count,
            sketch_jaccard: None,
            estimated_ani_pct: None,
            divergent_frame_indices_a: Vec::new(),
            divergent_frame_indices_b: div_b,
        });
    }

    for f in &footer_a.frames {
        if !matched_set_a.contains(&f.frame_index) {
            divergent_set_a.insert(f.frame_index);
        }
    }
    for f in &footer_b.frames {
        if !matched_set_b.contains(&f.frame_index) {
            divergent_set_b.insert(f.frame_index);
        }
    }

    let (
        founder_frames_needed_a,
        stage2_frame_io_bytes_a,
        stage2_total_io_bytes_a,
        stage2_read_pct_a,
        bytes_skipped_pct_a,
        stage2_required_frame_indices_a,
    ) = compute_stage2_io(
        footer_a,
        &lookup_a,
        &divergent_set_a,
        archive_bytes_a,
        footer_io_bytes_a,
    );
    let (
        founder_frames_needed_b,
        stage2_frame_io_bytes_b,
        stage2_total_io_bytes_b,
        stage2_read_pct_b,
        bytes_skipped_pct_b,
        stage2_required_frame_indices_b,
    ) = compute_stage2_io(
        footer_b,
        &lookup_b,
        &divergent_set_b,
        archive_bytes_b,
        footer_io_bytes_b,
    );

    let stage1_read_pct_a = if archive_bytes_a == 0 {
        0.0
    } else {
        ((footer_io_bytes_a as f64 / archive_bytes_a as f64) * 100.0).clamp(0.0, 100.0)
    };
    let stage1_read_pct_b = if archive_bytes_b == 0 {
        0.0
    } else {
        ((footer_io_bytes_b as f64 / archive_bytes_b as f64) * 100.0).clamp(0.0, 100.0)
    };

    let pool_a: Vec<&[u64]> = footer_a
        .records
        .iter()
        .map(|r| r.kmer_sketch.as_slice())
        .filter(|s| !s.is_empty())
        .collect();
    let pool_b: Vec<&[u64]> = footer_b
        .records
        .iter()
        .map(|r| r.kmer_sketch.as_slice())
        .filter(|s| !s.is_empty())
        .collect();
    let merged_a = merge_sketches(&pool_a, SKETCH_SIZE);
    let merged_b = merge_sketches(&pool_b, SKETCH_SIZE);
    let archive_sketch_jaccard = jaccard_similarity(&merged_a, &merged_b);
    let archive_estimated_ani = archive_sketch_jaccard.map(|j| mash_ani_pct(j, SKETCH_K));

    ArchiveDiffSummary {
        fingerprint_mode: mode.as_str().to_string(),
        archive_bytes_a,
        archive_bytes_b,
        footer_io_bytes_a,
        footer_io_bytes_b,
        stage1_read_pct_a,
        stage1_read_pct_b,
        total_records_a: footer_a.records.len(),
        total_records_b: footer_b.records.len(),
        matched_records: pairs.len(),
        content_matched_records,
        identical_records,
        changed_records,
        only_in_a_records: only_a.len(),
        only_in_b_records: only_b.len(),
        total_frames_a: footer_a.frames.len(),
        total_frames_b: footer_b.frames.len(),
        identical_frames,
        exact_byte_identical_frames,
        sequence_identical_frames: identical_frames,
        divergent_frames_a: divergent_set_a.len(),
        divergent_frames_b: divergent_set_b.len(),
        founder_frames_needed_a,
        founder_frames_needed_b,
        stage2_frame_io_bytes_a,
        stage2_frame_io_bytes_b,
        stage2_total_io_bytes_a,
        stage2_total_io_bytes_b,
        stage2_read_pct_a,
        stage2_read_pct_b,
        bytes_skipped_pct_a,
        bytes_skipped_pct_b,
        divergent_frame_indices_a: divergent_set_a.into_iter().collect(),
        divergent_frame_indices_b: divergent_set_b.into_iter().collect(),
        stage2_required_frame_indices_a,
        stage2_required_frame_indices_b,
        sketch_jaccard: archive_sketch_jaccard,
        estimated_ani_pct: archive_estimated_ani,
        truncated_record_diffs,
        record_diffs,
    }
}

pub fn diff_indexed_archives<S1: ByteRangeSource, S2: ByteRangeSource>(
    archive_a: &IndexedArchive<S1>,
    archive_b: &IndexedArchive<S2>,
    opts: &DiffOptions,
) -> Result<ArchiveDiffSummary, StreamError> {
    let total_a = archive_a.source().total_len()?;
    let total_b = archive_b.source().total_len()?;
    let footer_io_a = total_a.saturating_sub(archive_a.trailer().footer_offset);
    let footer_io_b = total_b.saturating_sub(archive_b.trailer().footer_offset);
    Ok(diff_footers(
        archive_a.footer(),
        total_a,
        footer_io_a,
        archive_b.footer(),
        total_b,
        footer_io_b,
        opts,
    ))
}

pub fn diff_archives<S1: ByteRangeSource, S2: ByteRangeSource>(
    source_a: S1,
    source_b: S2,
    opts: &DiffOptions,
) -> Result<ArchiveDiffSummary, StreamError> {
    let archive_a = IndexedArchive::open(source_a)?;
    let archive_b = IndexedArchive::open(source_b)?;
    diff_indexed_archives(&archive_a, &archive_b, opts)
}
