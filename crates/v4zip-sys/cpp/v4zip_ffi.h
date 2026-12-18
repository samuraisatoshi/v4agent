#pragma once

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

enum {
    V4ZIP_OK = 0,
    V4ZIP_ERR_INVALID_ARG = -1,
    V4ZIP_ERR_RUNTIME = -2,
    V4ZIP_ERR_BAD_ALLOC = -3,
    V4ZIP_ERR_UNKNOWN = -4
};

enum {
    V4ZIP_MAX_ARCHIVE_HEADER_BYTES = 304
};

enum {
    V4ZIP_PROFILE_MAX_COMPRESSION = 0,
    V4ZIP_PROFILE_STREAM_OPTIMIZED = 1
};

typedef struct V4ZipBuffer {
    uint8_t* data;
    size_t len;
} V4ZipBuffer;

typedef struct V4ZipFrameHeaderInfo {
    uint32_t version;
    uint8_t fastq;
    uint8_t fasta_continuation;
    uint8_t persistent_history;
    uint8_t profile;
    uint64_t original_bytes;
    uint64_t compressed_frame_bytes;
} V4ZipFrameHeaderInfo;

typedef struct V4ZipFrameOntologyInfo {
    uint32_t version;
    uint8_t fastq;
    uint8_t dna_strategy;
    uint16_t reserved;
    uint64_t original_bytes;
    uint64_t dna_bases;
    uint32_t original_crc32;
    uint32_t dict_entries;
    uint64_t literal_bases;
    uint64_t snp_count;
} V4ZipFrameOntologyInfo;

typedef struct V4ZipFounderSession V4ZipFounderSession;
typedef struct V4ZipDecodedFounder V4ZipDecodedFounder;

void v4zip_buffer_free(V4ZipBuffer* buf);

int32_t v4zip_compress_frame(
    const uint8_t* input,
    size_t input_len,
    uint8_t fastq,
    uint8_t fasta_continuation,
    uint8_t low_memory_mode,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len);

int32_t v4zip_compress_frame_with_profile(
    const uint8_t* input,
    size_t input_len,
    uint8_t fastq,
    uint8_t fasta_continuation,
    uint8_t low_memory_mode,
    uint8_t profile,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len);

int32_t v4zip_inspect_frame_header(
    const uint8_t* data,
    size_t available_bytes,
    V4ZipFrameHeaderInfo* out,
    char* err_buf,
    size_t err_buf_len);

int32_t v4zip_decompress_frame(
    const uint8_t* frame,
    size_t frame_len,
    size_t max_output,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len);

int32_t v4zip_decompress_archive(
    const uint8_t* archive,
    size_t archive_len,
    size_t max_output,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len);

int32_t v4zip_extract_frame_ontology(
    const uint8_t* frame,
    size_t frame_len,
    V4ZipFrameOntologyInfo* out,
    char* err_buf,
    size_t err_buf_len);

int32_t v4zip_founder_create(
    const uint8_t* founder_input,
    size_t input_len,
    uint8_t fastq,
    V4ZipFounderSession** out_session,
    V4ZipBuffer* out_founder_frame,
    char* err_buf,
    size_t err_buf_len);

int32_t v4zip_founder_create_with_profile(
    const uint8_t* founder_input,
    size_t input_len,
    uint8_t fastq,
    uint8_t profile,
    V4ZipFounderSession** out_session,
    V4ZipBuffer* out_founder_frame,
    char* err_buf,
    size_t err_buf_len);

int32_t v4zip_founder_compress_delta(
    const V4ZipFounderSession* session,
    const uint8_t* delta_input,
    size_t input_len,
    uint8_t fastq,
    uint8_t fasta_continuation,
    V4ZipBuffer* out_delta_frame,
    char* err_buf,
    size_t err_buf_len);

void v4zip_founder_free(V4ZipFounderSession* session);

int32_t v4zip_decompress_frame_with_founder(
    const uint8_t* founder_frame,
    size_t founder_len,
    const uint8_t* target_frame,
    size_t target_len,
    size_t max_output,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len);

int32_t v4zip_founder_decode(
    const uint8_t* founder_frame,
    size_t founder_len,
    size_t max_output,
    V4ZipDecodedFounder** out_founder,
    V4ZipBuffer* out_bytes,
    char* err_buf,
    size_t err_buf_len);

int32_t v4zip_decompress_delta_with_decoded_founder(
    const V4ZipDecodedFounder* founder,
    const uint8_t* target_frame,
    size_t target_len,
    size_t max_output,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len);

void v4zip_decoded_founder_free(V4ZipDecodedFounder* founder);

#ifdef __cplusplus
}
#endif
