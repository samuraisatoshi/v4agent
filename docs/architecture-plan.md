# Architecture and Execution Plan — `v4stream` and `v4agent`

This specification defines the execution sequence, crate boundaries, binary contracts, and formal invariants for the `v4agent` orchestrator workspace (`/Users/jfoc/Development/v4agent`) and its upstream `v4zip` codec component (`/Users/jfoc/Development/v4zip`).

---

## 1. Design Principles

1. **Strict Acyclic Layers**: `v4zip` knows nothing about `v4stream`. `v4stream` and `v4stream-ffi` know nothing about `v4agent`, LLM protocols, or `tokio`/`tonic`.
2. **First-Class C99 Compatibility**: Any C program can link `libv4stream` and `#include "v4stream.h"` for streaming compression, streaming decompression, and indexed slice reads without `v4agent`.
3. **Two-Stage Agent Protocol**:
   - **Stage 1 (Control Plane — `ProtoJSON` over MCP / ACP)**: Returns metadata, `[gene=...]` search hits, compact $V_4$/Kimura ontological diffs (`~100` tokens), byte estimates, and a `slice_ticket`.
   - **Stage 2 (Data Plane — Binary `Protobuf` / `gRPC` / `HTTP Range`)**: Streams compressed Format 5 frames or decoded FASTA/FASTQ slices directly between tools with per-chunk CRC32 and zero Base64 overhead.
4. **Parquet-Style Self-Contained Footer**: Appends a deterministic `proto3` `V4FooterIndex` plus a `16`-byte trailer (`[footer_offset_u64, footer_crc32_u32, "V4IX"]`) so local files and S3 `HTTP Range` clients support `< 10 ms` random access without an external index file.
5. **1-Hop Founder Keyframes**: Cross-page homology references target only pinned founder keyframes (`0` transitive multi-hop chains), bounding random-access extraction to at most `1` founder frame plus `1` target frame.

---

## 2. Phased Delivery Sequence (Epics & Cards)

### Epic 1 (`EP-V4A-01`): Core FFI Bridge & Protobuf Container Schema

- **`V4A-001` — Workspace & `v4zip-sys` In-Memory FFI**:
  - Cargo workspace root (`Cargo.toml`) covering `v4proto`, `v4zip-sys`, `v4stream`, `v4stream-ffi`, and `v4agent`.
  - `v4zip-sys` compiles `../v4zip` Format 5 sources via `cc` with a C++17 `extern "C"` shim (`compress_frame`, `inspect_frame_header`, `decompress_frame`, `extract_frame_ontology`).
  - Bit-exact round-trip parity (`0` byte difference) against `v4zip 3.2.0`.
- **`V4A-002` — `v4proto` Binary Footer Index & Two-Stage `.proto` Contracts**:
  - `proto/v4_container.proto`: `V4FooterIndex`, `FrameEntry`, `RecordIndexEntry`, `TagPosting`, `OntologicalDeltaSummary`, and `16`-byte trailer parser/writer.
  - `proto/v4_agent_rpc.proto`: `QueryRequest`, `SliceManifest`, `SliceTicket`, and `SliceChunk` messages.

### Epic 2 (`EP-V4A-02`): Standalone High-Throughput Streaming Engine (`v4stream`)

- **`V4A-003` — Streaming Chunker, `1-Hop` Keyframes, Parallel Frames & `--fast` Mode**:
  - `Read`/`Write` streaming encoder and decoder supporting `stdin`, `stdout`, POSIX FIFOs, and transparent `.gz`/`.zst` inputs.
  - `rayon` thread pool (`-t N`) encoding and decoding independent and `1-hop`-keyframed Format 5 frames concurrently.
  - `--fast` level pairing $V_4$/Kimura tokenization and `HeaderOntologyCodec` with `zstd` literal entropy coding (`> 300 MB/s` decode).
- **`V4A-004` — Seekable Random-Access Reader, Paired-End `R1+R2` & `HTTP Range`**:
  - Sub-10ms lookup by record ID, accession, or `[gene=...]` tag from local files and `HTTP Range` object storage.
  - Paired-end FASTQ mode (`-1 R1.fq.gz -2 R2.fq.gz`) deduplicating shared flowcell headers and aligning reverse-complement mate overlaps.

### Epic 3 (`EP-V4A-03`): Standalone C99 ABI Library (`v4stream-ffi`)

- **`V4A-005` — `libv4stream` (`staticlib` + `cdylib`) & `v4stream.h` C99 Header**:
  - Streaming push/pull state machines (`v4stream_enc_t`, `v4stream_dec_t`, `v4stream_index_t`) with opaque handles, explicit error codes, caller-owned buffers, and zero panics across FFI (`catch_unwind`).
  - `pkg-config` (`v4stream.pc`), `cbindgen`-verified `include/v4stream.h`, and pure C99 test harness compiled with `cc`.

### Epic 4 (`EP-V4A-04`): Agentic Control/Data Plane & Formal Verification (`v4agent` + `spec/`)

- **`V4A-006` — `SPOCK 0.18.0` Protocol Proofs & `spock_trace` Validation**:
  - `spec/keyframe_random_access.spock`: proves `1-hop` founder keyframe bounded decode ($<= 2$ frames) and lossless slice equivalence.
  - `spec/c_ffi_lifecycle.spock`: proves handle state-machine safety across push/pull/finish/free transitions.
  - `spec/two_stage_ticket_protocol.spock`: proves `slice_ticket` integrity, budget enforcement, and expiry safety between `v4agent` and `v4stream`.
- **`V4A-007` — `v4agent` Stage-1 MCP & ACP Control Plane (`ProtoJSON`)**:
  - Implements `inspect`, `search_headers`, `ontological_diff`, and `issue_slice_ticket` tools for MCP (`stdio`/HTTP) and ACP agent handoffs.
- **`V4A-008` — `v4agent` Stage-2 Binary `gRPC` / `ConnectRPC` Data Plane & Benchmarks**:
  - Implements `StreamSlice` binary streaming endpoint with per-chunk CRC32 verification, HTTP/2 backpressure, and `ACVC` throughput/token-reduction benchmarks.
