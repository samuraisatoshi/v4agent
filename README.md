<p align="center">
  <img src="docs/assets/v4agent-banner.png" alt="v4agent and v4stream banner" width="100%">
</p>

# v4agent and v4stream Platform

This workspace builds a standalone streaming biological compression library (`v4stream` and C99 `v4stream-ffi`) and a two-stage agent gateway (`v4agent`). Both layers run on the [`v4zip`](https://github.com/michelyamagishi/v4zip) Klein four-group ontological codec.

---

## Live Demo

### Cross-Platform Install, Setup TUI, and v0.2.1 Walkthrough

Watch the `32 s` overview showing Homebrew install, `v4agent setup`, bare GenBank pairing (`22/22`), `1,250x` *TP53* slicing, and cohort diffs. Open the full `1280×720` video at [docs/assets/v4agent-v0.2.1-playful-demo.mp4](docs/assets/v4agent-v0.2.1-playful-demo.mp4) (`701 KB`).

<p align="center">
  <img src="docs/assets/v4agent-v0.2.1-playful-demo.gif" alt="v4agent and v4stream v0.2.1 playful walkthrough" width="100%">
</p>

Watch the real two-stage workflow capture (`v4stream compress` -> `v4agent mcp-stdio` -> `SliceTicket` -> verified `v4stream slice`). Open the full `1280×720` video at [docs/assets/v4agent-demo.mp4](docs/assets/v4agent-demo.mp4).

<p align="center">
  <img src="docs/assets/v4agent-demo.gif" alt="v4agent and v4stream end-to-end demo" width="100%">
</p>

### CDC Framing and Footer-Only Assembly Diff (`v0.1.1`)

Watch the `32 s` walkthrough showing `--cdc`, line-wrap-invariant `sequence_sha256`, `v4stream diff`, and live MCP `diff_archives` verification. Open the full `1280×720` video at [docs/assets/v4agent-cdc-diff-v0.1.1.mp4](docs/assets/v4agent-cdc-diff-v0.1.1.mp4).

<p align="center">
  <img src="docs/assets/v4agent-cdc-diff-v0.1.1.gif" alt="v4agent and v4stream v0.1.1 CDC and footer diff demo" width="100%">
</p>

---

## Strict Acyclic Architecture

`v4zip` stays independent of `v4stream`. `v4stream`, `v4stream-ffi`, `v4proto`, and `v4zip-sys` stay independent of `v4agent`, `tokio`, `tonic`, and LLM libraries.

```mermaid
flowchart TD
    CAPP["Native C99 Application (libv4stream + v4stream.h)"]
    UNIX["UNIX Pipelines (v4stream CLI + .gz/.zst)"]
    AGENT["AI Agents (MCP / ACP / ConnectRPC / gRPC)"]

    subgraph Layer2["Optional Agent Gateway (crates/v4agent)"]
        V4A["v4agent (Stage 1 Control Plane + Stage 2 Binary Data Plane)"]
    end

    subgraph Layer1["Standalone Core Libraries (Zero tokio or LLM Dependencies)"]
        FFI["crates/v4stream-ffi (ABI v3 libv4stream.a / .dylib / .so + v4stream.h)"]
        STR["crates/v4stream (Streaming Engine, 1-Hop Keyframes, HTTPS Range)"]
        PRO["crates/v4proto (Protobuf Footer Index and Slice Tickets)"]
        SYS["crates/v4zip-sys (C++17 FFI to v4zip Format 5)"]
    end

    subgraph Layer0["Upstream Codec Component"]
        V4Z["v4zip (C++17 Klein V4 Ontological Codec)"]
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

| Crate | Artifacts | Responsibility |
|---|---|---|
| `crates/v4proto` | Rust lib | Defines binary `proto3` footer index messages and slice contracts. |
| `crates/v4zip-sys` | Rust FFI lib | Binds `v4zip` Format 5 compression, inspection, and compact founder encoding. |
| `crates/v4stream` | `v4stream` CLI + Rust lib | Compresses, decompresses, queries, and extracts slices over pipes, files, and HTTPS. |
| `crates/v4stream-ffi` | `libv4stream` + `v4stream.h` | Exports constant-memory ABI v3 push and pull C99 streaming functions and direct frame reads. |
| `crates/v4agent` | `v4agent` daemon | Serves HTTP `GET /healthz`, `POST /mcp`, `POST /acp`, `ConnectRPC`, and `gRPC`. |

---

## Installation and Interactive Setup

Install prebuilt binaries with Homebrew on macOS and Linux (no Rust, CMake, or `protoc` required):

```bash
brew tap samuraisatoshi/tap
brew trust samuraisatoshi/tap
brew install v4agent
v4agent setup
```

Or download a verified release archive with `scripts/install.sh` (macOS/Linux) or `scripts/install.ps1` (Windows). Run `v4agent doctor` to verify binary health, hardware acceleration, archive folders, and the local MCP handshake.

See [docs/release-v0.2.1-portability-and-setup.md](docs/release-v0.2.1-portability-and-setup.md) for cross-platform build and packaging details.

---

## Quick CLI Commands

Run standalone streaming compression, seekable footer inspection, and unified HTTP gateway serving directly from Cargo binaries:

```bash
v4agent setup
v4agent doctor --archive-dir /data/genomes
v4stream compress --profile stream-optimized --cdc --streaming -t 4 -i reads.fa -o reads.v4z
v4stream decompress -i reads.v4z -o restored.fa
v4stream inspect -i reads.v4z
v4stream slice -i reads.v4z --tag gene=TP53 -o tp53.fa
v4stream slice -i reads.v4z --region chr17:1000-2500 -o locus.fa
v4stream slice -i reads.v4z --bed targets.bed -o targets.fa
v4stream diff -a assembly_v1.v4z -b assembly_v2.v4z --emit-edits --paired-prefix out_blocks
v4stream diff-cohort --archives a.v4z,b.v4z,c.v4z --json
v4agent serve --bind 127.0.0.1:8080 --archive-dir /data/genomes
v4agent mcp-stdio --archive-dir /data/genomes
v4agent grpc --bind 127.0.0.1:50051
v4agent benchmark --size-mb 32
```

---

## Performance and Formal Verification Highlights

| Metric | Measured Value | Target |
|---|---|---|
| `GRCz11` (`1.70 GB`) `max-compression` ratio | `4.223x` | Default Format 5 |
| `GRCz11` (`1.70 GB`) `stream-optimized` ratio | `4.037x` | Smaller than `xz -6` / `zstd -19` |
| `stream-optimized` `1 MiB` founder block read | `4.12 ms` | Direct `O(1)` seek |
| Stage 1 context token reduction | `> 99.9%` | `ProtoJSON` manifest |
| `HG002 v1.1` vs `v1.2` CDC diff skipped bytes | `96.74%` | `0.25%` Stage-1 read |
| Live MCP agent (`gemini-4-carbon-medium`) | `18/18` parity | `0` tool errors, `0` raw DNA |
| Live MCP payload vs `233.9 MB` raw FASTA | `22.1 KiB` | `> 99.99%` reduction |
| `SPOCK` unbounded induction proofs | `PASS` | `spec/*.spock` (`z3`) |
| `HG002` paternal vs maternal bare GenBank pairing | `22/22` autosomes (`0.03 s`) | `99.82%` footer ANI |
| `HG002 v1.2` `--region` (`TP53` on `6.10 GB`) | `0.02 s` (`1` frame) | `1,250x` faster than `gzip` |
| `HG002 v1.1` vs `v1.2` `--emit-edits` summary | `550/581` blocks (`3.75 s`) | `62.5 MiB` RSS + `171 MB` paired FASTA |
| `4`-genome cohort diff (`18.0 Gbp`, `4.17 GB` `.v4z`) | `0.11 s` (`0.25%` read) | `58.5 MiB` RSS |
| Parallel `--streaming -t 10` (`6.10 GB` diploid) | `77.89 s` (`94.5 MiB` RSS) | `2.94x` vs `-t 1`, `6.6x` less RAM |
| Live `v0.2.0` MCP (`14` calls on `18.3 GB` cohort) | `57.3 KB` (`0` raw DNA) | `> 99.9997%` payload reduction |

See [docs/benchmark-real-1.5gb-and-antithesis.md](docs/benchmark-real-1.5gb-and-antithesis.md) for the `GRCz11` benchmark report, [docs/benchmark-hg002-assembly-diff.md](docs/benchmark-hg002-assembly-diff.md) for the `v0.1.1` `HG002` diff report, and [docs/benchmark-v0.2.0-seven-sprints.md](docs/benchmark-v0.2.0-seven-sprints.md) for the `v0.2.0` seven-sprint real `HG002` comparative benchmark.

---

## Wiki and Researcher Guides

Read the EN-US researcher wiki in [wiki/Home.md](wiki/Home.md) for local setup, economic rationale, protocol contracts, and compression profile guidance:

- [Home](wiki/Home.md) — Core two-stage concept and local-first architecture.
- [Practical Use Cases](wiki/Practical-Use-Cases.md) — Short practical workflows, MCP agent prompts, input/output diagrams, and automation recipes.
- [Why It Matters](wiki/Why-It-Matters.md) — Token savings, direct compressed search, streaming concurrency, and plane separation.
- [Quickstart MCP](wiki/Quickstart-MCP.md) — Connect `v4agent` to Claude Desktop, Claude Code CLI, Antigravity, and Cursor.
- [Workbench Integrations](wiki/Workbench-Integrations.md) — Step-by-step MCP and ACP setup for Claude, Codex, OpenCode, Antigravity (Desktop & `agy` CLI), Cursor, and xAI Grok.
- [Protocol and Tools](wiki/Protocol-and-Tools.md) — Stage-1 MCP tools, ConnectRPC/gRPC routes, `SliceTicket`, and standalone `v4stream`.
- [Choosing a Profile and Workflows](wiki/Choosing-a-Profile-and-Workflows.md) — `max-compression` vs `stream-optimized`, dataset ratios, and local recipes.

---

## Citation

If you use `v4agent` or `v4stream` in academic projects or derivative research, cite both this software and the underlying `v4zip` engine. See [CITATION.cff](CITATION.cff) for machine-readable citation metadata.

```bibtex
@software{chagas2026v4agent,
  author  = {Chagas, J{\'u}lio F{\'a}bio de O.},
  title   = {v4agent and v4stream: Streaming Biological Compression and Agent Gateway Platform},
  version = {0.2.1},
  year    = {2026},
  url     = {https://github.com/samuraisatoshi/v4agent},
  note    = {Built on the v4zip Klein four-group ontological codec}
}
```

Always cite the underlying [`v4zip`](https://github.com/michelyamagishi/v4zip) engine and its foundational book ([Publisher record](https://doi.org/10.1007/978-3-319-62689-5)):

```bibtex
@book{yamagishi2017mathematical,
  title     = {Mathematical Grammar of Biology},
  author    = {Yamagishi, Michel Eduardo Beleza},
  year      = {2017},
  publisher = {Springer International Publishing},
  series    = {SpringerBriefs in Mathematics},
  doi       = {10.1007/978-3-319-62689-5},
  isbn      = {978-3-319-62689-5}
}
```

---

## License

This repository uses an academic and non-commercial source-available license (`v1.1`). You may use, study, modify, and create derivative works for academic, educational, and non-profit research without charge. Every academic project and derivative work must retain [LICENSE](LICENSE) and [NOTICE](NOTICE) and cite both `v4agent`/`v4stream` and `v4zip`.

License `v1.1` incorporates MITNC-1.0 restrictions against Anthropic, PBC and its affiliates. Those excluded parties may not crawl, mine, train, fine-tune, distill, benchmark, or generate synthetic data from this repository. Independent researchers may still run `v4agent` locally with any MCP or ACP client.

Commercial use, paid services, and commercial products require prior written authorization and a separate license from Júlio Fábio de O. Chagas. Send commercial licensing requests to `v4agent.kimono533@8shield.net`. The upstream `v4zip` engine remains under its own MIT License.
