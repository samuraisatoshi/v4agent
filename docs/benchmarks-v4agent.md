# `v4agent` and `v4stream` Benchmark Report

This report records measured performance from the release ACVC benchmark binary (`v4agent benchmark --size-mb 32`).

---

## Test Environment and Dataset

- **Dataset size**: `33,554,875` bytes (`32.00` MiB) of synthetic multi-gene FASTA records.
- **Worker threads**: `4` rayon threads for frame encoding and decoding.
- **Peak RSS**: `2,822.61` MiB (`2,959,720,448` bytes measured with `getrusage` and `/usr/bin/time -l`).

---

## Compression and Streaming Throughput

The engine compresses `32.00` MiB in both Format 5 (`1-hop` keyframes) and `--fast` (`V4ZFAST1`) modes.

| Mode | Compressed Bytes | Encode Throughput (MB/s) | Decode Throughput (MB/s) |
|---|---:|---:|---:|
| Format 5 (`1-hop` keyframes) | `4,470,913` | `10.71` | `16.70` |
| Fast (`--fast` / `V4ZFAST1`) | `4,422,810` | `226.95` | `372.27` |

Fast mode achieves `372.27` MB/s decode throughput with exact `SHA-256` verification.

---

## Stage 1 Token Savings and Stage 2 Binary gRPC Streaming

Stage 1 returns compact `ProtoJSON` manifests without raw DNA bases. Stage 2 streams binary `SliceChunk` messages with per-chunk `CRC32` checks and zero Base64 overhead.

| Metric | Measured Value |
|---|---:|
| Raw FASTA context tokens (estimated) | `8,388,718` |
| Stage 1 `ProtoJSON` tokens (estimated) | `11,426` |
| LLM context token reduction | `99.86%` |
| Stage 2 decoded `gRPC` slice bytes | `4,194,036` |
| Stage 2 `gRPC` chunk count | `64` |
| Stage 2 decoded `gRPC` throughput | `1.37` MB/s |
