# T2T HG002 v0.2.0 Seven-Sprint Comparative Benchmark Report

This report documents empirical measurements for all seven new capabilities on real public Telomere-to-Telomere (T2T) `HG002` human genome assemblies (`17.998 Gbp` total across four archives).

---

## 1. Environment and Datasets

- **Host:** Apple Silicon, `10` CPU cores, `32 GiB` RAM, macOS.
- **Binaries:** `target/release/v4stream` and `target/release/v4agent` built from branch `feat/v0.2.0-seven-sprints`.
- **Compression flags:** `--profile stream-optimized --cdc --streaming --frame-size 256K --keyframe-interval 1 -t 10`.
- **Datasets:**
  - `pat.v4z` (`GCA_018852605.3.fa.gz`): `HG002` paternal haplotype (`23` records, bare GenBank headers).
  - `mat.v4z` (`GCA_018852615.3.fa.gz`): `HG002` maternal haplotype (`24` records, bare GenBank headers).
  - `v1.1.v4z` (`hg002v1.1.fasta.gz`): Diploid `HG002` T2T `v1.1` (`47` records).
  - `v1.2.v4z` (`hg002v1.2.fasta.gz`): Diploid `HG002` T2T `v1.2` (`47` records).

---

## 2. Before (`v0.1.1`) vs. After (`v0.2.0`) Summary

| Sprint / Capability | `v0.1.1` Baseline | `v0.2.0` Measured Result | Real Gain |
| :--- | :--- | :--- | :--- |
| `SP-V4A-06` `frameIndices` ticket (`chr5_PATERNAL`) | `ERR_BUDGET_EXCEEDED` (whole chromosome `> 64 MiB`) | `3` frames, `200,239 B` compressed, `864,457 B` decoded (`15.8 ms`) | Unblocks divergent-frame MCP extraction |
| `SP-V4A-07` `--region` (`chr17_MATERNAL:7668421-7687490`) | Not supported (`25.01 s` `gzip` linear scan) | `1` frame (`77,239 B`), `0.02 s`, `20.9 MiB` RSS, exact SHA-256 match | `1,250x` faster than `gzip` scan |
| `SP-V4A-08` Footer MinHash sketch & Mash ANI | Not supported (`0` ANI on heterozygous pairs) | `99.82%` ANI (`pat` vs `mat`), `100.0%` ANI (`v1.1` vs `v1.2`), `+0.007%` archive size | Instant similarity without reading DNA |
| `SP-V4A-09` Bare GenBank pairing (`pat` vs `mat`) | `0` matched records (`0%`) | `22 / 22` autosomes matched (`100%`) in `0.03 s` (`0.25%` footer read) | Exact autosome pairing and sex/mtDNA isolation |
| `SP-V4A-10` `--emit-edits` & `--paired-prefix` | Manual external diff required | `550 / 581` blocks solved by DP (`3.75 s`, `62.5 MiB` RSS) + `171 MB` paired FASTA | Direct variant summary and aligner handoff |
| `SP-V4A-11` `diff-cohort` + MCP resources/prompts | Pairwise manual paths only | `4` genomes (`18.0 Gbp`) compared in `0.11 s` (`0.25%` footer read), traversal blocked | Single-pass multi-genome triage |
| `SP-V4A-12` Parallel `--streaming -t 10` (`245 MB` chr1) | `9.36 s` single-threaded (`20.3 MiB` RSS) | `2.78 s` (`54.9 MiB` RSS) vs `363.4 MiB` non-streaming, identical SHA-256 | `2.94x` vs `-t 1`, `6.6x` less RAM |

---

## 3. Streaming Compression, Peak RSS, and Footer Overhead

### Full Real Genomes (`--streaming -t 10`)

| Dataset | `.gz` Bytes | `v0.1.1` `.v4z` Bytes | `v0.2.0` `.v4z` Bytes | Sketch Overhead | Encode Time (s) | Peak RSS (MiB) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: |
| `HG002` paternal (`pat.v4z`) | `920,769,942` | `691,206,911` | `691,254,107` | `+47,196 B` (`+0.007%`) | `64.95` | `84.3` |
| `HG002` maternal (`mat.v4z`) | `957,774,815` | `721,957,858` | `722,007,106` | `+49,248 B` (`+0.007%`) | `64.87` | `74.2` |
| `HG002 v1.1` (`v1.1.v4z`) | `1,769,801,343` | `1,376,122,859` | `1,376,219,303` | `+96,444 B` (`+0.007%`) | `106.41` | `101.2` |
| `HG002 v1.2` (`v1.2.v4z`) | `1,769,811,265` | `1,376,123,022` | `1,376,219,466` | `+96,444 B` (`+0.007%`) | `105.75` | `103.0` |

Note: Moving `KmerSketcher` into parallel Rayon workers, adding a `256`-byte lookup table and threshold fast-reject, and removing per-line heap allocations in `StreamEncoder::push()` cut `.gz` streaming encode times by `27–35%` with zero byte changes.

### Parallel Worker Sketching Optimization (`89e45bc`)

| Dataset / Mode | Inline Sketch (s) | Parallel Worker Sketch (s) | Speedup | Peak RSS After (MiB) | Output Parity |
| :--- | ---: | ---: | ---: | ---: | :--- |
| `pat.v4z` (`GCA_018852605.3.fa.gz`, `--streaming -t 10`) | `64.95` | `42.01` | `1.55x` (`-35.3%`) | `85.7` | `691,254,107 B` (exact) |
| `v1.1.v4z` (`hg002v1.1.fasta.gz`, `--streaming -t 10`) | `106.41` | `77.89` | `1.37x` (`-26.8%`) | `94.5` | `1,376,219,303 B` (exact) |
| `pat_chr1.fa` (`245 MB`, `--streaming -t 1`) | `9.36` | `8.16` | `1.15x` (`-12.8%`) | `22.8` | `6a868db8...58085` (exact) |
| `pat_chr1.fa` (`245 MB`, `--streaming -t 10`) | `3.82` | `2.78` | `1.37x` (`-27.2%`) | `54.9` | `6a868db8...58085` (exact) |
| `pat_chr1.fa` (`245 MB`, non-streaming `-t 10`) | `3.66` | `2.52` | `1.45x` (`-31.1%`) | `363.4` | `6a868db8...58085` (exact) |

### Controlled Ablation on `pat_chr1.fa` (`245 MB` Uncompressed, After `89e45bc`)

| Mode | Wall Time (s) | Speedup vs `-t 1` | Peak RSS (MiB) | SHA-256 |
| :--- | ---: | ---: | ---: | :--- |
| `--streaming -t 1` | `8.16` | `1.00x` | `22.8` | `6a868db8...58085` |
| `--streaming -t 10` | `2.78` | `2.94x` | `54.9` | `6a868db8...58085` |
| Non-streaming `-t 10` | `2.52` | `3.24x` | `363.4` | `6a868db8...58085` |

All three modes produced bit-for-bit identical `.v4z` archives.

---

## 4. Real Paternal vs. Maternal Bare GenBank Pairing (`GCA_018852605.3` vs. `GCA_018852615.3`)

Stage-1 `v4stream diff` completed in `0.03 s` (`23.1 MiB` peak RSS), reading `1,720,612 B` (`0.249%`) of `pat.v4z` and `1,800,836 B` (`0.249%`) of `mat.v4z`. Archive-level footer-only similarity reported `sketchJaccard = 0.8945` and `estimatedAniPct = 99.82%`.

All `22` human autosomes paired automatically without chromosome names in headers (`14` by `kmer-sketch`, `8` by `frame-fingerprint`):

| Paternal Accession | Maternal Accession | Pairing Method | Bases (Pat) | Bases (Mat) | Sketch Jaccard | Estimated ANI (%) |
| :--- | :--- | :--- | ---: | ---: | ---: | ---: |
| `CP139546.2` | `CP139523.2` | `frame-fingerprint` | `252,060,741` | `244,022,067` | `0.9453` | `99.91` |
| `CP139542.2` | `CP139519.2` | `kmer-sketch` | `241,873,532` | `242,114,397` | `0.9688` | `99.95` |
| `CP139541.2` | `CP139518.2` | `frame-fingerprint` | `201,513,538` | `201,097,962` | `0.9609` | `99.94` |
| `CP139540.2` | `CP139517.2` | `frame-fingerprint` | `192,384,017` | `191,669,995` | `0.9570` | `99.93` |
| `CP139539.2` | `CP139516.2` | `frame-fingerprint` | `188,875,552` | `183,262,120` | `0.9375` | `99.89` |
| `CP139538.2` | `CP139515.2` | `kmer-sketch` | `174,411,882` | `174,742,601` | `0.9375` | `99.89` |
| `CP139537.2` | `CP139514.2` | `kmer-sketch` | `160,104,414` | `160,955,030` | `0.9219` | `99.87` |
| `CP139536.2` | `CP139513.2` | `frame-fingerprint` | `146,786,823` | `146,740,677` | `0.9375` | `99.89` |
| `CP139535.2` | `CP139512.2` | `kmer-sketch` | `131,519,435` | `143,803,229` | `0.9375` | `99.89` |
| `CP139556.2` | `CP139533.2` | `kmer-sketch` | `135,711,605` | `135,899,001` | `0.9336` | `99.89` |
| `CP139555.2` | `CP139532.2` | `kmer-sketch` | `133,990,155` | `135,235,771` | `0.9609` | `99.94` |
| `CP139554.2` | `CP139531.2` | `frame-fingerprint` | `133,573,713` | `133,580,557` | `0.9609` | `99.94` |
| `CP139553.2` | `CP139530.2` | `kmer-sketch` | `109,226,264` | `113,336,972` | `0.9219` | `99.87` |
| `CP139552.2` | `CP139529.2` | `kmer-sketch` | `105,804,016` | `108,656,801` | `0.9063` | `99.84` |
| `CP139551.2` | `CP139528.2` | `frame-fingerprint` | `96,256,967` | `100,881,320` | `0.9258` | `99.87` |
| `CP139550.2` | `CP139527.2` | `kmer-sketch` | `93,613,879` | `90,398,409` | `0.9375` | `99.89` |
| `CP139549.2` | `CP139526.2` | `kmer-sketch` | `84,843,407` | `83,770,182` | `0.9688` | `99.95` |
| `CP139548.2` | `CP139525.2` | `kmer-sketch` | `80,778,407` | `78,908,764` | `0.9336` | `99.89` |
| `CP139547.2` | `CP139524.2` | `kmer-sketch` | `61,355,724` | `61,317,335` | `0.9375` | `99.89` |
| `CP139545.2` | `CP139522.2` | `kmer-sketch` | `67,035,379` | `66,071,306` | `0.9297` | `99.88` |
| `CP139544.2` | `CP139521.2` | `frame-fingerprint` | `44,312,598` | `47,311,724` | `0.8945` | `99.82` |
| `CP139543.2` | `CP139520.2` | `kmer-sketch` | `49,430,517` | `53,395,367` | `0.9141` | `99.85` |

The three unmatched records reflect exact biological asymmetry in male `HG002`:
- `CP139534.2` (`62,432,599 bp`, `only_in_a`): Paternal `chrY`.
- `CP139511.2` (`154,341,397 bp`, `only_in_b`): Maternal `chrX`.
- `CP139510.1` (`16,570 bp`, `only_in_b`): Maternal mitochondrial genome (`chrM`).

---

## 5. Coordinate Interval (`--region`) and BED (`--bed`) Slicing

| Command | Input Archive | Frames Read | Compressed Read (B) | Wall Time (s) | Peak RSS (MiB) |
| :--- | :--- | ---: | ---: | ---: | ---: |
| `v4stream query --region chr17_MATERNAL:7668421-7687490` | `v1.2.v4z` (`1.38 GB`) | `1 / 29,158` | `77,239` | `0.01` | `20.5` |
| `v4stream slice --region chr17_MATERNAL:7668421-7687490` | `v1.2.v4z` (`1.38 GB`) | `1 / 29,158` | `77,239` | `0.02` | `20.9` |
| `v4stream slice --bed loci.bed` (`5` chromosomes) | `v1.2.v4z` (`1.38 GB`) | `5` loci | — | `0.02` | `21.5` |
| `v4stream slice --region CP139546.2:10000001-10020000` | `pat.v4z` (`691 MB`) | `1` frame | — | `0.01` | `14.6` |
| Linear `gzip.open` scan (`chr17_MATERNAL:7668421-7687490`) | `hg002v1.2.fasta.gz` (`1.77 GB`) | full scan | `1,769,811,265` | `25.01` | `17.0` |

Exact sequence verification on `chr17_MATERNAL:7668421-7687490` (`19,070 bp`):
- `gzip` SHA-256: `4df3e9f2933053e850509502ad09ffde62552cdf8fad51625bd9f5d2e2273500`
- `v4stream` SHA-256: `4df3e9f2933053e850509502ad09ffde62552cdf8fad51625bd9f5d2e2273500` (`MATCH=True`).

---

## 6. `HG002 v1.1` vs. `v1.2` Revision Diff and Edit Summary

- **Footer diff:** `0.04 s` (`31.7 MiB` RSS), `28,551 / 29,158` identical frames, `607` divergent frames, `96.74%` bytes skipped, `sketchJaccard = 1.0`, `estimatedAniPct = 100.0%`.
- **Stage-2 `--emit-edits --paired-prefix`:** `3.75 s` (`62.5 MiB` RSS), `581` divergent blocks analyzed, `180,317,886 B` and `180,323,487 B` decoded out of `12.20 GB` raw.
  - Exact bounded DP solved `550 / 581` blocks (`94.7%`): `28` substitution bases, `260` inserted bases, `823` deleted bases.
  - Bounded guard safely skipped `31` structural blocks (`5.3%`) without excessive memory.
  - Paired FASTA export produced `171 MB` + `171 MB` synchronized block files ready for `minimap2 -x asm5` or `nucmer`.
  - Sample real events: `chr1_MATERNAL:1009351 DEL GG`, `chr1_MATERNAL:6642335 DEL C`, `chr1_MATERNAL:17123525 DEL G`.

---

## 7. Four-Genome Cohort Matrix (`17.998 Gbp` Raw)

`v4stream diff-cohort` compared all four archives (`4,165,699,982 B` compressed) in `0.11 s` (`58.5 MiB` peak RSS), reading `10,604,097 B` (`0.2546%`) of footers (`totalUniqueFrames = 58,838`, `coreFramesAll = 1`, `accessoryFrames = 28,496`, `singletonFrames = 30,341`).

| Archive A | Archive B | Shared Frames | Frame Jaccard | Sketch Jaccard | Estimated ANI (%) | Skip A (%) |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: |
| `pat.v4z` | `mat.v4z` | `7 / 29,134` | `0.0002` | `0.8945` | `99.82` | `0.02` |
| `pat.v4z` | `v1.1.v4z` | `1 / 43,345` | `0.0000` | `0.9219` | `99.87` | `0.00` |
| `pat.v4z` | `v1.2.v4z` | `1 / 43,345` | `0.0000` | `0.9219` | `99.87` | `0.00` |
| `mat.v4z` | `v1.1.v4z` | `1 / 43,990` | `0.0000` | `0.9727` | `99.95` | `0.00` |
| `mat.v4z` | `v1.2.v4z` | `1 / 43,990` | `0.0000` | `0.9727` | `99.95` | `0.00` |
| `v1.1.v4z` | `v1.2.v4z` | `28,491 / 29,705` | `0.9591` | `1.0000` | `100.00` | `96.74` |

Note: `pat.v4z` and `mat.v4z` show `0.0000` frame Jaccard against diploid `v1.1.v4z`/`v1.2.v4z` because CDC cut-window sequences match only within identical header/sequence framing. The MinHash sketch still recovered exact `99.87%` (paternal) and `99.95%` (maternal) relatedness directly from footers.

---

## 8. Live `v4agent mcp-stdio` End-to-End Verification

All `14` JSON-RPC calls executed against `v4agent mcp-stdio --archive-dir /tmp/v4agent_v020_bench`:

| Call | Payload (B) | Latency (ms) | Raw DNA (`>=30 bp`) | Result |
| :--- | ---: | ---: | ---: | :--- |
| `initialize` | `618` | `734.0` | `0` | Advertises `tools`, `resources`, `prompts` |
| `resources/list` | `1,012` | `0.4` | `0` | Discovered `7` local `.v4z` archives |
| `resources/read` (`v4z://pat.v4z`) | `858` | `8.5` | `0` | Footer metadata JSON only |
| `resources/read` (`v4z://../../etc/passwd`) | `153` | `0.0` | `0` | Rejected with `ERR_INVALID_PARAMS` |
| `prompts/list` | `823` | `0.0` | `0` | `3` workflow prompts |
| `prompts/get` (`compare_assemblies`) | `358` | `0.0` | `0` | Guided workflow message |
| `list_archives` | `896` | `0.2` | `0` | Catalog JSON |
| `diff_archives` (`pat` vs `mat`) | `15,504` | `31.5` | `0` | `22 / 22` autosomes paired, `99.82%` ANI |
| `diff_archives` (`v1.1` vs `v1.2`) | `25,487` | `48.6` | `0` | `96.74%` skipped, `100.0%` ANI |
| `summarize_divergent_edits` (`maxBlocks: 10`) | `5,037` | `68.1` | `0` | `10` blocks, `11` DEL, `3` structural skipped |
| `issue_slice_ticket` (`accessions: ["chr5_PATERNAL"]`) | `172` | `15.2` | `0` | `ERR_BUDGET_EXCEEDED` (safety guard) |
| `issue_slice_ticket` (`frameIndices`, 3 frames) | `1,730` | `15.8` | `0` | `200,239 B` compressed, `864,457 B` decoded |
| `issue_slice_ticket` (`regions`, `TP53` locus) | `1,619` | `16.1` | `0` | `1` frame, `77,239 B` compressed, `19,148 B` decoded |
| `diff_cohort` (`4` genomes) | `3,061` | `98.7` | `0` | `6` pairwise rows computed |
| **Total** | **`57,328`** | — | **`0`** | **`> 99.9997%` smaller than `18.3 GB` raw** |
