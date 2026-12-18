# `v4agent` and `v4stream` Benchmark Report

This report compares measured performance for `v0.1.0` and `v0.2.0` from the ACVC benchmark binary.

---

## Test Environment and Dataset

The dataset contains `33,554,875` bytes (`32.00` MiB) of synthetic multi-gene FASTA records. Four rayon worker threads process frame encoding and decoding.

`v0.2.0` replaces `128` MB per-group context cloning with a `1` MB read-only founder `16`-mer index. It serializes upstream `526` MB `PredictorV3` instances with a single mutex across worker threads.

---

## Memory Footprint Summary

Combined peak RSS drops by `74.8%` from `2,822.61` MiB in `v0.1.0` to `711.20` MiB in `v0.2.0`. Fast-only mode skips `PredictorV3` and lowers peak RSS to `174.78` MiB.

| Run Mode | Version | Peak RSS (MiB) | Peak Footprint (MiB) |
|---|---|---:|---:|
| Combined (`v4agent benchmark --size-mb 32`) | `v0.1.0` | `2,822.61` | `-` |
| Combined (`v4agent benchmark --size-mb 32`) | `v0.2.0` | `711.20` | `635.41` |
| Fast only (`--fast-only`) | `v0.2.0` | `174.78` | `116.33` |

---

## Compression and Streaming Throughput

Format 5 encode speed increases `3.03x` in `v0.2.0` while shrinking compressed archive size. Fast mode reaches `376.87` MB/s decode throughput with exact `SHA-256` verification.

| Version | Mode | Compressed Bytes | Encode (MB/s) | Decode (MB/s) |
|---|---|---:|---:|---:|
| `v0.1.0` | Format 5 (`1-hop`) | `4,470,913` | `10.71` | `16.70` |
| `v0.2.0` | Format 5 (`1-hop`) | `4,366,853` | `32.41` | `11.77` |
| `v0.1.0` | Fast (`V4ZFAST1`) | `4,422,810` | `226.95` | `372.27` |
| `v0.2.0` | Fast (`V4ZFAST1`) | `4,422,810` | `264.57` | `376.87` |

---

## Stage 1 Token Savings and Stage 2 Binary Streaming

Stage 1 returns compact `ProtoJSON` manifests without raw DNA bases. Stage 2 streams binary `SliceChunk` messages with `CRC32` checks and zero Base64 overhead.

| Metric | `v0.1.0` | `v0.2.0` Combined | `v0.2.0` Fast Only |
|---|---:|---:|---:|
| Raw context tokens (estimated) | `8,388,718` | `8,388,718` | `8,388,718` |
| Stage 1 tokens (estimated) | `11,426` | `11,395` | `10,313` |
| Token savings (%) | `99.86` | `99.86` | `99.88` |
| Stage 2 streamed bytes | `4,194,036` | `4,194,036` | `4,194,036` |
| Stage 2 chunk count | `64` | `64` | `64` |
| Stage 2 throughput (MB/s) | `1.37` | `1.52` | `50.19` |

`v0.2.0` also adds synchronous `rustls` HTTPS range reads, incremental C99 streaming pulls, and ConnectRPC HTTP endpoints.
