#include "v4stream.h"

#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void test_fasta_end_to_end(void) {
    const char* fasta =
        ">ACC_0 [gene=EGFR]\n"
        "ACGTACGTACGTACGTACGTACGTACGTACGT\n"
        ">ACC_1 [gene=TP53]\n"
        "TTTTCCCCAAAAGGGGTTTTCCCCAAAAGGGG\n"
        ">ACC_2 [gene=BRCA1]\n"
        "GGGGAAAACCCCttttGGGGAAAACCCCtttt\n";
    const size_t fasta_len = strlen(fasta);

    v4stream_options_t opts;
    opts.fastq = 0;
    opts.fast_mode = 0;
    opts.profile = V4STREAM_PROFILE_MAX_COMPRESSION;
    opts.reserved = 0;
    opts.threads = 2;
    opts.frame_size_bytes = 64;
    opts.keyframe_interval = 2;

    v4stream_enc_t* enc = NULL;
    assert(v4stream_encoder_new(&opts, &enc) == V4STREAM_OK);
    assert(enc != NULL);

    const size_t half = fasta_len / 2;
    assert(v4stream_encoder_push(enc, (const uint8_t*)fasta, half) == V4STREAM_OK);
    assert(v4stream_encoder_push(enc, (const uint8_t*)(fasta + half), fasta_len - half) == V4STREAM_OK);

    v4stream_buffer_t archive = {NULL, 0};
    v4stream_buffer_t duplicate = {NULL, 0};
    assert(v4stream_encoder_finish(enc, &archive) == V4STREAM_OK);
    assert(archive.data != NULL && archive.len > 0);
    assert(v4stream_encoder_push(enc, (const uint8_t*)"X", 1) == V4STREAM_ERR_INVALID_ARG);
    assert(v4stream_encoder_finish(enc, &duplicate) == V4STREAM_ERR_INVALID_ARG);
    v4stream_encoder_free(enc);

    v4stream_dec_t* dec = NULL;
    assert(v4stream_decoder_new(2, fasta_len + 1024, &dec) == V4STREAM_OK);
    assert(v4stream_decoder_push(dec, archive.data, archive.len) == V4STREAM_OK);
    v4stream_buffer_t restored = {NULL, 0};
    assert(v4stream_decoder_pull(dec, &restored) == V4STREAM_OK);
    assert(restored.len == fasta_len);
    assert(memcmp(restored.data, fasta, fasta_len) == 0);
    v4stream_buffer_free(&restored);
    v4stream_decoder_free(dec);

    v4stream_index_t* idx = NULL;
    assert(v4stream_index_open_buffer(archive.data, archive.len, &idx) == V4STREAM_OK);
    uint32_t hits[8] = {0};
    size_t hit_count = 0;
    assert(v4stream_index_query_gene(idx, "TP53", hits, 8, &hit_count) == V4STREAM_OK);
    assert(hit_count == 1);
    assert(hits[0] == 1);

    v4stream_buffer_t slice = {NULL, 0};
    assert(v4stream_slice_read(idx, hits[0], &slice) == V4STREAM_OK);
    const char* expected_tp53 =
        ">ACC_1 [gene=TP53]\n"
        "TTTTCCCCAAAAGGGGTTTTCCCCAAAAGGGG\n";
    assert(slice.len == strlen(expected_tp53));
    assert(memcmp(slice.data, expected_tp53, slice.len) == 0);
    v4stream_buffer_free(&slice);
    assert(v4stream_slice_read(idx, 9999, &slice) == V4STREAM_ERR_NOT_FOUND);
    v4stream_index_free(idx);
    v4stream_buffer_free(&archive);
}

static void test_fastq_fast_and_errors(void) {
    const char* fastq =
        "@READ_1 [gene=KRAS]\n"
        "ACGTACGTACGTACGT\n"
        "+\n"
        "IIIIIIIIIIIIIIII\n"
        "@READ_2 [gene=MYC]\n"
        "TTTTGGGGCCCCAAAA\n"
        "+\n"
        "HHHHHHHHHHHHHHHH\n";
    const size_t fastq_len = strlen(fastq);

    v4stream_options_t opts;
    opts.fastq = 1;
    opts.fast_mode = 1;
    opts.profile = V4STREAM_PROFILE_MAX_COMPRESSION;
    opts.reserved = 0;
    opts.threads = 2;
    opts.frame_size_bytes = 64;
    opts.keyframe_interval = 1;

    v4stream_enc_t* enc = NULL;
    assert(v4stream_encoder_new(&opts, &enc) == V4STREAM_OK);
    assert(v4stream_encoder_push(enc, (const uint8_t*)fastq, fastq_len) == V4STREAM_OK);
    v4stream_buffer_t archive = {NULL, 0};
    assert(v4stream_encoder_finish(enc, &archive) == V4STREAM_OK);
    v4stream_encoder_free(enc);

    v4stream_dec_t* dec = NULL;
    assert(v4stream_decoder_new(2, fastq_len + 1024, &dec) == V4STREAM_OK);
    assert(v4stream_decoder_push(dec, archive.data, archive.len) == V4STREAM_OK);
    v4stream_buffer_t restored = {NULL, 0};
    assert(v4stream_decoder_pull(dec, &restored) == V4STREAM_OK);
    assert(restored.len == fastq_len);
    assert(memcmp(restored.data, fastq, fastq_len) == 0);
    v4stream_buffer_free(&restored);
    v4stream_decoder_free(dec);

    assert(v4stream_encoder_new(NULL, NULL) == V4STREAM_ERR_INVALID_ARG);
    assert(v4stream_decoder_push(NULL, NULL, 0) == V4STREAM_ERR_INVALID_ARG);
    v4stream_index_t* bad_idx = NULL;
    assert(v4stream_index_open_buffer((const uint8_t*)"BAD", 3, &bad_idx) == V4STREAM_ERR_CODEC);
    v4stream_buffer_free(&archive);
}

static void test_incremental_chunked_streaming(void) {
    char* fasta = (char*)malloc(32768);
    assert(fasta != NULL);
    size_t fasta_len = 0;
    for (int i = 0; i < 60; ++i) {
        const char* gene = (i % 3 == 0) ? "TP53" : "BRCA1";
        int n = snprintf(
            fasta + fasta_len,
            32768 - fasta_len,
            ">INC_REC_%03d [gene=%s]\n"
            "ACGTACGTACGTTTGCAACCGGTTAAACCCGGGTTTACGTACGTACGTACGTACGTACGTACGT\n"
            "TTTTCCCCAAAAGGGGTTTTCCCCAAAAGGGGACGTACGTACGTACGTACGTACGTACGTACGT\n"
            "GGGGAAAACCCCttttGGGGAAAACCCCttttACGTACGTACGTACGTACGTACGTACGTACGT\n",
            i,
            gene);
        assert(n > 0);
        fasta_len += (size_t)n;
    }

    v4stream_options_t opts;
    opts.fastq = 0;
    opts.fast_mode = 0;
    opts.profile = V4STREAM_PROFILE_MAX_COMPRESSION;
    opts.reserved = 0;
    opts.threads = 2;
    opts.frame_size_bytes = 512;
    opts.keyframe_interval = 4;

    v4stream_enc_t* enc = NULL;
    assert(v4stream_encoder_new(&opts, &enc) == V4STREAM_OK);

    size_t arch_cap = fasta_len + 262144;
    uint8_t* arch_buf = (uint8_t*)malloc(arch_cap);
    assert(arch_buf != NULL);
    size_t arch_len = 0;
    size_t intermediate_enc_pulls = 0;

    size_t pos = 0;
    while (pos < fasta_len) {
        size_t step = (fasta_len - pos < 257) ? (fasta_len - pos) : 257;
        assert(v4stream_encoder_push(enc, (const uint8_t*)(fasta + pos), step) == V4STREAM_OK);
        pos += step;
        v4stream_buffer_t chunk = {NULL, 0};
        assert(v4stream_encoder_pull(enc, &chunk) == V4STREAM_OK);
        if (chunk.len > 0) {
            intermediate_enc_pulls += 1;
            assert(arch_len + chunk.len <= arch_cap);
            memcpy(arch_buf + arch_len, chunk.data, chunk.len);
            arch_len += chunk.len;
        }
        v4stream_buffer_free(&chunk);
    }
    assert(intermediate_enc_pulls >= 2);

    v4stream_buffer_t tail = {NULL, 0};
    assert(v4stream_encoder_finish(enc, &tail) == V4STREAM_OK);
    assert(tail.len > 0);
    assert(arch_len + tail.len <= arch_cap);
    memcpy(arch_buf + arch_len, tail.data, tail.len);
    arch_len += tail.len;
    v4stream_buffer_free(&tail);

    v4stream_buffer_t post_finish_pull = {NULL, 0};
    assert(v4stream_encoder_pull(enc, &post_finish_pull) == V4STREAM_ERR_INVALID_ARG);
    v4stream_encoder_free(enc);

    v4stream_dec_t* dec = NULL;
    assert(v4stream_decoder_new(2, fasta_len + 4096, &dec) == V4STREAM_OK);
    uint8_t* dec_buf = (uint8_t*)malloc(fasta_len + 64);
    assert(dec_buf != NULL);
    size_t dec_len = 0;
    size_t intermediate_dec_pulls = 0;

    size_t dpos = 0;
    while (dpos < arch_len) {
        size_t step = (arch_len - dpos < 193) ? (arch_len - dpos) : 193;
        assert(v4stream_decoder_push(dec, arch_buf + dpos, step) == V4STREAM_OK);
        dpos += step;
        v4stream_buffer_t out_chunk = {NULL, 0};
        assert(v4stream_decoder_pull(dec, &out_chunk) == V4STREAM_OK);
        if (out_chunk.len > 0) {
            if (dpos < arch_len) {
                intermediate_dec_pulls += 1;
            }
            assert(dec_len + out_chunk.len <= fasta_len);
            memcpy(dec_buf + dec_len, out_chunk.data, out_chunk.len);
            dec_len += out_chunk.len;
        }
        v4stream_buffer_free(&out_chunk);
    }
    assert(intermediate_dec_pulls >= 2);
    assert(dec_len == fasta_len);
    assert(memcmp(dec_buf, fasta, fasta_len) == 0);
    v4stream_decoder_free(dec);

    v4stream_index_t* idx = NULL;
    assert(v4stream_index_open_buffer(arch_buf, arch_len, &idx) == V4STREAM_OK);
    uint32_t hits[32] = {0};
    size_t hit_count = 0;
    assert(v4stream_index_query_gene(idx, "TP53", hits, 32, &hit_count) == V4STREAM_OK);
    assert(hit_count == 20);
    v4stream_index_free(idx);

    free(dec_buf);
    free(arch_buf);
    free(fasta);
}

static void test_stream_optimized_profile_and_frame_read(void) {
    const char* fasta =
        ">CHR_S [gene=TP53]\n"
        "ACGTacgtNNNNTTTTCCCCAAAAGGGGacgtACGT\n"
        ">CHR_T [gene=EGFR]\n"
        "GGGGAAAACCCCttttACGTACGTACGTACGTACGT\n";
    const size_t fasta_len = strlen(fasta);

    v4stream_options_t opts;
    opts.fastq = 0;
    opts.fast_mode = 0;
    opts.profile = V4STREAM_PROFILE_STREAM_OPTIMIZED;
    opts.reserved = 0;
    opts.threads = 2;
    opts.frame_size_bytes = 64;
    opts.keyframe_interval = 4;

    v4stream_enc_t* enc = NULL;
    assert(v4stream_encoder_new(&opts, &enc) == V4STREAM_OK);
    assert(v4stream_encoder_push(enc, (const uint8_t*)fasta, fasta_len) == V4STREAM_OK);
    v4stream_buffer_t archive = {NULL, 0};
    assert(v4stream_encoder_finish(enc, &archive) == V4STREAM_OK);
    v4stream_encoder_free(enc);

    v4stream_dec_t* dec = NULL;
    assert(v4stream_decoder_new(2, fasta_len + 1024, &dec) == V4STREAM_OK);
    assert(v4stream_decoder_push(dec, archive.data, archive.len) == V4STREAM_OK);
    v4stream_buffer_t restored = {NULL, 0};
    assert(v4stream_decoder_pull(dec, &restored) == V4STREAM_OK);
    assert(restored.len == fasta_len);
    assert(memcmp(restored.data, fasta, fasta_len) == 0);
    v4stream_buffer_free(&restored);
    v4stream_decoder_free(dec);

    v4stream_index_t* idx = NULL;
    assert(v4stream_index_open_buffer(archive.data, archive.len, &idx) == V4STREAM_OK);
    v4stream_buffer_t frame0 = {NULL, 0};
    assert(v4stream_frame_read(idx, 0, &frame0) == V4STREAM_OK);
    assert(frame0.len > 0);
    assert(memcmp(frame0.data, ">CHR_S", 6) == 0);
    v4stream_buffer_free(&frame0);
    assert(v4stream_frame_read(idx, 9999, &frame0) == V4STREAM_ERR_NOT_FOUND);
    v4stream_index_free(idx);
    v4stream_buffer_free(&archive);
}

int main(void) {
    assert(v4stream_abi_version() == 3);
    test_fasta_end_to_end();
    test_fastq_fast_and_errors();
    test_incremental_chunked_streaming();
    test_stream_optimized_profile_and_frame_read();
    printf("c99_test passed\n");
    return 0;
}
