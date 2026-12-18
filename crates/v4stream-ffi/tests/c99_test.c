#include "v4stream.h"

#include <assert.h>
#include <stdio.h>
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

int main(void) {
    assert(v4stream_abi_version() == 1);
    test_fasta_end_to_end();
    test_fastq_fast_and_errors();
    printf("c99_test passed\n");
    return 0;
}
