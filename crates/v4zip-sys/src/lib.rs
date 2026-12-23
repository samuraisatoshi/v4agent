extern crate zstd_sys;

use std::ffi::CStr;
use std::fmt;

pub const MAX_ARCHIVE_HEADER_BYTES: usize = 304;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompressionProfile {
    #[default]
    MaxCompression = 0,
    StreamOptimized = 1,
}

pub mod ffi {
    pub const V4ZIP_OK: i32 = 0;
    pub const V4ZIP_ERR_INVALID_ARG: i32 = -1;
    pub const V4ZIP_ERR_RUNTIME: i32 = -2;
    pub const V4ZIP_ERR_BAD_ALLOC: i32 = -3;
    pub const V4ZIP_ERR_UNKNOWN: i32 = -4;

    pub const V4ZIP_PROFILE_MAX_COMPRESSION: u8 = 0;
    pub const V4ZIP_PROFILE_STREAM_OPTIMIZED: u8 = 1;

    #[repr(C)]
    #[derive(Debug)]
    pub struct V4ZipBuffer {
        pub data: *mut u8,
        pub len: usize,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    pub struct V4ZipFrameHeaderInfo {
        pub version: u32,
        pub fastq: u8,
        pub fasta_continuation: u8,
        pub persistent_history: u8,
        pub profile: u8,
        pub original_bytes: u64,
        pub compressed_frame_bytes: u64,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    pub struct V4ZipFrameOntologyInfo {
        pub version: u32,
        pub fastq: u8,
        pub dna_strategy: u8,
        pub reserved: u16,
        pub original_bytes: u64,
        pub dna_bases: u64,
        pub original_crc32: u32,
        pub dict_entries: u32,
        pub literal_bases: u64,
        pub snp_count: u64,
    }

    #[repr(C)]
    pub struct V4ZipFounderSession {
        _private: [u8; 0],
    }

    #[repr(C)]
    pub struct V4ZipDecodedFounder {
        _private: [u8; 0],
    }

    extern "C" {
        pub fn v4zip_buffer_free(buf: *mut V4ZipBuffer);

        pub fn v4zip_compress_frame(
            input: *const u8,
            input_len: usize,
            fastq: u8,
            fasta_continuation: u8,
            low_memory_mode: u8,
            out: *mut V4ZipBuffer,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_compress_frame_with_profile(
            input: *const u8,
            input_len: usize,
            fastq: u8,
            fasta_continuation: u8,
            low_memory_mode: u8,
            profile: u8,
            out: *mut V4ZipBuffer,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_inspect_frame_header(
            data: *const u8,
            available_bytes: usize,
            out: *mut V4ZipFrameHeaderInfo,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_decompress_frame(
            frame: *const u8,
            frame_len: usize,
            max_output: usize,
            out: *mut V4ZipBuffer,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_decompress_archive(
            archive: *const u8,
            archive_len: usize,
            max_output: usize,
            out: *mut V4ZipBuffer,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_extract_frame_ontology(
            frame: *const u8,
            frame_len: usize,
            out: *mut V4ZipFrameOntologyInfo,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_founder_create(
            founder_input: *const u8,
            input_len: usize,
            fastq: u8,
            out_session: *mut *mut V4ZipFounderSession,
            out_founder_frame: *mut V4ZipBuffer,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_founder_create_with_profile(
            founder_input: *const u8,
            input_len: usize,
            fastq: u8,
            profile: u8,
            out_session: *mut *mut V4ZipFounderSession,
            out_founder_frame: *mut V4ZipBuffer,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_founder_compress_delta(
            session: *const V4ZipFounderSession,
            delta_input: *const u8,
            input_len: usize,
            fastq: u8,
            fasta_continuation: u8,
            out_delta_frame: *mut V4ZipBuffer,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_founder_free(session: *mut V4ZipFounderSession);

        pub fn v4zip_decompress_frame_with_founder(
            founder_frame: *const u8,
            founder_len: usize,
            target_frame: *const u8,
            target_len: usize,
            max_output: usize,
            out: *mut V4ZipBuffer,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_founder_decode(
            founder_frame: *const u8,
            founder_len: usize,
            max_output: usize,
            out_founder: *mut *mut V4ZipDecodedFounder,
            out_bytes: *mut V4ZipBuffer,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_decompress_delta_with_decoded_founder(
            founder: *const V4ZipDecodedFounder,
            target_frame: *const u8,
            target_len: usize,
            max_output: usize,
            out: *mut V4ZipBuffer,
            err_buf: *mut std::ffi::c_char,
            err_buf_len: usize,
        ) -> i32;

        pub fn v4zip_decoded_founder_free(founder: *mut V4ZipDecodedFounder);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V4ZipError {
    pub code: i32,
    pub message: String,
}

impl fmt::Display for V4ZipError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v4zip error ({}): {}", self.code, self.message)
    }
}

impl std::error::Error for V4ZipError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeaderInfo {
    pub version: u32,
    pub fastq: bool,
    pub fasta_continuation: bool,
    pub persistent_history: bool,
    pub profile: CompressionProfile,
    pub original_bytes: u64,
    pub compressed_frame_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameOntologyInfo {
    pub version: u32,
    pub fastq: bool,
    pub dna_strategy: u8,
    pub original_bytes: u64,
    pub dna_bases: u64,
    pub original_crc32: u32,
    pub dict_entries: u32,
    pub literal_bases: u64,
    pub snp_count: u64,
}

struct OwnedBuffer {
    inner: ffi::V4ZipBuffer,
}

impl OwnedBuffer {
    fn empty() -> Self {
        Self {
            inner: ffi::V4ZipBuffer {
                data: std::ptr::null_mut(),
                len: 0,
            },
        }
    }

    fn to_vec(&self) -> Vec<u8> {
        if self.inner.data.is_null() || self.inner.len == 0 {
            return Vec::new();
        }
        let slice = unsafe { std::slice::from_raw_parts(self.inner.data, self.inner.len) };
        slice.to_vec()
    }
}

impl Drop for OwnedBuffer {
    fn drop(&mut self) {
        unsafe {
            ffi::v4zip_buffer_free(&mut self.inner);
        }
    }
}

fn decode_error(code: i32, err_buf: &[std::ffi::c_char]) -> V4ZipError {
    let message = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let final_msg = if message.is_empty() {
        format!("ffi call failed with status {}", code)
    } else {
        message
    };
    V4ZipError {
        code,
        message: final_msg,
    }
}

pub struct FounderEncoder {
    ptr: *mut ffi::V4ZipFounderSession,
}

unsafe impl Send for FounderEncoder {}
unsafe impl Sync for FounderEncoder {}

impl FounderEncoder {
    pub fn new(founder_input: &[u8], fastq: bool) -> Result<(Self, Vec<u8>), V4ZipError> {
        Self::new_with_profile(founder_input, fastq, CompressionProfile::MaxCompression)
    }

    pub fn new_with_profile(
        founder_input: &[u8],
        fastq: bool,
        profile: CompressionProfile,
    ) -> Result<(Self, Vec<u8>), V4ZipError> {
        let mut ptr: *mut ffi::V4ZipFounderSession = std::ptr::null_mut();
        let mut out = OwnedBuffer::empty();
        let mut err_buf = [0 as std::ffi::c_char; 512];
        let in_ptr = if founder_input.is_empty() {
            std::ptr::null()
        } else {
            founder_input.as_ptr()
        };
        let raw_profile = match profile {
            CompressionProfile::MaxCompression => ffi::V4ZIP_PROFILE_MAX_COMPRESSION,
            CompressionProfile::StreamOptimized => ffi::V4ZIP_PROFILE_STREAM_OPTIMIZED,
        };
        let rc = unsafe {
            ffi::v4zip_founder_create_with_profile(
                in_ptr,
                founder_input.len(),
                u8::from(fastq),
                raw_profile,
                &mut ptr,
                &mut out.inner,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        if rc != ffi::V4ZIP_OK {
            return Err(decode_error(rc, &err_buf));
        }
        Ok((Self { ptr }, out.to_vec()))
    }

    pub fn compress_delta(
        &self,
        delta_input: &[u8],
        fastq: bool,
        fasta_continuation: bool,
    ) -> Result<Vec<u8>, V4ZipError> {
        let mut out = OwnedBuffer::empty();
        let mut err_buf = [0 as std::ffi::c_char; 512];
        let in_ptr = if delta_input.is_empty() {
            std::ptr::null()
        } else {
            delta_input.as_ptr()
        };
        let rc = unsafe {
            ffi::v4zip_founder_compress_delta(
                self.ptr,
                in_ptr,
                delta_input.len(),
                u8::from(fastq),
                u8::from(fasta_continuation),
                &mut out.inner,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        if rc != ffi::V4ZIP_OK {
            return Err(decode_error(rc, &err_buf));
        }
        Ok(out.to_vec())
    }
}

impl Drop for FounderEncoder {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                ffi::v4zip_founder_free(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

pub struct DecodedFounder {
    ptr: *mut ffi::V4ZipDecodedFounder,
}

unsafe impl Send for DecodedFounder {}
unsafe impl Sync for DecodedFounder {}

impl DecodedFounder {
    pub fn decode(founder_frame: &[u8], max_output: usize) -> Result<(Self, Vec<u8>), V4ZipError> {
        let mut ptr: *mut ffi::V4ZipDecodedFounder = std::ptr::null_mut();
        let mut out = OwnedBuffer::empty();
        let mut err_buf = [0 as std::ffi::c_char; 512];
        let f_ptr = if founder_frame.is_empty() {
            std::ptr::null()
        } else {
            founder_frame.as_ptr()
        };
        let rc = unsafe {
            ffi::v4zip_founder_decode(
                f_ptr,
                founder_frame.len(),
                max_output,
                &mut ptr,
                &mut out.inner,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        if rc != ffi::V4ZIP_OK {
            return Err(decode_error(rc, &err_buf));
        }
        Ok((Self { ptr }, out.to_vec()))
    }

    pub fn decompress_delta(&self, target_frame: &[u8], max_output: usize) -> Result<Vec<u8>, V4ZipError> {
        let mut out = OwnedBuffer::empty();
        let mut err_buf = [0 as std::ffi::c_char; 512];
        let t_ptr = if target_frame.is_empty() {
            std::ptr::null()
        } else {
            target_frame.as_ptr()
        };
        let rc = unsafe {
            ffi::v4zip_decompress_delta_with_decoded_founder(
                self.ptr,
                t_ptr,
                target_frame.len(),
                max_output,
                &mut out.inner,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        if rc != ffi::V4ZIP_OK {
            return Err(decode_error(rc, &err_buf));
        }
        Ok(out.to_vec())
    }
}

impl Drop for DecodedFounder {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                ffi::v4zip_decoded_founder_free(self.ptr);
            }
            self.ptr = std::ptr::null_mut();
        }
    }
}

pub fn compress_frame(
    input: &[u8],
    fastq: bool,
    fasta_continuation: bool,
    low_memory_mode: bool,
) -> Result<Vec<u8>, V4ZipError> {
    compress_frame_with_profile(
        input,
        fastq,
        fasta_continuation,
        low_memory_mode,
        CompressionProfile::MaxCompression,
    )
}

pub fn compress_frame_with_profile(
    input: &[u8],
    fastq: bool,
    fasta_continuation: bool,
    low_memory_mode: bool,
    profile: CompressionProfile,
) -> Result<Vec<u8>, V4ZipError> {
    let mut out = OwnedBuffer::empty();
    let mut err_buf = [0 as std::ffi::c_char; 512];
    let ptr = if input.is_empty() {
        std::ptr::null()
    } else {
        input.as_ptr()
    };
    let raw_profile = match profile {
        CompressionProfile::MaxCompression => ffi::V4ZIP_PROFILE_MAX_COMPRESSION,
        CompressionProfile::StreamOptimized => ffi::V4ZIP_PROFILE_STREAM_OPTIMIZED,
    };
    let rc = unsafe {
        ffi::v4zip_compress_frame_with_profile(
            ptr,
            input.len(),
            u8::from(fastq),
            u8::from(fasta_continuation),
            u8::from(low_memory_mode),
            raw_profile,
            &mut out.inner,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != ffi::V4ZIP_OK {
        return Err(decode_error(rc, &err_buf));
    }
    Ok(out.to_vec())
}

pub fn inspect_frame_header(data: &[u8]) -> Result<FrameHeaderInfo, V4ZipError> {
    let mut raw = ffi::V4ZipFrameHeaderInfo::default();
    let mut err_buf = [0 as std::ffi::c_char; 512];
    let ptr = if data.is_empty() {
        std::ptr::null()
    } else {
        data.as_ptr()
    };
    let rc = unsafe {
        ffi::v4zip_inspect_frame_header(
            ptr,
            data.len(),
            &mut raw,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != ffi::V4ZIP_OK {
        return Err(decode_error(rc, &err_buf));
    }
    Ok(FrameHeaderInfo {
        version: raw.version,
        fastq: raw.fastq != 0,
        fasta_continuation: raw.fasta_continuation != 0,
        persistent_history: raw.persistent_history != 0,
        profile: if raw.profile == ffi::V4ZIP_PROFILE_STREAM_OPTIMIZED {
            CompressionProfile::StreamOptimized
        } else {
            CompressionProfile::MaxCompression
        },
        original_bytes: raw.original_bytes,
        compressed_frame_bytes: raw.compressed_frame_bytes,
    })
}

pub fn decompress_frame(frame: &[u8], max_output: usize) -> Result<Vec<u8>, V4ZipError> {
    let mut out = OwnedBuffer::empty();
    let mut err_buf = [0 as std::ffi::c_char; 512];
    let ptr = if frame.is_empty() {
        std::ptr::null()
    } else {
        frame.as_ptr()
    };
    let rc = unsafe {
        ffi::v4zip_decompress_frame(
            ptr,
            frame.len(),
            max_output,
            &mut out.inner,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != ffi::V4ZIP_OK {
        return Err(decode_error(rc, &err_buf));
    }
    Ok(out.to_vec())
}

pub fn decompress_frame_with_founder(
    founder_frame: &[u8],
    target_frame: &[u8],
    max_output: usize,
) -> Result<Vec<u8>, V4ZipError> {
    let mut out = OwnedBuffer::empty();
    let mut err_buf = [0 as std::ffi::c_char; 512];
    let f_ptr = if founder_frame.is_empty() {
        std::ptr::null()
    } else {
        founder_frame.as_ptr()
    };
    let t_ptr = if target_frame.is_empty() {
        std::ptr::null()
    } else {
        target_frame.as_ptr()
    };
    let rc = unsafe {
        ffi::v4zip_decompress_frame_with_founder(
            f_ptr,
            founder_frame.len(),
            t_ptr,
            target_frame.len(),
            max_output,
            &mut out.inner,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != ffi::V4ZIP_OK {
        return Err(decode_error(rc, &err_buf));
    }
    Ok(out.to_vec())
}

pub fn decompress_archive(archive: &[u8], max_output: usize) -> Result<Vec<u8>, V4ZipError> {
    let mut out = OwnedBuffer::empty();
    let mut err_buf = [0 as std::ffi::c_char; 512];
    let ptr = if archive.is_empty() {
        std::ptr::null()
    } else {
        archive.as_ptr()
    };
    let rc = unsafe {
        ffi::v4zip_decompress_archive(
            ptr,
            archive.len(),
            max_output,
            &mut out.inner,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != ffi::V4ZIP_OK {
        return Err(decode_error(rc, &err_buf));
    }
    Ok(out.to_vec())
}

pub fn extract_frame_ontology(frame: &[u8]) -> Result<FrameOntologyInfo, V4ZipError> {
    let mut raw = ffi::V4ZipFrameOntologyInfo::default();
    let mut err_buf = [0 as std::ffi::c_char; 512];
    let ptr = if frame.is_empty() {
        std::ptr::null()
    } else {
        frame.as_ptr()
    };
    let rc = unsafe {
        ffi::v4zip_extract_frame_ontology(
            ptr,
            frame.len(),
            &mut raw,
            err_buf.as_mut_ptr(),
            err_buf.len(),
        )
    };
    if rc != ffi::V4ZIP_OK {
        return Err(decode_error(rc, &err_buf));
    }
    Ok(FrameOntologyInfo {
        version: raw.version,
        fastq: raw.fastq != 0,
        dna_strategy: raw.dna_strategy,
        original_bytes: raw.original_bytes,
        dna_bases: raw.dna_bases,
        original_crc32: raw.original_crc32,
        dict_entries: raw.dict_entries,
        literal_bases: raw.literal_bases,
        snp_count: raw.snp_count,
    })
}
