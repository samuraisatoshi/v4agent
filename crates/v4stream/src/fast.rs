use crate::error::StreamError;

pub const FAST_MAGIC: [u8; 8] = *b"V4ZFAST1";
pub const FAST_HEADER_BYTES: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastFrameHeaderInfo {
    pub fastq: bool,
    pub original_bytes: u64,
    pub compressed_payload_bytes: u64,
    pub compressed_frame_bytes: u64,
    pub original_crc32: u32,
}

pub fn inspect_fast_frame_header(data: &[u8]) -> Result<FastFrameHeaderInfo, StreamError> {
    if data.len() < FAST_HEADER_BYTES {
        return Err(StreamError::Format("truncated V4ZFAST1 header".to_string()));
    }
    if data[0..8] != FAST_MAGIC {
        return Err(StreamError::Format("invalid V4ZFAST1 magic".to_string()));
    }
    let flags = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
    if flags > 1 {
        return Err(StreamError::Format("unsupported V4ZFAST1 flags".to_string()));
    }
    let original_bytes = u64::from_le_bytes([
        data[12], data[13], data[14], data[15], data[16], data[17], data[18], data[19],
    ]);
    let compressed_payload_bytes = u64::from_le_bytes([
        data[20], data[21], data[22], data[23], data[24], data[25], data[26], data[27],
    ]);
    let original_crc32 = u32::from_le_bytes([data[28], data[29], data[30], data[31]]);
    let compressed_frame_bytes = (FAST_HEADER_BYTES as u64)
        .checked_add(compressed_payload_bytes)
        .ok_or_else(|| StreamError::Format("fast frame size overflow".to_string()))?;

    Ok(FastFrameHeaderInfo {
        fastq: flags != 0,
        original_bytes,
        compressed_payload_bytes,
        compressed_frame_bytes,
        original_crc32,
    })
}

pub fn compress_fast_frame(input: &[u8], fastq: bool) -> Result<Vec<u8>, StreamError> {
    let payload = if input.is_empty() {
        Vec::new()
    } else {
        zstd::bulk::compress(input, 1).map_err(|e| StreamError::Codec(e.to_string()))?
    };
    let mut out = Vec::with_capacity(FAST_HEADER_BYTES + payload.len());
    out.extend_from_slice(&FAST_MAGIC);
    out.extend_from_slice(&(u32::from(fastq)).to_le_bytes());
    out.extend_from_slice(&(input.len() as u64).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u64).to_le_bytes());
    out.extend_from_slice(&v4proto::crc32(input).to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

pub fn decompress_fast_frame(frame: &[u8], max_output: usize) -> Result<Vec<u8>, StreamError> {
    let hdr = inspect_fast_frame_header(frame)?;
    let orig_len = usize::try_from(hdr.original_bytes)
        .map_err(|_| StreamError::Format("fast frame output exceeds platform size".to_string()))?;
    if orig_len > max_output {
        return Err(StreamError::Format("fast frame exceeds max_output limit".to_string()));
    }
    let total_len = usize::try_from(hdr.compressed_frame_bytes)
        .map_err(|_| StreamError::Format("fast frame length overflow".to_string()))?;
    if frame.len() != total_len {
        return Err(StreamError::Format("fast frame length mismatch".to_string()));
    }
    let out = if orig_len == 0 {
        if hdr.compressed_payload_bytes != 0 {
            return Err(StreamError::Format("nonzero payload for empty fast frame".to_string()));
        }
        Vec::new()
    } else {
        zstd::bulk::decompress(&frame[FAST_HEADER_BYTES..], orig_len)
            .map_err(|e| StreamError::Codec(e.to_string()))?
    };
    if out.len() != orig_len {
        return Err(StreamError::Codec("fast frame decompressed length mismatch".to_string()));
    }
    let actual_crc = v4proto::crc32(&out);
    if actual_crc != hdr.original_crc32 {
        return Err(StreamError::Codec(format!(
            "fast frame crc32 mismatch: expected {:#010x}, actual {:#010x}",
            hdr.original_crc32, actual_crc
        )));
    }
    Ok(out)
}
