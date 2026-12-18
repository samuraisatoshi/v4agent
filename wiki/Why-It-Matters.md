# Why It Matters

This page compares the two-stage `v4agent` architecture with expand-and-prompt workflows. It covers four decision pillars: token economics, direct search, streaming concurrency, and plane separation.

---

## 1. Token and Cost Economics

Sending raw biological sequences into an LLM prompt does not scale. A `1.70 GB` reference genome (`GRCz11`) contains roughly `425 million` text tokens if passed directly.

With `v4agent`, Stage-1 responses stay compact `ProtoJSON` manifests containing only structural metadata, matching records, and a signed `SliceTicket`:

- `inspect` on `GRCz11.v5.v4z` returns `637` bytes (`1,923` indexed records).
- `search_headers` for scaffold `NW_018394902.1` returns `400` bytes.
- `issue_slice_ticket` returns `1,618` bytes.

The agent keeps **`99.8%` to `99.9999%`** of raw DNA out of its context window. Researchers pay fewer API tokens per question, receive faster turns, and avoid prompt pollution that degrades analytical accuracy.

---

## 2. Direct Search on Compressed Archives

Every `.v4z` archive created by `v4stream` appends a binary `proto3` footer index at the end of the file. On the `1.70 GB` `GRCz11` genome, this footer occupies `394,972` bytes (`0.098%` of archive size).

Your agent and CLI query this footer directly without expanding the archive:

- List record counts, compression profile, and Klein four-group (`V4`) ontological summaries (`inspect`).
- Filter sequences by accession or bracketed tags such as `[gene=TP53]` (`search_headers`).
- Compare Kimura `V4` summaries across two compressed files (`ontological_diff`).
- Jump directly to target frames in `O(1)` time without scanning preceding gigabytes.

You save local disk capacity and eliminate temporary uncompressed scratch copies on SSDs, external drives, and NAS shares.

---

## 3. Streaming Memory Model and Multi-Worker Concurrency

Modern research workstations typically carry `32 GiB` to `256 GiB+` of RAM. Saving a few megabytes on a single process is not the primary goal.

The real memory advantage comes from **constant-memory streaming** and **clean parallel scaling**:

1. **Multi-hundred-gigabyte datasets:** Pipelines process `10 GB` to `500 GB` archives frame by frame without loading entire genomes into RAM or expanding them onto disk.
2. **Parallel worker scaling:** Snakemake, Nextflow, Rayon loops, or `gRPC` servers can run `32` to `64+` concurrent block readers. Each worker keeps small decoder state instead of duplicating gigabytes.
3. **Predictable throughput:** With `stream-optimized` frames, readers bypass heavyweight `PredictorV3` context-mixing state and scale freely across CPU cores without predictor-slot contention.

---

## 4. Clean Plane Separation for Communication

Mixing control decisions and bulk sequence payloads inside JSON-RPC bloats protocol framing, adds Base64 overhead, and stalls agent hosts.

`v4agent` assigns each traffic type to the right transport:

- **Control Plane (`MCP` / `ACP` / `ProtoJSON`):** Small structured JSON messages handle tool calls, filters, ontology diffs, and ticket issuance.
- **Data Plane (`gRPC` / `ConnectRPC` / `v4stream` / `C99`):** Binary streaming delivers decoded `FASTA`, decoded `FASTQ`, or raw `.v4z` frames with per-chunk `CRC32` checks and end-to-end `SHA-256` verification.

---

## Decision Summary

| Dimension | Traditional Expand-and-Prompt | `v4agent` Two-Stage Architecture |
| :--- | :--- | :--- |
| LLM context payload | Raw sequences (millions of tokens) | Compact `ProtoJSON` manifests (hundreds of bytes) |
| Disk scratch needed | Full uncompressed copy | None (queries run on compressed `.v4z`) |
| Block access cost | Sequential scan (`12–29 s` on `1.70 GB`) | Direct `O(1)` frame read (`~4 ms` on `stream-optimized`) |
| Parallel worker model | Heavy per-worker memory duplication | Constant-memory streaming per worker |
| Transfer integrity | Manual checksums after copy | Signed `SliceTicket`, chunk `CRC32`, and `SHA-256` |
| Lock-in to AI host | Prompts coupled to local scripts | Decoupled (`v4stream` CLI and C99 `libv4stream` run standalone) |
