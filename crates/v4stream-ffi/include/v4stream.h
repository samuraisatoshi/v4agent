#ifndef V4STREAM_H
#define V4STREAM_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum {
    V4STREAM_OK = 0,
    V4STREAM_ERR_INVALID_ARG = -1,
    V4STREAM_ERR_IO = -2,
    V4STREAM_ERR_CODEC = -3,
    V4STREAM_ERR_NOT_FOUND = -4,
    V4STREAM_ERR_PANIC = -5
};

enum {
    V4STREAM_PROFILE_MAX_COMPRESSION = 0,
    V4STREAM_PROFILE_STREAM_OPTIMIZED = 1
};

typedef struct v4stream_buffer_t {
    uint8_t* data;
    size_t len;
} v4stream_buffer_t;

typedef struct v4stream_options_t {
    uint8_t fastq;
    uint8_t fast_mode;
    uint8_t profile;
    uint8_t reserved;
    uint32_t threads;
    uint32_t frame_size_bytes;
    uint32_t keyframe_interval;
} v4stream_options_t;

typedef struct v4stream_enc v4stream_enc_t;
typedef struct v4stream_dec v4stream_dec_t;
typedef struct v4stream_index v4stream_index_t;

uint32_t v4stream_abi_version(void);

void v4stream_buffer_free(v4stream_buffer_t* buf);

int32_t v4stream_encoder_new(
    const v4stream_options_t* opts,
    v4stream_enc_t** out_enc);

int32_t v4stream_encoder_push(
    v4stream_enc_t* enc,
    const uint8_t* data,
    size_t len);

int32_t v4stream_encoder_pull(
    v4stream_enc_t* enc,
    v4stream_buffer_t* out_chunk);

int32_t v4stream_encoder_finish(
    v4stream_enc_t* enc,
    v4stream_buffer_t* out_archive);

void v4stream_encoder_free(v4stream_enc_t* enc);

int32_t v4stream_decoder_new(
    uint32_t threads,
    size_t max_output,
    v4stream_dec_t** out_dec);

int32_t v4stream_decoder_push(
    v4stream_dec_t* dec,
    const uint8_t* data,
    size_t len);

int32_t v4stream_decoder_pull(
    v4stream_dec_t* dec,
    v4stream_buffer_t* out_data);

void v4stream_decoder_free(v4stream_dec_t* dec);

int32_t v4stream_index_open_buffer(
    const uint8_t* data,
    size_t len,
    v4stream_index_t** out_idx);

int32_t v4stream_index_open_file(
    const char* path,
    v4stream_index_t** out_idx);

int32_t v4stream_index_query_gene(
    const v4stream_index_t* idx,
    const char* gene,
    uint32_t* out_indices,
    size_t max_indices,
    size_t* out_count);

int32_t v4stream_slice_read(
    const v4stream_index_t* idx,
    uint32_t record_index,
    v4stream_buffer_t* out_record);

int32_t v4stream_frame_read(
    const v4stream_index_t* idx,
    uint32_t frame_index,
    v4stream_buffer_t* out_frame);

void v4stream_index_free(v4stream_index_t* idx);

#ifdef __cplusplus
}
#endif

#endif
