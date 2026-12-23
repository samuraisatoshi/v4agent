# Release v0.2.1: Portability, Setup TUI, and Homebrew Tap

This patch release removes the need for local source builds and manual configuration files. Users install prebuilt binaries from GitHub Releases or `samuraisatoshi/homebrew-tap` and configure local AI workbenches with `v4agent setup`.

## 1. Scope

1. **Static vendored `zstd` and multi-OS build portability (`EP-V4A-14` / `V4A-025`):**
   - `crates/v4zip-sys` reuses `zstd-sys` static archives via `DEP_ZSTD_INCLUDE`.
   - Windows MSVC flags and `#[cfg(unix)]` guards prepare native cross-platform builds.
   - Apple Metal remains enabled on macOS ARM64; Linux and Windows default to multi-core CPU execution.

2. **Interactive TUI setup wizard and doctor diagnostics (`EP-V4A-15` / `V4A-026`):**
   - `v4agent setup` runs a four-step `ratatui` wizard on interactive terminals.
   - It detects hardware, validates `--archive-dir`, discovers local AI workbenches, previews diffs, creates timestamped backups, and runs self-checks.
   - `v4agent setup --non-interactive` and `--dry-run` support automation and CI.
   - `v4agent doctor` verifies binary version, sibling `v4stream`, acceleration backend, archive directory, workbench configs, and an in-process MCP handshake.

3. **Multi-OS release workflow, installers, and Homebrew Tap (`EP-V4A-16` / `V4A-027`):**
   - `.github/workflows/release.yml` builds macOS ARM64/x86_64, Linux x86_64/ARM64, and Windows x86_64 archives with `SHA256SUMS.txt`.
   - `scripts/install.sh` and `scripts/install.ps1` verify SHA-256 digests before installing binaries.
   - `packaging/homebrew/v4agent.rb.tmpl` and `scripts/render_homebrew_formula.py` generate formulas compatible with `samuraisatoshi/homebrew-tap` audits.

## 2. Verification Plan

- Confirm zero dynamic `libzstd` dependency in release binaries via `otool -L`.
- Confirm all workspace tests pass with `RUSTFLAGS="-D warnings"`, zero source comments, strict acyclic dependencies, and `SPOCK` proofs.
- Verify `v4agent doctor --json`, `v4agent setup --non-interactive --dry-run --json`, `scripts/install.sh` syntax, and Homebrew formula syntax/audit rules.
