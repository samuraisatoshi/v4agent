# Protocol and Tools

This page documents the exact Stage-1 control plane contracts, Stage-2 binary streaming endpoints, ticket guarantees, and standalone library interfaces.

---

## 1. Stage-1 MCP Tools (`v4agent mcp-stdio` and `POST /mcp`)

`v4agent` speaks JSON-RPC `2.0` with MCP protocol version `2024-11-05`. The `initialize` response includes concise `instructions` describing the two-stage footer protocol and exact camelCase keys. Every tool defines `additionalProperties: false`, property descriptions, strict `tagFilters` item objects (`{"key","value"}`), `preferredFormat` enum values, and actionable `ErrInvalidParams` examples.

It exposes eight tools that read only archive footers or bounded divergent blocks.

| Tool | Purpose | Required Fields | Optional Fields |
| :--- | :--- | :--- | :--- |
| `inspect` | Return footer metadata, record count, compression profile, and `V4` ontology summary. | `archiveUri` | — |
| `search_headers` | Filter accessions and bracketed header tags without decoding DNA. | `archiveUri` | `accessions`, `tagFilters`, `limit` |
| `ontological_diff` | Compare Kimura `V4` ontological summaries between two `.v4z` archives. | `archiveA`, `archiveB` | — |
| `diff_archives` | Compare two `.v4z` assemblies by footer frame fingerprints, pairing method, and MinHash ANI. | `archiveA`, `archiveB` | `strictBytes`, `maxRecordDiffs`, `maxFrameIndices` |
| `summarize_divergent_edits` | Decode only divergent frame runs and emit bounded `SNP`, `INS`, and `DEL` summaries. | `archiveA`, `archiveB` | `strictBytes`, `maxBlocks`, `maxEventsPerBlock` |
| `issue_slice_ticket` | Emit a deterministic `ProtoJSON` `SliceManifest` and signed `SliceTicket`. | `archiveUri` | `accessions`, `tagFilters`, `frameIndices`, `regions`, `maxRecords`, `maxDecodedBytes`, `preferredFormat`, `includeOntologyDiff` |
| `list_archives` | List `.v4z` archives inside configured `--archive-dir` roots. | — | — |
| `diff_cohort` | Compare `N` archive footers for core, accessory, singleton, and pairwise similarity metrics. | `archives` | `strictBytes` |

When `--archive-dir` or `V4AGENT_ARCHIVE_DIR` is set, MCP also exposes `resources/list` and `resources/read` (`v4z://...` footer JSON only, rejecting traversal) plus `prompts/list` and `prompts/get` (`compare_assemblies`, `slice_locus`, `triage_cohort`).

### Example `tools/call` Payloads

Inspect archive metadata:

```json
{
  "name": "inspect",
  "arguments": {
    "archiveUri": "/data/GRCz11.v4z"
  }
}
```

Search by bracketed tag:

```json
{
  "name": "search_headers",
  "arguments": {
    "archiveUri": "/data/panel.v4z",
    "tagFilters": [{ "key": "gene", "value": "TP53" }],
    "limit": 20
  }
}
```

Issue a Stage-2 slice ticket:

```json
{
  "name": "issue_slice_ticket",
  "arguments": {
    "archiveUri": "/data/GRCz11.v4z",
    "accessions": ["NW_018394902.1"],
    "preferredFormat": "DECODED_FASTA",
    "includeOntologyDiff": true
  }
}
```

Accepted `preferredFormat` values are `UNSPECIFIED`, `COMPRESSED_V4Z_FRAMES`, `DECODED_FASTA`, and `DECODED_FASTQ`.

### Live MCP Agent Simulation Evidence

We tested `gemini-4-carbon-medium` (`agy` CLI headless) against `v4agent mcp-stdio` on a 24-chromosome pair (`233.9 MB` raw FASTA, deleted before agent execution). All six MCP calls returned `22,129 B` total (`0` raw DNA hits, `18/18` exact parity). After adding complete `inputSchema` helpers and `initialize.instructions`, tool errors dropped from `7` to `0`, LLM turns dropped from `7` to `4`, wall-clock time dropped from `126.17 s` to `90.84 s`, and non-cached tokens dropped from `68,109` to `47,821`. See `docs/benchmark-hg002-assembly-diff.md` for full tables.

For `v0.2.0`, we executed `14` JSON-RPC calls against `v4agent mcp-stdio --archive-dir` over the `18.3 GB` four-genome T2T `HG002` cohort. Total output stayed at `57,328 B` (`> 99.9997%` reduction, `0` raw DNA hits). Path traversal (`v4z://../../etc/passwd`) failed with `ERR_INVALID_PARAMS`. Bounded `frameIndices` (`15.8 ms`) and `regions` (`16.1 ms`) tickets succeeded where whole-chromosome requests triggered `ERR_BUDGET_EXCEEDED`. See `docs/benchmark-v0.2.0-seven-sprints.md` for full tables.

---

## 2. Unified HTTP / ConnectRPC Routes (`v4agent serve`)

Running `v4agent serve --bind 127.0.0.1:8080` serves health checks, MCP, ACP, ControlPlane ConnectRPC, and Stage-2 streaming on one port.

| Method | Path | Function |
| :--- | :--- | :--- |
| `GET` | `/healthz` | Returns server status and version JSON. |
| `POST` | `/mcp` | JSON-RPC `2.0` MCP endpoint (identical tools to `mcp-stdio`). |
| `POST` | `/acp` | Agent Communication Protocol handoff endpoint. |
| `POST` | `/v4proto.agent.v1.ControlPlane/Inspect` | Footer inspection returning JSON report. |
| `POST` | `/v4proto.agent.v1.ControlPlane/SearchHeaders` | Header index query returning matching records. |
| `POST` | `/v4proto.agent.v1.ControlPlane/OntologicalDiff` | Cross-archive `V4` ontology comparison. |
| `POST` | `/v4proto.agent.v1.ControlPlane/DiffArchives` | Footer-only assembly diff returning skip, pairing method, ANI, and Stage-2 I/O metrics. |
| `POST` | `/v4proto.agent.v1.ControlPlane/SummarizeDivergentEdits` | Bounded Stage-2 edit summary for divergent frame runs. |
| `POST` | `/v4proto.agent.v1.ControlPlane/ListArchives` | Lists `.v4z` archives inside configured archive roots. |
| `POST` | `/v4proto.agent.v1.ControlPlane/DiffCohort` | N-way cohort footer comparison matrix. |
| `POST` | `/v4proto.agent.v1.ControlPlane/IssueSliceTicket` | Returns deterministic `ProtoJSON` `SliceManifest` and ticket. |
| `POST` | `/v4proto.agent.v1.V4AgentDataPlane/StreamSlice` | Validates ticket and streams verified binary chunks. |

For dedicated binary streaming, `v4agent grpc --bind 127.0.0.1:50051` exposes the native gRPC `V4AgentDataPlane.StreamSlice` service.

---

## 3. `SliceTicket` Integrity and Determinism

Every `SliceTicket` prevents accidental corruption and unauthorized unbounded extraction:

- **Deterministic digest:** Computed with `SHA-256` over canonical request parameters and target archive metadata.
- **Bounded expiry:** Default TTL limits stale ticket reuse.
- **Chunk verification:** Every streamed Stage-2 chunk carries an IEEE `CRC32` checksum verified on receipt.
- **Bounded output:** Enforces `maxRecords` and `maxDecodedBytes` guards before decoding target frames.

---

## 4. Standalone Use Without an AI Agent

`v4stream`, `v4stream-ffi`, `v4proto`, and `v4zip-sys` have zero dependency on `v4agent`, `tokio`, `tonic`, or LLM libraries.

- **CLI (`v4stream`):** Supports `compress` (with `--cdc` and parallel `--streaming -t N`), `decompress`, `inspect`, `query`, `slice` (with `--region` and `--bed`), `diff` (with `--emit-edits` and `--paired-prefix`), `diff-cohort`, `compress-paired`, and `decompress-paired`.
- **C99 ABI (`libv4stream` + `crates/v4stream-ffi/include/v4stream.h`):** Exports push/pull streaming compression, profile selection (`V4STREAM_PROFILE_MAX_COMPRESSION`, `V4STREAM_PROFILE_STREAM_OPTIMIZED`), and direct frame reads (`v4stream_frame_read`) for C, Python (`ctypes`/`cffi`), R, or Go callers.
