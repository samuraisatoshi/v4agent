#include "v4zip_ffi.h"
#include "v4zip/archive.hpp"
#include "v4zip/ontology/historical_sequence_port.hpp"
#include "v4zip/ontology/sequence_ontology.hpp"
#include "v4zip/v4.hpp"
#include "detail/bytes.hpp"
#include "detail/dna_config.hpp"
#include "detail/predictor_v3.hpp"
#include "detail/range.hpp"
#include "detail/side_streams.hpp"
#include "fastq/active_quality_codec.hpp"
#include "fastq/columnar_structure_codec.hpp"
#include "fastq/header_ontology_codec.hpp"

#include <algorithm>
#include <array>
#include <condition_variable>
#include <cstring>
#include <limits>
#include <memory>
#include <mutex>
#include <new>
#include <stdexcept>
#include <vector>

namespace {

constexpr std::size_t kStreamCount = 8;
constexpr std::size_t kHeaderSize = 48 + 32 * kStreamCount;
constexpr std::array<std::uint8_t, 8> kMagic{'V', '4', 'Z', 'I', 'P', 'N', 'E', 'W'};
constexpr std::uint8_t kOntologicalStrategyTag = 5u;
constexpr std::size_t kFounderBuckets = std::size_t{1} << 16;
constexpr std::size_t kLocalBuckets = std::size_t{1} << 14;
constexpr std::size_t kMaxConcurrentPredictors = 6;
std::mutex g_predictor_slot_mutex;
std::condition_variable g_predictor_slot_cv;
std::size_t g_active_predictors = 0;

struct PredictorSlotGuard {
    PredictorSlotGuard() {
        std::unique_lock<std::mutex> lock(g_predictor_slot_mutex);
        g_predictor_slot_cv.wait(lock, [] { return g_active_predictors < kMaxConcurrentPredictors; });
        ++g_active_predictors;
    }
    ~PredictorSlotGuard() {
        {
            std::lock_guard<std::mutex> lock(g_predictor_slot_mutex);
            --g_active_predictors;
        }
        g_predictor_slot_cv.notify_one();
    }
};

enum CompactStream : std::size_t {
    kDnaStream = 0,
    kStructureStream = 1,
    kIdentifierStream = 2,
    kCaseStream = 3,
    kAmbiguityStream = 4,
    kTerminatorStream = 5,
    kSeparatorStream = 6,
    kQualityStream = 7
};

struct CompactSlot {
    std::uint32_t word = 0;
    std::uint32_t end_tr = 0;
};

struct CompactBucket {
    CompactSlot s[2]{};

    void push(std::uint32_t w, std::uint32_t et) noexcept {
        s[1] = s[0];
        s[0] = {w, et};
    }
};

inline std::uint32_t mix32(std::uint32_t x) noexcept {
    x ^= x >> 16u;
    x *= 0x7feb352du;
    x ^= x >> 15u;
    x *= 0x846ca68bu;
    x ^= x >> 16u;
    return x;
}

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

struct CompactLine {
    std::size_t start;
    std::size_t content_end;
    std::size_t end;
};

CompactLine next_line(const v4zip::Bytes& input, std::size_t& pos) {
    const auto start = pos;
    while (pos < input.size() && input[pos] != '\n') ++pos;
    auto content_end = pos;
    if (pos < input.size() && pos > start && input[pos - 1] == '\r') --content_end;
    if (pos < input.size()) ++pos;
    return {start, content_end, pos};
}

int dna_symbol(std::uint8_t c) noexcept {
    switch (c) {
        case 'A': case 'a': return 0;
        case 'C': case 'c': return 1;
        case 'G': case 'g': return 2;
        case 'T': case 't': return 3;
        default: return -1;
    }
}

struct CompactRawStreams {
    std::array<v4zip::Bytes, kStreamCount> data;
    std::vector<std::size_t> identifiers;
    std::vector<std::size_t> separators;
    std::vector<std::size_t> quality_boundaries;
    std::vector<std::uint8_t> quality_ambig_mask;
    v4zip::detail::DnaConfig config;
};

CompactRawStreams decompose_compact(const v4zip::Bytes& input, bool fastq, bool fasta_continuation) {
    CompactRawStreams s;
    auto emit = [&](const CompactLine& line, unsigned type) {
        const auto length = line.content_end - line.start;
        auto& structure = s.data[kStructureStream];
        structure.push_back(static_cast<std::uint8_t>(type));
        v4zip::detail::varint(structure, length);
        s.data[kTerminatorStream].push_back(static_cast<std::uint8_t>(line.end - line.content_end));
        if (type != 1) {
            if (type == 0 && !fastq) s.config.record_boundaries.push_back(s.data[kDnaStream].size());
            const auto stream = type == 0 ? kIdentifierStream : (type == 2 ? kSeparatorStream : kQualityStream);
            auto& target = s.data[stream];
            target.insert(
                target.end(),
                input.begin() + static_cast<std::ptrdiff_t>(line.start),
                input.begin() + static_cast<std::ptrdiff_t>(line.content_end));
            if (type == 0) s.identifiers.push_back(length);
            else if (type == 2) s.separators.push_back(length);
            return;
        }
        auto& dna = s.data[kDnaStream];
        const auto before = dna.size();
        if (fastq) {
            s.config.record_boundaries.push_back(before);
            s.quality_boundaries.push_back(s.quality_ambig_mask.size());
        }
        std::size_t previous = line.start;
        for (auto i = line.start; i < line.content_end;) {
            const auto base = dna_symbol(input[i]);
            if (base >= 0) {
                auto& cases = s.data[kCaseStream];
                if (dna.size() % 8 == 0) cases.push_back(0);
                if (input[i] >= 'a' && input[i] <= 'z') {
                    cases.back() |= static_cast<std::uint8_t>(1u << (dna.size() % 8));
                }
                dna.push_back(static_cast<std::uint8_t>(base));
                if (fastq) s.quality_ambig_mask.push_back(0u);
                ++i;
            } else {
                const auto start = i++;
                while (i < line.content_end && input[i] == input[start]) ++i;
                auto& ambiguity = s.data[kAmbiguityStream];
                v4zip::detail::varint(ambiguity, start - previous);
                v4zip::detail::varint(ambiguity, i - start);
                ambiguity.push_back(input[start]);
                if (fastq) s.quality_ambig_mask.insert(s.quality_ambig_mask.end(), i - start, 1u);
                previous = i;
            }
        }
        v4zip::detail::varint(structure, dna.size() - before);
    };

    std::size_t pos = 0;
    if (!fastq) {
        if (!fasta_continuation && !input.empty() && input[0] != '>') {
            v4zip::detail::fail("FASTA must start with a header");
        }
        while (pos < input.size()) {
            const auto line = next_line(input, pos);
            emit(line, (line.start < input.size() && input[line.start] == '>') ? 0 : 1);
        }
    } else {
        if (fasta_continuation) v4zip::detail::fail("FASTQ does not support continuation frames");
        while (pos < input.size()) {
            const auto header = next_line(input, pos);
            if (header.content_end == header.start || input[header.start] != '@' || pos == input.size()) {
                v4zip::detail::fail("invalid FASTQ header");
            }
            const auto sequence = next_line(input, pos);
            if (pos == input.size()) v4zip::detail::fail("truncated FASTQ sequence");
            const auto separator = next_line(input, pos);
            if (separator.content_end == separator.start || input[separator.start] != '+' ||
                (pos == input.size() && (sequence.content_end != sequence.start || separator.end == separator.content_end))) {
                v4zip::detail::fail("invalid FASTQ separator");
            }
            const auto quality = next_line(input, pos);
            if (sequence.content_end - sequence.start != quality.content_end - quality.start) {
                v4zip::detail::fail("FASTQ sequence and quality lengths differ");
            }
            emit(header, 0);
            emit(sequence, 1);
            emit(separator, 2);
            emit(quality, 3);
        }
    }
    return s;
}

v4zip::Bytes encode_compact_dna(
    const v4zip::Bytes& dna,
    const FrozenFounderStore* founder_store,
    const std::vector<CompactBucket>* founder_tbl16) {
    if (dna.empty()) {
        v4zip::detail::RangeEncoder empty_enc;
        return empty_enc.finish();
    }

    constexpr unsigned K16 = v4zip::ontology::MdlAdmissionPolicy::kMotifLength;
    const std::uint64_t mask16 = v4zip::word_mask(K16);
    const std::size_t n = dna.size();
    const std::uint64_t page_offset = founder_store ? founder_store->total_bases() : 0ull;

    std::vector<CompactBucket> local_tbl16(kLocalBuckets);

    v4zip::Bytes tokens;
    v4zip::Bytes literals;
    tokens.reserve(n / 64u + 64u);
    literals.reserve(n / 4u + 64u);

    std::size_t lit_start = 0;
    auto flush_lits = [&](std::size_t upto) {
        if (upto <= lit_start) return;
        const std::size_t run = upto - lit_start;
        tokens.push_back(static_cast<std::uint8_t>(v4zip::ontology::OntologicalTokenKind::LiteralRun));
        v4zip::detail::varint(tokens, run);
        literals.insert(
            literals.end(),
            dna.begin() + static_cast<std::ptrdiff_t>(lit_start),
            dna.begin() + static_cast<std::ptrdiff_t>(upto));
        lit_start = upto;
    };

    auto get_global_base = [&](std::uint64_t gpos) -> std::uint8_t {
        if (gpos < page_offset) {
            return founder_store->get_base(gpos);
        }
        return static_cast<std::uint8_t>(dna[static_cast<std::size_t>(gpos - page_offset)] & 3u);
    };

    std::uint64_t w16 = 0;
    std::size_t i = 0;
    while (i < n) {
        w16 = ((w16 << 2u) | (dna[i] & 3u)) & mask16;
        const bool has16 = (i + 1u >= K16) && (i + 1u - K16 >= lit_start);
        if (!has16) {
            if (i + 1u >= K16 && ((i + 1u) & 3u) == 0u) {
                const auto c16 = v4zip::canonical_word(w16, K16);
                const std::uint32_t w32 = static_cast<std::uint32_t>(c16.word);
                const std::size_t lidx = mix32(w32) & (kLocalBuckets - 1u);
                local_tbl16[lidx].push(w32, static_cast<std::uint32_t>(((i + 1u) << 2u) | c16.transform));
            }
            ++i;
            continue;
        }

        const std::size_t start16 = i + 1u - K16;
        const auto c16 = v4zip::canonical_word(w16, K16);
        const std::uint32_t w32 = static_cast<std::uint32_t>(c16.word);
        const std::uint32_t h = mix32(w32);

        std::size_t best_match_start = 0;
        std::size_t best_len = 0;
        std::uint64_t best_dist = 0;
        std::uint8_t best_flags = 0;
        std::int32_t best_gain = 0;

        auto evaluate_anchor = [&](std::uint64_t prev_end_global, unsigned prev_tr) {
            if (prev_end_global < K16) return;
            const std::uint64_t prev_start_global = prev_end_global - K16;
            const std::uint64_t cur_start_global = page_offset + start16;
            if (prev_start_global >= cur_start_global) return;

            const unsigned rel = static_cast<unsigned>(c16.transform) ^ prev_tr;
            const bool rev_dir = (rel & 1u) != 0;
            const unsigned comp = (rel & 2u) ? 3u : 0u;
            std::uint64_t src_global = rev_dir ? (prev_end_global - 1ull) : prev_start_global;
            if (src_global >= cur_start_global) return;

            std::size_t tgt_local = start16;
            while (tgt_local > lit_start) {
                const std::uint64_t next_tgt_global = page_offset + tgt_local - 1ull;
                if (!rev_dir) {
                    if (src_global == 0ull) break;
                    if (((get_global_base(src_global - 1ull) ^ comp) & 3u) != (dna[tgt_local - 1u] & 3u)) break;
                    --tgt_local;
                    --src_global;
                } else {
                    if (src_global + 1ull >= next_tgt_global) break;
                    if (((get_global_base(src_global + 1ull) ^ comp) & 3u) != (dna[tgt_local - 1u] & 3u)) break;
                    --tgt_local;
                    ++src_global;
                }
            }

            const std::uint64_t tgt_global = page_offset + tgt_local;
            const std::uint64_t dist = tgt_global - src_global;
            const std::uint64_t max_target = n - tgt_local;
            const std::uint64_t max_source = rev_dir
                ? (src_global + 1ull)
                : std::min<std::uint64_t>(dist, (page_offset + n) - src_global);
            const std::size_t cap = static_cast<std::size_t>(std::min<std::uint64_t>({32768ull, max_target, max_source}));
            if (cap < K16) return;

            std::size_t ext = 0;
            while (ext < cap) {
                const std::uint64_t s_idx = rev_dir ? (src_global - ext) : (src_global + ext);
                if (((get_global_base(s_idx) ^ comp) & 3u) != (dna[tgt_local + ext] & 3u)) break;
                ++ext;
            }
            if (tgt_local + ext <= i) return;

            const bool ok = (ext >= v4zip::ontology::MdlAdmissionPolicy::kMinExactHomologyLength) ||
                (ext >= v4zip::ontology::MdlAdmissionPolicy::kMinShortLocalHomologyLength &&
                 dist < v4zip::ontology::MdlAdmissionPolicy::kShortLocalDistanceCap);
            if (!ok) return;

            const std::int32_t gain = v4zip::ontology::MdlAdmissionPolicy::exact_homology_gain(
                ext, static_cast<std::size_t>(std::min<std::uint64_t>(dist, 0x7FFFFFFFull)));
            if (gain > best_gain) {
                best_gain = gain;
                best_match_start = tgt_local;
                best_len = ext;
                best_dist = dist;
                best_flags = static_cast<std::uint8_t>(rel);
            }
        };

        if (founder_tbl16 && !founder_tbl16->empty()) {
            const auto& fbucket = (*founder_tbl16)[h & (kFounderBuckets - 1u)];
            for (const auto& slot : fbucket.s) {
                if (slot.end_tr != 0u && slot.word == w32) {
                    evaluate_anchor(static_cast<std::uint64_t>(slot.end_tr >> 2u), slot.end_tr & 3u);
                }
            }
        }

        if (best_gain < 256) {
            const auto& lbucket = local_tbl16[h & (kLocalBuckets - 1u)];
            for (const auto& slot : lbucket.s) {
                if (slot.end_tr != 0u && slot.word == w32) {
                    evaluate_anchor(page_offset + static_cast<std::uint64_t>(slot.end_tr >> 2u), slot.end_tr & 3u);
                }
            }
        }

        if (best_len > 0) {
            flush_lits(best_match_start);
            tokens.push_back(static_cast<std::uint8_t>(1u + best_flags));
            v4zip::detail::varint(tokens, best_dist);
            v4zip::detail::varint(tokens, best_len);

            const std::size_t match_end = best_match_start + best_len;
            for (std::size_t j = i; j < match_end; ++j) {
                if (j > i) {
                    w16 = ((w16 << 2u) | (dna[j] & 3u)) & mask16;
                }
                if (((j + 1u) & 3u) == 0u || j == i) {
                    const auto lc = v4zip::canonical_word(w16, K16);
                    const std::uint32_t lw32 = static_cast<std::uint32_t>(lc.word);
                    local_tbl16[mix32(lw32) & (kLocalBuckets - 1u)].push(
                        lw32, static_cast<std::uint32_t>(((j + 1u) << 2u) | lc.transform));
                }
            }
            i = match_end;
            lit_start = i;
            continue;
        }

        local_tbl16[h & (kLocalBuckets - 1u)].push(
            w32, static_cast<std::uint32_t>(((i + 1u) << 2u) | c16.transform));
        ++i;
    }

    flush_lits(n);

    v4zip::Bytes enc_lits;
    if (literals.empty()) {
        v4zip::detail::RangeEncoder empty_lit_enc;
        enc_lits = empty_lit_enc.finish();
    } else {
        PredictorSlotGuard predictor_slot;
        v4zip::detail::PredictorV3 literal_model(v4zip::detail::DnaStrategy::coding_large);
        v4zip::detail::RangeEncoder lit_enc;
        for (std::size_t j = 0; j < literals.size(); ++j) {
            lit_enc.put(literals[j], literal_model.predict(literals, j));
            literal_model.observe(literals[j], j);
        }
        enc_lits = lit_enc.finish();
    }
    const v4zip::Bytes enc_toks = v4zip::detail::pack(tokens);

    v4zip::Bytes out;
    out.reserve(1u + 64u + enc_toks.size() + enc_lits.size());
    out.push_back(kOntologicalStrategyTag);
    v4zip::detail::varint(out, 0);
    v4zip::detail::varint(out, literals.size());
    v4zip::detail::varint(out, tokens.size());
    v4zip::detail::varint(out, enc_toks.size());
    v4zip::detail::varint(out, 0);
    v4zip::detail::varint(out, 0);
    v4zip::detail::varint(out, 0);
    out.insert(out.end(), enc_toks.begin(), enc_toks.end());
    out.insert(out.end(), enc_lits.begin(), enc_lits.end());
    return out;
}

std::uint32_t compute_header_crc(v4zip::Bytes& header) {
    v4zip::detail::put(header, 40, 0, 4);
    return v4zip::detail::crc32(header.data(), kHeaderSize);
}

v4zip::Bytes encode_compact_format5_frame(
    const v4zip::Bytes& input,
    bool fastq,
    bool fasta_continuation,
    const FrozenFounderStore* founder_store,
    const std::vector<CompactBucket>* founder_tbl16,
    v4zip::Bytes* out_founder_dna) {
    auto raw = decompose_compact(input, fastq, fasta_continuation);
    if (out_founder_dna) {
        *out_founder_dna = raw.data[kDnaStream];
    }

    std::array<v4zip::Bytes, kStreamCount> encoded;
    std::array<unsigned, kStreamCount> methods{};

    encoded[kDnaStream] = encode_compact_dna(raw.data[kDnaStream], founder_store, founder_tbl16);
    methods[kDnaStream] = 0u;

    encoded[kQualityStream] = v4zip::detail::pack(raw.data[kQualityStream]);
    methods[kQualityStream] = 1u;
    if (fastq && !raw.data[kQualityStream].empty()) {
        auto q4 = v4zip::fastq::ActiveQualityCodec::encode(
            raw.data[kQualityStream],
            raw.quality_boundaries,
            raw.quality_ambig_mask,
            raw.data[kDnaStream]);
        if (!q4.empty() && q4.size() < encoded[kQualityStream].size()) {
            encoded[kQualityStream] = std::move(q4);
            methods[kQualityStream] = 4u;
        }
    }

    for (std::size_t k = 0; k < 2; ++k) {
        const auto s_idx = k == 0 ? kIdentifierStream : kSeparatorStream;
        const auto& rec_lens = k == 0 ? raw.identifiers : raw.separators;
        encoded[s_idx] = v4zip::detail::pack(raw.data[s_idx]);
        methods[s_idx] = 1u;
        if (!raw.data[s_idx].empty()) {
            const auto tokens = v4zip::detail::encode_identifiers(raw.data[s_idx], rec_lens);
            const auto packed = v4zip::detail::pack(tokens);
            v4zip::Bytes m2(8);
            v4zip::detail::put(m2, 0, tokens.size(), 8);
            m2.insert(m2.end(), packed.begin(), packed.end());
            if (m2.size() < encoded[s_idx].size()) {
                encoded[s_idx] = std::move(m2);
                methods[s_idx] = 2u;
            }
            auto m4 = v4zip::fastq::HeaderOntologyCodec::encode(raw.data[s_idx], rec_lens);
            if (m4.size() < encoded[s_idx].size()) {
                encoded[s_idx] = std::move(m4);
                methods[s_idx] = 4u;
            }
        }
    }

    encoded[kStructureStream] = v4zip::detail::pack(raw.data[kStructureStream]);
    methods[kStructureStream] = 1u;
    if (!raw.data[kStructureStream].empty()) {
        auto s_m4 = v4zip::fastq::ColumnarStructureCodec::encode(raw.data[kStructureStream]);
        if (s_m4.size() < encoded[kStructureStream].size()) {
            encoded[kStructureStream] = std::move(s_m4);
            methods[kStructureStream] = 4u;
        }
    }

    for (auto s_idx : {kCaseStream, kAmbiguityStream, kTerminatorStream}) {
        encoded[s_idx] = v4zip::detail::pack(raw.data[s_idx]);
        methods[s_idx] = 1u;
    }

    v4zip::Bytes result(kHeaderSize);
    std::copy(kMagic.begin(), kMagic.end(), result.begin());
    v4zip::detail::put(result, 8, 5, 4);
    v4zip::detail::put(result, 12, fastq ? 1 : 0, 4);
    v4zip::detail::put(result, 16, input.size(), 8);
    v4zip::detail::put(result, 24, raw.data[kDnaStream].size(), 8);
    v4zip::detail::put(result, 32, v4zip::detail::crc32(input), 4);
    v4zip::detail::put(result, 36, kStreamCount, 4);
    const unsigned frame_flags = (fasta_continuation ? 1u : 0u) | (founder_store ? 2u : 0u);
    v4zip::detail::put(result, 44, frame_flags, 4);

    for (std::size_t i = 0; i < kStreamCount; ++i) {
        const auto at = 48 + 32 * i;
        v4zip::detail::put(result, at, i + 1, 4);
        v4zip::detail::put(result, at + 4, methods[i], 4);
        v4zip::detail::put(result, at + 8, raw.data[i].size(), 8);
        v4zip::detail::put(result, at + 16, encoded[i].size(), 8);
        v4zip::detail::put(result, at + 24, v4zip::detail::crc32(encoded[i]), 4);
    }
    v4zip::detail::put(result, 40, compute_header_crc(result), 4);
    for (const auto& stream : encoded) {
        result.insert(result.end(), stream.begin(), stream.end());
    }
    return result;
}

}

struct V4ZipFounderSession {
    uint8_t profile = V4ZIP_PROFILE_MAX_COMPRESSION;
    FrozenFounderStore store;
    std::vector<CompactBucket> founder_tbl16;
    std::unique_ptr<v4zip::FounderEncodingSession> stream_opt_session;
};

struct V4ZipDecodedFounder {
    v4zip::DecodedFounderStore store;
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

int32_t v4zip_compress_frame_with_profile(
    const uint8_t* input,
    size_t input_len,
    uint8_t fastq,
    uint8_t fasta_continuation,
    uint8_t low_memory_mode,
    uint8_t profile,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!out || (input == nullptr && input_len > 0) ||
        (profile != V4ZIP_PROFILE_MAX_COMPRESSION && profile != V4ZIP_PROFILE_STREAM_OPTIMIZED)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_compress_frame_with_profile");
        return V4ZIP_ERR_INVALID_ARG;
    }
    out->data = nullptr;
    out->len = 0;
    try {
        v4zip::Bytes in_bytes;
        if (input_len > 0) {
            in_bytes.assign(input, input + input_len);
        }
        v4zip::Bytes frame;
        if (profile == V4ZIP_PROFILE_STREAM_OPTIMIZED) {
            frame = v4zip::compress_archive_frame(
                in_bytes,
                fastq != 0,
                fasta_continuation != 0,
                low_memory_mode != 0,
                nullptr,
                v4zip::CompressionProfile::StreamOptimized);
        } else {
            PredictorSlotGuard predictor_slot;
            frame = v4zip::compress_archive_frame(
                in_bytes,
                fastq != 0,
                fasta_continuation != 0,
                low_memory_mode != 0,
                nullptr,
                v4zip::CompressionProfile::MaxCompression);
        }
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

int32_t v4zip_compress_frame(
    const uint8_t* input,
    size_t input_len,
    uint8_t fastq,
    uint8_t fasta_continuation,
    uint8_t low_memory_mode,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len) {
    return v4zip_compress_frame_with_profile(
        input,
        input_len,
        fastq,
        fasta_continuation,
        low_memory_mode,
        V4ZIP_PROFILE_MAX_COMPRESSION,
        out,
        err_buf,
        err_buf_len);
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
        out->profile = (info.profile == v4zip::CompressionProfile::StreamOptimized)
            ? V4ZIP_PROFILE_STREAM_OPTIMIZED
            : V4ZIP_PROFILE_MAX_COMPRESSION;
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
        const auto hdr = v4zip::inspect_archive_frame_header(frame, frame_len);
        v4zip::Bytes in_bytes;
        if (frame_len > 0) {
            in_bytes.assign(frame, frame + frame_len);
        }
        v4zip::Bytes restored;
        if (hdr.profile == v4zip::CompressionProfile::StreamOptimized) {
            restored = v4zip::decompress_archive_frame(in_bytes, max_output, nullptr);
        } else {
            PredictorSlotGuard predictor_slot;
            restored = v4zip::decompress_archive_frame(in_bytes, max_output, nullptr);
        }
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
        v4zip::Bytes restored;
        {
            PredictorSlotGuard predictor_slot;
            restored = v4zip::decompress_archive(in_bytes, max_output);
        }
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
                } else if (strategy == 6) {
                    out->literal_bases = out->dna_bases;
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

int32_t v4zip_founder_create_with_profile(
    const uint8_t* founder_input,
    size_t input_len,
    uint8_t fastq,
    uint8_t profile,
    V4ZipFounderSession** out_session,
    V4ZipBuffer* out_founder_frame,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!out_session || !out_founder_frame || (founder_input == nullptr && input_len > 0) ||
        (profile != V4ZIP_PROFILE_MAX_COMPRESSION && profile != V4ZIP_PROFILE_STREAM_OPTIMIZED)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_founder_create_with_profile");
        return V4ZIP_ERR_INVALID_ARG;
    }
    *out_session = nullptr;
    out_founder_frame->data = nullptr;
    out_founder_frame->len = 0;
    try {
        auto session = std::make_unique<V4ZipFounderSession>();
        session->profile = profile;
        v4zip::Bytes in_bytes;
        if (input_len > 0) {
            in_bytes.assign(founder_input, founder_input + input_len);
        }
        const bool is_cont = (!fastq && !in_bytes.empty() && in_bytes[0] != '>');
        v4zip::Bytes frame;

        if (profile == V4ZIP_PROFILE_STREAM_OPTIMIZED) {
            session->stream_opt_session = std::make_unique<v4zip::FounderEncodingSession>(
                in_bytes,
                fastq != 0,
                is_cont,
                v4zip::CompressionProfile::StreamOptimized);
            frame = session->stream_opt_session->founder_frame();
        } else {
            v4zip::Bytes founder_dna;
            frame = encode_compact_format5_frame(
                in_bytes,
                fastq != 0,
                is_cont,
                nullptr,
                nullptr,
                &founder_dna);

            if (!founder_dna.empty()) {
                session->store.append_bases(founder_dna.data(), founder_dna.size());
            }
            session->store.freeze();

            constexpr unsigned K16 = v4zip::ontology::MdlAdmissionPolicy::kMotifLength;
            if (founder_dna.size() >= K16) {
                session->founder_tbl16.resize(kFounderBuckets);
                const std::uint64_t mask16 = v4zip::word_mask(K16);
                std::uint64_t w16 = 0;
                for (std::size_t j = 0; j < founder_dna.size(); ++j) {
                    w16 = ((w16 << 2u) | (founder_dna[j] & 3u)) & mask16;
                    if (j + 1u >= K16 && (((j + 1u) & 3u) == 0u || j + 1u == K16)) {
                        const auto c16 = v4zip::canonical_word(w16, K16);
                        const std::uint32_t w32 = static_cast<std::uint32_t>(c16.word);
                        const std::size_t idx = mix32(w32) & (kFounderBuckets - 1u);
                        session->founder_tbl16[idx].push(
                            w32, static_cast<std::uint32_t>(((j + 1u) << 2u) | c16.transform));
                    }
                }
            }
        }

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

int32_t v4zip_founder_create(
    const uint8_t* founder_input,
    size_t input_len,
    uint8_t fastq,
    V4ZipFounderSession** out_session,
    V4ZipBuffer* out_founder_frame,
    char* err_buf,
    size_t err_buf_len) {
    return v4zip_founder_create_with_profile(
        founder_input,
        input_len,
        fastq,
        V4ZIP_PROFILE_MAX_COMPRESSION,
        out_session,
        out_founder_frame,
        err_buf,
        err_buf_len);
}

int32_t v4zip_founder_compress_delta(
    const V4ZipFounderSession* session,
    const uint8_t* delta_input,
    size_t input_len,
    uint8_t fastq,
    uint8_t fasta_continuation,
    V4ZipBuffer* out_delta_frame,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!session || !out_delta_frame || (delta_input == nullptr && input_len > 0)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_founder_compress_delta");
        return V4ZIP_ERR_INVALID_ARG;
    }
    out_delta_frame->data = nullptr;
    out_delta_frame->len = 0;
    try {
        v4zip::Bytes in_bytes;
        if (input_len > 0) {
            in_bytes.assign(delta_input, delta_input + input_len);
        }
        v4zip::Bytes frame;
        if (session->profile == V4ZIP_PROFILE_STREAM_OPTIMIZED && session->stream_opt_session) {
            frame = session->stream_opt_session->compress_delta_frame(
                in_bytes,
                fastq != 0,
                fasta_continuation != 0,
                false);
        } else {
            frame = encode_compact_format5_frame(
                in_bytes,
                fastq != 0,
                fasta_continuation != 0,
                &session->store,
                &session->founder_tbl16,
                nullptr);
        }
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
        v4zip::Bytes target_bytes;
        if (target_len > 0) {
            target_bytes.assign(target_frame, target_frame + target_len);
        }
        v4zip::Bytes restored;
        {
            PredictorSlotGuard predictor_slot;
            (void)v4zip::decompress_archive_frame(founder_bytes, founder_max, &store);
            store.freeze();
            restored = v4zip::decompress_archive_frame(target_bytes, max_output, &store);
        }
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

int32_t v4zip_founder_decode(
    const uint8_t* founder_frame,
    size_t founder_len,
    size_t max_output,
    V4ZipDecodedFounder** out_founder,
    V4ZipBuffer* out_bytes,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!out_founder || (founder_frame == nullptr && founder_len > 0)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_founder_decode");
        return V4ZIP_ERR_INVALID_ARG;
    }
    *out_founder = nullptr;
    if (out_bytes) {
        out_bytes->data = nullptr;
        out_bytes->len = 0;
    }
    try {
        auto founder = std::make_unique<V4ZipDecodedFounder>();
        const auto hdr = v4zip::inspect_archive_frame_header(founder_frame, founder_len);
        v4zip::Bytes founder_bytes;
        if (founder_len > 0) {
            founder_bytes.assign(founder_frame, founder_frame + founder_len);
        }
        v4zip::Bytes restored;
        if (hdr.profile == v4zip::CompressionProfile::StreamOptimized) {
            restored = v4zip::decompress_archive_frame(founder_bytes, max_output, &founder->store);
        } else {
            PredictorSlotGuard predictor_slot;
            restored = v4zip::decompress_archive_frame(founder_bytes, max_output, &founder->store);
        }
        founder->store.freeze();
        if (out_bytes) {
            const int32_t rc = copy_to_buffer(restored, out_bytes, err_buf, err_buf_len);
            if (rc != V4ZIP_OK) {
                return rc;
            }
        }
        *out_founder = founder.release();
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

int32_t v4zip_decompress_delta_with_decoded_founder(
    const V4ZipDecodedFounder* founder,
    const uint8_t* target_frame,
    size_t target_len,
    size_t max_output,
    V4ZipBuffer* out,
    char* err_buf,
    size_t err_buf_len) {
    clear_error(err_buf, err_buf_len);
    if (!founder || !out || (target_frame == nullptr && target_len > 0)) {
        write_error(err_buf, err_buf_len, "invalid argument to v4zip_decompress_delta_with_decoded_founder");
        return V4ZIP_ERR_INVALID_ARG;
    }
    out->data = nullptr;
    out->len = 0;
    try {
        const auto hdr = v4zip::inspect_archive_frame_header(target_frame, target_len);
        v4zip::Bytes target_bytes;
        if (target_len > 0) {
            target_bytes.assign(target_frame, target_frame + target_len);
        }
        v4zip::Bytes restored;
        if (hdr.profile == v4zip::CompressionProfile::StreamOptimized) {
            restored = v4zip::decompress_archive_frame_with_founder(target_bytes, max_output, founder->store);
        } else {
            PredictorSlotGuard predictor_slot;
            restored = v4zip::decompress_archive_frame_with_founder(target_bytes, max_output, founder->store);
        }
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

void v4zip_decoded_founder_free(V4ZipDecodedFounder* founder) {
    delete founder;
}

}
