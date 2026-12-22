use serde::{Deserialize, Serialize};
use v4proto::container::v1::{FrameEntry, RecordIndexEntry, V4FooterIndex};

use crate::error::StreamError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenomicRegion {
    pub accession: String,
    pub start_base: u64,
    pub end_base: u64,
}

impl GenomicRegion {
    pub fn parse(spec: &str) -> Result<Self, StreamError> {
        let trimmed = spec.trim();
        let (acc, coords) = trimmed.rsplit_once(':').ok_or_else(|| {
            StreamError::InvalidArgument(format!(
                "invalid region '{spec}': expected ACCESSION:START-END"
            ))
        })?;
        if acc.is_empty() {
            return Err(StreamError::InvalidArgument(format!(
                "invalid region '{spec}': empty accession"
            )));
        }
        let (start_s, end_s) = coords.split_once('-').ok_or_else(|| {
            StreamError::InvalidArgument(format!(
                "invalid region '{spec}': expected START-END range"
            ))
        })?;
        let start_clean: String = start_s.chars().filter(|c| *c != ',').collect();
        let end_clean: String = end_s.chars().filter(|c| *c != ',').collect();
        let start_base: u64 = start_clean.parse().map_err(|_| {
            StreamError::InvalidArgument(format!("invalid start coordinate in '{spec}'"))
        })?;
        let end_base: u64 = end_clean.parse().map_err(|_| {
            StreamError::InvalidArgument(format!("invalid end coordinate in '{spec}'"))
        })?;
        if start_base == 0 || start_base > end_base {
            return Err(StreamError::InvalidArgument(format!(
                "invalid region '{spec}': require 1 <= start <= end"
            )));
        }
        Ok(Self {
            accession: acc.to_string(),
            start_base,
            end_base,
        })
    }
}

pub fn parse_bed_regions(bed_text: &str) -> Result<Vec<GenomicRegion>, StreamError> {
    let mut regions = Vec::new();
    for (line_no, raw_line) in bed_text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with('#')
            || line.starts_with("track ")
            || line.starts_with("browser ")
            || line == "track"
            || line == "browser"
        {
            continue;
        }
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 3 {
            return Err(StreamError::InvalidArgument(format!(
                "invalid BED line {}: expected at least 3 columns",
                line_no + 1
            )));
        }
        let start0: u64 = cols[1].parse().map_err(|_| {
            StreamError::InvalidArgument(format!("invalid BED start on line {}", line_no + 1))
        })?;
        let end0: u64 = cols[2].parse().map_err(|_| {
            StreamError::InvalidArgument(format!("invalid BED end on line {}", line_no + 1))
        })?;
        if end0 <= start0 {
            return Err(StreamError::InvalidArgument(format!(
                "invalid BED interval on line {}: end must exceed start",
                line_no + 1
            )));
        }
        regions.push(GenomicRegion {
            accession: cols[0].to_string(),
            start_base: start0 + 1,
            end_base: end0,
        });
    }
    Ok(regions)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedRegionFrames {
    pub record_index: u32,
    pub accession: String,
    pub start_base: u64,
    pub end_base: u64,
    pub first_selected_frame_base_offset: u64,
    pub frame_indices: Vec<u32>,
    pub founder_frame_indices: Vec<u32>,
    pub estimated_compressed_bytes: u64,
    pub estimated_decoded_bytes: u64,
}

fn find_frame<'a>(footer: &'a V4FooterIndex, f_idx: u32) -> Result<&'a FrameEntry, StreamError> {
    footer
        .frames
        .binary_search_by_key(&f_idx, |f| f.frame_index)
        .map(|pos| &footer.frames[pos])
        .map_err(|_| StreamError::NotFound(format!("frame {f_idx} not found")))
}

fn compute_record_frame_bases(
    footer: &V4FooterIndex,
    rec: &RecordIndexEntry,
) -> Result<Vec<(u32, u64)>, StreamError> {
    let span = rec.frame_span.max(1);
    if span == 1 {
        return Ok(vec![(rec.first_frame_index, rec.base_count)]);
    }
    let mut out = Vec::with_capacity(span as usize);
    let mut acc_bases = 0u64;
    for delta in 0..span {
        let f_idx = rec.first_frame_index.saturating_add(delta);
        let frame = find_frame(footer, f_idx)?;
        let bases_here = if delta == 0 {
            let mut earlier_bases = 0u64;
            if frame.fasta_continuation && frame.first_record_index < rec.record_index {
                if let Some(prev) = footer
                    .records
                    .iter()
                    .find(|r| r.record_index == frame.first_record_index)
                {
                    let prev_parts = compute_record_frame_bases(footer, prev)?;
                    if let Some(&(_, tail)) = prev_parts.iter().find(|&&(idx, _)| idx == f_idx) {
                        earlier_bases = earlier_bases.saturating_add(tail);
                    }
                }
            }
            let same_frame_earlier: u64 = footer
                .records
                .iter()
                .filter(|other| {
                    other.first_frame_index == f_idx && other.record_index < rec.record_index
                })
                .map(|other| other.base_count)
                .sum();
            earlier_bases = earlier_bases.saturating_add(same_frame_earlier);
            frame.dna_bases.saturating_sub(earlier_bases)
        } else if delta + 1 == span {
            rec.base_count.saturating_sub(acc_bases)
        } else {
            frame.dna_bases
        };
        acc_bases = acc_bases.saturating_add(bases_here);
        out.push((f_idx, bases_here));
    }
    Ok(out)
}

pub fn resolve_region_frames(
    footer: &V4FooterIndex,
    region: &GenomicRegion,
) -> Result<ResolvedRegionFrames, StreamError> {
    let rec = footer
        .records
        .iter()
        .find(|r| r.accession == region.accession)
        .ok_or_else(|| {
            StreamError::NotFound(format!("accession '{}' not found", region.accession))
        })?;
    if rec.base_count == 0 {
        return Err(StreamError::InvalidArgument(format!(
            "record '{}' contains zero bases",
            region.accession
        )));
    }
    if region.start_base == 0 || region.start_base > rec.base_count {
        return Err(StreamError::InvalidArgument(format!(
            "region start {} out of bounds for '{}' (length {})",
            region.start_base, region.accession, rec.base_count
        )));
    }
    let clamped_end = region.end_base.min(rec.base_count);
    if region.start_base > clamped_end {
        return Err(StreamError::InvalidArgument(format!(
            "region start {} exceeds clamped end {}",
            region.start_base, clamped_end
        )));
    }

    let per_frame = compute_record_frame_bases(footer, rec)?;
    let mut cum_ends = Vec::with_capacity(per_frame.len());
    let mut running = 0u64;
    for &(_, count) in &per_frame {
        running = running.saturating_add(count);
        cum_ends.push(running);
    }

    let first_pos = cum_ends.partition_point(|&cum_end| cum_end < region.start_base);
    let last_pos = cum_ends.partition_point(|&cum_end| cum_end < clamped_end);
    let safe_first = first_pos.min(per_frame.len() - 1);
    let safe_last = last_pos.min(per_frame.len() - 1);

    let first_selected_frame_base_offset = if safe_first == 0 {
        0
    } else {
        cum_ends[safe_first - 1]
    };

    let mut frame_indices = Vec::with_capacity(safe_last - safe_first + 1);
    let mut founder_set = std::collections::BTreeSet::new();
    let mut estimated_compressed_bytes = 0u64;
    let mut estimated_decoded_bytes = 0u64;
    for &(f_idx, _) in &per_frame[safe_first..=safe_last] {
        let f = find_frame(footer, f_idx)?;
        frame_indices.push(f_idx);
        estimated_decoded_bytes = estimated_decoded_bytes.saturating_add(f.original_bytes);
        estimated_compressed_bytes = estimated_compressed_bytes.saturating_add(f.compressed_bytes);
        if f.has_founder {
            founder_set.insert(f.founder_frame_index);
        }
    }
    let mut founder_frame_indices = Vec::new();
    for founder_idx in founder_set {
        if !frame_indices.contains(&founder_idx) {
            let f = find_frame(footer, founder_idx)?;
            estimated_compressed_bytes =
                estimated_compressed_bytes.saturating_add(f.compressed_bytes);
            founder_frame_indices.push(founder_idx);
        }
    }

    Ok(ResolvedRegionFrames {
        record_index: rec.record_index,
        accession: rec.accession.clone(),
        start_base: region.start_base,
        end_base: clamped_end,
        first_selected_frame_base_offset,
        frame_indices,
        founder_frame_indices,
        estimated_compressed_bytes,
        estimated_decoded_bytes,
    })
}

pub(crate) fn extract_fasta_subsequence(
    frame_payloads: &[(u32, Vec<u8>)],
    rec: &RecordIndexEntry,
    first_selected_frame_base_offset: u64,
    start_base: u64,
    end_base: u64,
) -> Result<Vec<u8>, StreamError> {
    let want_len = (end_base - start_base + 1) as usize;
    let mut bases_out = Vec::with_capacity(want_len);
    let mut cur_base_0 = first_selected_frame_base_offset;

    for &(f_idx, ref data) in frame_payloads {
        if bases_out.len() >= want_len {
            break;
        }
        let seq_bytes = if f_idx == rec.first_frame_index {
            let start_off = usize::try_from(rec.offset_in_first_frame)
                .map_err(|_| StreamError::Format("record offset overflow".to_string()))?;
            if start_off > data.len() {
                return Err(StreamError::Format(
                    "record offset exceeds decoded frame".to_string(),
                ));
            }
            let slice = &data[start_off..];
            if slice.first() == Some(&b'>') {
                match slice.iter().position(|&b| b == b'\n') {
                    Some(nl) => &slice[nl + 1..],
                    None => &[],
                }
            } else {
                slice
            }
        } else {
            data.as_slice()
        };

        let mut pos = 0usize;
        while pos < seq_bytes.len() && bases_out.len() < want_len {
            let b = seq_bytes[pos];
            if b == b'>' {
                break;
            }
            if b == b'\n' || b == b'\r' {
                pos += 1;
                continue;
            }
            let base_pos_1 = cur_base_0 + 1;
            if base_pos_1 >= start_base && base_pos_1 <= end_base {
                bases_out.push(b);
            }
            cur_base_0 += 1;
            pos += 1;
        }
    }

    if bases_out.len() != want_len {
        return Err(StreamError::Format(format!(
            "extracted region {}:{}-{} length mismatch (got {}, want {})",
            rec.accession,
            start_base,
            end_base,
            bases_out.len(),
            want_len
        )));
    }

    let mut out = Vec::with_capacity(rec.accession.len() + want_len + (want_len / 80) + 32);
    out.extend_from_slice(
        format!(">{}:{}-{}\n", rec.accession, start_base, end_base).as_bytes(),
    );
    for line in bases_out.chunks(80) {
        out.extend_from_slice(line);
        out.push(b'\n');
    }
    Ok(out)
}

pub(crate) fn extract_fastq_subsequence(
    frame_data: &[u8],
    rec: &RecordIndexEntry,
    start_base: u64,
    end_base: u64,
) -> Result<Vec<u8>, StreamError> {
    let start_off = usize::try_from(rec.offset_in_first_frame)
        .map_err(|_| StreamError::Format("record offset overflow".to_string()))?;
    let rec_len = usize::try_from(rec.record_bytes)
        .map_err(|_| StreamError::Format("record length overflow".to_string()))?;
    let end_off = start_off
        .checked_add(rec_len)
        .ok_or_else(|| StreamError::Format("record end overflow".to_string()))?;
    if end_off > frame_data.len() {
        return Err(StreamError::Format(
            "FASTQ record exceeds decoded frame".to_string(),
        ));
    }
    let slice = &frame_data[start_off..end_off];
    let mut lines = slice.split(|&b| b == b'\n');
    let _hdr = lines
        .next()
        .ok_or_else(|| StreamError::Format("missing FASTQ header".to_string()))?;
    let seq_raw = lines
        .next()
        .ok_or_else(|| StreamError::Format("missing FASTQ sequence".to_string()))?;
    let _plus = lines
        .next()
        .ok_or_else(|| StreamError::Format("missing FASTQ separator".to_string()))?;
    let qual_raw = lines
        .next()
        .ok_or_else(|| StreamError::Format("missing FASTQ quality".to_string()))?;
    let seq = seq_raw.strip_suffix(b"\r").unwrap_or(seq_raw);
    let qual = qual_raw.strip_suffix(b"\r").unwrap_or(qual_raw);
    let s0 = (start_base - 1) as usize;
    let e0 = end_base as usize;
    if e0 > seq.len() || e0 > qual.len() || s0 >= e0 {
        return Err(StreamError::Format(
            "FASTQ region slice out of bounds".to_string(),
        ));
    }
    let mut out = Vec::with_capacity(rec.accession.len() + (e0 - s0) * 2 + 32);
    out.extend_from_slice(format!("@{}:{}-{}\n", rec.accession, start_base, end_base).as_bytes());
    out.extend_from_slice(&seq[s0..e0]);
    out.extend_from_slice(b"\n+\n");
    out.extend_from_slice(&qual[s0..e0]);
    out.push(b'\n');
    Ok(out)
}
