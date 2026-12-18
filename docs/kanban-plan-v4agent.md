# ASB Kanban Backlog — Workspace `v4agent`

Target ASB Orchestrator Workspace: **`v4agent`** (`/Users/jfoc/Development/v4agent`)  
Component Workspaces: **`v4zip`** (`/Users/jfoc/Development/v4zip`), **`v4stream`** (`/Users/jfoc/Development/v4agent/crates/v4stream`)  
Scope Specification: [`docs/architecture-plan.md`](architecture-plan.md)

All card descriptions (`<= 25` words/sentence) and acceptance criteria (`<= 20` words/sentence, `<= 6` items) conform to **ASB Card Policy v2 (ASD-STE1000)**.

---

## Epics & Sprints (Registered on `workspace_id: "v4agent"`)

- **Sprints**:
  - `SP-V4A-01`: Standalone Streaming Engine & C99 ABI (`V4A-001` .. `V4A-005`)
  - `SP-V4A-02`: Formal SPOCK Proofs & Two-Stage MCP/ACP Agent Gateway (`V4A-006` .. `V4A-008`)
- **Epics**:
  - `EP-V4A-01`: Core FFI Bridge & Protobuf Container Schema (`V4A-001`, `V4A-002`)
  - `EP-V4A-02`: Standalone Streaming & Random-Access Engine (`V4A-003`, `V4A-004`)
  - `EP-V4A-03`: Standalone C99 ABI Library (`V4A-005`)
  - `EP-V4A-04`: Two-Stage MCP/ACP Agent Gateway & SPOCK Verification (`V4A-006`, `V4A-007`, `V4A-008`)

---

## Ordered Cards & Dependency Graph

```mermaid
flowchart LR
    C1["V4A-001: Cargo Workspace & v4zip-sys FFI"]
    C2["V4A-002: v4proto Footer & Two-Stage .proto"]
    C3["V4A-003: v4stream Pipes, .gz, 1-Hop Keyframes & --fast"]
    C4["V4A-004: Random Access, HTTP Range & R1+R2"]
    C5["V4A-005: v4stream-ffi C99 libv4stream & v4stream.h"]
    C6["V4A-006: SPOCK 0.18.0 Protocol & FFI Proofs"]
    C7["V4A-007: v4agent Stage-1 MCP/ACP (ProtoJSON)"]
    C8["V4A-008: v4agent Stage-2 Binary gRPC & ACVC"]

    C1 --> C3
    C2 --> C3
    C3 --> C4
    C3 --> C5
    C4 --> C6
    C5 --> C6
    C4 --> C7
    C6 --> C7
    C7 --> C8
```

### `V4A-001` — Build Cargo Workspace and `v4zip-sys` In-Memory FFI
- **Epic / Sprint**: `EP-V4A-01` / `SP-V4A-01` | **Priority**: `high` | **Depends on**: —
- **Description**: Create the Cargo workspace root and compile v4zip Format 5 sources via build.rs. Expose frame encode, header inspect, and frame decode over C FFI.
- **Criteria**:
  1. Workspace Cargo.toml builds v4proto, v4zip-sys, v4stream, v4stream-ffi, and v4agent cleanly.
  2. v4zip-sys compresses and decompresses Format 5 frames in memory without temporary disk files.
  3. Round-trip tests confirm zero byte difference against the v4zip 3.2.0 binary.

### `V4A-002` — Define `v4proto` Footer Index and Two-Stage Protobuf Schemas
- **Epic / Sprint**: `EP-V4A-01` / `SP-V4A-01` | **Priority**: `high` | **Depends on**: —
- **Description**: Author proto3 schemas for the Parquet-style footer index and the two-stage slice protocol. Keep v4proto free of async runtime or network dependencies.
- **Criteria**:
  1. v4proto compiles V4FooterIndex, FrameEntry, RecordIndexEntry, and OntologicalDeltaSummary messages with prost.
  2. Trailer codec reads and verifies the 16-byte footer offset, CRC32, and V4IX magic.
  3. Stage 1 SliceManifest and Stage 2 SliceChunk serialize deterministically.

### `V4A-003` — Implement `v4stream` Engine, `1-Hop` Keyframes, and Fast Mode
- **Epic / Sprint**: `EP-V4A-02` / `SP-V4A-01` | **Priority**: `high` | **Depends on**: `V4A-001`, `V4A-002`
- **Description**: Implement streaming FASTA and FASTQ compression over stdin, stdout, and gzip inputs. Add rayon frame parallelism, 1-hop founder keyframes, and a zstd-backed fast level.
- **Criteria**:
  1. v4stream reads from stdin and .gz streams and writes Format 5 frames to stdout.
  2. Multi-thread pool scales frame encoding and decoding across configurable worker threads.
  3. 1-hop founder keyframes bound any random-access record extraction to at most two frames.
  4. Fast mode reaches over 300 MB/s decode throughput with SHA-256 lossless restoration.

### `V4A-004` — Add Seekable Random Access, `HTTP Range`, and Paired-End `R1+R2`
- **Epic / Sprint**: `EP-V4A-02` / `SP-V4A-01` | **Priority**: `high` | **Depends on**: `V4A-003`
- **Description**: Enable sub-10ms record and gene queries using the Protobuf footer index over local files and HTTP Range. Add joint paired-end R1 and R2 compression.
- **Criteria**:
  1. Footer queries filter accessions and gene tags without decompressing DNA or quality streams.
  2. HTTP Range reader fetches only the trailer, footer, founder frame, and target frame.
  3. Paired-end mode deduplicates R1 and R2 headers and aligns reverse-complement mate overlaps.

### `V4A-005` — Export `v4stream-ffi` C99 Streaming Library and `v4stream.h`
- **Epic / Sprint**: `EP-V4A-03` / `SP-V4A-01` | **Priority**: `high` | **Depends on**: `V4A-003`
- **Description**: Build standalone static and shared C libraries from v4stream with a C99 header. Native C applications must stream data without linking v4agent or tokio.
- **Criteria**:
  1. Cargo builds libv4stream staticlib and cdylib plus include/v4stream.h and pkg-config metadata.
  2. All FFI entry points catch Rust panics and return explicit integer error codes.
  3. A pure C99 test program compresses, streams, and slices FASTA/FASTQ archives end to end.

### `V4A-006` — Prove Keyframe, C-FFI, and Ticket Protocols in `SPOCK 0.18.0`
- **Epic / Sprint**: `EP-V4A-04` / `SP-V4A-02` | **Priority**: `high` | **Depends on**: `V4A-004`, `V4A-005`
- **Description**: Write and verify SPOCK formal specifications for 1-hop keyframe decoding, C handle lifecycles, and two-stage slice tickets. Include fault-injection bug models.
- **Criteria**:
  1. spock check and spock prove pass all invariants across spec/*.spock with zero lint warnings.
  2. Negative fault models confirm invariant detection for multi-hop drift and invalid C handle transitions.

### `V4A-007` — Build `v4agent` Stage-1 MCP and ACP Control Plane (`ProtoJSON`)
- **Epic / Sprint**: `EP-V4A-04` / `SP-V4A-02` | **Priority**: `medium` | **Depends on**: `V4A-004`, `V4A-006`
- **Description**: Implement MCP and ACP endpoints for Stage 1 metadata inspection, ontological diffs, and deterministic slice tickets. Enforce strict memory and output limits.
- **Criteria**:
  1. MCP and ACP tools return Stage 1 ProtoJSON manifests and Kimura V4 ontological diffs.
  2. Issued slice tickets encode content-addressed SHA-256 hashes and exact frame byte offsets.
  3. Server operates non-interactively with typed error codes and zero raw DNA in LLM responses.

### `V4A-008` — Build `v4agent` Stage-2 Binary `gRPC` Data Plane and Benchmarks
- **Epic / Sprint**: `EP-V4A-04` / `SP-V4A-02` | **Priority**: `medium` | **Depends on**: `V4A-007`
- **Description**: Implement Stage 2 tonic and ConnectRPC binary server-streaming for slice tickets with HTTP/2 backpressure. Benchmark end-to-end throughput and LLM token reduction in ACVC.
- **Criteria**:
  1. StreamSlice delivers compressed frames or decoded FASTA/FASTQ chunks with per-chunk CRC32 verification.
  2. Binary streaming transfers multi-gigabyte slices with zero Base64 encoding overhead.
  3. ACVC benchmark suite records throughput, peak RAM, and LLM context token savings.
