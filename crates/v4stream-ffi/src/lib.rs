use std::ffi::CStr;
use std::panic::{catch_unwind, AssertUnwindSafe};

use v4stream::{
    CompressOptions, CompressionProfile, FileRangeSource, IndexedArchive, MemoryRangeSource,
    StreamDecoder, StreamEncoder, StreamError,
};

pub const V4STREAM_OK: i32 = 0;
pub const V4STREAM_ERR_INVALID_ARG: i32 = -1;
pub const V4STREAM_ERR_IO: i32 = -2;
pub const V4STREAM_ERR_CODEC: i32 = -3;
pub const V4STREAM_ERR_NOT_FOUND: i32 = -4;
pub const V4STREAM_ERR_PANIC: i32 = -5;

#[allow(non_camel_case_types)]
#[repr(C)]
pub struct v4stream_buffer_t {
    pub data: *mut u8,
    pub len: usize,
}

#[allow(non_camel_case_types)]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct v4stream_options_t {
    pub fastq: u8,
    pub fast_mode: u8,
    pub profile: u8,
    pub reserved: u8,
    pub threads: u32,
    pub frame_size_bytes: u32,
    pub keyframe_interval: u32,
}

enum EncoderState {
    Open,
    Finished,
}

#[allow(non_camel_case_types)]
pub struct v4stream_enc_t {
    inner: StreamEncoder,
    state: EncoderState,
}

#[allow(non_camel_case_types)]
pub struct v4stream_dec_t {
    inner: StreamDecoder,
}

enum IndexBacking {
    Buffer(IndexedArchive<MemoryRangeSource>),
    File(IndexedArchive<FileRangeSource>),
}

#[allow(non_camel_case_types)]
pub struct v4stream_index_t {
    backing: IndexBacking,
}

fn map_stream_error(err: StreamError) -> i32 {
    match err {
        StreamError::InvalidArgument(_) => V4STREAM_ERR_INVALID_ARG,
        StreamError::Io(_) => V4STREAM_ERR_IO,
        StreamError::NotFound(_) => V4STREAM_ERR_NOT_FOUND,
        StreamError::Codec(_)
        | StreamError::Footer(_)
        | StreamError::Format(_)
        | StreamError::Http(_) => V4STREAM_ERR_CODEC,
    }
}

fn write_owned_buffer(bytes: Vec<u8>, out: *mut v4stream_buffer_t) {
    if bytes.is_empty() {
        unsafe {
            (*out).data = std::ptr::null_mut();
            (*out).len = 0;
        }
        return;
    }
    let mut boxed = bytes.into_boxed_slice();
    let len = boxed.len();
    let ptr = boxed.as_mut_ptr();
    std::mem::forget(boxed);
    unsafe {
        (*out).data = ptr;
        (*out).len = len;
    }
}

fn guard_ffi<F: FnOnce() -> i32>(f: F) -> i32 {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(rc) => rc,
        Err(_) => V4STREAM_ERR_PANIC,
    }
}

#[no_mangle]
pub extern "C" fn v4stream_abi_version() -> u32 {
    3
}

#[no_mangle]
pub extern "C" fn v4stream_buffer_free(buf: *mut v4stream_buffer_t) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if buf.is_null() {
            return;
        }
        unsafe {
            let ptr = (*buf).data;
            let len = (*buf).len;
            if !ptr.is_null() && len > 0 {
                let slice = std::slice::from_raw_parts_mut(ptr, len);
                drop(Box::from_raw(slice));
            }
            (*buf).data = std::ptr::null_mut();
            (*buf).len = 0;
        }
    }));
}

#[no_mangle]
pub extern "C" fn v4stream_encoder_new(
    opts: *const v4stream_options_t,
    out_enc: *mut *mut v4stream_enc_t,
) -> i32 {
    guard_ffi(|| {
        if out_enc.is_null() {
            return V4STREAM_ERR_INVALID_ARG;
        }
        unsafe {
            *out_enc = std::ptr::null_mut();
        }
        let compress_opts = if opts.is_null() {
            CompressOptions::default()
        } else {
            let raw = unsafe { *opts };
            let defaults = CompressOptions::default();
            CompressOptions {
                fastq: raw.fastq != 0,
                fast_mode: raw.fast_mode != 0,
                threads: raw.threads as usize,
        profile: match raw.profile {
            1 => CompressionProfile::StreamOptimized,
            _ => CompressionProfile::MaxCompression,
        },
                frame_size_bytes: if raw.frame_size_bytes == 0 {
                    defaults.frame_size_bytes
                } else {
                    raw.frame_size_bytes as usize
                },
                keyframe_interval: if raw.keyframe_interval == 0 {
                    defaults.keyframe_interval
                } else {
                    raw.keyframe_interval as usize
                },
                cdc: false,
            }
        };
        let inner = match StreamEncoder::new(compress_opts) {
            Ok(e) => e,
            Err(err) => return map_stream_error(err),
        };
        let enc = Box::new(v4stream_enc_t {
            inner,
            state: EncoderState::Open,
        });
        unsafe {
            *out_enc = Box::into_raw(enc);
        }
        V4STREAM_OK
    })
}

#[no_mangle]
pub extern "C" fn v4stream_encoder_push(
    enc: *mut v4stream_enc_t,
    data: *const u8,
    len: usize,
) -> i32 {
    guard_ffi(|| {
        if enc.is_null() || (data.is_null() && len > 0) {
            return V4STREAM_ERR_INVALID_ARG;
        }
        let enc_ref = unsafe { &mut *enc };
        if !matches!(enc_ref.state, EncoderState::Open) {
            return V4STREAM_ERR_INVALID_ARG;
        }
        if len > 0 {
            let slice = unsafe { std::slice::from_raw_parts(data, len) };
            if let Err(err) = enc_ref.inner.push(slice) {
                return map_stream_error(err);
            }
        }
        V4STREAM_OK
    })
}

#[no_mangle]
pub extern "C" fn v4stream_encoder_pull(
    enc: *mut v4stream_enc_t,
    out_chunk: *mut v4stream_buffer_t,
) -> i32 {
    guard_ffi(|| {
        if enc.is_null() || out_chunk.is_null() {
            return V4STREAM_ERR_INVALID_ARG;
        }
        let enc_ref = unsafe { &mut *enc };
        if !matches!(enc_ref.state, EncoderState::Open) {
            return V4STREAM_ERR_INVALID_ARG;
        }
        unsafe {
            (*out_chunk).data = std::ptr::null_mut();
            (*out_chunk).len = 0;
        }
        let chunk = enc_ref.inner.pull();
        write_owned_buffer(chunk, out_chunk);
        V4STREAM_OK
    })
}

#[no_mangle]
pub extern "C" fn v4stream_encoder_finish(
    enc: *mut v4stream_enc_t,
    out_archive: *mut v4stream_buffer_t,
) -> i32 {
    guard_ffi(|| {
        if enc.is_null() || out_archive.is_null() {
            return V4STREAM_ERR_INVALID_ARG;
        }
        let enc_ref = unsafe { &mut *enc };
        if !matches!(enc_ref.state, EncoderState::Open) {
            return V4STREAM_ERR_INVALID_ARG;
        }
        unsafe {
            (*out_archive).data = std::ptr::null_mut();
            (*out_archive).len = 0;
        }
        enc_ref.state = EncoderState::Finished;
        match enc_ref.inner.finish() {
            Ok(archive) => {
                write_owned_buffer(archive, out_archive);
                V4STREAM_OK
            }
            Err(err) => map_stream_error(err),
        }
    })
}

#[no_mangle]
pub extern "C" fn v4stream_encoder_free(enc: *mut v4stream_enc_t) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !enc.is_null() {
            unsafe {
                drop(Box::from_raw(enc));
            }
        }
    }));
}

#[no_mangle]
pub extern "C" fn v4stream_decoder_new(
    _threads: u32,
    max_output: usize,
    out_dec: *mut *mut v4stream_dec_t,
) -> i32 {
    guard_ffi(|| {
        if out_dec.is_null() {
            return V4STREAM_ERR_INVALID_ARG;
        }
        unsafe {
            *out_dec = std::ptr::null_mut();
        }
        let resolved_max = if max_output == 0 {
            usize::MAX
        } else {
            max_output
        };
        let dec = Box::new(v4stream_dec_t {
            inner: StreamDecoder::new(resolved_max),
        });
        unsafe {
            *out_dec = Box::into_raw(dec);
        }
        V4STREAM_OK
    })
}

#[no_mangle]
pub extern "C" fn v4stream_decoder_push(
    dec: *mut v4stream_dec_t,
    data: *const u8,
    len: usize,
) -> i32 {
    guard_ffi(|| {
        if dec.is_null() || (data.is_null() && len > 0) {
            return V4STREAM_ERR_INVALID_ARG;
        }
        let dec_ref = unsafe { &mut *dec };
        if len > 0 {
            let slice = unsafe { std::slice::from_raw_parts(data, len) };
            dec_ref.inner.push(slice);
        }
        V4STREAM_OK
    })
}

#[no_mangle]
pub extern "C" fn v4stream_decoder_pull(
    dec: *mut v4stream_dec_t,
    out_data: *mut v4stream_buffer_t,
) -> i32 {
    guard_ffi(|| {
        if dec.is_null() || out_data.is_null() {
            return V4STREAM_ERR_INVALID_ARG;
        }
        unsafe {
            (*out_data).data = std::ptr::null_mut();
            (*out_data).len = 0;
        }
        let dec_ref = unsafe { &mut *dec };
        match dec_ref.inner.pull() {
            Ok(restored) => {
                write_owned_buffer(restored, out_data);
                V4STREAM_OK
            }
            Err(err) => map_stream_error(err),
        }
    })
}

#[no_mangle]
pub extern "C" fn v4stream_decoder_free(dec: *mut v4stream_dec_t) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !dec.is_null() {
            unsafe {
                drop(Box::from_raw(dec));
            }
        }
    }));
}

#[no_mangle]
pub extern "C" fn v4stream_index_open_buffer(
    data: *const u8,
    len: usize,
    out_idx: *mut *mut v4stream_index_t,
) -> i32 {
    guard_ffi(|| {
        if out_idx.is_null() || (data.is_null() && len > 0) {
            return V4STREAM_ERR_INVALID_ARG;
        }
        unsafe {
            *out_idx = std::ptr::null_mut();
        }
        let slice = if len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(data, len) }
        };
        let src = MemoryRangeSource::new(slice.to_vec());
        match IndexedArchive::open(src) {
            Ok(arch) => {
                let idx = Box::new(v4stream_index_t {
                    backing: IndexBacking::Buffer(arch),
                });
                unsafe {
                    *out_idx = Box::into_raw(idx);
                }
                V4STREAM_OK
            }
            Err(err) => map_stream_error(err),
        }
    })
}

#[no_mangle]
pub extern "C" fn v4stream_index_open_file(
    path: *const std::ffi::c_char,
    out_idx: *mut *mut v4stream_index_t,
) -> i32 {
    guard_ffi(|| {
        if out_idx.is_null() || path.is_null() {
            return V4STREAM_ERR_INVALID_ARG;
        }
        unsafe {
            *out_idx = std::ptr::null_mut();
        }
        let Ok(cstr) = unsafe { CStr::from_ptr(path) }.to_str() else {
            return V4STREAM_ERR_INVALID_ARG;
        };
        match FileRangeSource::open(cstr).and_then(IndexedArchive::open) {
            Ok(arch) => {
                let idx = Box::new(v4stream_index_t {
                    backing: IndexBacking::File(arch),
                });
                unsafe {
                    *out_idx = Box::into_raw(idx);
                }
                V4STREAM_OK
            }
            Err(err) => map_stream_error(err),
        }
    })
}

#[no_mangle]
pub extern "C" fn v4stream_index_query_gene(
    idx: *const v4stream_index_t,
    gene: *const std::ffi::c_char,
    out_indices: *mut u32,
    max_indices: usize,
    out_count: *mut usize,
) -> i32 {
    guard_ffi(|| {
        if idx.is_null() || gene.is_null() || out_count.is_null() {
            return V4STREAM_ERR_INVALID_ARG;
        }
        if max_indices > 0 && out_indices.is_null() {
            return V4STREAM_ERR_INVALID_ARG;
        }
        let Ok(gene_str) = unsafe { CStr::from_ptr(gene) }.to_str() else {
            return V4STREAM_ERR_INVALID_ARG;
        };
        let idx_ref = unsafe { &*idx };
        let hits = match &idx_ref.backing {
            IndexBacking::Buffer(a) => a.query_by_tag("gene", gene_str),
            IndexBacking::File(a) => a.query_by_tag("gene", gene_str),
        };
        unsafe {
            *out_count = hits.len();
        }
        let copy_len = hits.len().min(max_indices);
        for (i, rec) in hits.iter().take(copy_len).enumerate() {
            unsafe {
                *out_indices.add(i) = rec.record_index;
            }
        }
        V4STREAM_OK
    })
}

#[no_mangle]
pub extern "C" fn v4stream_slice_read(
    idx: *const v4stream_index_t,
    record_index: u32,
    out_record: *mut v4stream_buffer_t,
) -> i32 {
    guard_ffi(|| {
        if idx.is_null() || out_record.is_null() {
            return V4STREAM_ERR_INVALID_ARG;
        }
        unsafe {
            (*out_record).data = std::ptr::null_mut();
            (*out_record).len = 0;
        }
        let idx_ref = unsafe { &*idx };
        let res = match &idx_ref.backing {
            IndexBacking::Buffer(a) => a.extract_record(record_index),
            IndexBacking::File(a) => a.extract_record(record_index),
        };
        match res {
            Ok(bytes) => {
                write_owned_buffer(bytes, out_record);
                V4STREAM_OK
            }
            Err(err) => map_stream_error(err),
        }
    })
}

#[no_mangle]
pub extern "C" fn v4stream_frame_read(
    idx: *const v4stream_index_t,
    frame_index: u32,
    out_frame: *mut v4stream_buffer_t,
) -> i32 {
    guard_ffi(|| {
        if idx.is_null() || out_frame.is_null() {
            return V4STREAM_ERR_INVALID_ARG;
        }
        unsafe {
            (*out_frame).data = std::ptr::null_mut();
            (*out_frame).len = 0;
        }
        let idx_ref = unsafe { &*idx };
        let res = match &idx_ref.backing {
            IndexBacking::Buffer(a) => a.extract_frame(frame_index),
            IndexBacking::File(a) => a.extract_frame(frame_index),
        };
        match res {
            Ok(bytes) => {
                write_owned_buffer(bytes, out_frame);
                V4STREAM_OK
            }
            Err(err) => map_stream_error(err),
        }
    })
}

#[no_mangle]
pub extern "C" fn v4stream_index_free(idx: *mut v4stream_index_t) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !idx.is_null() {
            unsafe {
                drop(Box::from_raw(idx));
            }
        }
    }));
}
