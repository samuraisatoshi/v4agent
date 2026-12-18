#include "v4zip_ffi.h"
#include "v4zip/archive.hpp"
#include "v4zip/ontology/historical_sequence_port.hpp"
#include "v4zip/ontology/sequence_ontology.hpp"
#include "compute/motif_scanner_factory.hpp"
#include "detail/bytes.hpp"
#include "ontology/persistent_homology_session.hpp"

#include <algorithm>
#include <cstring>
#include <limits>
#include <memory>
#include <new>
#include <stdexcept>
#include <vector>

namespace {

void write_error(char* err_buf, size_t err_buf_len, const char* msg) noexcept {
    if (!err_buf || err_buf_len == 0) {
        return;
    }
    if (!msg) {
        err_buf[0] = '\0';
        return;
    }
    std::size_t i = 0;
    while (i + 1 < err_buf_len && msg[i] != '\0') {
        err_buf[i] = msg[i];
        ++i;
    }
    err_buf[i] = '\0';
}

void clear_error(char* err_buf, size_t err_buf_len) noexcept {
    if (err_buf && err_buf_len > 0) {
        err_buf[0] = '\0';
    }
}

int32_t copy_to_buffer(const v4zip::Bytes& src, V4ZipBuffer* out, char* err_buf, size_t err_buf_len) noexcept {
    if (src.empty()) {
        out->data = nullptr;
        out->len = 0;
        return V4ZIP_OK;
    }
    auto* ptr = new (std::nothrow) uint8_t[src.size()];
    if (!ptr) {
        write_error(err_buf, err_buf_len, "out of memory allocating output buffer");
        return V4ZIP_ERR_BAD_ALLOC;
    }
    std::memcpy(ptr, src.data(), src.size());
    out->data = ptr;
    out->len = src.size();
    return V4ZIP_OK;
}

uint64_t read_u64_le(const uint8_t* ptr, size_t offset) noexcept {
    uint64_t v = 0;
    for (unsigned i = 0; i < 8; ++i) {
        v |= static_cast<uint64_t>(ptr[offset + i]) << (8u * i);
    }
    return v;
}

uint32_t read_u32_le(const uint8_t* ptr, size_t offset) noexcept {
    uint32_t v = 0;
    for (unsigned i = 0; i < 4; ++i) {
        v |= static_cast<uint32_t>(ptr[offset + i]) << (8u * i);
    }
    return v;
}

inline std::uint64_t reverse_32_dibits(std::uint64_t w) noexcept {
    std::uint64_t x = ((w >> 2u) & 0x3333333333333333ull) | ((w & 0x3333333333333333ull) << 2u);
    x = ((x >> 4u) & 0x0F0F0F0F0F0F0F0Full) | ((x & 0x0F0F0F0F0F0F0F0Full) << 4u);
    x = ((x >> 8u) & 0x00FF00FF00FF00FFull) | ((x & 0x00FF00FF00FF00FFull) << 8u);
    x = ((x >> 16u) & 0x0000FFFF0000FFFFull) | ((x & 0x0000FFFF0000FFFFull) << 16u);
    return (x >> 32u) | (x << 32u);
}

class FrozenFounderStore final : public v4zip::ontology::HistoricalSequenceStorePort {
    std::vector<std::uint64_t> words_;
    std::uint64_t total_bases_ = 0;
    bool frozen_ = false;

public:
    void freeze() noexcept {
        frozen_ = true;
    }

    std::uint64_t total_bases() const noexcept override {
        return total_bases_;
    }

    void append_bases(const std::uint8_t* bases, std::size_t count) override {
        if (frozen_ || count == 0 || !bases) {
            return;
        }
        const std::uint64_t new_total = total_bases_ + static_cast<std::uint64_t>(count);
        const std::size_t need_words = static_cast<std::size_t>((new_total + 31ull) >> 5u);
        if (words_.size() < need_words) {
            words_.resize(need_words, 0ull);
        }
        for (std::size_t i = 0; i < count; ++i) {
            const std::uint64_t pos = total_bases_ + static_cast<std::uint64_t>(i);
            const std::size_t w_idx = static_cast<std::size_t>(pos >> 5u);
            const unsigned shift = static_cast<unsigned>((pos & 31ull) * 2ull);
            words_[w_idx] |= (static_cast<std::uint64_t>(bases[i] & 3u) << shift);
        }
        total_bases_ = new_total;
    }

    std::uint8_t get_base(std::uint64_t global_pos) const override {
        if (global_pos >= total_bases_) {
            throw std::runtime_error("founder store base index out of range");
        }
        const std::size_t w_idx = static_cast<std::size_t>(global_pos >> 5u);
        const unsigned shift = static_cast<unsigned>((global_pos & 31ull) * 2ull);
        return static_cast<std::uint8_t>((words_[w_idx] >> shift) & 3u);
    }

    std::uint64_t slice32_forward(std::uint64_t global_pos, unsigned valid_bases) const override {
        if (valid_bases == 0u) {
            return 0ull;
        }
        const unsigned count = std::min<unsigned>(32u, valid_bases);
        if (global_pos + count > total_bases_) {
            throw std::runtime_error("founder store forward slice out of range");
        }
        const std::size_t w_idx = static_cast<std::size_t>(global_pos >> 5u);
        const unsigned bit_off = static_cast<unsigned>((global_pos & 31ull) * 2ull);
        std::uint64_t out = words_[w_idx] >> bit_off;
        if (bit_off != 0u && w_idx + 1u < words_.size()) {
            out |= (words_[w_idx + 1u] << (64u - bit_off));
        }
        if (count < 32u) {
            out &= (std::uint64_t{1} << (count * 2u)) - 1ull;
        }
        return out;
    }

    std::uint64_t slice32_reverse(std::uint64_t global_last_pos, unsigned valid_bases) const override {
        if (valid_bases == 0u) {
            return 0ull;
        }
        const unsigned count = std::min<unsigned>(32u, valid_bases);
        if (global_last_pos >= total_bases_ || global_last_pos + 1ull < count) {
            throw std::runtime_error("founder store reverse slice out of range");
        }
        if (count == 32u) {
            return reverse_32_dibits(slice32_forward(global_last_pos - 31ull, 32u));
        }
        std::uint64_t word = 0;
        for (unsigned k = 0; k < count; ++k) {
            word |= (static_cast<std::uint64_t>(get_base(global_last_pos - k)) << (k * 2u));
        }
        return word;
    }
};

}

struct V4ZipFounderSession {
    FrozenFounderStore store;
    std::unique_ptr<v4zip::ontology::PersistentHomologyContext> base_ctx;
};

extern "C" {

void v4zip_buffer_free(V4ZipBuffer* buf) {
    if (!buf) {
        return;
    }
    delete[] buf->data;
    buf->data = nullptr;
    buf->len = 0;
}

int32_t v4zip_compress_frame(
    const uint8_t* input,
    size_t input_len,
    uint8_t fastq,
    uint8_t fasta_continuation,
    uint8_t low_memory_mode,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!out || (input == nullptr && input_len > 0)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_compress_frame");
        return V4ZIP_ERR_INVALID_ARG;
    }
    out->data = nullptr;
    out->len = 0;
    try {
        v4zip::Bytes in_bytes;
        if (input_len > 0) {
            in_bytes.assign(input, input + input_len);
        }
        const v4zip::Bytes frame = v4zip::compress_archive_frame(
            in_bytes,
            fastq != 0,
            fasta_continuation != 0,
            low_memory_mode != 0,
            nullptr);
        return copy_to_buffer(frame, out, err_buf, err_buf_len);
    } catch (const std::bad_alloc& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_BAD_ALLOC;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_RUNTIME;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception");
        return V4ZIP_ERR_UNKNOWN;
    }
}

int32_t v4zip_inspect_frame_header(
    const uint8_t* data,
    size_t available_bytes,
    V4ZipFrameHeaderInfo* out,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!out || (data == nullptr && available_bytes > 0)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_inspect_frame_header");
        return V4ZIP_ERR_INVALID_ARG;
    }
    std::memset(out, 0, sizeof(*out));
    try {
        const auto info = v4zip::inspect_archive_frame_header(data, available_bytes);
        out->version = static_cast<uint32_t>(info.version);
        out->fastq = info.fastq ? 1 : 0;
        out->fasta_continuation = info.fasta_continuation ? 1 : 0;
        out->persistent_history = info.persistent_history ? 1 : 0;
        out->reserved = 0;
        out->original_bytes = info.original_bytes;
        out->compressed_frame_bytes = info.compressed_frame_bytes;
        return V4ZIP_OK;
    } catch (const std::bad_alloc& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_BAD_ALLOC;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_RUNTIME;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception");
        return V4ZIP_ERR_UNKNOWN;
    }
}

int32_t v4zip_decompress_frame(
    const uint8_t* frame,
    size_t frame_len,
    size_t max_output,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!out || (frame == nullptr && frame_len > 0)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_decompress_frame");
        return V4ZIP_ERR_INVALID_ARG;
    }
    out->data = nullptr;
    out->len = 0;
    try {
        v4zip::Bytes in_bytes;
        if (frame_len > 0) {
            in_bytes.assign(frame, frame + frame_len);
        }
        const v4zip::Bytes restored = v4zip::decompress_archive_frame(in_bytes, max_output, nullptr);
        return copy_to_buffer(restored, out, err_buf, err_buf_len);
    } catch (const std::bad_alloc& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_BAD_ALLOC;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_RUNTIME;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception");
        return V4ZIP_ERR_UNKNOWN;
    }
}

int32_t v4zip_decompress_archive(
    const uint8_t* archive,
    size_t archive_len,
    size_t max_output,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!out || (archive == nullptr && archive_len > 0)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_decompress_archive");
        return V4ZIP_ERR_INVALID_ARG;
    }
    out->data = nullptr;
    out->len = 0;
    try {
        v4zip::Bytes in_bytes;
        if (archive_len > 0) {
            in_bytes.assign(archive, archive + archive_len);
        }
        const v4zip::Bytes restored = v4zip::decompress_archive(in_bytes, max_output);
        return copy_to_buffer(restored, out, err_buf, err_buf_len);
    } catch (const std::bad_alloc& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_BAD_ALLOC;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_RUNTIME;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception");
        return V4ZIP_ERR_UNKNOWN;
    }
}

int32_t v4zip_extract_frame_ontology(
    const uint8_t* frame,
    size_t frame_len,
    V4ZipFrameOntologyInfo* out,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!out || (frame == nullptr && frame_len > 0)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_extract_frame_ontology");
        return V4ZIP_ERR_INVALID_ARG;
    }
    std::memset(out, 0, sizeof(*out));
    try {
        const auto hdr = v4zip::inspect_archive_frame_header(frame, frame_len);
        out->version = static_cast<uint32_t>(hdr.version);
        out->fastq = hdr.fastq ? 1 : 0;
        out->original_bytes = hdr.original_bytes;

        if (hdr.version >= 2 && frame_len >= v4zip::kMaxArchiveHeaderBytes) {
            out->dna_bases = read_u64_le(frame, 24);
            out->original_crc32 = read_u32_le(frame, 32);
            const uint64_t dna_encoded_bytes = read_u64_le(frame, 64);

            if (hdr.version == 5 &&
                dna_encoded_bytes > 0 &&
                dna_encoded_bytes <= frame_len - v4zip::kMaxArchiveHeaderBytes) {
                const uint8_t strategy = frame[v4zip::kMaxArchiveHeaderBytes];
                out->dna_strategy = strategy;

                if (strategy == 5 && dna_encoded_bytes > 1) {
                    const uint8_t* payload_begin = frame + v4zip::kMaxArchiveHeaderBytes + 1;
                    const uint8_t* payload_end = frame + v4zip::kMaxArchiveHeaderBytes + dna_encoded_bytes;
                    const v4zip::Bytes payload(payload_begin, payload_end);
                    std::size_t pos = 0;
                    const std::size_t dict_size = v4zip::detail::read_size(payload, pos);
                    if (dict_size > v4zip::ontology::MdlAdmissionPolicy::kMaxDictionaryEntries) {
                        v4zip::detail::fail("ontological dict exceeds bound");
                    }
                    for (std::size_t d = 0; d < dict_size; ++d) {
                        (void)v4zip::detail::read_size(payload, pos);
                    }
                    const std::size_t lit_count = v4zip::detail::read_size(payload, pos);
                    (void)v4zip::detail::read_size(payload, pos);
                    (void)v4zip::detail::read_size(payload, pos);
                    const std::size_t snp_total_count = v4zip::detail::read_size(payload, pos);

                    out->dict_entries = static_cast<uint32_t>(dict_size);
                    out->literal_bases = static_cast<uint64_t>(lit_count);
                    out->snp_count = static_cast<uint64_t>(snp_total_count);
                }
            }
        }
        return V4ZIP_OK;
    } catch (const std::bad_alloc& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_BAD_ALLOC;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_RUNTIME;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception");
        return V4ZIP_ERR_UNKNOWN;
    }
}

int32_t v4zip_founder_create(
    const uint8_t* founder_input,
    size_t input_len,
    uint8_t fastq,
    V4ZipFounderSession** out_session,
    V4ZipBuffer* out_founder_frame,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!out_session || !out_founder_frame || (founder_input == nullptr && input_len > 0)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_founder_create");
        return V4ZIP_ERR_INVALID_ARG;
    }
    *out_session = nullptr;
    out_founder_frame->data = nullptr;
    out_founder_frame->len = 0;
    try {
        auto session = std::make_unique<V4ZipFounderSession>();
        auto scanner = v4zip::compute::MotifScannerFactory::create_default();
        session->base_ctx = std::make_unique<v4zip::ontology::PersistentHomologyContext>(
            session->store, std::move(scanner));
        v4zip::Bytes in_bytes;
        if (input_len > 0) {
            in_bytes.assign(founder_input, founder_input + input_len);
        }
        (void)v4zip::compress_archive_frame(
            in_bytes,
            fastq != 0,
            false,
            false,
            session->base_ctx.get());
        session->store.freeze();
        const v4zip::Bytes frame = v4zip::compress_archive_frame(
            in_bytes,
            fastq != 0,
            false,
            false,
            nullptr);
        const int32_t rc = copy_to_buffer(frame, out_founder_frame, err_buf, err_buf_len);
        if (rc != V4ZIP_OK) {
            return rc;
        }
        *out_session = session.release();
        return V4ZIP_OK;
    } catch (const std::bad_alloc& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_BAD_ALLOC;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_RUNTIME;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception");
        return V4ZIP_ERR_UNKNOWN;
    }
}

int32_t v4zip_founder_compress_delta(
    V4ZipFounderSession* session,
    const uint8_t* delta_input,
    size_t input_len,
    uint8_t fastq,
    uint8_t fasta_continuation,
    V4ZipBuffer* out_delta_frame,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!session || !session->base_ctx || !out_delta_frame || (delta_input == nullptr && input_len > 0)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_founder_compress_delta");
        return V4ZIP_ERR_INVALID_ARG;
    }
    out_delta_frame->data = nullptr;
    out_delta_frame->len = 0;
    try {
        v4zip::ontology::PersistentHomologyContext delta_ctx(*session->base_ctx);
        v4zip::Bytes in_bytes;
        if (input_len > 0) {
            in_bytes.assign(delta_input, delta_input + input_len);
        }
        const v4zip::Bytes frame = v4zip::compress_archive_frame(
            in_bytes,
            fastq != 0,
            fasta_continuation != 0,
            false,
            &delta_ctx);
        return copy_to_buffer(frame, out_delta_frame, err_buf, err_buf_len);
    } catch (const std::bad_alloc& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_BAD_ALLOC;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_RUNTIME;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception");
        return V4ZIP_ERR_UNKNOWN;
    }
}

void v4zip_founder_free(V4ZipFounderSession* session) {
    delete session;
}

int32_t v4zip_decompress_frame_with_founder(
    const uint8_t* founder_frame,
    size_t founder_len,
    const uint8_t* target_frame,
    size_t target_len,
    size_t max_output,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!out ||
        (founder_frame == nullptr && founder_len > 0) ||
        (target_frame == nullptr && target_len > 0)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_decompress_frame_with_founder");
        return V4ZIP_ERR_INVALID_ARG;
    }
    out->data = nullptr;
    out->len = 0;
    try {
        FrozenFounderStore store;
        const auto founder_hdr = v4zip::inspect_archive_frame_header(founder_frame, founder_len);
        if (founder_hdr.original_bytes > std::numeric_limits<size_t>::max()) {
            write_error(err_buf, err_buf_len, "founder frame exceeds platform size");
            return V4ZIP_ERR_RUNTIME;
        }
        const size_t founder_max = std::max<size_t>(
            max_output,
            static_cast<size_t>(founder_hdr.original_bytes));
        v4zip::Bytes founder_bytes;
        if (founder_len > 0) {
            founder_bytes.assign(founder_frame, founder_frame + founder_len);
        }
        (void)v4zip::decompress_archive_frame(founder_bytes, founder_max, &store);
        store.freeze();

        v4zip::Bytes target_bytes;
        if (target_len > 0) {
            target_bytes.assign(target_frame, target_frame + target_len);
        }
        const v4zip::Bytes restored = v4zip::decompress_archive_frame(target_bytes, max_output, &store);
        return copy_to_buffer(restored, out, err_buf, err_buf_len);
    } catch (const std::bad_alloc& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_BAD_ALLOC;
    } catch (const std::exception& e) {
        write_error(err_buf, err_buf_len, e.what());
        return V4ZIP_ERR_RUNTIME;
    } catch (...) {
        write_error(err_buf, err_buf_len, "unknown C++ exception");
        return V4ZIP_ERR_UNKNOWN;
    }
}

}
