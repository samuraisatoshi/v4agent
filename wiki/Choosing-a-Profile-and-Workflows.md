# Choosing a Profile and Workflows

This page helps you choose between `max-compression` and `stream-optimized`, explains why compression ratios vary across biological datasets, and gives practical local workflow recipes.

---

## 1. Profile Comparison (`1.70 GB` `GRCz11` Reference Genome)

We benchmarked both native `v4zip` Format 5 profiles on the `1,700,419,557`-byte Zebrafish `GRCz11` FASTA (`1,923` sequences, `1,679,203,469` bases). All runs used Apple Silicon (`32 GiB` RAM, `6` threads). Every output passed byte-exact `SHA-256` and `CRC32` verification.

| Metric | `max-compression` (Default) | `stream-optimized` (Opt-In) | `xz -6` | `zstd -19` | `gzip -9` |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Output size (MB) | `402.65` | `421.22` | `423.53` | `430.65` | `528.37` |
| Compression ratio | `4.223x` | `4.037x` | `4.015x` | `3.949x` | `3.218x` |
| Encode wall time (s) | `543.97` | `25.71` | `227.13` | `263.06` | `410.77` |
| Founder `1 MiB` block median (ms) | `925.87` | `4.12` | — | — | — |
| Delta `1-hop` block median (ms) | `1,879.62` | `8.24` | — | — | — |
| Sequential `50%` scan (ms) | — | — | `14,651.76` | `15,489.71` | `12,731.19` |
| Stage-2 ConnectRPC slice (ms) | `3,746.32` | `15.14` | — | — | — |

### How to Choose

- **Use `max-compression` (default)** for cold archival storage where every saved percent of disk space matters and occasional `~1 s` block reads are acceptable.
- **Use `stream-optimized` (opt-in)** for active Write-Once, Read-Many (WORM) research archives. It trades `4.4%` disk size (still smaller than `xz -6`, `zstd -19`, and `gzip -9`) for **`~240x` faster block reads** (`~4 ms`), **`21x` faster encoding**, and unthrottled multi-core parallelism.

`v4stream decompress`, `slice`, and `v4agent` detect the active profile automatically from the Format 5 frame header.

---

## 2. Why Compression Ratio Varies by Biological Dataset

Adding `--profile` to `v4zip` caused **zero regression** on maximum compression. Omitting `--profile` produces byte-identical output (`0` bytes difference) to `--profile max-compression`.

Compression ratio differences between `~4.2x` and `~18x–21x` come from two real factors:

### A. Biological Sequence Redundancy (Primary Factor)

| Dataset Type | Example | Typical `v4zip` Ratio | Reason |
| :--- | :--- | ---: | :--- |
| Single haploid genome | `GRCz11` (`1.70 GB`) | `4.22x` | High intrinsic entropy (`~1.92 bits/base`) across unique chromosomes. |
| Single haploid genome | *S. cerevisiae* S288C | `4.23x` | Limited cross-chromosome repetition. |
| Single bacterial genome | *E. coli* K-12 | `4.31x` | Mostly unique sequence per locus. |
| Multi-strain pan-genome | *E. coli* 8-strain | `20.9x` | Extensive cross-strain `V4` homology. |
| mRNA / transcriptome | *H. sapiens* + *B. taurus* mRNA | `19.5x` | Shared isoforms and homologous exons. |
| mRNA / transcriptome | *H. sapiens* RefSeq mRNA (`--disk-swap`) | `18.3x` | Long-range transcript homology across pages. |

A single reference genome approaches the ~2 bits/base entropy floor for DNA. No lossless compressor achieves `18x–20x` without homologous sequences to reference.

### B. Seek Window vs. Whole-File Homology

- Standalone `v4zip` CLI can scan `256 MiB` pages with `--disk-swap` to find distant homology across an entire multi-strain file.
- `v4stream` splits archives into independent `1-hop` seekable windows (`--frame-size` and `--keyframe-interval`, default `1 MiB` × `8` frames) to guarantee `O(1)` random block reads.
- On single reference genomes, this window barely affects ratio (`4.22x` vs `4.23x`). On large pan-genomes, increase `--frame-size` or `--keyframe-interval` (or group homologous strains adjacently) to capture longer-range matches.

---

## 3. Local Workflow Recipes

### Explore an Archive on an External Drive or NAS

```sh
# 1. Inspect metadata and active profile in milliseconds
./target/release/v4stream inspect -i /Volumes/Genomics/GRCz11.v4z

# 2. Query matching accessions or tags without extracting DNA
./target/release/v4stream query -i /Volumes/Genomics/GRCz11.v4z --accession NW_018394902.1

# 3. Extract only the required record
./target/release/v4stream slice -i /Volumes/Genomics/GRCz11.v4z --accession NW_018394902.1 -o nw_018394902.fa
```

### Extract Specific Genomic Frames Directly

```sh
# Single frame
./target/release/v4stream slice -i /data/GRCz11.v4z --frame 1467 -o block_1467.fa

# Multiple frames for a chromosome window
./target/release/v4stream slice -i /data/GRCz11.v4z --frames 0,1,2,3 -o chr1_head.fa
```

### Compress Large Genomes in Parallel With Bounded Memory

Add `--streaming -t N` to run bounded-window parallel compression with worker-side MinHash sketching:

```sh
v4stream compress --profile stream-optimized --cdc --streaming --frame-size 256K \
  --keyframe-interval 1 -t 10 -i hg002v1.1.fasta.gz -o v1.1.v4z
```

On diploid T2T `HG002 v1.1` (`6.10 GB` raw), `--streaming -t 10` finished in `77.89 s` at `94.5 MiB` peak RSS. On `pat_chr1.fa` (`245 MB`), `--streaming -t 10` ran in `2.78 s` (`54.9 MiB` RSS), `2.94x` faster than `-t 1` and using `6.6x` less RAM than non-streaming `-t 10` (`363.4 MiB` RSS). All three modes produced identical `SHA-256` output.

### Extract Coordinate Intervals or BED Targets Directly

Use `--region` or `--bed` to resolve genomic coordinates via binary search over cumulative footer base counts:

```sh
v4stream slice -i v1.2.v4z --region chr17_MATERNAL:7668421-7687490 -o tp53.fa
v4stream slice -i v1.2.v4z --bed loci.bed -o targets.fa
```

On the `6.10 GB` `HG002 v1.2` archive, extracting `chr17_MATERNAL:7668421-7687490` decoded `1 / 29,158` frame (`77,239 B`) in `0.02 s` (`20.9 MiB` RSS). A linear `gzip` scan took `25.01 s`, so `v4stream slice` was `1,250x` faster with an identical `SHA-256`.

### Compare Two Assembly Revisions Without Reading Identical Blocks

Add `--cdc` when compressing assemblies you plan to diff across revisions. Content-defined chunking resynchronizes boundaries after insertions and deletions. `v4stream diff` compares line-wrap-invariant `sequence_sha256` frame fingerprints from the footer alone.

```sh
v4stream compress --profile stream-optimized --cdc --streaming --frame-size 256K --keyframe-interval 1 \
  -t 10 -i hg002v1.1.fasta.gz -o hg002v1.1.cdc.v4z

v4stream compress --profile stream-optimized --cdc --streaming --frame-size 256K --keyframe-interval 1 \
  -t 10 -i hg002v1.2.fasta.gz -o hg002v1.2.cdc.v4z

v4stream diff -a hg002v1.1.cdc.v4z -b hg002v1.2.cdc.v4z \
  --emit-edits --paired-prefix out_blocks
```

On the diploid T2T `HG002 v1.1` vs `v1.2` pair (`6.10 GB` raw each, `612` fixes), Stage 1 read `0.25%` of each archive in `0.04 s`. Stage 2 skipped `96.74%` of both `.v4z` files. With `--emit-edits --paired-prefix`, bounded dynamic programming solved `550 / 581` divergent blocks in `3.75 s` (`62.5 MiB` RSS) and exported `171 MB` + `171 MB` paired FASTA files for `minimap2` or `nucmer`.

Block-hash skipping stays low across heterozygous maternal vs paternal haplotypes (`~1` variant per `kb`). However, footer MinHash sketching (`+0.007%` archive size) pairs `22 / 22` bare GenBank autosomes automatically and estimates `99.82%` ANI in `0.03 s` (`0.25%` footer read) without decoding DNA.

### Compare a Multi-Genome Cohort From Footers Alone

```sh
v4stream diff-cohort --archives pat.v4z,mat.v4z,v1.1.v4z,v1.2.v4z --json
```

`diff-cohort` compared all four T2T `HG002` genomes (`18.0 Gbp` raw, `4.17 GB` compressed) in `0.11 s` at `58.5 MiB` peak RSS, reading `0.2546%` of footers.

### Optional Internal HTTP Range Slicing

If your lab serves `.v4z` files from an internal web server supporting HTTP Range requests, pass the URL directly to `inspect`, `query`, or `slice`. The client downloads only the footer index, the target founder frame, and the target delta frame.
