# klaw-verify

Verification, semantic checking, citation resolution, normative IR conflict checking, numerical/penalty extraction, table generation, Gate G1 verification, and GPU-accelerated parity kernels for the **Klaw** Korean legal verification pipeline.

## Workspace Crates

| Crate | Purpose |
| --- | --- |
| `crates/klaw-check` | Structural verification (`check`, `detc_check`) |
| `crates/klaw-g1-gate` | Part 3 Gate G1 verifier: 8 non-local mutation scenarios byte-level 0-Diff verification |
| `crates/klaw-gpu` | Deterministic CUDA, ROCm/HIP, and wgpu/Vulkan bit-chart Earley, NP CYK, and 64-atom Norm SAT kernels with CPU fallback |
| `crates/klaw-norm` | Normative IR shard checker (`run_checks`, `group_conflicts`) |
| `crates/klaw-num` | Numerical, fine, and penalty cap extraction (`karith`, `kfine`, `kcap`) |
| `crates/klaw-rec` | Sentence-layer IR to verification records and statistics |
| `crates/klaw-resolve` | Legal citation linker (`resolve`, `annex_refs`) |
| `crates/klaw-sem` | Sentence-layer orchestration, coverage, delegation chains, junyong propagation, and penalty targets |
| `crates/klaw-tables` | Build tables stage (`ktax`, `kequiv`, `kmirror`) |

## Quick Start

```bash
bash scripts/check.sh
```

## Documentation

- [SPEC.md](SPEC.md) — Crate responsibilities, dependency boundaries, and verification contracts
- [MIGRATION.md](MIGRATION.md) — Split-import record from `klaw-lean4/klaw-lean4`
- [CONTRIBUTING.md](CONTRIBUTING.md) — Development workflow, commit conventions, and PR checklist
- [AGENTS.md](AGENTS.md) — AI agent guidelines for this repository
