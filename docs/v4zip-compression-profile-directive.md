# Architectural Directive for `v4zip`: User-Selectable Compression Profiles

## Context and Empirical Evidence

The `1.70 GB` `GRCz11` WORM benchmark (`1,700,419,557` raw FASTA bytes) exposed a strict tradeoff between disk compression ratio and runtime block-reading speed:

- Format 5 (`1-hop` keyframes, full `PredictorV3`) compressed the genome to `402,650,464` bytes (`4.223x`, `1.918` bits/base).
- Runtime `1 MiB` block reads took `925.87 ms` (Founder) and `1,879.62 ms` (Delta `1-hop`) with `540.7 MB` Peak RSS per reader.
- Neither the codec nor the orchestrator may force a disk-ratio loss to favor streaming by default.

## Core Design Mandate

The upstream `v4zip` codec MUST expose compression methodology as an explicit user-controlled parameter:

1. **Default profile (`max-compression`)**: Optimize solely for maximum source compression ratio. Accept slower runtime streaming decode and higher reader memory use.
2. **Opt-in profile (`stream-optimized`)**: Optimize for fast, low-memory streaming decode and random block reads. Accept a user-approved reduction in compression ratio.
3. **Zero hardware assumptions**: Never hardcode assumptions about user RAM, CPU cores, or storage hardware.

| Parameter Value | Primary Optimization | Decode Throughput Target | Decode RAM Target | Default |
| --- | --- | --- | --- | --- |
| `max-compression` | Maximum compression ratio | Best effort (Format 5 CM) | Unconstrained (`PredictorV3`) | Yes |
| `stream-optimized` | Fast streaming and block reads | Asymmetric (`>= 200 MB/s`) | Low footprint (`<= 32 MB`) | No |

## Required `v4zip` CLI and C++ API Contract

### 1. CLI Contract (`v4zip compress`)

Add `--profile <max-compression|stream-optimized>` to `v4zip compress`:

- Omitting `--profile` MUST select `max-compression` and produce bit-identical output to `--profile max-compression`.
- Passing `--profile stream-optimized` MUST activate the streaming-optimized asymmetric codec profile.

### 2. C++ Header Contract (`include/v4zip/archive.hpp`)

Expose the profile enumeration and propagate it cleanly through the public archive entry points:

- Define `enum class CompressionProfile : std::uint8_t { MaxCompression = 0, StreamOptimized = 1 };`.
- Add `CompressionProfile profile = CompressionProfile::MaxCompression` to `compress_archive` and `compress_archive_frame`.
- Record the selected profile in frame headers (`ArchiveFrameHeaderInfo`) so `decompress_archive` and `decompress_archive_frame` dispatch without extra user flags.

### 3. Profile Behavior Requirements

- **`MaxCompression` (Default)**: Preserve full Format 5 ontological and `PredictorV3` context-mixing compression with zero ratio degradation.
- **`StreamOptimized` (Opt-In)**: Pack DNA cleanly (such as 2-bit base packing with compressed N, case, header, and quality sidebands) in seekable sub-blocks (`64 KiB`–`256 KiB`) without `PredictorV3` on the hot decode path.
- **Reusable Decoded Founder Cache**: Expose a reusable decoded-founder history handle in C++ so `MaxCompression` readers on high-RAM machines can cache decoded founders across `1-hop` delta frames.

## Verification Contract

- Verify bit-exact `SHA-256` lossless round-trip parity for both `MaxCompression` and `StreamOptimized` on FASTA and FASTQ inputs.
- Verify that `v4zip compress` without `--profile` matches `v4zip compress --profile max-compression` byte-for-byte.
- Benchmark disk ratio, cold/warm block-read latency, and Peak RSS on both profiles side by side.
