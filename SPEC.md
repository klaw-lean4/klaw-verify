# klaw-verify Specification

## Scope

`klaw-verify` owns the Rust verification and semantic-checking crates of the Klaw ecosystem:

1. **Structural & Resolution Layer**: `klaw-check`, `klaw-resolve`, `klaw-tables`
2. **Semantic & Normative Layer**: `klaw-rec`, `klaw-sem`, `klaw-num`, `klaw-norm`
3. **Gate & Acceleration Layer**: `klaw-g1-gate`, `klaw-gpu`

## Dependency Boundaries

- Cross-repository dependencies are pinned strictly by Git tag (`tag = "v0.1.0"`):
  - `klaw-xml` from `https://github.com/klaw-lean4/klaw-ingest` (`v0.1.0`)
  - `ksem-front`, `ksem-earley`, `klaw-knp` from `https://github.com/klaw-lean4/klaw-parser` (`v0.1.0`)
- Intra-workspace dependencies (`klaw-check`, `klaw-norm`, `klaw-rec`, `klaw-resolve`, `klaw-sem`) use relative `path = "../<crate>"` entries.
- `Cargo.lock` is tracked and all CI builds run with `--locked`.

## Verification Contract

- `bash scripts/check.sh` validates script syntax, builds the full workspace with `--locked`, runs all workspace tests with `--locked`, and exits with `CHECK OK`.
- GPU parity tests (`crates/klaw-gpu`) run on dedicated `[self-hosted, klaw-gpu]` runners via `.github/workflows/gpu-parity.yml` and fail explicitly if no NVIDIA/Vulkan GPU is detected (no vacuous pass).
