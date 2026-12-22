use std::collections::BTreeMap;

use sha2::{Digest, Sha256};
use v4proto::container::v1::{
    FrameEntry, FrameKind, OntologicalDeltaSummary, RecordIndexEntry, SequenceFormat, TagPosting,
    V4FooterIndex,
};
use v4proto::{
    canonicalize_footer, decode_footer_from_slice, encode_footer_with_trailer,
    validate_one_hop_keyframes, FooterError, FooterTrailer, FOOTER_MAGIC, FOOTER_TRAILER_BYTES,
};

use crate::chunker::{compute_sequence_sha256, line_content, parse_header_metadata, CdcState, RecordMeta};
use crate::engine::{aggregate_ontology, ontology_from_frame, CompressOptions, CompressionProfile};
use crate::error::StreamError;
use crate::fast::{
    compress_fast_frame, decompress_fast_frame, inspect_fast_frame_header, FAST_HEADER_BYTES,
    FAST_MAGIC,
};
use crate::sketch::{sketch_sequence, KmerSketcher};

const V4ZIP_MAGIC: [u8; 8] = *b"V4ZIPNEW";

struct ActiveFounder {
    frame_index: u32,
    encoder: v4zip_sys::FounderEncoder,
    deltas_emitted: usize,
}

pub struct StreamEncoder {
    opts: CompressOptions,
    hasher: Sha256,
    total_original_bytes: u64,
    line_buf: Vec<u8>,
    fastq_lines: Vec<Vec<u8>>,
    cur_bytes: Vec<u8>,
    cur_records: Vec<RecordMeta>,
    cur_bases: u64,
    cur_fasta_continuation: bool,
    pending_continuation: bool,
    cdc_state: CdcState,
    cur_first_record_index: u32,
    cur_record_count: u32,
    active_fasta_record_pos: Option<usize>,
    active_fasta_sketcher: Option<KmerSketcher>,
    next_record_index: u32,
    active_founder: Option<ActiveFounder>,
    frame_entries: Vec<FrameEntry>,
    record_entries: Vec<RecordIndexEntry>,
    tag_map: BTreeMap<(String, String), Vec<u32>>,
    byte_offset: u64,
    total_dna_bases: u64,
    out_queue: Vec<u8>,
    finished: bool,
}

impl StreamEncoder {
    pub fn new(opts: CompressOptions) -> Result<Self, StreamError> {
        if opts.frame_size_bytes == 0 {
            return Err(StreamError::InvalidArgument(
                "frame_size_bytes must be greater than zero".to_string(),
            ));
        }
        let cdc_state = CdcState::new(opts.frame_size_bytes);
        Ok(Self {
            opts,
            hasher: Sha256::new(),
            total_original_bytes: 0,
            line_buf: Vec::new(),
            fastq_lines: Vec::with_capacity(4),
            cur_bytes: Vec::new(),
            cur_records: Vec::new(),
            cur_bases: 0,
            cur_fasta_continuation: false,
            pending_continuation: false,
            cdc_state,
            cur_first_record_index: 0,
            cur_record_count: 0,
            active_fasta_record_pos: None,
            active_fasta_sketcher: None,
            next_record_index: 0,
            active_founder: None,
            frame_entries: Vec::new(),
            record_entries: Vec::new(),
            tag_map: BTreeMap::new(),
            byte_offset: 0,
            total_dna_bases: 0,
            out_queue: Vec::new(),
            finished: false,
        })
    }

    fn emit_chunk(&mut self) -> Result<(), StreamError> {
        if self.cur_bytes.is_empty() {
            return Ok(());
        }
        let chunk_bytes = std::mem::take(&mut self.cur_bytes);
        let chunk_records = std::mem::take(&mut self.cur_records);
        let chunk_bases = self.cur_bases;
        let chunk_cont = self.cur_fasta_continuation;
        let chunk_first_rec = if chunk_cont {
            self.cur_first_record_index
        } else {
            chunk_records
                .first()
                .map(|r| r.record_index)
                .unwrap_or(self.cur_first_record_index)
        };
        let chunk_rec_count = if self.opts.fastq {
            chunk_records.len() as u32
        } else {
            self.cur_record_count
        };
        self.cur_bases = 0;
        self.cur_fasta_continuation = false;
        self.cur_first_record_index = 0;
        self.cur_record_count = 0;

        let idx = self.frame_entries.len() as u32;
        let orig_len = chunk_bytes.len() as u64;
        let crc = v4proto::crc32(&chunk_bytes);
        let original_sha256 = Sha256::digest(&chunk_bytes).to_vec();
        let sequence_sha256 = compute_sequence_sha256(&chunk_bytes, self.opts.fastq);

        let sys_profile = match self.opts.profile {
            CompressionProfile::MaxCompression => v4zip_sys::CompressionProfile::MaxCompression,
            CompressionProfile::StreamOptimized => v4zip_sys::CompressionProfile::StreamOptimized,
        };
        let (frame_bytes, frame_version, kind, has_founder, founder_frame_index, dna_bases, onto) =
            if self.opts.fast_mode && self.opts.profile == CompressionProfile::MaxCompression {
                let frame = compress_fast_frame(&chunk_bytes, self.opts.fastq)?;
                let onto = OntologicalDeltaSummary {
                    total_bases: chunk_bases,
                    literal_bases: chunk_bases,
                    dna_strategy: 255,
                    ..Default::default()
                };
                (
                    frame,
                    1u32,
                    FrameKind::FastZstd,
                    false,
                    0u32,
                    chunk_bases,
                    onto,
                )
            } else if self.opts.keyframe_interval <= 1 {
                let frame = v4zip_sys::compress_frame_with_profile(
                    &chunk_bytes,
                    self.opts.fastq,
                    chunk_cont,
                    false,
                    sys_profile,
                )?;
                let onto = ontology_from_frame(&frame, orig_len, crc);
                let total_bases = onto.total_bases;
                let kind = if self.opts.profile == CompressionProfile::StreamOptimized {
                    FrameKind::StreamOptimized
                } else {
                    FrameKind::Independent
                };
                (
                    frame,
                    5u32,
                    kind,
                    false,
                    0u32,
                    total_bases,
                    onto,
                )
            } else {
                let need_new_founder = match &self.active_founder {
                    None => true,
                    Some(af) => af.deltas_emitted + 1 >= self.opts.keyframe_interval,
                };
                if need_new_founder {
                    self.active_founder = None;
                    let (encoder, frame) = v4zip_sys::FounderEncoder::new_with_profile(
                        &chunk_bytes,
                        self.opts.fastq,
                        sys_profile,
                    )?;
                    let onto = ontology_from_frame(&frame, orig_len, crc);
                    let total_bases = onto.total_bases;
                    self.active_founder = Some(ActiveFounder {
                        frame_index: idx,
                        encoder,
                        deltas_emitted: 0,
                    });
                    (
                        frame,
                        5u32,
                        FrameKind::FounderKeyframe,
                        false,
                        idx,
                        total_bases,
                        onto,
                    )
                } else {
                    let af = self.active_founder.as_mut().unwrap();
                    let frame = af
                        .encoder
                        .compress_delta(&chunk_bytes, self.opts.fastq, chunk_cont)?;
                    af.deltas_emitted += 1;
                    let founder_idx = af.frame_index;
                    let onto = ontology_from_frame(&frame, orig_len, crc);
                    let total_bases = onto.total_bases;
                    (
                        frame,
                        5u32,
                        FrameKind::Delta1hop,
                        true,
                        founder_idx,
                        total_bases,
                        onto,
                    )
                }
            };

        let compressed_bytes = frame_bytes.len() as u64;
        self.out_queue.extend_from_slice(&frame_bytes);

        self.frame_entries.push(FrameEntry {
            frame_index: idx,
            byte_offset: self.byte_offset,
            compressed_bytes,
            original_bytes: orig_len,
            dna_bases,
            original_crc32: crc,
            frame_version,
            kind: kind as i32,
            has_founder,
            founder_frame_index,
            fasta_continuation: chunk_cont,
            first_record_index: chunk_first_rec,
            record_count: chunk_rec_count,
            ontology: Some(onto),
            original_sha256,
            sequence_sha256,
        });

        for rec in chunk_records {
            for (k, v) in &rec.tags {
                self.tag_map
                    .entry((k.clone(), v.clone()))
                    .or_default()
                    .push(rec.record_index);
            }
            self.record_entries.push(RecordIndexEntry {
                record_index: rec.record_index,
                accession: rec.accession,
                header: rec.header,
                first_frame_index: idx,
                frame_span: rec.frame_span,
                offset_in_first_frame: rec.offset_in_frame,
                record_bytes: rec.record_bytes,
                base_count: rec.base_count,
                mate_pair_group: 0,
                mate_role: 0,
                kmer_sketch: rec.kmer_sketch,
            });
        }

        self.byte_offset += compressed_bytes;
        self.total_dna_bases += chunk_bases;
        Ok(())
    }

    fn process_line(&mut self, line: &[u8]) -> Result<(), StreamError> {
        if !self.opts.fastq {
            if line.first() == Some(&b'>') {
                if let (Some(pos), Some(sk)) = (
                    self.active_fasta_record_pos.take(),
                    self.active_fasta_sketcher.take(),
                ) {
                    self.record_entries[pos].kmer_sketch = sk.finalize();
                }
                self.pending_continuation = false;
                let should_flush = if self.opts.cdc {
                    !self.cur_bytes.is_empty()
                        && (self.cur_fasta_continuation
                            || self.cur_bytes.len() >= self.cdc_state.min_bytes()
                            || self.cur_bytes.len() + line.len() > self.opts.frame_size_bytes)
                } else {
                    !self.cur_bytes.is_empty()
                        && self.cur_bytes.len() + line.len() > self.opts.frame_size_bytes
                };
                if should_flush {
                    self.emit_chunk()?;
                }
                if self.opts.cdc {
                    self.cdc_state.reset();
                }
                if self.cur_bytes.is_empty() {
                    self.cur_fasta_continuation = false;
                    self.cur_first_record_index = self.next_record_index;
                }
                let (accession, header, tags) = parse_header_metadata(line);
                let offset_in_frame = self.cur_bytes.len() as u64;
                let header_len = line.len() as u64;
                self.cur_bytes.extend_from_slice(line);
                let rec_idx = self.next_record_index;
                for (k, v) in &tags {
                    self.tag_map
                        .entry((k.clone(), v.clone()))
                        .or_default()
                        .push(rec_idx);
                }
                let pos = self.record_entries.len();
                self.record_entries.push(RecordIndexEntry {
                    record_index: rec_idx,
                    accession,
                    header,
                    first_frame_index: self.frame_entries.len() as u32,
                    frame_span: 1,
                    offset_in_first_frame: offset_in_frame,
                    record_bytes: header_len,
                    base_count: 0,
                    mate_pair_group: 0,
                    mate_role: 0,
                    kmer_sketch: Vec::new(),
                });
                self.active_fasta_record_pos = Some(pos);
                self.active_fasta_sketcher = Some(KmerSketcher::default());
                self.cur_record_count += 1;
                self.next_record_index += 1;
            } else {
                let Some(pos) = self.active_fasta_record_pos else {
                    return Err(StreamError::Format(
                        "FASTA stream must begin with '>' header".to_string(),
                    ));
                };
                if let Some(sk) = self.active_fasta_sketcher.as_mut() {
                    sk.update_seq(line_content(line));
                }
                if !self.opts.cdc {
                    if !self.cur_bytes.is_empty()
                        && self.cur_bases > 0
                        && self.cur_bytes.len() + line.len() > self.opts.frame_size_bytes
                    {
                        self.emit_chunk()?;
                        self.cur_fasta_continuation = true;
                        self.cur_first_record_index = self.record_entries[pos].record_index;
                        self.record_entries[pos].frame_span =
                            self.record_entries[pos].frame_span.saturating_add(1);
                    }
                    let seq_bases = line_content(line).len() as u64;
                    let line_len = line.len() as u64;
                    self.cur_bytes.extend_from_slice(line);
                    self.cur_bases += seq_bases;
                    self.record_entries[pos].record_bytes += line_len;
                    self.record_entries[pos].base_count += seq_bases;
                } else {
                    let mut seg_start = 0usize;
                    while seg_start < line.len() {
                        let rem = &line[seg_start..];
                        let rem_content = line_content(rem);
                        if self.cur_bytes.is_empty() && self.pending_continuation {
                            self.cur_fasta_continuation = true;
                            self.cur_first_record_index = self.record_entries[pos].record_index;
                            self.record_entries[pos].frame_span =
                                self.record_entries[pos].frame_span.saturating_add(1);
                            self.pending_continuation = false;
                        }
                        if rem_content.is_empty() {
                            self.cur_bytes.extend_from_slice(rem);
                            self.record_entries[pos].record_bytes += rem.len() as u64;
                            break;
                        }
                        match self.cdc_state.find_cut(rem_content, self.cur_bases) {
                            None => {
                                let seq_bases = rem_content.len() as u64;
                                self.cur_bytes.extend_from_slice(rem);
                                self.cur_bases += seq_bases;
                                self.record_entries[pos].record_bytes += rem.len() as u64;
                                self.record_entries[pos].base_count += seq_bases;
                                break;
                            }
                            Some(cut_len) => {
                                let take = if cut_len == rem_content.len() {
                                    rem.len()
                                } else {
                                    cut_len
                                };
                                let seg = &rem[..take];
                                let seg_bases = cut_len as u64;
                                self.cur_bytes.extend_from_slice(seg);
                                self.cur_bases += seg_bases;
                                self.record_entries[pos].record_bytes += seg.len() as u64;
                                self.record_entries[pos].base_count += seg_bases;
                                self.emit_chunk()?;
                                self.pending_continuation = true;
                                self.cdc_state.reset();
                                seg_start += take;
                            }
                        }
                    }
                }
            }
            return Ok(());
        }

        match self.fastq_lines.len() {
            0 => {
                if line.first() != Some(&b'@') || line_content(line).len() <= 1 {
                    return Err(StreamError::Format("invalid FASTQ header line".to_string()));
                }
                self.fastq_lines.push(line.to_vec());
            }
            1 => {
                self.fastq_lines.push(line.to_vec());
            }
            2 => {
                if line.first() != Some(&b'+') {
                    return Err(StreamError::Format("invalid FASTQ separator line".to_string()));
                }
                self.fastq_lines.push(line.to_vec());
            }
            3 => {
                let q_line = line;
                let h_line = self.fastq_lines[0].clone();
                let s_line = self.fastq_lines[1].clone();
                let p_line = self.fastq_lines[2].clone();
                self.fastq_lines.clear();

                let seq_content = line_content(&s_line);
                let seq_len = seq_content.len();
                let qual_len = line_content(q_line).len();
                if seq_len != qual_len {
                    return Err(StreamError::Format(
                        "FASTQ sequence and quality lengths differ".to_string(),
                    ));
                }

                let rec_len = h_line.len() + s_line.len() + p_line.len() + q_line.len();
                let max_limit = if self.opts.cdc {
                    self.cdc_state.max_bytes()
                } else {
                    self.opts.frame_size_bytes
                };
                if !self.cur_bytes.is_empty() && self.cur_bytes.len() + rec_len > max_limit {
                    self.emit_chunk()?;
                    if self.opts.cdc {
                        self.cdc_state.reset();
                    }
                }
                if self.cur_bytes.is_empty() {
                    self.cur_fasta_continuation = false;
                    self.cur_first_record_index = self.next_record_index;
                }
                let (accession, header, tags) = parse_header_metadata(&h_line);
                let offset_in_frame = self.cur_bytes.len() as u64;
                self.cur_bytes.extend_from_slice(&h_line);
                self.cur_bytes.extend_from_slice(&s_line);
                self.cur_bytes.extend_from_slice(&p_line);
                self.cur_bytes.extend_from_slice(q_line);

                let bases = seq_len as u64;
                self.cur_records.push(RecordMeta {
                    record_index: self.next_record_index,
                    accession,
                    header,
                    offset_in_frame,
                    record_bytes: rec_len as u64,
                    base_count: bases,
                    frame_span: 1,
                    tags,
                    kmer_sketch: if bases >= 512 {
                        sketch_sequence(seq_content)
                    } else {
                        Vec::new()
                    },
                });
                self.cur_bases += bases;
                self.cur_record_count += 1;
                self.next_record_index += 1;
                if self.opts.cdc
                    && self
                        .cdc_state
                        .find_cut(seq_content, self.cur_bases.saturating_sub(bases))
                        .is_some()
                {
                    self.emit_chunk()?;
                    self.cdc_state.reset();
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    pub fn push(&mut self, data: &[u8]) -> Result<(), StreamError> {
        if self.finished {
            return Err(StreamError::InvalidArgument(
                "encoder already finished".to_string(),
            ));
        }
        if data.is_empty() {
            return Ok(());
        }
        self.hasher.update(data);
        self.total_original_bytes += data.len() as u64;
        self.line_buf.extend_from_slice(data);

        let mut start = 0usize;
        while let Some(rel) = self.line_buf[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel + 1;
            let line = self.line_buf[start..end].to_vec();
            self.process_line(&line)?;
            start = end;
        }
        if start > 0 {
            self.line_buf.drain(..start);
        }
        Ok(())
    }

    pub fn pull(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out_queue)
    }

    pub fn finish(&mut self) -> Result<Vec<u8>, StreamError> {
        if self.finished {
            return Err(StreamError::InvalidArgument(
                "encoder already finished".to_string(),
            ));
        }
        self.finished = true;

        if !self.line_buf.is_empty() {
            let tail = std::mem::take(&mut self.line_buf);
            self.process_line(&tail)?;
        }
        if self.opts.fastq && !self.fastq_lines.is_empty() {
            return Err(StreamError::Format("truncated FASTQ record".to_string()));
        }
        if let (Some(pos), Some(sk)) = (
            self.active_fasta_record_pos.take(),
            self.active_fasta_sketcher.take(),
        ) {
            self.record_entries[pos].kmer_sketch = sk.finalize();
        }
        self.emit_chunk()?;
        self.active_founder = None;

        let tag_postings = std::mem::take(&mut self.tag_map)
            .into_iter()
            .map(|((key, value), record_indices)| TagPosting {
                key,
                value,
                record_indices,
            })
            .collect();
        let archive_ontology = aggregate_ontology(&self.frame_entries);
        let archive_sha256 = self.hasher.clone().finalize().to_vec();

        let mut footer = V4FooterIndex {
            schema_version: 1,
            sequence_format: if self.opts.fastq {
                SequenceFormat::Fastq as i32
            } else {
                SequenceFormat::Fasta as i32
            },
            total_original_bytes: self.total_original_bytes,
            total_compressed_frame_bytes: self.byte_offset,
            total_dna_bases: self.total_dna_bases,
            archive_sha256,
            frames: std::mem::take(&mut self.frame_entries),
            records: std::mem::take(&mut self.record_entries),
            tag_postings,
            archive_ontology: Some(archive_ontology),
        };
        canonicalize_footer(&mut footer);
        validate_one_hop_keyframes(&footer)?;

        let footer_and_trailer = encode_footer_with_trailer(&footer, self.byte_offset);
        self.out_queue.extend_from_slice(&footer_and_trailer);
        Ok(std::mem::take(&mut self.out_queue))
    }
}

pub struct StreamDecoder {
    max_output: usize,
    written_total: usize,
    frames_bytes_total: u64,
    pending_in: Vec<u8>,
    active_founder: Option<Vec<u8>>,
    footer_verified: bool,
}

impl StreamDecoder {
    pub fn new(max_output: usize) -> Self {
        Self {
            max_output,
            written_total: 0,
            frames_bytes_total: 0,
            pending_in: Vec::new(),
            active_founder: None,
            footer_verified: false,
        }
    }

    pub fn push(&mut self, data: &[u8]) {
        if !data.is_empty() {
            self.pending_in.extend_from_slice(data);
        }
    }

    pub fn pull(&mut self) -> Result<Vec<u8>, StreamError> {
        let mut out = Vec::new();
        loop {
            let len = self.pending_in.len();
            if len < 8 {
                break;
            }
            if self.pending_in[0..8] == FAST_MAGIC {
                if len < FAST_HEADER_BYTES {
                    break;
                }
                let info = inspect_fast_frame_header(&self.pending_in[..FAST_HEADER_BYTES])?;
                let total_len = usize::try_from(info.compressed_frame_bytes)
                    .map_err(|_| StreamError::Format("fast frame size overflow".to_string()))?;
                let orig_len = usize::try_from(info.original_bytes)
                    .map_err(|_| StreamError::Format("fast frame original size overflow".to_string()))?;
                if len < total_len {
                    break;
                }
                if self.written_total.saturating_add(orig_len) > self.max_output {
                    return Err(StreamError::Format("output exceeds max_output".to_string()));
                }
                let decoded = decompress_fast_frame(
                    &self.pending_in[..total_len],
                    self.max_output - self.written_total,
                )?;
                out.extend_from_slice(&decoded);
                self.written_total += decoded.len();
                self.frames_bytes_total += info.compressed_frame_bytes;
                self.active_founder = None;
                self.pending_in.drain(..total_len);
            } else if self.pending_in[0..8] == V4ZIP_MAGIC {
                if len < 12 {
                    break;
                }
                let ver = u32::from_le_bytes([
                    self.pending_in[8],
                    self.pending_in[9],
                    self.pending_in[10],
                    self.pending_in[11],
                ]);
                let hdr_len = if ver == 1 {
                    96
                } else {
                    v4zip_sys::MAX_ARCHIVE_HEADER_BYTES
                };
                if len < hdr_len {
                    break;
                }
                let info = v4zip_sys::inspect_frame_header(&self.pending_in[..hdr_len])?;
                let total_len = usize::try_from(info.compressed_frame_bytes)
                    .map_err(|_| StreamError::Format("frame size overflow".to_string()))?;
                let orig_len = usize::try_from(info.original_bytes)
                    .map_err(|_| StreamError::Format("original size overflow".to_string()))?;
                if total_len < hdr_len {
                    return Err(StreamError::Format(
                        "invalid compressed_frame_bytes".to_string(),
                    ));
                }
                if len < total_len {
                    break;
                }
                if self.written_total.saturating_add(orig_len) > self.max_output {
                    return Err(StreamError::Format("output exceeds max_output".to_string()));
                }
                let decoded = if info.persistent_history {
                    let founder = self.active_founder.as_deref().ok_or_else(|| {
                        StreamError::Format(
                            "1-hop delta frame encountered without preceding founder frame"
                                .to_string(),
                        )
                    })?;
                    v4zip_sys::decompress_frame_with_founder(
                        founder,
                        &self.pending_in[..total_len],
                        orig_len,
                    )?
                } else {
                    let d = v4zip_sys::decompress_frame(&self.pending_in[..total_len], orig_len)?;
                    self.active_founder = Some(self.pending_in[..total_len].to_vec());
                    d
                };
                out.extend_from_slice(&decoded);
                self.written_total += decoded.len();
                self.frames_bytes_total += info.compressed_frame_bytes;
                self.pending_in.drain(..total_len);
            } else {
                if len >= FOOTER_TRAILER_BYTES && &self.pending_in[len - 4..] == &FOOTER_MAGIC {
                    let trailer = FooterTrailer::decode_from_tail(&self.pending_in)?;
                    if trailer.footer_offset != self.frames_bytes_total {
                        return Err(StreamError::Footer(FooterError::InvalidFooterOffset));
                    }
                    let footer_slice = &self.pending_in[..len - FOOTER_TRAILER_BYTES];
                    let footer = decode_footer_from_slice(footer_slice, &trailer)?;
                    validate_one_hop_keyframes(&footer)?;
                    self.pending_in.clear();
                    self.footer_verified = true;
                }
                break;
            }
        }
        Ok(out)
    }

    pub fn is_footer_verified(&self) -> bool {
        self.footer_verified
    }
}
