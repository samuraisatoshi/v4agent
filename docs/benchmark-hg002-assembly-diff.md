# HG002 Assembly Diff and CDC Benchmark Report

This report documents empirical measurements for comparing two human genome assemblies with `v4stream` and `v4agent`. All tests used public Telomere-to-Telomere (T2T) `HG002` (`NA24385`) datasets from [`marbl/HG002`](https://github.com/marbl/hg002) and UCSC GenBank.

Watch the `32 s` walkthrough at [assets/v4agent-cdc-diff-v0.1.1.mp4](assets/v4agent-cdc-diff-v0.1.1.mp4).

<p align="center">
  <img src="assets/v4agent-cdc-diff-v0.1.1.gif" alt="v4agent and v4stream v0.1.1 CDC and footer diff demo" width="100%">
</p>

---

## 1. Environment and Datasets

- **Host:** Apple Silicon, `10` CPU cores, `32 GiB` RAM, macOS.
- **Profile:** `--profile stream-optimized --frame-size 256K --keyframe-interval 1 -t 10`.
- **Input streaming:** `v4stream compress` read `.gz` inputs directly through `TransparentReader` without writing uncompressed FASTA files to disk.
- **Pair 1 (Assembly revision diff):** Diploid `HG002` T2T `v1.1` vs `v1.2` (`47` records, `~6.00 Gbp`, `612` curated fixes).
  - [`hg002v1.1.fasta.gz`](https://s3-us-west-2.amazonaws.com/human-pangenomics/T2T/HG002/assemblies/hg002v1.1.fasta.gz)
  - [`hg002v1.2.fasta.gz`](https://s3-us-west-2.amazonaws.com/human-pangenomics/T2T/HG002/assemblies/hg002v1.2.fasta.gz)
- **Pair 2 (Haplotype biological divergence):** Separate `HG002` `v1.1` paternal vs maternal haplotypes (`~99.9%` identity, `~1` variant per `kb`).
  - [`GCA_018852605.3.fa.gz`](https://hgdownload.soe.ucsc.edu/hubs/GCA/018/852/605/GCA_018852605.3/GCA_018852605.3.fa.gz) (paternal, `23` records)
  - [`GCA_018852615.3.fa.gz`](https://hgdownload.soe.ucsc.edu/hubs/GCA/018/852/615/GCA_018852615.3/GCA_018852615.3.fa.gz) (maternal, `24` records)

---

## 2. Compression Summary

All archives used the native `v4zip` Format 5 `stream-optimized` profile. The `v1.1` and `v1.2` archives matched exact `archive_sha256` values between fixed chunking and CDC chunking.

| Dataset | Mode | Records | Frames | Raw Bytes | `.gz` Bytes | `.v4z` Bytes | Ratio vs Raw | Smaller vs `.gz` | Encode Time (s) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `HG002 v1.1` | Fixed | `47` | `23,270` | `6,099,415,873` | `1,769,801,343` | `1,370,942,264` | `4.449x` | `22.54%` | `57.59` |
| `HG002 v1.2` | Fixed | `47` | `23,270` | `6,099,421,469` | `1,769,811,265` | `1,370,938,899` | `4.449x` | `22.54%` | `58.46` |
| `HG002 v1.1` | CDC | `47` | `29,158` | `6,099,415,873` | `1,769,801,343` | `1,376,122,859` | `4.432x` | `22.24%` | `62.88` |
| `HG002 v1.2` | CDC | `47` | `29,158` | `6,099,421,469` | `1,769,811,265` | `1,376,123,022` | `4.432x` | `22.24%` | `60.84` |
| `HG002` paternal | CDC | `23` | `14,251` | `3,006,853,356` | `920,769,942` | `691,206,911` | `4.350x` | `24.93%` | `28.89` |
| `HG002` maternal | CDC | `24` | `14,907` | `3,112,560,447` | `957,774,815` | `721,957,858` | `4.311x` | `24.62%` | `31.20` |

Enabling `--cdc` added only `0.38%` to the `.v4z` archive size on `HG002 v1.1` and `v1.2`.

---

## 3. Assembly Revision Diff (`HG002 v1.1` vs `HG002 v1.2`)

This comparison evaluates three modes on the same diploid genome pair. All three modes run `v4stream diff` using only the footer index in Stage 1.

| Mode | Fingerprint | Total Frames | Identical Frames | Divergent Frames | Stage-1 Footer Read (`v1.1` %) | Stage-1 Time (s) | Stage-2 Read (`v1.1` B) | Stage-2 Read (`v1.1` %) | Bytes Skipped (`v1.1` %) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Fixed (no CDC) | `sequence-sha256` | `23,270` | `115` | `23,155` | `0.2002%` | `0.04` | `1,370,716,726` | `99.98%` | `0.02%` |
| CDC (`--strict-bytes`) | `original-sha256` | `29,158` | `2,503` | `26,655` | `0.2503%` | — | `1,263,016,061` | `91.78%` | `8.22%` |
| CDC (default) | `sequence-sha256` | `29,158` | `28,551` | `607` | `0.2503%` | `0.04` | `44,797,942` | `3.26%` | `96.74%` |

### Key Measurements for CDC Default (`sequence-sha256`)

- **Identical records:** `1` (`chrM`). Changed records: `46` (top divergent: `chr5_PATERNAL` with `30` frames, `chr1_MATERNAL` with `28` frames, `chr2_PATERNAL` and `chr6_PATERNAL` with `26` frames each).
- **Stage-1 footer I/O:** `3,444,925 B` (`0.2503%`) on `v1.1` and `3,444,836 B` (`0.2503%`) on `v1.2`. Zero DNA frames were read or decoded.
- **Stage-2 total I/O:** `44,797,942 B` (`3.26%` read, `96.74%` skipped) on `v1.1` and `44,798,256 B` (`3.26%` read, `96.74%` skipped) on `v1.2`.
- **Stage-2 extraction:** Extracting all `607` divergent blocks from both archives (`180,317,886 B` and `180,323,487 B` raw FASTA) took `1.49 s` total.
- **MCP payload size:** `v4agent mcp-stdio` `diff_archives` returned `19,918 B` of JSON with zero raw DNA and `truncatedIndices: true`.
- **Line-wrap ablation:** Comparing `--strict-bytes` (`original-sha256`) with default `sequence-sha256` shows that wrap-invariant hashing saved `26,048` additional frames. Upstream indels shift 60-column FASTA line breaks without changing downstream DNA bases.

---

## 4. Haplotype Biological Divergence (Paternal vs Maternal)

Comparing two biologically distinct haplotypes from the same individual tests heterozygous divergence (`~1` variant per `kb`). At `~200 kb` average CDC frame size, almost every frame contains roughly `200` heterozygous variants.

| Comparison | Frames (A) | Frames (B) | Shared Frames (`sequence-sha256`) | Shared Frames (%) | Implied Bytes Skipped (%) | Implied Bytes Read (%) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| UCSC `GCA_018852605.3` vs `GCA_018852615.3` (multiset) | `14,251` | `14,907` | `8` | `0.06%` | `0.02%` | `99.98%` |
| `HG002 v1.2` autosomes `chr1..chr22` (maternal vs paternal) | `14,162` | `14,072` | `37` | `0.26%` | `0.16%` | `99.84%` |

The UCSC GenBank FASTA files use bare accession headers (`>CP139546.2`, `>CP139511.2`) without chromosome tokens. Direct `v4stream diff` on those two files therefore reported `0` matched records and `100.00%` Stage-2 read after a `0.24%` Stage-1 footer scan.

Even when matching frames globally by `sequence_sha256` multiset or by paired autosome names inside `HG002 v1.2`, block-hash skipping stays below `0.2%`. This reflects the mathematical limit of `~200 kb` content hashing when variants occur every `~1 kb`.

### Practical Takeaway

- **Use `--cdc` + `diff_archives`:** Ideal for assembly revisions, pipeline reruns, patched references, and near-identical genome tracks. `HG002 v1.1` vs `v1.2` skips `96.74%` of both compressed archives.
- **Use targeted locus queries:** For heterozygous maternal vs paternal haplotypes, global block hashes diverge across nearly all frames. Random access still avoids decompressing whole genomes when inspecting specific loci or regions.

---

## 5. Live LLM Agent MCP Simulation and Schema Helper Evidence

We connected a live online LLM agent (`gemini-4-carbon-medium` via `agy` CLI headless) to `v4agent mcp-stdio`. The simulation used a deterministic 24-chromosome pair (`chr1..chr22`, `chrX`, `chrM`, `15` curated edits across `chr1..chr10`, `233,868,251 B` raw FASTA total). We deleted the raw `.fa` files before the agent started so only compressed `.v4z` files remained.

The agent ran six MCP calls: two `inspect` calls, one `search_headers` call (`gene=TP53`), two `diff_archives` calls (CDC and Fixed), and one `issue_slice_ticket` call (`chrM`). All values matched `v4stream diff` ground truth exactly (`18/18` checks).

### Per-Tool MCP Payload Sizes vs Raw FASTA

| MCP Tool Call | Payload Bytes |
| :--- | ---: |
| `inspect` (`v1` CDC) | `664` |
| `inspect` (`v2` CDC) | `664` |
| `search_headers` (`gene=TP53`) | `293` |
| `diff_archives` (CDC pair) | `7,649` |
| `diff_archives` (Fixed pair) | `11,524` |
| `issue_slice_ticket` (`chrM`) | `1,335` |
| Total (all 6 MCP calls) | `22,129` |
| Raw FASTA pair (excluded from context) | `233,868,251` |

The total MCP payload was `22,129 B` (`21.6 KiB`), which is over `99.99%` smaller than the `233.9 MB` raw FASTA pair. Regex scanning across the full session trace confirmed `0` raw DNA sequences of `30 bp` or longer.

### Before vs. After MCP Schema Helpers

The first live run exposed parameter-discovery friction because `tagFilters` lacked an `items` object schema and `initialize` omitted usage `instructions`. We enriched `crates/v4agent/src/mcp.rs` with:

- `initialize.instructions` stating the two-stage protocol and exact camelCase keys.
- `additionalProperties: false` and explicit `description` strings on every property across all five tools.
- Full `tagFilters` item schema requiring string `key` and `value` fields.
- `preferredFormat` enum values and `minimum: 1` bounds on integer limits.
- Actionable `ErrInvalidParams` examples on malformed arguments.

| Metric | Before Schema Helpers | After Schema Helpers | Change |
| :--- | ---: | ---: | ---: |
| LLM reasoning turns | `7` | `4` | `-43%` |
| Total tool calls | `22` | `12` | `-45%` |
| Tool errors | `7` | `0` | `-100%` |
| Wall-clock time (s) | `126.17` | `90.84` | `-28%` |
| Input tokens | `59,888` | `40,018` | `-33%` |
| Output tokens | `8,221` | `7,803` | `-5%` |
| Thinking tokens | `5,955` | `6,471` | `+9%` |
| Cache read tokens | `211,595` | `81,107` | `-62%` |
| Total non-cached tokens | `68,109` | `47,821` | `-30%` |
| Ground-truth parity | `18/18` | `18/18` | Exact |
| Raw DNA hits (`[ACGT]{30,}`) | `0` | `0` | Clean |

The updated schemas removed all `7` tool errors and lowered non-cached tokens by `30%`, cache reads by `62%`, and wall-clock time by `28%`. Note that this live agent simulation used the `233.9 MB` 24-chromosome pair; the `6.10 GB` `HG002` `diff_archives` MCP payload measured `19,918 B`.

---

## 6. Reproduction Commands

```sh
v4stream compress --profile stream-optimized --cdc --frame-size 256K --keyframe-interval 1 -t 10 \
  -i hg002v1.1.fasta.gz -o hg002v1.1.cdc.v4z

v4stream compress --profile stream-optimized --cdc --frame-size 256K --keyframe-interval 1 -t 10 \
  -i hg002v1.2.fasta.gz -o hg002v1.2.cdc.v4z

v4stream diff -a hg002v1.1.cdc.v4z -b hg002v1.2.cdc.v4z \
  --extract-divergent-a div_v1.1.fa --extract-divergent-b div_v1.2.fa

v4stream diff -a hg002v1.1.cdc.v4z -b hg002v1.2.cdc.v4z --strict-bytes
```
