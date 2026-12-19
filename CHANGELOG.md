# Changelog

This document lists public releases for the `v4agent` and `v4stream` platform.

---

## `v0.1.0` (`2026-12-18`) — Initial Public Release

- Shipped the 5-crate acyclic workspace (`v4proto`, `v4zip-sys`, `v4stream`, `v4stream-ffi`, `v4agent`).
- Bound native `v4zip` Format 5 dual compression profiles (`--profile max-compression` default and `--profile stream-optimized` opt-in).
- Added the reusable `DecodedFounderStore` cache and multi-frame FASTA chromosome splitting (`fasta_continuation = true`).
- Exported standalone C99 ABI v3 (`libv4stream`, `include/v4stream.h`, and `v4stream.pc`) with push/pull streaming and direct frame reads.
- Delivered Stage-1 control plane (`v4agent mcp-stdio`, `POST /mcp`, `POST /acp`, `ConnectRPC`) keeping raw DNA out of LLM prompts.
- Delivered Stage-2 binary data plane (`gRPC` and `ConnectRPC` `StreamSlice`) with signed `SliceTicket`, `CRC32` chunks, and `SHA-256` verification.
- Verified lossless `SHA-256` and `CRC32` parity on the `1.70 GB` `GRCz11` reference genome across both profiles.
- Verified `SPOCK` finite and unbounded induction proofs with `z3` in `ubuntu-latest` GitHub Actions CI.
- Published the 6-page EN-US researcher wiki, workbench MCP/ACP guides, academic license (`LICENSE`), `NOTICE`, `CITATION.cff`, and media assets.
