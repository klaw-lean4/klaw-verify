//! Wiring guard for the GPU chunk fallback warning (validNB-1 follow-up).
//!
//! `warn_gpu_fallback_once` is only reached when a GPU chunk fails, which the
//! CPU-only CI `check` job never triggers. A mutation that replaced the call
//! in the `Err(err)` arm of `earley.rs` with a no-op therefore survived the
//! whole test suite (M9b). This test pins the call-site wiring in source: the
//! `Err(err)` arm must call the helper with the chunk error before falling
//! back to the deterministic CPU path, and a mutated source must be rejected
//! (INV-10 positive/negative pair).

const EARLEY_SRC: &str = include_str!("../src/earley.rs");

const SITE_ONCE: &str = "static EARLEY_FALLBACK_WARN: Once = Once::new();";
const WIRING: &str = "warn_gpu_fallback_once(&EARLEY_FALLBACK_WARN, \"earley\", &err);";

fn wiring_violations(source: &str) -> Vec<String> {
    let mut errs = Vec::new();
    if !source.contains(SITE_ONCE) {
        errs.push(format!("missing per-site warning guard `{SITE_ONCE}`"));
    }
    let Some(arm_start) = source.find("Err(err) => {") else {
        errs.push("earley.rs has no `Err(err) =>` GPU chunk failure arm".to_string());
        return errs;
    };
    let arm = &source[arm_start..];
    let Some(arm_end) = arm.find("continue;") else {
        errs.push("`Err(err)` arm must `continue;` after the CPU fallback".to_string());
        return errs;
    };
    let arm = &arm[..arm_end];
    let Some(call_at) = arm.find(WIRING) else {
        errs.push(format!(
            "`Err(err)` arm must call `{WIRING}` before the CPU fallback"
        ));
        return errs;
    };
    if !arm[call_at + WIRING.len()..].contains("cpu_parse_one(") {
        errs.push("fallback warning must be emitted before the CPU fallback loop".to_string());
    }
    errs
}

#[test]
fn earley_gpu_fallback_warning_is_wired_at_call_site() {
    assert_eq!(wiring_violations(EARLEY_SRC), Vec::<String>::new());
}

#[test]
fn dropped_fallback_warning_wiring_is_rejected() {
    let mutated = EARLEY_SRC.replacen(WIRING, "let _ = &err;", 1);
    assert_ne!(mutated, EARLEY_SRC, "mutation must change the source");
    assert!(
        !wiring_violations(&mutated).is_empty(),
        "dropped warning call must be rejected"
    );
}
