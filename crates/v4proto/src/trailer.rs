use std::collections::BTreeMap;
use std::fmt;

use prost::Message;

use crate::container::v1::{FrameEntry, FrameKind, V4FooterIndex};
use crate::deterministic::canonicalize_footer;

pub const FOOTER_MAGIC: [u8; 4] = *b"V4IX";
pub const FOOTER_TRAILER_BYTES: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FooterTrailer {
    pub footer_offset: u64,
    pub footer_crc32: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FooterError {
    TruncatedTrailer,
    InvalidMagic,
    InvalidFooterOffset,
    FooterCrcMismatch { expected: u32, actual: u32 },
    ChunkCrcMismatch { expected: u32, actual: u32 },
    DecodeFailed(String),
    MultiHopKeyframe { frame_index: u32, founder_frame_index: u32 },
    InvalidFounderReference { frame_index: u32, founder_frame_index: u32 },
}

impl fmt::Display for FooterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedTrailer => write!(f, "truncated 16-byte footer trailer"),
            Self::InvalidMagic => write!(f, "invalid footer trailer magic (expected V4IX)"),
            Self::InvalidFooterOffset => write!(f, "footer offset is outside valid archive bounds"),
            Self::FooterCrcMismatch { expected, actual } => {
                write!(f, "footer crc32 mismatch: expected {expected:#010x}, actual {actual:#010x}")
            }
            Self::ChunkCrcMismatch { expected, actual } => {
                write!(f, "chunk crc32 mismatch: expected {expected:#010x}, actual {actual:#010x}")
            }
            Self::DecodeFailed(msg) => write!(f, "protobuf decode failed: {msg}"),
            Self::MultiHopKeyframe {
                frame_index,
                founder_frame_index,
            } => write!(
                f,
                "frame {frame_index} references founder {founder_frame_index} which itself has a founder"
            ),
            Self::InvalidFounderReference {
                frame_index,
                founder_frame_index,
            } => write!(
                f,
                "frame {frame_index} has invalid founder reference {founder_frame_index}"
            ),
        }
    }
}

impl std::error::Error for FooterError {}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = i as u32;
        let mut j = 0;
        while j < 8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320u32 & mask);
            j += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        let idx = ((crc ^ u32::from(byte)) & 0xff) as usize;
        crc = CRC32_TABLE[idx] ^ (crc >> 8);
    }
    crc ^ 0xffff_ffffu32
}

impl FooterTrailer {
    pub fn encode(&self) -> [u8; FOOTER_TRAILER_BYTES] {
        let mut out = [0u8; FOOTER_TRAILER_BYTES];
        out[0..8].copy_from_slice(&self.footer_offset.to_le_bytes());
        out[8..12].copy_from_slice(&self.footer_crc32.to_le_bytes());
        out[12..16].copy_from_slice(&FOOTER_MAGIC);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, FooterError> {
        if bytes.len() != FOOTER_TRAILER_BYTES {
            return Err(FooterError::TruncatedTrailer);
        }
        if bytes[12..16] != FOOTER_MAGIC {
            return Err(FooterError::InvalidMagic);
        }
        let mut offset_bytes = [0u8; 8];
        offset_bytes.copy_from_slice(&bytes[0..8]);
        let mut crc_bytes = [0u8; 4];
        crc_bytes.copy_from_slice(&bytes[8..12]);
        Ok(Self {
            footer_offset: u64::from_le_bytes(offset_bytes),
            footer_crc32: u32::from_le_bytes(crc_bytes),
        })
    }

    pub fn decode_from_tail(archive_bytes: &[u8]) -> Result<Self, FooterError> {
        if archive_bytes.len() < FOOTER_TRAILER_BYTES {
            return Err(FooterError::TruncatedTrailer);
        }
        let tail_start = archive_bytes.len() - FOOTER_TRAILER_BYTES;
        Self::decode(&archive_bytes[tail_start..])
    }
}

pub fn encode_footer_with_trailer(footer: &V4FooterIndex, footer_offset: u64) -> Vec<u8> {
    let mut canonical = footer.clone();
    canonicalize_footer(&mut canonical);
    let mut out = canonical.encode_to_vec();
    let trailer = FooterTrailer {
        footer_offset,
        footer_crc32: crc32(&out),
    };
    out.extend_from_slice(&trailer.encode());
    out
}

pub fn decode_footer_from_slice(
    footer_bytes: &[u8],
    trailer: &FooterTrailer,
) -> Result<V4FooterIndex, FooterError> {
    let actual_crc = crc32(footer_bytes);
    if actual_crc != trailer.footer_crc32 {
        return Err(FooterError::FooterCrcMismatch {
            expected: trailer.footer_crc32,
            actual: actual_crc,
        });
    }
    V4FooterIndex::decode(footer_bytes).map_err(|e| FooterError::DecodeFailed(e.to_string()))
}

pub fn read_footer_from_archive(
    archive_bytes: &[u8],
) -> Result<(FooterTrailer, V4FooterIndex), FooterError> {
    let trailer = FooterTrailer::decode_from_tail(archive_bytes)?;
    let trailer_start = archive_bytes.len() - FOOTER_TRAILER_BYTES;
    let footer_offset =
        usize::try_from(trailer.footer_offset).map_err(|_| FooterError::InvalidFooterOffset)?;
    if footer_offset > trailer_start {
        return Err(FooterError::InvalidFooterOffset);
    }
    let footer_bytes = &archive_bytes[footer_offset..trailer_start];
    let footer = decode_footer_from_slice(footer_bytes, &trailer)?;
    Ok((trailer, footer))
}

pub fn validate_one_hop_keyframes(footer: &V4FooterIndex) -> Result<(), FooterError> {
    let mut by_index: BTreeMap<u32, &FrameEntry> = BTreeMap::new();
    for frame in &footer.frames {
        if by_index.insert(frame.frame_index, frame).is_some() {
            return Err(FooterError::InvalidFounderReference {
                frame_index: frame.frame_index,
                founder_frame_index: frame.founder_frame_index,
            });
        }
    }

    for frame in &footer.frames {
        if frame.has_founder {
            if frame.founder_frame_index >= frame.frame_index {
                return Err(FooterError::InvalidFounderReference {
                    frame_index: frame.frame_index,
                    founder_frame_index: frame.founder_frame_index,
                });
            }
            let Some(founder) = by_index.get(&frame.founder_frame_index) else {
                return Err(FooterError::InvalidFounderReference {
                    frame_index: frame.frame_index,
                    founder_frame_index: frame.founder_frame_index,
                });
            };
            if founder.has_founder {
                return Err(FooterError::MultiHopKeyframe {
                    frame_index: frame.frame_index,
                    founder_frame_index: frame.founder_frame_index,
                });
            }
            if founder.kind != FrameKind::FounderKeyframe as i32 {
                return Err(FooterError::InvalidFounderReference {
                    frame_index: frame.frame_index,
                    founder_frame_index: frame.founder_frame_index,
                });
            }
        } else if frame.kind == FrameKind::Delta1hop as i32 {
            return Err(FooterError::InvalidFounderReference {
                frame_index: frame.frame_index,
                founder_frame_index: frame.founder_frame_index,
            });
        }
    }

    Ok(())
}
