//! Guard for the self-hosted GPU parity gate (AGENTS.md rule 5).
//!
//! `.github/workflows/gpu-parity.yml` must force the wgpu backend and assert
//! it actually initialized on the parity test step. Without the env guard an
//! adapter-init failure on the runner would pass vacuously on the CPU fallback
//! (`SKIPPED`), and the CPU-only CI `check` job never evaluates the workflow.
//! This test pins the guard so removing it fails CI instead of silently
//! weakening the gate (INV-10 negative control included).

const STEP_NAME: &str = "- name: Run klaw-gpu parity tests";
const EXPECTED_ENV: [(&str, &str); 2] = [
    ("KLAW_GPU_BACKEND", "wgpu"),
    ("KLAW_ASSERT_BACKEND", "wgpu"),
];

fn workflow_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/gpu-parity.yml")
}

fn find_step<'a>(workflow: &'a str, step_name: &str) -> Option<Vec<&'a str>> {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let mut lines = workflow.lines();
    while let Some(line) = lines.next() {
        if line.trim() != step_name {
            continue;
        }
        let step_indent = indent(line);
        let mut block = vec![line];
        for rest in lines.by_ref() {
            if !rest.trim().is_empty() && indent(rest) <= step_indent {
                break;
            }
            block.push(rest);
        }
        return Some(block);
    }
    None
}

fn guard_violations(workflow: &str) -> Vec<String> {
    let Some(block) = find_step(workflow, STEP_NAME) else {
        return vec![format!("missing workflow step `{STEP_NAME}`")];
    };
    let mut errs = Vec::new();
    for (key, value) in EXPECTED_ENV {
        let expected = format!("{key}: {value}");
        if !block.iter().any(|line| line.trim() == expected) {
            errs.push(format!(
                "step `{STEP_NAME}` must set `{expected}` so an adapter-init failure fails the job instead of passing vacuously on the CPU fallback"
            ));
        }
    }
    if !block.iter().any(|line| {
        line.trim_start().starts_with("run:") && line.contains("cargo test --locked -p klaw-gpu")
    }) {
        errs.push(format!(
            "step `{STEP_NAME}` must run `cargo test --locked -p klaw-gpu`"
        ));
    }
    errs
}

#[test]
fn gpu_parity_workflow_forces_and_asserts_wgpu_backend() {
    let workflow = std::fs::read_to_string(workflow_path())
        .expect("gpu-parity workflow must be readable from the workspace checkout");
    let errs = guard_violations(&workflow);
    assert!(
        errs.is_empty(),
        "gpu-parity workflow guard violated: {errs:#?}"
    );

    // Negative control 1: deleting either env key must be rejected.
    for (key, value) in EXPECTED_ENV {
        let line = format!("          {key}: {value}\n");
        assert!(
            workflow.contains(&line),
            "expected line `{key}: {value}` at step env indentation"
        );
        let mutated = workflow.replace(&line, "");
        assert_ne!(mutated, workflow);
        let errs = guard_violations(&mutated);
        assert!(
            errs.iter().any(|e| e.contains(&format!("{key}: {value}"))),
            "removing `{key}` must fail the guard check, got {errs:#?}"
        );
    }

    // Negative control 2: weakening the asserted backend value must be rejected.
    let mutated = workflow.replace("KLAW_ASSERT_BACKEND: wgpu", "KLAW_ASSERT_BACKEND: cuda");
    assert_ne!(mutated, workflow);
    let errs = guard_violations(&mutated);
    assert!(
        errs.iter().any(|e| e.contains("KLAW_ASSERT_BACKEND: wgpu")),
        "weakening KLAW_ASSERT_BACKEND must fail the guard check, got {errs:#?}"
    );

    // Negative control 3: moving the env keys to a different step must be rejected.
    let moved = workflow.replace(
        "          KLAW_GPU_BACKEND: wgpu\n          KLAW_ASSERT_BACKEND: wgpu\n",
        "",
    );
    let relocated = moved.replacen(
        "      - name: Require NVIDIA / Vulkan GPU (no vacuous pass)\n",
        "      - name: Require NVIDIA / Vulkan GPU (no vacuous pass)\n        env:\n          KLAW_GPU_BACKEND: wgpu\n          KLAW_ASSERT_BACKEND: wgpu\n",
        1,
    );
    assert_ne!(relocated, workflow);
    let errs = guard_violations(&relocated);
    assert!(
        errs.iter().any(|e| e.contains("KLAW_GPU_BACKEND: wgpu"))
            && errs.iter().any(|e| e.contains("KLAW_ASSERT_BACKEND: wgpu")),
        "env keys outside the parity test step must not satisfy the guard: {errs:#?}"
    );
}
