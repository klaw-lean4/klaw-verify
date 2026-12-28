# Migration Record

Imported from `klaw-lean4/klaw-lean4@607125d8552e86190ad545dce7369da3eb3c2ee7`.

## Summary of Changes

1. **Unified Rust Workspace**:
   - Consolidated 9 crates under `crates/`: `klaw-check`, `klaw-g1-gate`, `klaw-gpu`, `klaw-norm`, `klaw-num`, `klaw-rec`, `klaw-resolve`, `klaw-sem`, `klaw-tables`.
   - Removed standalone `[workspace]` headers from `crates/klaw-g1-gate/Cargo.toml` and `crates/klaw-gpu/Cargo.toml` so all 9 crates build in a single workspace.
   - Added root `Cargo.toml` (`resolver = "2"`), `rust-toolchain.toml` (`1.100.1`), and tracked `Cargo.lock`.
2. **Cross-Repository Dependency Pinning**:
   - Replaced monorepo `path = "../..."` dependencies on external crates with tagged Git dependencies (`tag = "v0.1.0"`):
     - `klaw-xml` -> `https://github.com/klaw-lean4/klaw-ingest` (`tag = "v0.1.0"`)
     - `ksem-front`, `ksem-earley`, `klaw-knp` -> `https://github.com/klaw-lean4/klaw-parser` (`tag = "v0.1.0"`)
3. **Test Fixtures Preserved (Zero Disabled Tests)**:
   - Copied `tests/sentences.txt` from `klaw-lean4/klaw-lean4@607125d8552e86190ad545dce7369da3eb3c2ee7` so `crates/klaw-gpu/tests/parity.rs` (`include_str!("../../../tests/sentences.txt")`) runs unmodified.
   - Copied `tests/samples/sample_admrul/adm2_empty_header_ho.xml` from `klaw-lean4/klaw-lean4@607125d8552e86190ad545dce7369da3eb3c2ee7` so `crates/klaw-num/tests/issue964.rs` runs unmodified.
   - No tests were disabled, skipped, or weakened during migration.
