# AGENTS.md

Instructions for AI coding agents working in `klaw-verify`.

## Rules

1. **Public Repository Hygiene**: Never commit internal IP addresses, hostnames, private ports, or local filesystem paths.
2. **Locked Builds**: Always keep `Cargo.lock` up to date and verify with `bash scripts/check.sh`.
3. **No Silent Test Disabling**: Never comment out, `#[ignore]`, or weaken tests to make CI pass. Document any intentional test fixture or scope changes in PR descriptions.
4. **Cross-Repo Dependencies**: Pin cross-repo Git dependencies to immutable release tags (`tag = "vX.Y.Z"`), never mutable branches or out-of-repo relative paths.
5. **GPU Parity**: `gpu-parity.yml` must never run on `pull_request` and must fail if GPU hardware is absent (no vacuous pass).
