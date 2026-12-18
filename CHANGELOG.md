# Changelog

This document lists verified milestones for the `v4agent` and `v4stream` workspace.

---

## `v0.3.0` (`2026-12-17`)

- Added `--streaming` `64` KiB incremental `compress` and `decompress` modes to the `v4stream` CLI.
- Updated `v4stream inspect` to read local and `https://` archive footers via seekable range sources.
- Enabled `https://` routing across `v4stream query` and `v4stream slice`.
- Added HTTP redirect following (up to `5` hops) and custom request headers to `HttpRangeSource`.
- Stripped `Authorization` headers automatically across cross-origin HTTP redirects.
- Fixed `rustls` deprecation warnings and enforced `RUSTFLAGS="-D warnings"` in GitHub Actions CI.
- Verified real TLS 1.3 loopback range extraction (`4` requests for trailer, footer, founder, and target).
- Extended `ConnectServer` into a unified HTTP gateway serving `GET /healthz`, `POST /mcp`, `POST /acp`, and `ConnectRPC` routes under `v4agent serve`.
- Bumped workspace and `v4stream.pc` package versions to `0.3.0`.

---

## `v0.2.0` (`2026-12-17`)

- Replaced `128` MB per-group context cloning with a `1` MB read-only founder `16`-mer index in `v4zip-sys`.
- Cut combined `32` MiB release benchmark peak RSS by `74.8%` from `2,822.61` MiB to `711.20` MiB.
- Increased Format 5 encode throughput `3.03x` from `10.71` MB/s to `32.41` MB/s.
- Added incremental constant-memory `StreamEncoder` and `StreamDecoder` in `v4stream` plus C99 ABI v2 `v4stream_encoder_pull`.
- Added synchronous `rustls` TLS range reads (`https://`) to `HttpRangeSource` without `tokio`.
- Added ConnectRPC HTTP POST endpoints (`ControlPlane/*` and binary `V4AgentDataPlane/StreamSlice`) in `v4agent`.
- Added GitHub Actions CI (`.github/workflows/ci.yml`) and updated `docs/benchmarks-v4agent.md`.

---

## `v0.1.0` (`2026-12-17`)

- Created the 5-crate workspace (`v4proto`, `v4zip-sys`, `v4stream`, `v4stream-ffi`, `v4agent`) with strict acyclic layering.
- Delivered standalone C99 streaming ABI (`libv4stream` and `include/v4stream.h`).
- Delivered `> 300` MB/s `--fast` decode throughput, paired-end `R1+R2` compression, and `HTTP Range` extraction.
- Proved C99 lifecycle, `1-hop` random-access bound, and two-stage ticket invariants in `SPOCK 0.18.0`.
