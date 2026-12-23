<p align="center">
  <img src="https://raw.githubusercontent.com/samuraisatoshi/v4agent/main/docs/assets/v4agent-logo.png" alt="v4agent and v4stream logo" width="120">
</p>

# v4agent and v4stream Wiki

This wiki explains how researchers operate large local genomic archives with AI coding agents and scientific pipelines. It covers the core concept, economic gains, MCP setup, protocol reference, and compression profile selection.

> **Core Principle:** The LLM reasons over indexed metadata. The binary engine streams only the requested DNA.

Start with [Practical Use Cases](https://github.com/samuraisatoshi/v4agent/wiki/Practical-Use-Cases) for short MCP workflows, input/output diagrams, and automation scripts.

<p align="center">
  <img src="https://raw.githubusercontent.com/samuraisatoshi/v4agent/main/docs/assets/v4agent-v0.2.1-playful-demo.gif" alt="v4agent and v4stream v0.2.1 playful walkthrough" width="100%">
</p>

Watch the `32 s` walkthrough showing Homebrew install, `v4agent setup`, bare GenBank pairing (`22/22`), `1,250x` *TP53* slicing, and cohort diffs. Open the full `1280×720` HD videos: [v0.2.1 walkthrough (MP4)](https://github.com/samuraisatoshi/v4agent/blob/main/docs/assets/v4agent-v0.2.1-playful-demo.mp4), [v0.1.1 CDC diff (MP4)](https://github.com/samuraisatoshi/v4agent/blob/main/docs/assets/v4agent-cdc-diff-v0.1.1.mp4), and [v0.1.0 two-stage capture (MP4)](https://github.com/samuraisatoshi/v4agent/blob/main/docs/assets/v4agent-demo.mp4).

---

## The Problem Researchers Face

Genomic FASTA and FASTQ files frequently reach gigabytes or hundreds of gigabytes on local SSDs, external drives, or NAS shares. Standard tools force three costly trade-offs:

1. **Context overflow and high token cost:** Raw DNA text cannot fit inside an LLM context window. Sending sequences as text wastes API tokens and degrades reasoning quality.
2. **Full archive expansion:** Standard `.gz`, `.xz`, or `.zst` files require sequential decompression to locate one gene or chromosome. Researchers duplicate large files on disk before running simple queries.
3. **Slow iterative workflows:** Scripts and AI agents wait for linear scans or heavy context-mixing decoders whenever they read dispersed genomic blocks.

---

## The Two-Stage Solution

`v4agent` separates reasoning from bulk data movement. Both layers operate directly on compressed `.v4z` archives built with the [`v4zip`](https://github.com/michelyamagishi/v4zip) Klein four-group ontological codec.

```mermaid
flowchart LR
    USER["Researcher (Claude Desktop, Claude Code, Antigravity, Cursor)"]
    STAGE1["Stage 1: Control Plane (MCP / ACP / ProtoJSON)"]
    FOOTER["Compressed .v4z Footer Index (0.098% overhead)"]
    STAGE2["Stage 2: Data Plane (gRPC / ConnectRPC / v4stream / C99)"]
    PIPE["Local Scientific Workflow (CLI, Python, R, C99)"]

    USER --> STAGE1
    STAGE1 --> FOOTER
    STAGE1 -->|"Signed SliceTicket (SHA-256)"| USER
    USER -->|"Pass SliceTicket"| PIPE
    PIPE --> STAGE2
    STAGE2 -->|"Verified binary chunks (CRC32)"| PIPE
```

- **Stage 1 (Control Plane):** Your agent inspects archive metadata, searches accessions and header tags, compares archives ontologically, and issues a signed `SliceTicket`. Zero raw DNA enters the LLM prompt.
- **Stage 2 (Data Plane):** Your pipeline redeems the `SliceTicket` over `gRPC` or `ConnectRPC` (or extracts blocks directly with `v4stream` or `libv4stream`). The engine decodes only the required frames with `CRC32` and `SHA-256` verification.

---

## Local-First Storage Premise

All primary workflows assume your `.v4z` archives stay on local storage: internal NVMe SSDs, USB external drives, or local NAS mounts. You do not need to upload genomes to the cloud. Optional HTTP Range access exists solely for labs hosting internal archive servers.

---

## Wiki Navigation

| Page | Purpose |
| :--- | :--- |
| [Home](https://github.com/samuraisatoshi/v4agent/wiki/Home) | Overview of the two-stage concept and local-first architecture. |
| [Practical Use Cases](https://github.com/samuraisatoshi/v4agent/wiki/Practical-Use-Cases) | Short practical workflows, MCP agent prompts, input/output diagrams, and automation scripts. |
| [Why It Matters](https://github.com/samuraisatoshi/v4agent/wiki/Why-It-Matters) | Token savings, direct compressed search, streaming memory scaling, and communication efficiency. |
| [Quickstart MCP](https://github.com/samuraisatoshi/v4agent/wiki/Quickstart-MCP) | Setup guide for Claude Desktop, Claude Code CLI, Antigravity, Cursor, and end-to-end usage. |
| [Workbench Integrations](https://github.com/samuraisatoshi/v4agent/wiki/Workbench-Integrations) | Scientist-friendly MCP and ACP setup for Claude, OpenAI Codex, OpenCode, Antigravity (Desktop & `agy` CLI), Cursor, and xAI Grok. |
| [Protocol and Tools](https://github.com/samuraisatoshi/v4agent/wiki/Protocol-and-Tools) | Stage-1 MCP tool schemas, HTTP/ConnectRPC routes, gRPC data plane, and standalone `v4stream`. |
| [Choosing a Profile and Workflows](https://github.com/samuraisatoshi/v4agent/wiki/Choosing-a-Profile-and-Workflows) | `max-compression` vs `stream-optimized`, biological ratio expectations, and local recipes. |

---

## License and Attribution

`v4agent` and `v4stream` use an academic and non-commercial source-available license ([LICENSE](https://github.com/samuraisatoshi/v4agent/blob/main/LICENSE) `v1.1`). Academic use and academic derivatives are free with mandatory citation of both `v4agent`/`v4stream` and upstream `v4zip` ([CITATION.cff](https://github.com/samuraisatoshi/v4agent/blob/main/CITATION.cff)). Commercial use requires prior written authorization from Júlio Fábio de O. Chagas (`v4agent.kimono533@8shield.net`). License `v1.1` incorporates MITNC-1.0 restrictions barring Anthropic, PBC and affiliates from crawling, TDM, training, fine-tuning, distillation, and benchmarking. Independent researchers may still run `v4agent` locally with any MCP or ACP client.
