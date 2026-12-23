# Practical Use Cases

Use this guide to connect AI agents and automated scripts to local `.v4z` genomic archives. Every workflow below shows the input, processing steps, and output directly.

---

## Quick Overview: What You Can Do

| Use Case | Input | Agent / Tool | Output |
| :--- | :--- | :--- | :--- |
| Extract one gene or locus | Local `.v4z` archive | `search_headers` + `issue_slice_ticket` | Target `.fa` slice + JSON ticket |
| Compare two assemblies | Two `.v4z` files | `diff_archives` + `summarize_divergent_edits` | ANI JSON + `SNP`/`INS`/`DEL` counts |
| Triage a sample cohort | Folder of `.v4z` files | `list_archives` + `diff_cohort` | Pairwise matrix + core/outlier summary |
| Run ingest and QC gates | Incoming `.fa.gz` / `.fq.gz` | `v4stream` + `v4agent doctor` | Verified `.v4z` archive + QC JSON |

---

## Connect MCP in 3 Steps

1. Install `v4agent` and `v4stream` through Homebrew on macOS or Linux:

```bash
brew tap samuraisatoshi/tap
brew trust samuraisatoshi/tap
brew install v4agent
```

2. Configure your AI workbench with the interactive wizard (or headless flags for CI and servers):

```bash
v4agent setup --archive-dir /data/genomes

v4agent setup --non-interactive \
  --workbench claude-code,cursor,antigravity-desktop \
  --archive-dir /data/genomes
```

3. Verify binary health, archive visibility, and the local MCP handshake:

```bash
v4agent doctor --archive-dir /data/genomes
```

For manual JSON configuration, register the server with `mcp-stdio`:

```json
{
  "mcpServers": {
    "v4agent": {
      "command": "v4agent",
      "args": ["mcp-stdio", "--archive-dir", "/data/genomes"]
    }
  }
}
```

Your agent immediately gets `8` MCP tools, `v4z://` footer resources, and `3` prompts (`slice_locus`, `compare_assemblies`, `triage_cohort`). See [Workbench Integrations](https://github.com/samuraisatoshi/v4agent/wiki/Workbench-Integrations) for host-specific steps and [Protocol and Tools](https://github.com/samuraisatoshi/v4agent/wiki/Protocol-and-Tools) for full schemas.

---

## Flow 1: Extract a Gene or Region with an AI Agent

Ask an agent to locate one target gene and emit a bounded slice ticket before decoding DNA.

```mermaid
flowchart LR
    IN["Input: Prompt + Local .v4z"]
    PROC["Processing (MCP): list_archives / search_headers / issue_slice_ticket"]
    DATA["Data Extraction: v4stream slice or StreamSlice"]
    OUT["Output: Small target .fa + JSON report"]

    IN --> PROC --> DATA --> OUT
```

- **Prompt:** `Find TP53 in sample.v4z and prepare a slice ticket for downstream extraction.`
- **Agent MCP Calls:**
  1. `search_headers` filters `tagFilters: [{"key": "gene", "value": "TP53"}]` without decoding sequences.
  2. `issue_slice_ticket` returns a bounded `SliceManifest` and signed `SliceTicket` (`preferredFormat: "DECODED_FASTA"`).
- **Output to Agent:** Compact JSON containing matching accessions, frame indices, byte limits, and the ticket digest. Zero raw DNA enters the prompt.
- **Downstream Command:** Extract the exact locus or a full BED panel directly to FASTA:

```bash
v4stream slice -i /data/genomes/sample.v4z --region chr17:7668421-7687490 -o tp53.fa
v4stream slice -i /data/genomes/sample.v4z --bed panel.bed -o targets.fa
```

---

## Flow 2: Compare Two Assemblies or Haplotypes

Compare two local assemblies from their footers first, then decode only the divergent blocks.

```mermaid
flowchart LR
    IN["Input: archive_a.v4z + archive_b.v4z"]
    PROC["Processing (MCP): diff_archives (footer skip)"]
    EDITS["Targeted Edits: summarize_divergent_edits"]
    OUT["Output: JSON ANI + SNP/INS/DEL counts + optional paired FASTA"]

    IN --> PROC --> EDITS --> OUT
```

- **Prompt:** `Compare paternal.v4z and maternal.v4z. Skip identical blocks and summarize divergent edits.`
- **Agent MCP Calls:**
  1. `diff_archives` pairs matching records, skips unchanged blocks, and computes footer ANI.
  2. `summarize_divergent_edits` decodes only divergent runs with bounded `maxBlocks` and `maxEventsPerBlock` limits.
- **Output to Agent:** JSON similarity score, skipped block count, paired record count, and bounded `SNP`, `INS`, and `DEL` summaries.
- **Downstream Command:** Export divergent block pairs for local variant callers or alignments:

```bash
v4stream diff -a paternal.v4z -b maternal.v4z --emit-edits --paired-prefix diff_blocks
```

---

## Flow 3: Triage a Multi-Sample Cohort

Screen an entire archive directory in one step to separate shared core content from outlier samples.

```mermaid
flowchart LR
    IN["Input: Archive Folder (N .v4z files)"]
    PROC["Processing (MCP): list_archives -> diff_cohort"]
    DEC["Decision: Flag Outlier or Shared Core"]
    OUT["Output: Pairwise Matrix + Follow-up Tickets"]

    IN --> PROC --> DEC --> OUT
```

- **Prompt:** `List all archives in /data/genomes, run a cohort diff, and flag any outlier sample.`
- **Agent MCP Calls:**
  1. `list_archives` enumerates every `.v4z` file inside the configured archive directory.
  2. `diff_cohort` compares all `N` archive footers and computes core, accessory, and singleton statistics.
- **Output to Agent:** Core, accessory, and singleton counts plus a pairwise similarity matrix for follow-up `diff_archives` or `issue_slice_ticket` calls.

---

## Flow 4: What to Automate in Your Lab Pipeline

Automate ingest, health checks, cohort QC, and panel extraction once. Your AI agents can then query ready archives on demand.

```mermaid
flowchart TD
    SRC["Incoming .fa.gz / .fq.gz"]
    S1["1. Auto-Ingest (v4stream compress)"]
    S2["2. Health Gate (v4agent doctor --json)"]
    S3["3. Automated QC Diff (v4stream diff-cohort --json)"]
    S4["4. Targeted Extraction & Agent Ready (--archive-dir + --bed)"]

    SRC --> S1 --> S2 --> S3 --> S4
```

| Stage | When to Run | Command | Output / Gate |
| :--- | :--- | :--- | :--- |
| Auto-ingest | New FASTA/FASTQ arrives | `v4stream compress --profile stream-optimized --cdc --streaming -t 4 -i "$in" -o "$out"` | Seekable `.v4z` archive |
| Health gate | CI or cron startup | `v4agent doctor --archive-dir /data/genomes --json` | Exit `0` when MCP handshake passes |
| Cohort QC | After each batch ingest | `v4stream diff-cohort --archives "$list" --json` | Pairwise similarity QC report |
| Panel extract | Before caller runs | `v4stream slice -i "$out" --bed panel.bed -o targets.fa` | Small target FASTA for downstream tools |

Save this script as `ingest_and_qc.sh` to automate the full local loop:

```bash
#!/usr/bin/env bash
set -euo pipefail

ARCHIVE_DIR="/data/genomes"
RAW_IN="$1"
SAMPLE_V4Z="${ARCHIVE_DIR}/$(basename "${RAW_IN}" .fa.gz).v4z"

v4stream compress --profile stream-optimized --cdc --streaming -t 4 \
  -i "${RAW_IN}" -o "${SAMPLE_V4Z}"

v4agent doctor --archive-dir "${ARCHIVE_DIR}" --json > "${ARCHIVE_DIR}/doctor.json"

ARCHIVES=$(paste -sd, <(find "${ARCHIVE_DIR}" -maxdepth 1 -name '*.v4z' | sort))
v4stream diff-cohort --archives "${ARCHIVES}" --json > "${ARCHIVE_DIR}/cohort_qc.json"

v4stream slice -i "${SAMPLE_V4Z}" --bed "${ARCHIVE_DIR}/panel.bed" \
  -o "${SAMPLE_V4Z%.v4z}.targets.fa"
```
