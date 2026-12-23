use std::collections::BTreeMap;

use rayon::prelude::*;
use sha2::{Digest, Sha256};
use v4proto::container::v1::{
    FrameEntry, RecordIndexEntry, SequenceFormat, TagPosting, V4FooterIndex,
};
use v4proto::{
    canonicalize_footer, decode_footer_from_slice, encode_footer_with_trailer,
    validate_one_hop_keyframes, FooterError, FooterTrailer, FOOTER_MAGIC, FOOTER_TRAILER_BYTES,
};

use crate::chunker::{line_content, parse_header_metadata, CdcState, RecordChunk, RecordMeta};
use crate::engine::{
    aggregate_ontology, build_pool, encode_fast_chunk, encode_founder_group,
    encode_independent_chunk, CompressOptions, CompressionProfile, EncodedChunkResult,
};
use crate::error::StreamError;
use crate::fast::{decompress_fast_frame, inspect_fast_frame_header, FAST_HEADER_BYTES, FAST_MAGIC};
use crate::sketch::{merge_into_sketch, push_sketch_tail, SKETCH_SIZE};

const V4ZIP_MAGIC: [u8; 8] = *b"V4ZIPNEW";

struct PendingStreamChunk {
    chunk: RecordChunk,
    record_count: u32,
}

pub struct StreamEncoder {
    opts: CompressOptions,
    pool: rayon::ThreadPool,
    batch_window: usize,
    pending_chunks: Vec<PendingStreamChunk>,
    hasher: Sha256,
    total_original_bytes: u64,
    line_buf: Vec<u8>,
    fastq_lines: Vec<Vec<u8>>,
    cur_bytes: Vec<u8>,
    cur_records: Vec<RecordMeta>,
    cur_fasta_starts: Vec<(u32, usize)>,
    cur_continuation_prefix: Vec<u8>,
    active_fasta_tail: Vec<u8>,
    cur_bases: u64,
    cur_fasta_continuation: bool,
    pending_continuation: bool,
    cdc_state: CdcState,
    cur_first_record_index: u32,
    cur_record_count: u32,
    active_fasta_record_pos: Option<usize>,
    next_record_index: u32,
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
        let pool = build_pool(opts.threads)?;
        let num_threads = pool.current_num_threads().max(1);
        let batch_window = if (opts.fast_mode && opts.profile == CompressionProfile::MaxCompression)
            || opts.keyframe_interval <= 1
        {
            if num_threads == 1 {
                1
            } else {
                (num_threads * 2).clamp(2, 32)
            }
        } else {
            num_threads.clamp(1, 8) * opts.keyframe_interval
        };
        let cdc_state = CdcState::new(opts.frame_size_bytes);
        Ok(Self {
            opts,
            pool,
            batch_window,
            pending_chunks: Vec::with_capacity(batch_window),
            hasher: Sha256::new(),
            total_original_bytes: 0,
            line_buf: Vec::new(),
            fastq_lines: Vec::with_capacity(4),
            cur_bytes: Vec::new(),
            cur_records: Vec::new(),
            cur_fasta_starts: Vec::new(),
            cur_continuation_prefix: Vec::new(),
            active_fasta_tail: Vec::with_capacity(32),
            cur_bases: 0,
            cur_fasta_continuation: false,
            pending_continuation: false,
            cdc_state,
            cur_first_record_index: 0,
            cur_record_count: 0,
            active_fasta_record_pos: None,
            next_record_index: 0,
            frame_entries: Vec::new(),
            record_entries: Vec::new(),
            tag_map: BTreeMap::new(),
            byte_offset: 0,
            total_dna_bases: 0,
            out_queue: Vec::new(),
            finished: false,
        })
    }

    pub fn batch_window(&self) -> usize {
        self.batch_window
    }

    fn flush_pending_batch(&mut self) -> Result<(), StreamError> {
        if self.pending_chunks.is_empty() {
            return Ok(());
        }
        let taken = std::mem::take(&mut self.pending_chunks);
        let base_idx = self.frame_entries.len() as u32;
        let (chunks, rec_counts): (Vec<RecordChunk>, Vec<u32>) = taken
            .into_iter()
            .map(|p| (p.chunk, p.record_count))
            .unzip();

        let fastq = self.opts.fastq;
        let profile = self.opts.profile;
        let encoded_frames: Vec<EncodedChunkResult> =
            if self.opts.fast_mode && profile == CompressionProfile::MaxCompression {
                self.pool.install(|| {
                    chunks
                        .par_iter()
                        .map(|c| encode_fast_chunk(c, fastq))
                        .collect::<Result<Vec<_>, _>>()
                })?
            } else if self.opts.keyframe_interval <= 1 {
                self.pool.install(|| {
                    chunks
                        .par_iter()
                        .map(|c| encode_independent_chunk(c, fastq, profile))
                        .collect::<Result<Vec<_>, _>>()
                })?
            } else {
                let interval = self.opts.keyframe_interval;
                let group_slices: Vec<(u32, &[RecordChunk])> = chunks
                    .chunks(interval)
                    .enumerate()
                    .map(|(g, slice)| (base_idx + (g * interval) as u32, slice))
                    .collect();
                let nested = self.pool.install(|| {
                    group_slices
                        .par_iter()
                        .map(|(start_idx, slice)| {
                            encode_founder_group(*start_idx, slice, fastq, profile)
                        })
                        .collect::<Result<Vec<_>, _>>()
                })?;
                nested.into_iter().flatten().collect()
            };

        for (local_idx, ((chunk, rec_count), enc)) in chunks
            .into_iter()
            .zip(rec_counts.into_iter())
            .zip(encoded_frames.into_iter())
            .enumerate()
        {
            let idx = base_idx + local_idx as u32;
            let compressed_bytes = enc.frame_bytes.len() as u64;
            self.out_queue.extend_from_slice(&enc.frame_bytes);

            self.frame_entries.push(FrameEntry {
                frame_index: idx,
                byte_offset: self.byte_offset,
                compressed_bytes,
                original_bytes: enc.original_bytes,
                dna_bases: enc.dna_bases,
                original_crc32: enc.original_crc32,
                frame_version: enc.frame_version,
                kind: enc.kind as i32,
                has_founder: enc.has_founder,
                founder_frame_index: enc.founder_frame_index,
                fasta_continuation: chunk.fasta_continuation,
                first_record_index: chunk.first_record_index,
                record_count: rec_count,
                ontology: enc.ontology,
                original_sha256: enc.original_sha256,
                sequence_sha256: enc.sequence_sha256,
            });

            for rec in chunk.records {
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
            self.total_dna_bases += chunk.total_bases;

            for (rec_idx, partial) in enc.record_sketches {
                if let Some(rec) = self.record_entries.get_mut(rec_idx as usize) {
                    if rec.record_index == rec_idx {
                        merge_into_sketch(&mut rec.kmer_sketch, &partial, SKETCH_SIZE);
                        continue;
                    }
                }
                if let Ok(pos) = self
                    .record_entries
                    .binary_search_by_key(&rec_idx, |r| r.record_index)
                {
                    merge_into_sketch(
                        &mut self.record_entries[pos].kmer_sketch,
                        &partial,
                        SKETCH_SIZE,
                    );
                }
            }
        }
        Ok(())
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

        self.pending_chunks.push(PendingStreamChunk {
            chunk: RecordChunk {
                bytes: chunk_bytes,
                records: chunk_records,
                total_bases: chunk_bases,
                fasta_continuation: chunk_cont,
                first_record_index: chunk_first_rec,
                fasta_starts: std::mem::take(&mut self.cur_fasta_starts),
                continuation_sketch_prefix: std::mem::take(&mut self.cur_continuation_prefix),
            },
            record_count: chunk_rec_count,
        });

        if self.pending_chunks.len() >= self.batch_window {
            self.flush_pending_batch()?;
        }
        Ok(())
    }

    fn process_line(&mut self, line: &[u8]) -> Result<(), StreamError> {
        if !self.opts.fastq {
            if line.first() == Some(&b'>') {
                self.active_fasta_record_pos = None;
                self.active_fasta_tail.clear();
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
                self.cur_fasta_starts.push((rec_idx, offset_in_frame as usize));
                for (k, v) in &tags {
                    self.tag_map
                        .entry((k.clone(), v.clone()))
                        .or_default()
                        .push(rec_idx);
                }
                let next_frame_index =
                    (self.frame_entries.len() + self.pending_chunks.len()) as u32;
                let pos = self.record_entries.len();
                self.record_entries.push(RecordIndexEntry {
                    record_index: rec_idx,
                    accession,
                    header,
                    first_frame_index: next_frame_index,
                    frame_span: 1,
                    offset_in_first_frame: offset_in_frame,
                    record_bytes: header_len,
                    base_count: 0,
                    mate_pair_group: 0,
                    mate_role: 0,
                    kmer_sketch: Vec::new(),
                });
                self.active_fasta_record_pos = Some(pos);
                self.cur_record_count += 1;
                self.next_record_index += 1;
            } else {
                let Some(pos) = self.active_fasta_record_pos else {
                    return Err(StreamError::Format(
                        "FASTA stream must begin with '>' header".to_string(),
                    ));
                };
                if !self.opts.cdc {
                    if !self.cur_bytes.is_empty()
                        && self.cur_bases > 0
                        && self.cur_bytes.len() + line.len() > self.opts.frame_size_bytes
                    {
                        self.emit_chunk()?;
                        self.cur_fasta_continuation = true;
                        self.cur_first_record_index = self.record_entries[pos].record_index;
                        self.cur_continuation_prefix = self.active_fasta_tail.clone();
                        self.record_entries[pos].frame_span =
                            self.record_entries[pos].frame_span.saturating_add(1);
                    }
                    let content = line_content(line);
                    let seq_bases = content.len() as u64;
                    let line_len = line.len() as u64;
                    self.cur_bytes.extend_from_slice(line);
                    push_sketch_tail(&mut self.active_fasta_tail, content);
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
                            self.cur_continuation_prefix = self.active_fasta_tail.clone();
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
                                push_sketch_tail(&mut self.active_fasta_tail, rem_content);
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
                                push_sketch_tail(&mut self.active_fasta_tail, &rem_content[..cut_len]);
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
                    kmer_sketch: Vec::new(),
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
        let mut buf = std::mem::take(&mut self.line_buf);
        buf.extend_from_slice(data);

        let mut start = 0usize;
        while let Some(rel) = buf[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel + 1;
            self.process_line(&buf[start..end])?;
            start = end;
        }
        if start < buf.len() {
            if start > 0 {
                buf.drain(..start);
            }
            self.line_buf = buf;
        } else {
            buf.clear();
            self.line_buf = buf;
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
        self.active_fasta_record_pos = None;
        self.active_fasta_tail.clear();
        self.emit_chunk()?;
        self.flush_pending_batch()?;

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
