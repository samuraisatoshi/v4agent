# Quickstart MCP

This guide shows how to compress local genomic archives and connect `v4agent` to Claude Desktop, Claude Code CLI, Antigravity, Cursor, or any MCP-compatible agent host.

---

## 1. Install Prebuilt Binaries (Recommended)

Install `v4agent` and `v4stream` through the Homebrew tap on macOS or Linux:

```sh
brew tap samuraisatoshi/tap
brew trust samuraisatoshi/tap
brew install v4agent
```

Or run the SHA-256 verified binary installer:

- **macOS / Linux:** `scripts/install.sh` (from the repository or release).
- **Windows (PowerShell):** `scripts/install.ps1`.

Run the interactive TUI setup wizard to detect hardware, pick your archive directory, configure workbenches, and verify MCP health:

```sh
v4agent setup
v4agent doctor --archive-dir /data/genomes
```

### Build From Source (Optional)

Ensure the sibling [`v4zip`](https://github.com/michelyamagishi/v4zip) repository is available (set `V4ZIP_SRC_DIR` if it lives outside the parent directory). `v4zip-sys` links static vendored `zstd-sys` automatically. While `v4zip` PR #3 remains open, checkout `feat/v3.2-ontological-gpu` in the sibling clone (`git -C ../v4zip checkout feat/v3.2-ontological-gpu`).

```sh
cargo build --release --workspace
```

This creates two primary executables:

- `target/release/v4stream` — standalone streaming compressor, indexer, and slicer.
- `target/release/v4agent` — Stage-1 MCP/ACP control plane, Stage-2 gRPC/ConnectRPC server, `setup` TUI, and `doctor` diagnostics.

---

## 2. Compress a Local Genome Once

Choose your compression profile once during archival:

```sh
# Opt-in: fast interactive block reads (~4 ms) while beating xz -6 and zstd -19
./target/release/v4stream compress --profile stream-optimized -i genome.fa -o genome.v4z

# Default: maximum source compression ratio (omitting --profile selects max-compression)
./target/release/v4stream compress -i genome.fa -o genome_max.v4z
```

For FASTQ inputs, add `--fastq`. For large pipelines, add `--streaming` to keep bounded memory over pipes (including `.gz` and `.zst` inputs).

See [Choosing a Profile and Workflows](https://github.com/samuraisatoshi/v4agent/wiki/Choosing-a-Profile-and-Workflows) for trade-offs by dataset type.

---

## 3. Connect MCP (`v4agent mcp-stdio`)

The simplest local setup uses `mcp-stdio`. It opens no network ports and runs only when your agent host starts it.

### Claude Desktop

Edit `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS) or `%APPDATA%\Claude\claude_desktop_config.json` (Windows):

```json
{
  "mcpServers": {
    "v4agent": {
      "command": "/absolute/path/to/v4agent/target/release/v4agent",
      "args": ["mcp-stdio"]
    }
  }
}
```

Restart Claude Desktop after saving.

### Claude Code CLI

Register the MCP server directly from your shell:

```sh
claude mcp add v4agent -- /absolute/path/to/v4agent/target/release/v4agent mcp-stdio
```

Verify registration with `claude mcp list`.

### Antigravity, Cursor, and Other MCP Hosts

Most MCP hosts use the standard `mcpServers` JSON structure:

```json
{
  "mcpServers": {
    "v4agent": {
      "command": "/absolute/path/to/v4agent/target/release/v4agent",
      "args": ["mcp-stdio"]
    }
  }
}
```

For OpenAI Codex CLI, OpenCode, Antigravity CLI (`agy`), ACP orchestrators, and xAI Grok MCP/ACP setups, see [Workbench Integrations](https://github.com/samuraisatoshi/v4agent/wiki/Workbench-Integrations).

---

## 4. Optional Server Modes for Pipelines

Run `v4agent` as a local daemon when multiple clients or scripts redeem Stage-2 tickets:

```sh
# Unified HTTP gateway: /healthz, /mcp, /acp, ControlPlane ConnectRPC, and StreamSlice
./target/release/v4agent serve --bind 127.0.0.1:8080

# Standalone Stage-2 gRPC binary streaming server
./target/release/v4agent grpc --bind 127.0.0.1:50051
```

Both commands bind strictly to localhost by default.

---

## 5. End-to-End Researcher Session

Ask your agent in natural language:

> "Inspect `/data/GRCz11.v4z`, find scaffold `NW_018394902.1`, and issue a `DECODED_FASTA` slice ticket so my local pipeline can extract only that region."

```mermaid
sequenceDiagram
    participant R as Researcher
    participant A as LLM Agent (MCP Host)
    participant C as v4agent Stage 1 (mcp-stdio)
    participant D as v4stream / Stage 2 Data Plane

    R->>A: "Inspect GRCz11.v4z and locate NW_018394902.1"
    A->>C: tools/call inspect { archiveUri }
    C-->>A: Footer summary (1,923 records, profile, V4 ontology)
    A->>C: tools/call search_headers { archiveUri, accessions }
    C-->>A: Matching header metadata (zero raw DNA)
    A->>C: tools/call issue_slice_ticket { archiveUri, accessions, preferredFormat }
    C-->>A: SliceManifest + signed SliceTicket (SHA-256)
    A-->>R: Summary + SliceTicket for extraction
    R->>D: Redeem ticket via StreamSlice or v4stream slice
    D-->>R: Verified FASTA bytes (CRC32 + SHA-256)
```

For quick direct extraction without starting a daemon, run:

```sh
./target/release/v4stream slice -i /data/GRCz11.v4z --accession NW_018394902.1 -o scaffold.fa
```
