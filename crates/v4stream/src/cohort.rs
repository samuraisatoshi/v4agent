use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use v4proto::container::v1::{FrameEntry, V4FooterIndex};

use crate::error::StreamError;
use crate::sketch::{jaccard_similarity, mash_ani_pct, merge_sketches, SKETCH_K, SKETCH_SIZE};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CohortEntry {
    pub label: String,
    pub archive_bytes: u64,
    pub footer_io_bytes: u64,
    pub total_records: usize,
    pub total_frames: usize,
    pub total_dna_bases: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CohortPairMetric {
    pub index_a: usize,
    pub index_b: usize,
    pub label_a: String,
    pub label_b: String,
    pub shared_frames: usize,
    pub union_frames: usize,
    pub frame_jaccard: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sketch_jaccard: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub estimated_ani_pct: Option<f64>,
    pub stage2_skip_pct_a: f64,
    pub stage2_skip_pct_b: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CohortDiffSummary {
    pub fingerprint_mode: String,
    pub archive_count: usize,
    pub total_unique_frames: usize,
    pub core_frames_all: usize,
    pub accessory_frames: usize,
    pub singleton_frames: usize,
    pub entries: Vec<CohortEntry>,
    pub pairwise: Vec<CohortPairMetric>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum CohortFp {
    Sha256([u8; 32]),
    Crc {
        original_bytes: u64,
        original_crc32: u32,
        dna_bases: u64,
    },
}

fn pick_mode(entries: &[(&str, &V4FooterIndex, u64, u64)], strict_bytes: bool) -> &'static str {
    let all_orig = entries
        .iter()
        .all(|(_, f, _, _)| f.frames.iter().all(|fr| fr.original_sha256.len() == 32));
    if strict_bytes {
        return if all_orig {
            "original-sha256"
        } else {
            "crc32-fallback"
        };
    }
    let all_seq = entries
        .iter()
        .all(|(_, f, _, _)| f.frames.iter().all(|fr| fr.sequence_sha256.len() == 32));
    if all_seq {
        "sequence-sha256"
    } else if all_orig {
        "original-sha256"
    } else {
        "crc32-fallback"
    }
}

fn fp_of(fr: &FrameEntry, mode: &str) -> CohortFp {
    match mode {
        "sequence-sha256" => {
            let mut h = [0u8; 32];
            h.copy_from_slice(&fr.sequence_sha256);
            CohortFp::Sha256(h)
        }
        "original-sha256" => {
            let mut h = [0u8; 32];
            h.copy_from_slice(&fr.original_sha256);
            CohortFp::Sha256(h)
        }
        _ => CohortFp::Crc {
            original_bytes: fr.original_bytes,
            original_crc32: fr.original_crc32,
            dna_bases: fr.dna_bases,
        },
    }
}

fn skip_pct_against(
    footer: &V4FooterIndex,
    archive_bytes: u64,
    footer_io_bytes: u64,
    other_fps: &BTreeSet<CohortFp>,
    mode: &str,
) -> f64 {
    let mut div_bytes = 0u64;
    let mut div_set = BTreeSet::new();
    let mut founders = BTreeSet::new();
    for fr in &footer.frames {
        let fp = fp_of(fr, mode);
        if !other_fps.contains(&fp) {
            div_bytes = div_bytes.saturating_add(fr.compressed_bytes);
            div_set.insert(fr.frame_index);
            if fr.has_founder {
                founders.insert(fr.founder_frame_index);
            }
        }
    }
    for f_idx in founders {
        if !div_set.contains(&f_idx) {
            if let Ok(pos) = footer.frames.binary_search_by_key(&f_idx, |f| f.frame_index) {
                div_bytes = div_bytes.saturating_add(footer.frames[pos].compressed_bytes);
            }
        }
    }
    let denom = if archive_bytes == 0 {
        footer.total_compressed_frame_bytes.max(1)
    } else {
        archive_bytes
    };
    let read_pct = ((footer_io_bytes.saturating_add(div_bytes) as f64 / denom as f64) * 100.0)
        .clamp(0.0, 100.0);
    (100.0 - read_pct).clamp(0.0, 100.0)
}

pub fn diff_cohort_footers(
    raw_entries: &[(&str, &V4FooterIndex, u64, u64)],
    strict_bytes: bool,
) -> Result<CohortDiffSummary, StreamError> {
    if raw_entries.len() < 2 {
        return Err(StreamError::InvalidArgument(
            "cohort diff requires at least 2 archives".to_string(),
        ));
    }
    let mode = pick_mode(raw_entries, strict_bytes);
    let n = raw_entries.len();

    let mut entries = Vec::with_capacity(n);
    let mut fp_sets: Vec<BTreeSet<CohortFp>> = Vec::with_capacity(n);
    let mut pooled_sketches: Vec<Vec<u64>> = Vec::with_capacity(n);
    let mut global_counts: BTreeMap<CohortFp, usize> = BTreeMap::new();

    for &(label, footer, archive_bytes, footer_io_bytes) in raw_entries {
        let mut set = BTreeSet::new();
        for fr in &footer.frames {
            set.insert(fp_of(fr, mode));
        }
        for &fp in &set {
            *global_counts.entry(fp).or_insert(0) += 1;
        }
        let sk_refs: Vec<&[u64]> = footer
            .records
            .iter()
            .map(|r| r.kmer_sketch.as_slice())
            .filter(|s| !s.is_empty())
            .collect();
        pooled_sketches.push(merge_sketches(&sk_refs, SKETCH_SIZE));
        fp_sets.push(set);
        entries.push(CohortEntry {
            label: label.to_string(),
            archive_bytes,
            footer_io_bytes,
            total_records: footer.records.len(),
            total_frames: footer.frames.len(),
            total_dna_bases: footer.total_dna_bases,
        });
    }

    let total_unique_frames = global_counts.len();
    let mut core_frames_all = 0usize;
    let mut singleton_frames = 0usize;
    let mut accessory_frames = 0usize;
    for count in global_counts.values() {
        if *count == n {
            core_frames_all += 1;
        } else if *count == 1 {
            singleton_frames += 1;
        } else {
            accessory_frames += 1;
        }
    }

    let mut pairwise = Vec::with_capacity(n * (n - 1) / 2);
    for i in 0..n {
        for j in (i + 1)..n {
            let shared = fp_sets[i].intersection(&fp_sets[j]).count();
            let union = fp_sets[i].union(&fp_sets[j]).count();
            let frame_jaccard = if union == 0 {
                1.0
            } else {
                shared as f64 / union as f64
            };
            let sk_j = jaccard_similarity(&pooled_sketches[i], &pooled_sketches[j]);
            let ani = sk_j.map(|val| mash_ani_pct(val, SKETCH_K));
            let skip_a = skip_pct_against(
                raw_entries[i].1,
                raw_entries[i].2,
                raw_entries[i].3,
                &fp_sets[j],
                mode,
            );
            let skip_b = skip_pct_against(
                raw_entries[j].1,
                raw_entries[j].2,
                raw_entries[j].3,
                &fp_sets[i],
                mode,
            );
            pairwise.push(CohortPairMetric {
                index_a: i,
                index_b: j,
                label_a: raw_entries[i].0.to_string(),
                label_b: raw_entries[j].0.to_string(),
                shared_frames: shared,
                union_frames: union,
                frame_jaccard,
                sketch_jaccard: sk_j,
                estimated_ani_pct: ani,
                stage2_skip_pct_a: skip_a,
                stage2_skip_pct_b: skip_b,
            });
        }
    }

    Ok(CohortDiffSummary {
        fingerprint_mode: mode.to_string(),
        archive_count: n,
        total_unique_frames,
        core_frames_all,
        accessory_frames,
        singleton_frames,
        entries,
        pairwise,
    })
}
