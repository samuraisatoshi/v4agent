use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::{Arc, Mutex};

use v4proto::container::v1::{FrameEntry, FrameKind, RecordIndexEntry, SequenceFormat, V4FooterIndex};
use v4proto::{
    decode_footer_from_slice, validate_one_hop_keyframes, FooterTrailer, FOOTER_TRAILER_BYTES,
};

use crate::error::StreamError;
use crate::fast::decompress_fast_frame;
use crate::region::{
    extract_fasta_subsequence, extract_fastq_subsequence, resolve_region_frames, GenomicRegion,
    ResolvedRegionFrames,
};

const MAX_CACHED_DECODED_FOUNDERS: usize = 32;

pub trait ByteRangeSource {
    fn total_len(&self) -> Result<u64, StreamError>;
    fn read_range(&self, offset: u64, len: u64) -> Result<Vec<u8>, StreamError>;
}

pub struct FileRangeSource {
    file: Mutex<File>,
    total_len: u64,
}

impl FileRangeSource {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self, StreamError> {
        let file = File::open(path)?;
        let total_len = file.metadata()?.len();
        Ok(Self {
            file: Mutex::new(file),
            total_len,
        })
    }
}

impl ByteRangeSource for FileRangeSource {
    fn total_len(&self) -> Result<u64, StreamError> {
        Ok(self.total_len)
    }

    fn read_range(&self, offset: u64, len: u64) -> Result<Vec<u8>, StreamError> {
        let end = offset
            .checked_add(len)
            .ok_or_else(|| StreamError::InvalidArgument("range overflow".to_string()))?;
        if end > self.total_len {
            return Err(StreamError::InvalidArgument(
                "range exceeds file length".to_string(),
            ));
        }
        let need = usize::try_from(len)
            .map_err(|_| StreamError::InvalidArgument("range exceeds platform size".to_string()))?;
        let mut buf = vec![0u8; need];
        let mut guard = self
            .file
            .lock()
            .map_err(|_| StreamError::Io(std::io::Error::other("file mutex poisoned")))?;
        guard.seek(SeekFrom::Start(offset))?;
        guard.read_exact(&mut buf)?;
        Ok(buf)
    }
}

pub struct MemoryRangeSource {
    data: Vec<u8>,
}

impl MemoryRangeSource {
    pub fn new(data: Vec<u8>) -> Self {
        Self { data }
    }
}

impl ByteRangeSource for MemoryRangeSource {
    fn total_len(&self) -> Result<u64, StreamError> {
        Ok(self.data.len() as u64)
    }

    fn read_range(&self, offset: u64, len: u64) -> Result<Vec<u8>, StreamError> {
        let start = usize::try_from(offset)
            .map_err(|_| StreamError::InvalidArgument("offset overflow".to_string()))?;
        let need = usize::try_from(len)
            .map_err(|_| StreamError::InvalidArgument("length overflow".to_string()))?;
        let end = start
            .checked_add(need)
            .ok_or_else(|| StreamError::InvalidArgument("range overflow".to_string()))?;
        if end > self.data.len() {
            return Err(StreamError::InvalidArgument(
                "range exceeds buffer length".to_string(),
            ));
        }
        Ok(self.data[start..end].to_vec())
    }
}

pub struct IndexedArchive<S: ByteRangeSource> {
    source: S,
    trailer: FooterTrailer,
    footer: V4FooterIndex,
    decoded_founders: Mutex<BTreeMap<u32, Arc<v4zip_sys::DecodedFounder>>>,
}

impl<S: ByteRangeSource> IndexedArchive<S> {
    pub fn open(source: S) -> Result<Self, StreamError> {
        let total_len = source.total_len()?;
        let trailer_len = FOOTER_TRAILER_BYTES as u64;
        if total_len < trailer_len {
            return Err(StreamError::Footer(v4proto::FooterError::TruncatedTrailer));
        }
        let trailer_offset = total_len - trailer_len;
        let tail = source.read_range(trailer_offset, trailer_len)?;
        let trailer = FooterTrailer::decode(&tail)?;
        if trailer.footer_offset > trailer_offset {
            return Err(StreamError::Footer(
                v4proto::FooterError::InvalidFooterOffset,
            ));
        }
        let footer_len = trailer_offset - trailer.footer_offset;
        let footer_bytes = source.read_range(trailer.footer_offset, footer_len)?;
        let footer = decode_footer_from_slice(&footer_bytes, &trailer)?;
        validate_one_hop_keyframes(&footer)?;
        Ok(Self {
            source,
            trailer,
            footer,
            decoded_founders: Mutex::new(BTreeMap::new()),
        })
    }

    pub fn source(&self) -> &S {
        &self.source
    }

    pub fn trailer(&self) -> FooterTrailer {
        self.trailer
    }

    pub fn footer(&self) -> &V4FooterIndex {
        &self.footer
    }

    pub fn query_by_accession(&self, accession: &str) -> Vec<&RecordIndexEntry> {
        self.footer
            .records
            .iter()
            .filter(|r| r.accession == accession)
            .collect()
    }

    pub fn query_by_tag(&self, key: &str, value: &str) -> Vec<&RecordIndexEntry> {
        let idx_res = self
            .footer
            .tag_postings
            .binary_search_by(|p| p.key.cmp(&key.to_string()).then_with(|| p.value.cmp(&value.to_string())));
        let Ok(pos) = idx_res else {
            return Vec::new();
        };
        let posting = &self.footer.tag_postings[pos];
        let mut out = Vec::with_capacity(posting.record_indices.len());
        for &rec_idx in &posting.record_indices {
            if let Ok(rpos) = self
                .footer
                .records
                .binary_search_by_key(&rec_idx, |r| r.record_index)
            {
                out.push(&self.footer.records[rpos]);
            }
        }
        out
    }

    fn find_frame(&self, frame_index: u32) -> Result<&FrameEntry, StreamError> {
        self.footer
            .frames
            .binary_search_by_key(&frame_index, |f| f.frame_index)
            .map(|pos| &self.footer.frames[pos])
            .map_err(|_| StreamError::NotFound(format!("frame {frame_index} not found")))
    }

    fn find_record(&self, record_index: u32) -> Result<&RecordIndexEntry, StreamError> {
        self.footer
            .records
            .binary_search_by_key(&record_index, |r| r.record_index)
            .map(|pos| &self.footer.records[pos])
            .map_err(|_| StreamError::NotFound(format!("record {record_index} not found")))
    }

    fn get_or_decode_founder(&self, f_idx: u32) -> Result<Arc<v4zip_sys::DecodedFounder>, StreamError> {
        {
            let guard = self
                .decoded_founders
                .lock()
                .map_err(|_| StreamError::Codec("decoded founder cache poisoned".to_string()))?;
            if let Some(cached) = guard.get(&f_idx) {
                return Ok(Arc::clone(cached));
            }
        }
        let f_entry = self.find_frame(f_idx)?;
        let f_bytes = self
            .source
            .read_range(f_entry.byte_offset, f_entry.compressed_bytes)?;
        let f_max_out = usize::try_from(f_entry.original_bytes)
            .map_err(|_| StreamError::Format("founder original_bytes overflow".to_string()))?;
        let (decoded_founder, _) = v4zip_sys::DecodedFounder::decode(&f_bytes, f_max_out)?;
        let arc = Arc::new(decoded_founder);
        let mut guard = self
            .decoded_founders
            .lock()
            .map_err(|_| StreamError::Codec("decoded founder cache poisoned".to_string()))?;
        if guard.len() >= MAX_CACHED_DECODED_FOUNDERS {
            if let Some(&first_key) = guard.keys().next() {
                guard.remove(&first_key);
            }
        }
        guard.insert(f_idx, Arc::clone(&arc));
        Ok(arc)
    }

    fn decode_frame_with_founder_cache(
        &self,
        frame_idx: u32,
        _raw_founders: &mut BTreeMap<u32, Vec<u8>>,
    ) -> Result<Vec<u8>, StreamError> {
        let frame_entry = self.find_frame(frame_idx)?;
        let target_bytes = self
            .source
            .read_range(frame_entry.byte_offset, frame_entry.compressed_bytes)?;
        let max_out = usize::try_from(frame_entry.original_bytes)
            .map_err(|_| StreamError::Format("frame original_bytes overflow".to_string()))?;

        if frame_entry.kind == FrameKind::StreamOptimized as i32 {
            v4zip_sys::decompress_frame(&target_bytes, max_out).map_err(StreamError::from)
        } else if frame_entry.kind == FrameKind::FastZstd as i32 {
            decompress_fast_frame(&target_bytes, max_out)
        } else if frame_entry.has_founder {
            let founder = self.get_or_decode_founder(frame_entry.founder_frame_index)?;
            founder
                .decompress_delta(&target_bytes, max_out)
                .map_err(StreamError::from)
        } else if frame_entry.kind == FrameKind::FounderKeyframe as i32 {
            let (decoded_founder, restored) =
                v4zip_sys::DecodedFounder::decode(&target_bytes, max_out)?;
            let mut guard = self
                .decoded_founders
                .lock()
                .map_err(|_| StreamError::Codec("decoded founder cache poisoned".to_string()))?;
            if guard.len() >= MAX_CACHED_DECODED_FOUNDERS {
                if let Some(&first_key) = guard.keys().next() {
                    guard.remove(&first_key);
                }
            }
            guard.insert(frame_idx, Arc::new(decoded_founder));
            Ok(restored)
        } else {
            v4zip_sys::decompress_frame(&target_bytes, max_out).map_err(StreamError::from)
        }
    }

    pub fn extract_frame(&self, frame_index: u32) -> Result<Vec<u8>, StreamError> {
        let mut raw_founders: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        self.decode_frame_with_founder_cache(frame_index, &mut raw_founders)
    }

    pub fn extract_frames(&self, frame_indices: &[u32]) -> Result<Vec<Vec<u8>>, StreamError> {
        let mut raw_founders: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        let mut out = Vec::with_capacity(frame_indices.len());
        for &frame_idx in frame_indices {
            out.push(self.decode_frame_with_founder_cache(frame_idx, &mut raw_founders)?);
        }
        Ok(out)
    }

    pub fn extract_record(&self, record_index: u32) -> Result<Vec<u8>, StreamError> {
        self.extract_records(&[record_index])
    }

    pub fn extract_records(&self, record_indices: &[u32]) -> Result<Vec<u8>, StreamError> {
        let mut raw_founders: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        let mut decoded_frames: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        let mut out = Vec::new();

        for &rec_idx in record_indices {
            let rec = self.find_record(rec_idx)?;
            let span = rec.frame_span.max(1);
            let mut assembled = Vec::with_capacity(rec.record_bytes as usize);

            for delta_idx in 0..span {
                let frame_idx = rec.first_frame_index + delta_idx;
                if !decoded_frames.contains_key(&frame_idx) {
                    let decoded =
                        self.decode_frame_with_founder_cache(frame_idx, &mut raw_founders)?;
                    decoded_frames.insert(frame_idx, decoded);
                }

                let frame_data = decoded_frames.get(&frame_idx).unwrap();
                let start = if delta_idx == 0 {
                    usize::try_from(rec.offset_in_first_frame).map_err(|_| {
                        StreamError::Format("record offset overflow".to_string())
                    })?
                } else {
                    0
                };
                if start > frame_data.len() {
                    return Err(StreamError::Format(
                        "record offset exceeds decoded frame".to_string(),
                    ));
                }
                let remaining = (rec.record_bytes as usize).saturating_sub(assembled.len());
                let take = remaining.min(frame_data.len() - start);
                assembled.extend_from_slice(&frame_data[start..start + take]);
            }

            if assembled.len() != rec.record_bytes as usize {
                return Err(StreamError::Format(format!(
                    "extracted record {rec_idx} size mismatch"
                )));
            }
            out.extend_from_slice(&assembled);
        }

        Ok(out)
    }

    pub fn resolve_region(
        &self,
        region: &GenomicRegion,
    ) -> Result<ResolvedRegionFrames, StreamError> {
        resolve_region_frames(&self.footer, region)
    }

    pub fn extract_region(&self, region: &GenomicRegion) -> Result<Vec<u8>, StreamError> {
        let resolved = resolve_region_frames(&self.footer, region)?;
        let rec = self.find_record(resolved.record_index)?;
        let mut raw_founders: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        let mut payloads = Vec::with_capacity(resolved.frame_indices.len());
        for &f_idx in &resolved.frame_indices {
            let data = self.decode_frame_with_founder_cache(f_idx, &mut raw_founders)?;
            payloads.push((f_idx, data));
        }
        if self.footer.sequence_format == SequenceFormat::Fastq as i32 {
            let Some((_, first_data)) = payloads.first() else {
                return Err(StreamError::Format("no frames selected for FASTQ region".to_string()));
            };
            extract_fastq_subsequence(first_data, rec, resolved.start_base, resolved.end_base)
        } else {
            extract_fasta_subsequence(
                &payloads,
                rec,
                resolved.first_selected_frame_base_offset,
                resolved.start_base,
                resolved.end_base,
            )
        }
    }

    pub fn extract_regions(&self, regions: &[GenomicRegion]) -> Result<Vec<u8>, StreamError> {
        let mut raw_founders: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        let mut decoded_cache: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
        let mut out = Vec::new();
        for region in regions {
            let resolved = resolve_region_frames(&self.footer, region)?;
            let rec = self.find_record(resolved.record_index)?;
            let mut payloads = Vec::with_capacity(resolved.frame_indices.len());
            for &f_idx in &resolved.frame_indices {
                if !decoded_cache.contains_key(&f_idx) {
                    let data = self.decode_frame_with_founder_cache(f_idx, &mut raw_founders)?;
                    decoded_cache.insert(f_idx, data);
                }
                payloads.push((f_idx, decoded_cache.get(&f_idx).unwrap().clone()));
            }
            let sliced = if self.footer.sequence_format == SequenceFormat::Fastq as i32 {
                let Some((_, first_data)) = payloads.first() else {
                    return Err(StreamError::Format(
                        "no frames selected for FASTQ region".to_string(),
                    ));
                };
                extract_fastq_subsequence(first_data, rec, resolved.start_base, resolved.end_base)?
            } else {
                extract_fasta_subsequence(
                    &payloads,
                    rec,
                    resolved.first_selected_frame_base_offset,
                    resolved.start_base,
                    resolved.end_base,
                )?
            };
            out.extend_from_slice(&sliced);
        }
        Ok(out)
    }
}
