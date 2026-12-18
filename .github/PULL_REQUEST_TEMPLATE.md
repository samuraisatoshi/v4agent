## Summary

Describe the problem solved and the minimal change made.

## Target Branch

- [ ] `next` (feature, refactor, performance, or tooling merge window)
- [ ] `rc/vX.Y.Z` (stabilization fix — include `Fixes: <sha>` below)
- [ ] `main` (release promotion only: `rc/vX.Y.Z -> main`)

## Affected Subsystem

- [ ] `v4proto`
- [ ] `v4zip-sys`
- [ ] `v4stream`
- [ ] `v4stream-ffi`
- [ ] `v4agent`
- [ ] `spec`
- [ ] `docs`

## Verification Checklist

- [ ] Acyclic dependency check passes (`v4proto`, `v4stream`, `v4stream-ffi` have no `tokio`, `tonic`, or `v4agent`).
- [ ] Zero comments exist in `crates/`, `proto/`, and `spec/` source files.
- [ ] `RUSTFLAGS="-D warnings" cargo test --workspace` passes (including C99 FFI harness).
- [ ] `spock lint spec/`, `spock check spec/`, and `spock prove --filter prove_ spec/` pass.
- [ ] Updated Markdown documentation follows ASD-STE1000 (`<= 25` words per sentence, active voice).
