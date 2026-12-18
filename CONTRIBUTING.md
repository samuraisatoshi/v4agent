# Contributing to `v4agent` and `v4stream`

**Júlio Fábio de O. Chagas ([`@samuraisatoshi`](https://github.com/samuraisatoshi))** maintains `v4agent` and `v4stream` in this monorepo (`https://github.com/samuraisatoshi/v4agent`). Contributors submit changes through a Linux-inspired release train (`feat/*` and `fix/*` -> `next` -> `rc/vX.Y.Z` -> `main`).

The upstream [`v4zip`](https://github.com/michelyamagishi/v4zip) codec remains an independent repository under its own MIT License.

---

## 1. Linux-Inspired Branch Topology and Merge Governance

| Tier | Branch Pattern | Role | Permitted Pull Requests |
| :--- | :--- | :--- | :--- |
| **Subsystem Topic** | `feat/<subsys>-<topic>`, `fix/<subsys>-<defect>` | Short-lived contributor branch. | Targets `next` (Merge Window) or `rc/vX.Y.Z` (Stabilization). |
| **Integration Tree** | `next` | Linux-next integration branch. | Validated features, refactors, performance work, and tooling updates. |
| **Release Candidate** | `rc/vX.Y.Z` | Stabilization freeze branch. | Defect fixes with `Fixes: <sha>`, security hardening, parity fixes, and docs. |
| **Sovereign Mainline** | `main` | Immutable production release line. | Single Release Promotion PR (`rc/vX.Y.Z -> main`) after full validation. |

Supported subsystem prefixes are `v4proto`, `v4zip-sys`, `v4stream`, `v4stream-ffi`, `v4agent`, `spec`, and `docs`.

1. **Protected Branches (`main`, `next`, `rc/*`)**: Rulesets block direct pushes, force-pushes, and deletions on `main`, `next`, and `rc/*`.
2. **No Routine Pull Requests to `main`**: Submit everyday feature and fix Pull Requests to `next` or `rc/vX.Y.Z`, not `main`.
3. **Mandatory Code Owner Approval**: [`.github/CODEOWNERS`](.github/CODEOWNERS) requires approval from `@samuraisatoshi` on every Pull Request.
4. **Mandatory CI Gates**: Every Pull Request must pass the `v4agent-ci` workflow in [`.github/workflows/ci.yml`](.github/workflows/ci.yml).
5. **Linear Squash History**: Merge Pull Requests via **Squash Merge** only and delete short-lived topic branches automatically.
6. **Release Tags Only on `main`**: Cut official `vX.Y.Z` tags only on `main` after owner sign-off and `Cargo.toml` version alignment.

---

## 2. Mandatory Architectural Rules

Every Pull Request must satisfy these five engineering invariants:

1. **Strict Acyclic Architecture**: Keep `v4proto`, `v4zip-sys`, `v4stream`, and `v4stream-ffi` free of `v4agent`, `tokio`, `tonic`, and LLM libraries.
2. **Clean C99 ABI**: Keep `crates/v4stream-ffi` exporting a clean C99 header (`include/v4stream.h`) and `staticlib`/`cdylib` (`libv4stream`).
3. **Zero Source Code Comments**: Write zero comments in `.rs`, `.c`, `.h`, `.cpp`, `.hpp`, `.proto`, `.spock`, and `CMakeLists.txt` files.
4. **ASD-STE1000 Documentation**: Write Markdown documentation in active voice with `<= 25` words per descriptive sentence.
5. **Formal Verification and Parity**: Keep `spec/*.spock` proofs green and verify lossless `SHA-256` and `CRC32` round-trip parity.

---

## 3. Contribution Procedure

1. Fork `samuraisatoshi/v4agent` and create a topic branch (`feat/<subsys>-<topic>` or `fix/<subsys>-<defect>`) from `next` (or `rc/vX.Y.Z` for RC fixes).
2. Implement your change without adding comments to source code files.
3. Run these mandatory local checks before opening a Pull Request:

```sh
for pkg in v4proto v4stream v4stream-ffi; do
  cargo tree -p "$pkg" | grep -Eq 'tokio|tonic|v4agent' && exit 1 || true
done
rg -n '(^|[^:/])//|/\*|\*/' crates/ proto/ spec/ && exit 1 || true
RUSTFLAGS="-D warnings" cargo build --workspace
RUSTFLAGS="-D warnings" cargo build -p v4stream-ffi
RUSTFLAGS="-D warnings" cargo test --workspace
spock lint spec/
spock check spec/
spock prove --filter prove_ spec/
```

4. Open a Pull Request against `next` (or `rc/vX.Y.Z` with a `Fixes: <sha>` trailer) and complete [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md).

---

## 4. License and Attribution

This repository uses the academic and non-commercial source-available license in [LICENSE](LICENSE). By submitting a contribution, you agree that it is governed by [LICENSE](LICENSE) and [NOTICE](NOTICE). Academic projects and derivatives must cite both `v4agent`/`v4stream` and upstream `v4zip` (see [CITATION.cff](CITATION.cff)).
