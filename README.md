# klaw-verify

Verification, semantic checking, citation resolution, normative IR conflict checking, numerical/penalty extraction, table generation, Gate G1 verification, and GPU-accelerated parity kernels for the **Klaw** Korean legal verification pipeline.

## Workspace Crates

| Crate | Purpose |
| --- | --- |
| [`crates/klaw-check`](crates/klaw-check/README.md) | Structural verification (`check`, `detc_check`) |
| [`crates/klaw-g1-gate`](crates/klaw-g1-gate/README.md) | Part 3 Gate G1 verifier: 8 non-local mutation scenarios byte-level 0-Diff verification |
| [`crates/klaw-gpu`](crates/klaw-gpu/README.md) | Deterministic CUDA, ROCm/HIP, and wgpu/Vulkan bit-chart Earley, NP CYK, and 64-atom Norm SAT kernels with CPU fallback |
| [`crates/klaw-impact`](crates/klaw-impact/README.md) | Counterfactual legislative bill patch application and broken citation/delegation impact verifier (`M4`) |
| [`crates/klaw-norm`](crates/klaw-norm/README.md) | Normative IR shard checker (`run_checks`, `group_conflicts`) |
| [`crates/klaw-num`](crates/klaw-num/README.md) | Numerical, fine, and penalty cap extraction (`karith`, `kfine`, `kcap`) |
| [`crates/klaw-rec`](crates/klaw-rec/README.md) | Sentence-layer IR to verification records and statistics |
| [`crates/klaw-resolve`](crates/klaw-resolve/README.md) | Legal citation linker (`resolve`, `annex_refs`) |
| [`crates/klaw-sem`](crates/klaw-sem/README.md) | Sentence-layer orchestration, coverage, delegation chains, junyong propagation, and penalty targets |
| [`crates/klaw-tables`](crates/klaw-tables/README.md) | Build tables stage (`ktax`, `kequiv`, `kmirror`, `kamend`, `khours`, `kquorum`, `klimit`, `kdeleg`, `ktrty`) |

## Quick Start

```bash
bash scripts/check.sh
```

## Documentation

- [SPEC.md](SPEC.md) — Crate responsibilities, dependency boundaries, and verification contracts
- [MIGRATION.md](MIGRATION.md) — Split-import record from `klaw-lean4/klaw-lean4`
- [CONTRIBUTING.md](CONTRIBUTING.md) — Development workflow, commit conventions, and PR checklist
- [AGENTS.md](AGENTS.md) — AI agent guidelines for this repository
