use std::collections::BTreeMap;
use std::io::{Read, Write};

use rayon::prelude::*;
use sha2::{Digest, Sha256};
use v4proto::container::v1::{
    FrameEntry, FrameKind, OntologicalDeltaSummary, RecordIndexEntry, SequenceFormat, TagPosting,
    V4FooterIndex,
};
use v4proto::{
    canonicalize_footer, decode_footer_from_slice, encode_footer_with_trailer,
    validate_one_hop_keyframes, FooterError, FooterTrailer, FOOTER_MAGIC, FOOTER_TRAILER_BYTES,
};

use crate::chunker::{chunk_records_with_mode, compute_sequence_sha256, RecordChunk};
use crate::error::StreamError;
use crate::fast::{compress_fast_frame, decompress_fast_frame, inspect_fast_frame_header, FAST_HEADER_BYTES, FAST_MAGIC};
use crate::sketch::{merge_into_sketch, sketch_chunk_records, SKETCH_SIZE};

const V4ZIP_MAGIC: [u8; 8] = *b"V4ZIPNEW";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompressionProfile {
    #[default]
    MaxCompression,
    StreamOptimized,
}

impl CompressionProfile {
    pub fn parse(raw: &str) -> Result<Self, StreamError> {
        match raw {
            "max-compression" => Ok(Self::MaxCompression),
            "stream-optimized" => Ok(Self::StreamOptimized),
            _ => Err(StreamError::InvalidArgument(format!(
                "invalid profile: {raw} (expected max-compression or stream-optimized)"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MaxCompression => "max-compression",
            Self::StreamOptimized => "stream-optimized",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompressOptions {
    pub fastq: bool,
    pub fast_mode: bool,
    pub profile: CompressionProfile,
    pub threads: usize,
    pub frame_size_bytes: usize,
    pub keyframe_interval: usize,
    pub cdc: bool,
}

impl CompressOptions {
    pub fn with_profile(mut self, profile: CompressionProfile) -> Self {
        self.profile = profile;
        if matches!(profile, CompressionProfile::MaxCompression) {
            self.fast_mode = false;
        }
        self
    }

    pub fn with_cdc(mut self, cdc: bool) -> Self {
        self.cdc = cdc;
        self
    }

    pub fn profile(&self) -> CompressionProfile {
        self.profile
    }
}

impl Default for CompressOptions {
    fn default() -> Self {
        Self {
            fastq: false,
            fast_mode: false,
            profile: CompressionProfile::MaxCompression,
            threads: 0,
            frame_size_bytes: 256 * 1024,
            keyframe_interval: 8,
            cdc: false,
        }
    }
}

pub(crate) struct EncodedChunkResult {
    pub(crate) frame_bytes: Vec<u8>,
    pub(crate) original_bytes: u64,
    pub(crate) dna_bases: u64,
    pub(crate) original_crc32: u32,
    pub(crate) original_sha256: Vec<u8>,
    pub(crate) sequence_sha256: Vec<u8>,
    pub(crate) frame_version: u32,
    pub(crate) kind: FrameKind,
    pub(crate) has_founder: bool,
    pub(crate) founder_frame_index: u32,
    pub(crate) ontology: Option<OntologicalDeltaSummary>,
    pub(crate) record_sketches: Vec<(u32, Vec<u64>)>,
}

pub(crate) fn build_pool(threads: usize) -> Result<rayon::ThreadPool, StreamError> {
    let n = if threads == 0 {
        std::thread::available_parallelism()
            .map(|p| p.get())
            .unwrap_or(1)
    } else {
        threads
    };
    rayon::ThreadPoolBuilder::new()
        .num_threads(n.max(1))
        .build()
        .map_err(|e| StreamError::Codec(format!("failed to create thread pool: {e}")))
}

pub(crate) fn ontology_from_frame(frame: &[u8], orig_len: u64, crc: u32) -> OntologicalDeltaSummary {
    match v4zip_sys::extract_frame_ontology(frame) {
        Ok(info) => {
            let literals = info.literal_bases.min(info.dna_bases);
            let non_lit = info.dna_bases.saturating_sub(literals);
            OntologicalDeltaSummary {
                total_bases: info.dna_bases,
                literal_bases: literals,
                exact_homology_bases: non_lit,
                approx_homology_bases: 0,
                motif_dictionary_bases: 0,
                hairpin_bases: 0,
                transition_count: info.snp_count,
                transversion_count: 0,
                dictionary_entries: info.dict_entries,
                dna_strategy: u32::from(info.dna_strategy),
                identity_hits: 0,
                reverse_hits: 0,
                complement_hits: 0,
                reverse_complement_hits: 0,
            }
        }
        Err(_) => OntologicalDeltaSummary {
            total_bases: orig_len,
            literal_bases: orig_len,
            dna_strategy: 0,
            transition_count: u64::from(crc == 0),
            ..Default::default()
        },
    }
}

fn to_sys_profile(profile: CompressionProfile) -> v4zip_sys::CompressionProfile {
    match profile {
        CompressionProfile::MaxCompression => v4zip_sys::CompressionProfile::MaxCompression,
        CompressionProfile::StreamOptimized => v4zip_sys::CompressionProfile::StreamOptimized,
    }
}

pub(crate) fn encode_fast_chunk(chunk: &RecordChunk, fastq: bool) -> Result<EncodedChunkResult, StreamError> {
    let frame_bytes = compress_fast_frame(&chunk.bytes, fastq)?;
    let crc = v4proto::crc32(&chunk.bytes);
    let orig_sha = Sha256::digest(&chunk.bytes).to_vec();
    let seq_sha = compute_sequence_sha256(&chunk.bytes, fastq);
    let onto = OntologicalDeltaSummary {
        total_bases: chunk.total_bases,
        literal_bases: chunk.total_bases,
        dna_strategy: 255,
        ..Default::default()
    };
    Ok(EncodedChunkResult {
        frame_bytes,
        original_bytes: chunk.bytes.len() as u64,
        dna_bases: chunk.total_bases,
        original_crc32: crc,
        original_sha256: orig_sha,
        sequence_sha256: seq_sha,
        frame_version: 1,
        kind: FrameKind::FastZstd,
        has_founder: false,
        founder_frame_index: 0,
        ontology: Some(onto),
        record_sketches: sketch_chunk_records(chunk, fastq),
    })
}

pub(crate) fn encode_independent_chunk(
    chunk: &RecordChunk,
    fastq: bool,
    profile: CompressionProfile,
) -> Result<EncodedChunkResult, StreamError> {
    let frame_bytes = v4zip_sys::compress_frame_with_profile(
        &chunk.bytes,
        fastq,
        chunk.fasta_continuation,
        false,
        to_sys_profile(profile),
    )?;
    let crc = v4proto::crc32(&chunk.bytes);
    let orig_sha = Sha256::digest(&chunk.bytes).to_vec();
    let seq_sha = compute_sequence_sha256(&chunk.bytes, fastq);
    let onto = ontology_from_frame(&frame_bytes, chunk.bytes.len() as u64, crc);
    let kind = if profile == CompressionProfile::StreamOptimized {
        FrameKind::StreamOptimized
    } else {
        FrameKind::Independent
    };
    Ok(EncodedChunkResult {
        frame_bytes,
        original_bytes: chunk.bytes.len() as u64,
        dna_bases: onto.total_bases,
        original_crc32: crc,
        original_sha256: orig_sha,
        sequence_sha256: seq_sha,
        frame_version: 5,
        kind,
        has_founder: false,
        founder_frame_index: 0,
        ontology: Some(onto),
        record_sketches: sketch_chunk_records(chunk, fastq),
    })
}

pub(crate) fn encode_founder_group(
    group_start_idx: u32,
    chunks: &[RecordChunk],
    fastq: bool,
    profile: CompressionProfile,
) -> Result<Vec<EncodedChunkResult>, StreamError> {
    let mut out = Vec::with_capacity(chunks.len());
    let (founder_enc, founder_frame) = v4zip_sys::FounderEncoder::new_with_profile(
        &chunks[0].bytes,
        fastq,
        to_sys_profile(profile),
    )?;
    let founder_crc = v4proto::crc32(&chunks[0].bytes);
    let founder_orig_sha = Sha256::digest(&chunks[0].bytes).to_vec();
    let founder_seq_sha = compute_sequence_sha256(&chunks[0].bytes, fastq);
    let founder_onto = ontology_from_frame(&founder_frame, chunks[0].bytes.len() as u64, founder_crc);
    out.push(EncodedChunkResult {
        frame_bytes: founder_frame,
        original_bytes: chunks[0].bytes.len() as u64,
        dna_bases: founder_onto.total_bases,
        original_crc32: founder_crc,
        original_sha256: founder_orig_sha,
        sequence_sha256: founder_seq_sha,
        frame_version: 5,
        kind: FrameKind::FounderKeyframe,
        has_founder: false,
        founder_frame_index: group_start_idx,
        ontology: Some(founder_onto),
        record_sketches: sketch_chunk_records(&chunks[0], fastq),
    });

    for chunk in &chunks[1..] {
        let delta_frame =
            founder_enc.compress_delta(&chunk.bytes, fastq, chunk.fasta_continuation)?;
        let crc = v4proto::crc32(&chunk.bytes);
        let orig_sha = Sha256::digest(&chunk.bytes).to_vec();
        let seq_sha = compute_sequence_sha256(&chunk.bytes, fastq);
        let onto = ontology_from_frame(&delta_frame, chunk.bytes.len() as u64, crc);
        out.push(EncodedChunkResult {
            frame_bytes: delta_frame,
            original_bytes: chunk.bytes.len() as u64,
            dna_bases: onto.total_bases,
            original_crc32: crc,
            original_sha256: orig_sha,
            sequence_sha256: seq_sha,
            frame_version: 5,
            kind: FrameKind::Delta1hop,
            has_founder: true,
            founder_frame_index: group_start_idx,
            ontology: Some(onto),
            record_sketches: sketch_chunk_records(chunk, fastq),
        });
    }
    Ok(out)
}

pub(crate) fn aggregate_ontology(frames: &[FrameEntry]) -> OntologicalDeltaSummary {
    let mut agg = OntologicalDeltaSummary::default();
    for frame in frames {
        if let Some(o) = &frame.ontology {
            agg.total_bases += o.total_bases;
            agg.literal_bases += o.literal_bases;
            agg.exact_homology_bases += o.exact_homology_bases;
            agg.approx_homology_bases += o.approx_homology_bases;
            agg.motif_dictionary_bases += o.motif_dictionary_bases;
            agg.hairpin_bases += o.hairpin_bases;
            agg.transition_count += o.transition_count;
            agg.transversion_count += o.transversion_count;
            agg.dictionary_entries = agg.dictionary_entries.max(o.dictionary_entries);
            agg.dna_strategy = o.dna_strategy;
        }
    }
    agg
}

pub fn compress_stream<R: Read, W: Write>(
    reader: R,
    mut writer: W,
    opts: &CompressOptions,
) -> Result<V4FooterIndex, StreamError> {
    let (chunks, archive_sha256, total_original_bytes) =
        chunk_records_with_mode(reader, opts.fastq, opts.frame_size_bytes, opts.cdc)?;

    let pool = build_pool(opts.threads)?;
    let encoded_frames: Vec<EncodedChunkResult> = if chunks.is_empty() {
        Vec::new()
    } else if opts.fast_mode && opts.profile == CompressionProfile::MaxCompression {
        pool.install(|| {
            chunks
                .par_iter()
                .map(|c| encode_fast_chunk(c, opts.fastq))
                .collect::<Result<Vec<_>, _>>()
        })?
    } else if opts.keyframe_interval <= 1 {
        pool.install(|| {
            chunks
                .par_iter()
                .map(|c| encode_independent_chunk(c, opts.fastq, opts.profile))
                .collect::<Result<Vec<_>, _>>()
        })?
    } else {
        let interval = opts.keyframe_interval;
        let group_slices: Vec<(u32, &[RecordChunk])> = chunks
            .chunks(interval)
            .enumerate()
            .map(|(g, slice)| ((g * interval) as u32, slice))
            .collect();
        let nested = pool.install(|| {
            group_slices
                .par_iter()
                .map(|(start_idx, slice)| {
                    encode_founder_group(*start_idx, slice, opts.fastq, opts.profile)
                })
                .collect::<Result<Vec<_>, _>>()
        })?;
        nested.into_iter().flatten().collect()
    };

    let mut frame_entries = Vec::with_capacity(encoded_frames.len());
    let mut record_entries = Vec::new();
    let mut tag_map: BTreeMap<(String, String), Vec<u32>> = BTreeMap::new();
    let mut byte_offset = 0u64;
    let mut total_dna_bases = 0u64;

    for (idx, (chunk, enc)) in chunks.iter().zip(encoded_frames.iter()).enumerate() {
        writer.write_all(&enc.frame_bytes)?;
        let compressed_bytes = enc.frame_bytes.len() as u64;
        let first_record_index = chunk.first_record_index;
        let record_count = chunk.records.len() as u32;

        frame_entries.push(FrameEntry {
            frame_index: idx as u32,
            byte_offset,
            compressed_bytes,
            original_bytes: enc.original_bytes,
            dna_bases: enc.dna_bases,
            original_crc32: enc.original_crc32,
            frame_version: enc.frame_version,
            kind: enc.kind as i32,
            has_founder: enc.has_founder,
            founder_frame_index: enc.founder_frame_index,
            fasta_continuation: chunk.fasta_continuation,
            first_record_index,
            record_count,
            ontology: enc.ontology.clone(),
            original_sha256: enc.original_sha256.clone(),
            sequence_sha256: enc.sequence_sha256.clone(),
        });

        for rec in &chunk.records {
            record_entries.push(RecordIndexEntry {
                record_index: rec.record_index,
                accession: rec.accession.clone(),
                header: rec.header.clone(),
                first_frame_index: idx as u32,
                frame_span: rec.frame_span,
                offset_in_first_frame: rec.offset_in_frame,
                record_bytes: rec.record_bytes,
                base_count: rec.base_count,
                mate_pair_group: 0,
                mate_role: 0,
                kmer_sketch: rec.kmer_sketch.clone(),
            });
            for (k, v) in &rec.tags {
                tag_map
                    .entry((k.clone(), v.clone()))
                    .or_default()
                    .push(rec.record_index);
            }
        }

        byte_offset += compressed_bytes;
        total_dna_bases += chunk.total_bases;
    }

    let mut rec_pos_map: BTreeMap<u32, usize> = BTreeMap::new();
    for (pos, rec) in record_entries.iter().enumerate() {
        rec_pos_map.insert(rec.record_index, pos);
    }
    for enc in &encoded_frames {
        for (rec_idx, partial) in &enc.record_sketches {
            if let Some(&pos) = rec_pos_map.get(rec_idx) {
                merge_into_sketch(&mut record_entries[pos].kmer_sketch, partial, SKETCH_SIZE);
            }
        }
    }

    let tag_postings = tag_map
        .into_iter()
        .map(|((key, value), record_indices)| TagPosting {
            key,
            value,
            record_indices,
        })
        .collect();

    let archive_ontology = aggregate_ontology(&frame_entries);
    let mut footer = V4FooterIndex {
        schema_version: 1,
        sequence_format: if opts.fastq {
            SequenceFormat::Fastq as i32
        } else {
            SequenceFormat::Fasta as i32
        },
        total_original_bytes,
        total_compressed_frame_bytes: byte_offset,
        total_dna_bases,
        archive_sha256,
        frames: frame_entries,
        records: record_entries,
        tag_postings,
        archive_ontology: Some(archive_ontology),
    };
    canonicalize_footer(&mut footer);
    validate_one_hop_keyframes(&footer)?;

    let footer_and_trailer = encode_footer_with_trailer(&footer, byte_offset);
    writer.write_all(&footer_and_trailer)?;
    writer.flush()?;

    Ok(footer)
}

enum RawFrame {
    Fast(Vec<u8>),
    V4Zip {
        bytes: Vec<u8>,
        persistent_history: bool,
        max_out: usize,
    },
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<usize, StreamError> {
    let mut total = 0usize;
    while total < buf.len() {
        let n = reader.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

fn decode_independent_batch(
    pool: &rayon::ThreadPool,
    batch: Vec<RawFrame>,
) -> Result<Vec<Vec<u8>>, StreamError> {
    if batch.is_empty() {
        return Ok(Vec::new());
    }
    pool.install(|| {
        batch
            .into_par_iter()
            .map(|frame| match frame {
                RawFrame::Fast(bytes) => decompress_fast_frame(&bytes, usize::MAX),
                RawFrame::V4Zip { bytes, max_out, .. } => {
                    v4zip_sys::decompress_frame(&bytes, max_out).map_err(StreamError::from)
                }
            })
            .collect::<Result<Vec<_>, _>>()
    })
}

fn decode_delta_batch(
    pool: &rayon::ThreadPool,
    founder_bytes: &[u8],
    deltas: Vec<(Vec<u8>, usize)>,
) -> Result<Vec<Vec<u8>>, StreamError> {
    if deltas.is_empty() {
        return Ok(Vec::new());
    }
    pool.install(|| {
        deltas
            .into_par_iter()
            .map(|(delta, max_out)| {
                v4zip_sys::decompress_frame_with_founder(founder_bytes, &delta, max_out)
                    .map_err(StreamError::from)
            })
            .collect::<Result<Vec<_>, _>>()
    })
}

pub fn decompress_stream<R: Read, W: Write>(
    mut reader: R,
    mut writer: W,
    threads: usize,
    max_output: usize,
) -> Result<Vec<u8>, StreamError> {
    let pool = build_pool(threads)?;
    let batch_cap = (pool.current_num_threads() * 4).max(4);

    let mut hasher = Sha256::new();
    let mut written_total = 0usize;
    let mut frames_bytes_total = 0u64;

    let mut pending_indep: Vec<RawFrame> = Vec::new();
    let mut active_founder: Option<Vec<u8>> = None;
    let mut pending_deltas: Vec<(Vec<u8>, usize)> = Vec::new();

    let flush_indep = |pending: &mut Vec<RawFrame>,
                       writer: &mut W,
                       hasher: &mut Sha256,
                       written_total: &mut usize|
     -> Result<(), StreamError> {
        let taken = std::mem::take(pending);
        for chunk in decode_independent_batch(&pool, taken)? {
            if *written_total + chunk.len() > max_output {
                return Err(StreamError::Format("output exceeds max_output".to_string()));
            }
            writer.write_all(&chunk)?;
            hasher.update(&chunk);
            *written_total += chunk.len();
        }
        Ok(())
    };

    let flush_deltas = |founder: &mut Option<Vec<u8>>,
                        deltas: &mut Vec<(Vec<u8>, usize)>,
                        writer: &mut W,
                        hasher: &mut Sha256,
                        written_total: &mut usize|
     -> Result<(), StreamError> {
        if deltas.is_empty() {
            return Ok(());
        }
        let f_bytes = founder
            .take()
            .ok_or_else(|| StreamError::Format("delta frame without active founder".to_string()))?;
        let taken = std::mem::take(deltas);
        for chunk in decode_delta_batch(&pool, &f_bytes, taken)? {
            if *written_total + chunk.len() > max_output {
                return Err(StreamError::Format("output exceeds max_output".to_string()));
            }
            writer.write_all(&chunk)?;
            hasher.update(&chunk);
            *written_total += chunk.len();
        }
        Ok(())
    };

    loop {
        let mut magic = [0u8; 8];
        let got = read_exact_or_eof(&mut reader, &mut magic)?;
        if got == 0 {
            break;
        }
        if got < 8 {
            return Err(StreamError::Format("truncated frame or footer tail".to_string()));
        }

        if magic == FAST_MAGIC {
            flush_deltas(
                &mut active_founder,
                &mut pending_deltas,
                &mut writer,
                &mut hasher,
                &mut written_total,
            )?;
            let mut hdr_buf = [0u8; FAST_HEADER_BYTES];
            hdr_buf[0..8].copy_from_slice(&magic);
            let rest = read_exact_or_eof(&mut reader, &mut hdr_buf[8..])?;
            if rest != FAST_HEADER_BYTES - 8 {
                return Err(StreamError::Format("truncated V4ZFAST1 header".to_string()));
            }
            let info = inspect_fast_frame_header(&hdr_buf)?;
            let total_len = usize::try_from(info.compressed_frame_bytes)
                .map_err(|_| StreamError::Format("fast frame size overflow".to_string()))?;
            let orig_len = usize::try_from(info.original_bytes)
                .map_err(|_| StreamError::Format("fast frame original size overflow".to_string()))?;
            if written_total.saturating_add(orig_len) > max_output {
                return Err(StreamError::Format("output exceeds max_output".to_string()));
            }
            let mut frame = vec![0u8; total_len];
            frame[0..FAST_HEADER_BYTES].copy_from_slice(&hdr_buf);
            let payload_read = read_exact_or_eof(&mut reader, &mut frame[FAST_HEADER_BYTES..])?;
            if payload_read != total_len - FAST_HEADER_BYTES {
                return Err(StreamError::Format("truncated V4ZFAST1 payload".to_string()));
            }
            frames_bytes_total += info.compressed_frame_bytes;
            pending_indep.push(RawFrame::Fast(frame));
            if pending_indep.len() >= batch_cap {
                flush_indep(
                    &mut pending_indep,
                    &mut writer,
                    &mut hasher,
                    &mut written_total,
                )?;
            }
        } else if magic == V4ZIP_MAGIC {
            let mut hdr_buf = vec![0u8; v4zip_sys::MAX_ARCHIVE_HEADER_BYTES];
            hdr_buf[0..8].copy_from_slice(&magic);
            let ver_bytes_read = read_exact_or_eof(&mut reader, &mut hdr_buf[8..12])?;
            if ver_bytes_read != 4 {
                return Err(StreamError::Format("truncated V4ZIPNEW version".to_string()));
            }
            let ver = u32::from_le_bytes([hdr_buf[8], hdr_buf[9], hdr_buf[10], hdr_buf[11]]);
            let hdr_len = if ver == 1 {
                96
            } else {
                v4zip_sys::MAX_ARCHIVE_HEADER_BYTES
            };
            let hdr_rest = read_exact_or_eof(&mut reader, &mut hdr_buf[12..hdr_len])?;
            if hdr_rest != hdr_len - 12 {
                return Err(StreamError::Format("truncated V4ZIPNEW header".to_string()));
            }
            let info = v4zip_sys::inspect_frame_header(&hdr_buf[..hdr_len])?;
            let total_len = usize::try_from(info.compressed_frame_bytes)
                .map_err(|_| StreamError::Format("frame size overflow".to_string()))?;
            let orig_len = usize::try_from(info.original_bytes)
                .map_err(|_| StreamError::Format("original size overflow".to_string()))?;
            if total_len < hdr_len {
                return Err(StreamError::Format("invalid compressed_frame_bytes".to_string()));
            }
            let mut frame = vec![0u8; total_len];
            frame[0..hdr_len].copy_from_slice(&hdr_buf[..hdr_len]);
            let body_read = read_exact_or_eof(&mut reader, &mut frame[hdr_len..])?;
            if body_read != total_len - hdr_len {
                return Err(StreamError::Format("truncated V4ZIPNEW frame body".to_string()));
            }
            frames_bytes_total += info.compressed_frame_bytes;

            if info.persistent_history {
                if active_founder.is_none() {
                    let last_indep = pending_indep.pop().ok_or_else(|| {
                        StreamError::Format(
                            "1-hop delta frame encountered without preceding founder frame".to_string(),
                        )
                    })?;
                    flush_indep(
                        &mut pending_indep,
                        &mut writer,
                        &mut hasher,
                        &mut written_total,
                    )?;
                    match last_indep {
                        RawFrame::V4Zip {
                            bytes,
                            persistent_history: false,
                            max_out,
                        } => {
                            let decoded_founder = v4zip_sys::decompress_frame(&bytes, max_out)?;
                            if written_total + decoded_founder.len() > max_output {
                                return Err(StreamError::Format("output exceeds max_output".to_string()));
                            }
                            writer.write_all(&decoded_founder)?;
                            hasher.update(&decoded_founder);
                            written_total += decoded_founder.len();
                            active_founder = Some(bytes);
                        }
                        _ => {
                            return Err(StreamError::Format(
                                "invalid founder frame preceding delta frame".to_string(),
                            ));
                        }
                    }
                }
                pending_deltas.push((frame, orig_len));
                if pending_deltas.len() >= batch_cap {
                    let f_ref = active_founder.as_deref().unwrap();
                    let taken = std::mem::take(&mut pending_deltas);
                    for chunk in decode_delta_batch(&pool, f_ref, taken)? {
                        if written_total + chunk.len() > max_output {
                            return Err(StreamError::Format("output exceeds max_output".to_string()));
                        }
                        writer.write_all(&chunk)?;
                        hasher.update(&chunk);
                        written_total += chunk.len();
                    }
                }
            } else {
                flush_deltas(
                    &mut active_founder,
                    &mut pending_deltas,
                    &mut writer,
                    &mut hasher,
                    &mut written_total,
                )?;
                pending_indep.push(RawFrame::V4Zip {
                    bytes: frame,
                    persistent_history: false,
                    max_out: orig_len,
                });
                if pending_indep.len() >= batch_cap {
                    let keep_last = pending_indep.pop();
                    flush_indep(
                        &mut pending_indep,
                        &mut writer,
                        &mut hasher,
                        &mut written_total,
                    )?;
                    if let Some(last) = keep_last {
                        pending_indep.push(last);
                    }
                }
            }
        } else {
            let mut tail = Vec::with_capacity(256);
            tail.extend_from_slice(&magic);
            reader.read_to_end(&mut tail)?;
            if tail.len() < FOOTER_TRAILER_BYTES {
                return Err(StreamError::Format("invalid trailing data in archive".to_string()));
            }
            let trailer = FooterTrailer::decode_from_tail(&tail)?;
            if &tail[tail.len() - 4..] != &FOOTER_MAGIC
                || trailer.footer_offset != frames_bytes_total
            {
                return Err(StreamError::Footer(FooterError::InvalidFooterOffset));
            }
            let footer_slice = &tail[..tail.len() - FOOTER_TRAILER_BYTES];
            let footer = decode_footer_from_slice(footer_slice, &trailer)?;
            validate_one_hop_keyframes(&footer)?;
            break;
        }
    }

    flush_deltas(
        &mut active_founder,
        &mut pending_deltas,
        &mut writer,
        &mut hasher,
        &mut written_total,
    )?;
    flush_indep(
        &mut pending_indep,
        &mut writer,
        &mut hasher,
        &mut written_total,
    )?;
    writer.flush()?;

    Ok(hasher.finalize().to_vec())
}
