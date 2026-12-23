use std::io::Write;

use serde::{Deserialize, Serialize};
use v4proto::container::v1::RecordIndexEntry;

use crate::diff::{compute_divergent_runs, DivergentFrameRun};
use crate::error::StreamError;
use crate::index::{ByteRangeSource, IndexedArchive};

const MAX_DP_CELLS: usize = 2_000_000;
const MAX_ALLELE_DISPLAY: usize = 64;

#[derive(Debug, Clone)]
pub struct EditSummaryOptions {
    pub strict_bytes: bool,
    pub max_blocks: Option<usize>,
    pub max_events_per_block: usize,
}

impl Default for EditSummaryOptions {
    fn default() -> Self {
        Self {
            strict_bytes: false,
            max_blocks: None,
            max_events_per_block: 128,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VariantEvent {
    pub pos_a: u64,
    pub pos_b: u64,
    pub kind: String,
    pub ref_allele: String,
    pub alt_allele: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DivergentBlockEdit {
    pub accession_a: String,
    pub accession_b: String,
    pub frame_indices_a: Vec<u32>,
    pub frame_indices_b: Vec<u32>,
    pub start_base_a: u64,
    pub start_base_b: u64,
    pub bases_a: usize,
    pub bases_b: usize,
    pub common_prefix_bases: usize,
    pub common_suffix_bases: usize,
    pub core_len_a: usize,
    pub core_len_b: usize,
    pub exact_edit_computed: bool,
    pub substitutions: usize,
    pub insertions: usize,
    pub deletions: usize,
    pub events_truncated: bool,
    pub events: Vec<VariantEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveEditSummary {
    pub blocks_analyzed: usize,
    pub total_substitutions: usize,
    pub total_insertions: usize,
    pub total_deletions: usize,
    pub structural_blocks_skipped: usize,
    pub decoded_bytes_a: u64,
    pub decoded_bytes_b: u64,
    pub blocks: Vec<DivergentBlockEdit>,
}

fn format_allele(seq: &[u8]) -> String {
    if seq.len() > MAX_ALLELE_DISPLAY {
        format!("{}bp", seq.len())
    } else if seq.is_empty() {
        "-".to_string()
    } else {
        String::from_utf8_lossy(seq).into_owned()
    }
}

fn extract_record_dna_from_frames(
    rec: &RecordIndexEntry,
    frame_indices: &[u32],
    payloads: &[Vec<u8>],
) -> Vec<u8> {
    let mut seq = Vec::new();
    for (&f_idx, raw) in frame_indices.iter().zip(payloads.iter()) {
        let mut slice = raw.as_slice();
        if f_idx == rec.first_frame_index {
            let off = (rec.offset_in_first_frame as usize).min(slice.len());
            slice = &slice[off..];
            if slice.first() == Some(&b'>') {
                slice = match slice.iter().position(|&b| b == b'\n') {
                    Some(nl) => &slice[nl + 1..],
                    None => &[],
                };
            }
        }
        for &b in slice {
            if b == b'>' {
                break;
            }
            if b != b'\n' && b != b'\r' {
                seq.push(b.to_ascii_uppercase());
            }
        }
    }
    seq
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditOp {
    Match,
    Sub,
    Ins,
    Del,
}

fn bounded_edit_events(
    core_a: &[u8],
    core_b: &[u8],
    base_pos_a: u64,
    base_pos_b: u64,
    max_events: usize,
) -> (usize, usize, usize, bool, Vec<VariantEvent>) {
    let n = core_a.len();
    let m = core_b.len();
    if n == 0 && m == 0 {
        return (0, 0, 0, false, Vec::new());
    }
    if n == 0 {
        let ev = VariantEvent {
            pos_a: base_pos_a,
            pos_b: base_pos_b,
            kind: "INS".to_string(),
            ref_allele: "-".to_string(),
            alt_allele: format_allele(core_b),
        };
        return (0, m, 0, false, vec![ev].into_iter().take(max_events).collect());
    }
    if m == 0 {
        let ev = VariantEvent {
            pos_a: base_pos_a,
            pos_b: base_pos_b,
            kind: "DEL".to_string(),
            ref_allele: format_allele(core_a),
            alt_allele: "-".to_string(),
        };
        return (0, 0, n, false, vec![ev].into_iter().take(max_events).collect());
    }

    let width = m + 1;
    let mut dp = vec![0u32; (n + 1) * width];
    for i in 1..=n {
        dp[i * width] = i as u32;
    }
    for j in 1..=m {
        dp[j] = j as u32;
    }
    for i in 1..=n {
        let ca = core_a[i - 1];
        for j in 1..=m {
            let cost = u32::from(ca != core_b[j - 1]);
            let diag = dp[(i - 1) * width + (j - 1)] + cost;
            let del = dp[(i - 1) * width + j] + 1;
            let ins = dp[i * width + (j - 1)] + 1;
            dp[i * width + j] = diag.min(del).min(ins);
        }
    }

    let mut ops = Vec::with_capacity(n + m);
    let (mut i, mut j) = (n, m);
    while i > 0 || j > 0 {
        let cur = dp[i * width + j];
        if i > 0 && j > 0 {
            let cost = u32::from(core_a[i - 1] != core_b[j - 1]);
            if cur == dp[(i - 1) * width + (j - 1)] + cost {
                ops.push(if cost == 0 {
                    EditOp::Match
                } else {
                    EditOp::Sub
                });
                i -= 1;
                j -= 1;
                continue;
            }
        }
        if i > 0 && cur == dp[(i - 1) * width + j] + 1 {
            ops.push(EditOp::Del);
            i -= 1;
        } else {
            ops.push(EditOp::Ins);
            j -= 1;
        }
    }
    ops.reverse();

    let mut subs = 0usize;
    let mut ins = 0usize;
    let mut dels = 0usize;
    let mut events = Vec::new();
    let mut truncated = false;
    let mut pa = 0usize;
    let mut pb = 0usize;
    let mut idx = 0usize;

    while idx < ops.len() {
        match ops[idx] {
            EditOp::Match => {
                pa += 1;
                pb += 1;
                idx += 1;
            }
            EditOp::Sub => {
                let sa = pa;
                let sb = pb;
                while idx < ops.len() && ops[idx] == EditOp::Sub {
                    pa += 1;
                    pb += 1;
                    subs += 1;
                    idx += 1;
                }
                let kind = if pa - sa == 1 { "SNP" } else { "MNP" };
                if events.len() < max_events {
                    events.push(VariantEvent {
                        pos_a: base_pos_a + sa as u64,
                        pos_b: base_pos_b + sb as u64,
                        kind: kind.to_string(),
                        ref_allele: format_allele(&core_a[sa..pa]),
                        alt_allele: format_allele(&core_b[sb..pb]),
                    });
                } else {
                    truncated = true;
                }
            }
            EditOp::Ins => {
                let sa = pa;
                let sb = pb;
                while idx < ops.len() && ops[idx] == EditOp::Ins {
                    pb += 1;
                    ins += 1;
                    idx += 1;
                }
                if events.len() < max_events {
                    events.push(VariantEvent {
                        pos_a: base_pos_a + sa as u64,
                        pos_b: base_pos_b + sb as u64,
                        kind: "INS".to_string(),
                        ref_allele: "-".to_string(),
                        alt_allele: format_allele(&core_b[sb..pb]),
                    });
                } else {
                    truncated = true;
                }
            }
            EditOp::Del => {
                let sa = pa;
                let sb = pb;
                while idx < ops.len() && ops[idx] == EditOp::Del {
                    pa += 1;
                    dels += 1;
                    idx += 1;
                }
                if events.len() < max_events {
                    events.push(VariantEvent {
                        pos_a: base_pos_a + sa as u64,
                        pos_b: base_pos_b + sb as u64,
                        kind: "DEL".to_string(),
                        ref_allele: format_allele(&core_a[sa..pa]),
                        alt_allele: "-".to_string(),
                    });
                } else {
                    truncated = true;
                }
            }
        }
    }

    (subs, ins, dels, truncated, events)
}

fn decode_run_sequences<SA: ByteRangeSource, SB: ByteRangeSource>(
    archive_a: &IndexedArchive<SA>,
    archive_b: &IndexedArchive<SB>,
    run: &DivergentFrameRun,
) -> Result<(Vec<u8>, Vec<u8>, u64, u64), StreamError> {
    let payloads_a = archive_a.extract_frames(&run.frame_indices_a)?;
    let payloads_b = archive_b.extract_frames(&run.frame_indices_b)?;
    let bytes_a: u64 = payloads_a.iter().map(|p| p.len() as u64).sum();
    let bytes_b: u64 = payloads_b.iter().map(|p| p.len() as u64).sum();
    let seq_a = extract_record_dna_from_frames(&run.record_a, &run.frame_indices_a, &payloads_a);
    let seq_b = extract_record_dna_from_frames(&run.record_b, &run.frame_indices_b, &payloads_b);
    Ok((seq_a, seq_b, bytes_a, bytes_b))
}

pub fn summarize_divergent_edits<SA: ByteRangeSource, SB: ByteRangeSource>(
    archive_a: &IndexedArchive<SA>,
    archive_b: &IndexedArchive<SB>,
    opts: &EditSummaryOptions,
) -> Result<ArchiveEditSummary, StreamError> {
    let mut runs = compute_divergent_runs(archive_a.footer(), archive_b.footer(), opts.strict_bytes);
    if let Some(cap) = opts.max_blocks {
        runs.truncate(cap);
    }

    let mut total_substitutions = 0usize;
    let mut total_insertions = 0usize;
    let mut total_deletions = 0usize;
    let mut structural_blocks_skipped = 0usize;
    let mut decoded_bytes_a = 0u64;
    let mut decoded_bytes_b = 0u64;
    let mut blocks = Vec::with_capacity(runs.len());

    for run in &runs {
        let (seq_a, seq_b, ba, bb) = decode_run_sequences(archive_a, archive_b, run)?;
        decoded_bytes_a = decoded_bytes_a.saturating_add(ba);
        decoded_bytes_b = decoded_bytes_b.saturating_add(bb);

        let min_len = seq_a.len().min(seq_b.len());
        let mut pre = 0usize;
        while pre < min_len && seq_a[pre] == seq_b[pre] {
            pre += 1;
        }
        let rem_a = seq_a.len() - pre;
        let rem_b = seq_b.len() - pre;
        let rem_min = rem_a.min(rem_b);
        let mut suf = 0usize;
        while suf < rem_min && seq_a[seq_a.len() - 1 - suf] == seq_b[seq_b.len() - 1 - suf] {
            suf += 1;
        }
        let core_a = &seq_a[pre..seq_a.len() - suf];
        let core_b = &seq_b[pre..seq_b.len() - suf];

        let cell_count = core_a.len().saturating_mul(core_b.len());
        let (exact_edit_computed, subs, ins, dels, events_truncated, events) =
            if core_a.len().max(core_b.len()) <= 4096 && cell_count <= MAX_DP_CELLS {
                let (s, i, d, t, evs) = bounded_edit_events(
                    core_a,
                    core_b,
                    run.start_base_a + pre as u64,
                    run.start_base_b + pre as u64,
                    opts.max_events_per_block,
                );
                (true, s, i, d, t, evs)
            } else {
                structural_blocks_skipped += 1;
                (false, 0, 0, 0, false, Vec::new())
            };

        total_substitutions += subs;
        total_insertions += ins;
        total_deletions += dels;

        blocks.push(DivergentBlockEdit {
            accession_a: run.accession_a.clone(),
            accession_b: run.accession_b.clone(),
            frame_indices_a: run.frame_indices_a.clone(),
            frame_indices_b: run.frame_indices_b.clone(),
            start_base_a: run.start_base_a,
            start_base_b: run.start_base_b,
            bases_a: seq_a.len(),
            bases_b: seq_b.len(),
            common_prefix_bases: pre,
            common_suffix_bases: suf,
            core_len_a: core_a.len(),
            core_len_b: core_b.len(),
            exact_edit_computed,
            substitutions: subs,
            insertions: ins,
            deletions: dels,
            events_truncated,
            events,
        });
    }

    Ok(ArchiveEditSummary {
        blocks_analyzed: blocks.len(),
        total_substitutions,
        total_insertions,
        total_deletions,
        structural_blocks_skipped,
        decoded_bytes_a,
        decoded_bytes_b,
        blocks,
    })
}

fn format_frame_range(frames: &[u32]) -> String {
    match (frames.first(), frames.last()) {
        (Some(f0), Some(f1)) => format!("{f0}-{f1}"),
        _ => "none".to_string(),
    }
}

pub fn write_paired_divergent_fasta<
    SA: ByteRangeSource,
    SB: ByteRangeSource,
    WA: Write,
    WB: Write,
>(
    archive_a: &IndexedArchive<SA>,
    archive_b: &IndexedArchive<SB>,
    strict_bytes: bool,
    writer_a: &mut WA,
    writer_b: &mut WB,
) -> Result<usize, StreamError> {
    let runs = compute_divergent_runs(archive_a.footer(), archive_b.footer(), strict_bytes);
    for (idx, run) in runs.iter().enumerate() {
        let (seq_a, seq_b, _, _) = decode_run_sequences(archive_a, archive_b, run)?;
        writeln!(
            writer_a,
            ">{}__block{}__start={}__frames={}",
            run.accession_a,
            idx,
            run.start_base_a,
            format_frame_range(&run.frame_indices_a)
        )?;
        for row in seq_a.chunks(80) {
            writer_a.write_all(row)?;
            writer_a.write_all(b"\n")?;
        }
        writeln!(
            writer_b,
            ">{}__block{}__start={}__frames={}",
            run.accession_b,
            idx,
            run.start_base_b,
            format_frame_range(&run.frame_indices_b)
        )?;
        for row in seq_b.chunks(80) {
            writer_b.write_all(row)?;
            writer_b.write_all(b"\n")?;
        }
    }
    writer_a.flush()?;
    writer_b.flush()?;
    Ok(runs.len())
}
