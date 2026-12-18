# Benchmark WORM over 1.5 GB Reference Genome and Independent Antithesis

## Workload Definition

This benchmark evaluates a Write-Once, Read-Many (WORM) genomic workflow. We super-compress a full reference genome once offline with **Format 5** (`1-hop` keyframes, no `--fast`). We then measure runtime block-reading performance across the compressed archive without decompressing unrelated data.

- **Dataset**: NCBI RefSeq Zebrafish `GRCz11` (`GCF_000002035.6_GRCz11_genomic.fna.gz`)
- **Raw FASTA size**: `1,700,419,557` bytes (`1.584 GiB`)
- **Records and bases**: `1,923` FASTA sequences (`1,679,203,469` DNA bases)
- **Raw FASTA SHA-256**: `c0a6e6ab81b3208d33bf736eb42fa93fe0af7d9e290cf65c63a5f0e6f07f9dcd`
- **Host hardware**: 10-core Apple Silicon with `32 GiB` RAM
- **Format 5 framing**: `1,622` blocks (`1 MiB` target, `203` Founder Keyframes, `1,419` Delta `1-hop` frames, `1,621` continuation frames)
- **Chromosome 1 span**: `58` frames (`fasta_continuation = true` enabled)
- **Footer index size**: `394,972` bytes (`0.098%` of archive size)

---

## Offline Super-Compression and Disk Ratio

We compressed the exact `1,700,419,557`-byte FASTA file once with each codec on `6` threads.

| Codec | Output Bytes | Compression Ratio | Wall Time (s) | Encode Peak RSS (MB) |
| --- | ---: | ---: | ---: | ---: |
| Raw FASTA | 1,700,419,557 | 1.000x | 0.00 | 0.0 |
| gzip `-9` | 528,373,645 | 3.218x | 410.77 | 1.5 |
| zstd `-19 -T6` | 430,648,172 | 3.949x | 263.06 | 879.0 |
| xz `-6 -T6` | 423,530,712 | 4.015x | 227.13 | 810.3 |
| Format 5 (`1M`, `-t 6`) | 402,650,464 | 4.223x | 543.97 | 4,040.3 |

Format 5 yields `1.918` bits per DNA base (`1.894` bits per raw FASTA byte). It reduces disk usage by `20.88 MB` against `xz -6`, by `28.00 MB` against `zstd -19`, and by `125.72 MB` against `gzip -9`. Format 5 also preserves a byte-range block and record footer index, which `xz -6` and standard `zstd -19` lack.

---

## Runtime Block-Reading Performance on Super-Compressed Format 5

We read `16` dispersed `1 MiB` blocks across `0%` to `96%` of the archive plus a `4`-block chromosome window. Every decoded block matched its exact byte range `SHA-256` hash in `GRCz11.fna` (`20/20` lossless).

### Indexed Block Reads vs Sequential Stream Scans

| Access Path | Median Latency (ms) | Mean Throughput (MB/s) | Peak RSS (MB) | File Depth |
| --- | ---: | ---: | ---: | --- |
| Footer open (persistent) | 1.06 | - | - | Tail |
| Footer inspect (cold CLI) | 9.49 | - | - | Tail |
| Founder block (persistent) | 925.87 | 1.09 | 540.7 | 0%..95% |
| Delta `1-hop` block (persistent) | 1,879.62 | 0.55 | 540.7 | 1%..96% |
| Chr1 `4`-block window batch | 5,793.68 | 0.69 | 544.5 | 0% |
| Founder block (cold CLI) | 967.82 | 1.04 | 540.1 | 0%..95% |
| Delta `1-hop` block (cold CLI) | 1,928.88 | 0.52 | 540.5 | 1%..96% |
| `gzip` sequential scan (`1 MiB`) | 12,731.19 | - | - | 50% |
| `xz -6` sequential scan (`1 MiB`) | 14,651.76 | - | - | 50% |
| `zstd -19` sequential scan (`1 MiB`) | 15,489.71 | - | - | 50% |
| `xz -6` sequential scan (`1 MiB`) | 25,616.35 | - | - | 90% |
| `gzip` sequential scan (`1 MiB`) | 26,096.83 | - | - | 90% |
| `zstd -19` sequential scan (`1 MiB`) | 29,033.38 | - | - | 90% |

Block latency stays constant in $O(1)$ time across all offsets: frame `0` takes `856.9 ms` (`0.0%`), and frame `1536` takes `915.9 ms` (`94.8%`). However, each Delta `1-hop` read takes `2.03x` longer than a Founder read because the decoder reconstructs both the founder frame and the target frame without caching the decoded founder state.

---

## Stage-1 Control Plane and Stage-2 Data Plane (`v4agent`)

We queried `GRCz11.v5.v4z` through `v4agent mcp-stdio` and streamed scaffold `NW_018394902.1` (`437,990` bytes at frame `1467`, `90.4%` depth) via `v4agent serve` ConnectRPC.

| Stage Operation | Latency (ms) | Payload Bytes | Verified Result |
| --- | ---: | ---: | --- |
| MCP `initialize` | 2.82 | - | OK |
| MCP `inspect` | 1.24 | 637 | `1,923` records indexed |
| MCP `search_headers` (`NW_018394902.1`) | 1.24 | 400 | `1` hit |
| MCP `issue_slice_ticket` | 1.17 | 1,618 | Signed ticket |
| ConnectRPC `StreamSlice` (`7` chunks) | 3,746.32 | 437,990 | CRC32 and SHA-256 match |

The MCP control plane adds `6.47 ms` (`0.17%` of Stage-2 time) and keeps `99.9999%` of raw DNA out of agent context. Stage-2 took `3,746.32 ms` because `NW_018394902.1` spans two Delta `1-hop` frames (`1467` and `1468`), triggering four `PredictorV3` frame decodes.

### Format 5 Footer Ontology Summary

| Metric | Value | Share |
| --- | ---: | ---: |
| Accounted DNA bases (`totalBases`) | 1,674,509,851 | 99.72% of FASTA bases |
| Literal bases (`literalBases`) | 1,388,359,188 | 82.91% of accounted bases |
| Exact `1-hop` homology (`exactHomologyBases`) | 286,150,663 | 17.09% of accounted bases |
| Unaccounted N or IUPAC bases | 4,693,618 | 0.28% of FASTA bases |
| Approximate homology, SNPs, RC hits | 0 | Counters inactive |

---

## Independent Adversarial Antithesis (`claude-opus-5-5-medium`)

We submitted the complete empirical JSON telemetry to an online `claude-opus-5-5-medium` reviewer via `agy` CLI headless (zero local GPU usage).

### Advisor Verdict and Key Findings

- **Verdict**: **NO-GO** for interactive or high-throughput analytical random access. **Conditional GO** only as a cold archival replacement for `xz`.
- **Weak bioinformatics baseline**: Standard 2-bit DNA packing uses `419,800,867` bytes (`2.000` bits/base) with zero decode latency. Format 5 saves only `4.1%` over raw 2-bit bases while consuming `540.7 MB` RSS per reader.
- **Symmetric CM bottleneck**: Context-mixing (`PredictorV3`) decodes at `0.53–1.09 MB/s` with `516 MiB` of hash tables per frame. That runs `185x–940x` slower than estimated `bgzip + samtools faidx` (`~2–5 ms`, `< 20 MB` RSS).
- **Wasted founder re-decoding**: `87.5%` of archive frames (`1,419/1,622`) are Delta `1-hop` frames. A full sequential sweep takes an estimated `2,788 s` (`46.5 min` CPU), and `46%` of that CPU (`1,293 s`) re-decodes founders repeatedly.
- **Read amplification**: Small region lookups (`1 kbp`) decode `1–2 MiB`, creating `1,000x–2,000x` read amplification against `64 KiB` BGZF blocks.
- **Backwards cloud economics**: Saving `135 MB` versus BGZF saves roughly `\$0.003/month` in storage, while one full CPU sweep costs roughly `\$0.031` (`10` months of storage savings).
- **Ontology audit**: Footer ontology currently reports `17.1%` exact LZ window matches plus compression counts. It misses soft-masking, GC fraction, N-gaps, and `4,693,618` ambiguous bases, while `identityHits` and `reverseComplementHits` remain unwired (`0`).

### Top 3 Architectural Fixes Recommended

1. **Cache decoded founder plaintext**: Keep an in-process LRU cache of decoded founder bases so deltas never re-decode their founder (`~203 MiB` covers all `203` founders, cutting delta cost by `~49%`).
2. **Add a two-tier hot/cold storage mode**: Serve hot analytical reads from `64 KiB` 2-bit-packed plus N/mask/case sideband blocks compressed with zstd (`>= 200 MB/s`, `<= 32 MB` RSS), while retaining Format 5 for cold archival storage.
3. **Wire genomic coordinate indexing and `.fai` parity**: Map `(accession, 0-based offset)` to sub-blocks for `chr:start-end` queries and populate per-record GC, N-gap, soft-mask, and Klein orbit counters.

---

## Resolution in `v0.4.0`: Native `v4zip` Dual Profiles and `DecodedFounderStore`

`v0.4.0` binds `v4zip-sys`, `v4stream`, `v4stream-ffi`, and `v4agent` directly to upstream `v4zip` `V4Z-001`. Users choose `--profile max-compression` (default, Format 5 Strategy 5) or `--profile stream-optimized` (opt-in, Format 5 Strategy 6). `IndexedArchive` also caches up to `32` frozen `DecodedFounderStore` handles across `1-hop` delta reads.

### Full `1.70 GB` `GRCz11` Comparison (`max-compression` vs `stream-optimized`)

| Metric | `max-compression` (`1M`, Default) | `stream-optimized` (`1M`, Strategy 6) | `stream-optimized` (`256K`, Strategy 6) |
| --- | ---: | ---: | ---: |
| Archive size (bytes) | 402,650,464 | 421,216,260 | 425,996,271 |
| Compression ratio | 4.223x | 4.037x | 3.992x |
| Bits per DNA base | 1.918 | 2.007 | 2.030 |
| Encode time (`-t 6`, s) | 543.97 | 25.71 | 26.87 |
| Encode throughput (MB/s) | 2.98 | 63.08 | 60.35 |
| Full decode time (`-t 6`, s) | - | 9.14 | - |
| Full decode throughput (MB/s) | - | 177.35 | - |
| Full decode Peak RSS (MB) | - | 48.15 | - |
| Founder `1 MiB` median (ms) | 925.87 | 4.12 | - |
| Delta `1-hop` `1 MiB` median (ms) | 1,879.62 | 8.24 | - |
| Founder `1 MiB` throughput (MB/s) | 1.08 | 242.62 | - |
| Delta `1-hop` throughput (MB/s) | 0.53 | 121.35 | - |
| Chr1 `4`-block window (ms) | 4,952.15 | 15.54 | - |
| Chr1 `4`-block throughput (MB/s) | 0.81 | 257.35 | - |
| Cold CLI Founder median (ms) | 967.82 | 11.12 | - |
| Cold CLI Delta median (ms) | 1,928.88 | 14.59 | - |
| Persistent reader Peak RSS (MB) | 540.66 | 15.47 | - |
| Stage-2 ConnectRPC `NW_018394902.1` (ms) | 3,746.32 | 15.14 | - |

Native `stream-optimized` (`1M`) stays smaller than `xz -6` (`423.5 MB`), `zstd -19` (`430.6 MB`), and `gzip -9` (`528.4 MB`). It encodes `21.2x` faster than `max-compression`, reads blocks `225x` faster, cuts Stage-2 ConnectRPC latency by `247x`, and reduces reader RSS by `35x`. Every block and full-file decode passed `100%` `SHA-256` and `CRC32` verification.

On `max-compression` (`16 MiB` Chr1 slice), the new `DecodedFounderStore` cache reduced the `4`-block Chr1 window from `5,793.68 ms` to `4,952.15 ms` (`+17.0%` throughput) with no change to the bitstream.
