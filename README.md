# v4agent & v4stream Platform

Rust workspace for streaming biological compression (`v4stream`, with a standalone **C99 ABI** for C/C++ applications and UNIX pipes) and an optional two-stage Protobuf/MCP/ACP agent gateway (`v4agent`), built on top of the [`v4zip`](https://github.com/michelyamagishi/v4zip) Klein four-group ($V_4$) ontological codec.

---

## Strict Acyclic Component Architecture

`v4stream` does **not** depend on `v4agent`, LLM libraries, or network servers. C applications, UNIX bioinformatics pipelines, and LLM agents consume only the layer they need:

```mermaid
flowchart TD
    CAPP["Native C / C++ Application (links libv4stream + v4stream.h)"]
    UNIX["UNIX Pipelines (stdin / stdout / .fastq.gz -> v4stream CLI)"]
    AGENT["LLM & Scientific Agents (MCP / ACP -> Two-Stage .proto)"]

    subgraph Layer2["Optional Agent Layer (crates/v4agent)"]
        V4A["v4agent (Stage 1 ProtoJSON Control Plane + Stage 2 gRPC Data Plane)"]
    end

    subgraph Layer1["Standalone Streaming & C-ABI Layer (Zero LLM / Network Deps)"]
        FFI["crates/v4stream-ffi (libv4stream.a / .so / .dylib + C99 v4stream.h)"]
        STR["crates/v4stream (Push/Pull Streaming, Multi-Thread Frames, 1-Hop Keyframes, .gz)"]
        PRO["crates/v4proto (Parquet-Style Protobuf Footer Index & Slice Descriptors)"]
        SYS["crates/v4zip-sys (In-Memory FFI to v4zip Format 5 Codec)"]
    end

    subgraph Layer0["Upstream Codec Component (../v4zip)"]
        V4Z["v4zip (C++17 + Metal / CUDA / Vulkan Klein V4 & Ontological Codec)"]
    end

    CAPP --> FFI
    FFI --> STR
    UNIX --> STR
    AGENT --> V4A
    V4A --> STR
    V4A --> PRO
    STR --> PRO
    STR --> SYS
    SYS --> V4Z
```

---

## Workspace Crates

| Crate | Artifacts | Purpose |
|---|---|---|
| `crates/v4proto` | Rust lib | Pure binary `proto3` definitions for the Parquet-style `.v4z` footer index and slice tickets (no `tokio`/`tonic` required). |
| `crates/v4zip-sys` | Rust FFI lib | Compiles and binds `v4zip` frame compression, header inspection, and frame decompression in memory. |
| `crates/v4stream` | `v4stream` CLI + Rust lib | Streaming encoder/decoder (`stdin`/`stdout`, `.gz`, parallel frame pool, `1-hop` founder keyframes, `HTTP Range` slice reader). Zero `v4agent` dependency. |
| `crates/v4stream-ffi` | `libv4stream.a`, `libv4stream.so`/`.dylib`, `include/v4stream.h` | Standalone `zlib`/`zstd`-style **C99 streaming API** (`v4stream_encoder_push`, `v4stream_decoder_pull`, `v4stream_slice_read`) for direct linking into C programs. |
| `crates/v4agent` | `v4agent` daemon | Optional **MCP** and **ACP** server implementing the two-stage protocol (`Stage 1` ProtoJSON descriptor + ontological diff; `Stage 2` binary `gRPC`/`ConnectRPC` payload stream). |
