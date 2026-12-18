use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;

use v4proto::container::v1::{FrameEntry, FrameKind, RecordIndexEntry, V4FooterIndex};
use v4proto::{
    decode_footer_from_slice, validate_one_hop_keyframes, FooterTrailer, FOOTER_TRAILER_BYTES,
};

use crate::error::StreamError;
use crate::fast::decompress_fast_frame;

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
                    let frame_entry = self.find_frame(frame_idx)?;
                    let target_bytes = self
                        .source
                        .read_range(frame_entry.byte_offset, frame_entry.compressed_bytes)?;
                    let max_out = usize::try_from(frame_entry.original_bytes).map_err(|_| {
                        StreamError::Format("frame original_bytes overflow".to_string())
                    })?;

                    let decoded = if frame_entry.kind == FrameKind::FastZstd as i32 {
                        decompress_fast_frame(&target_bytes, max_out)?
                    } else if frame_entry.has_founder {
                        let f_idx = frame_entry.founder_frame_index;
                        if !raw_founders.contains_key(&f_idx) {
                            let f_entry = self.find_frame(f_idx)?;
                            let f_bytes = self
                                .source
                                .read_range(f_entry.byte_offset, f_entry.compressed_bytes)?;
                            raw_founders.insert(f_idx, f_bytes);
                        }
                        let f_bytes = raw_founders.get(&f_idx).unwrap();
                        v4zip_sys::decompress_frame_with_founder(f_bytes, &target_bytes, max_out)?
                    } else {
                        v4zip_sys::decompress_frame(&target_bytes, max_out)?
                    };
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
}
