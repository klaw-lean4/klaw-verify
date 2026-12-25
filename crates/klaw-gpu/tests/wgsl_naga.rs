//! Offline Naga parse+validate guard for the three WGSL compute shaders.
//!
//! The CPU-only CI `check` job never creates a wgpu device, so a WGSL
//! syntax/semantic regression introduced by a wgpu/naga upgrade would
//! otherwise only surface on the self-hosted GPU parity runner. These
//! tests use the `wgpu::naga` re-export (no GPU, no adapter) to parse and
//! fully validate each shader, with broken-shader negative controls
//! (INV-10 positive/negative pair).

use wgpu::naga::valid::{Capabilities, ValidationFlags, Validator};

const SHADERS: [(&str, &str, &str); 3] = [
    (
        "earley.wgsl",
        include_str!("../shaders/earley.wgsl"),
        "earley_main",
    ),
    ("cyk.wgsl", include_str!("../shaders/cyk.wgsl"), "cyk_main"),
    (
        "norm_sat.wgsl",
        include_str!("../shaders/norm_sat.wgsl"),
        "norm_sat_main",
    ),
];

fn parse_and_validate(source: &str) -> Result<wgpu::naga::Module, String> {
    let module = wgpu::naga::front::wgsl::parse_str(source).map_err(|e| format!("parse: {e}"))?;
    Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .map_err(|e| format!("validate: {e:?}"))?;
    Ok(module)
}

#[test]
fn wgsl_shaders_parse_and_validate_offline() {
    for (name, source, entry) in SHADERS {
        let module = parse_and_validate(source)
            .unwrap_or_else(|e| panic!("{name} must parse+validate offline: {e}"));
        assert!(
            module
                .entry_points
                .iter()
                .any(|ep| ep.name == entry && ep.stage == wgpu::naga::ShaderStage::Compute),
            "{name} must expose compute entry point {entry}, got {:?}",
            module
                .entry_points
                .iter()
                .map(|ep| ep.name.as_str())
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn broken_wgsl_is_rejected_offline() {
    // Negative control 1: syntax error must fail at parse stage.
    let syntax_broken = "@compute @workgroup_size(1) fn main( {";
    let err = parse_and_validate(syntax_broken).expect_err("syntax-broken WGSL must be rejected");
    assert!(
        err.starts_with("parse:"),
        "expected parse error, got: {err}"
    );

    // Negative control 2: two globals sharing one binding parse fine but
    // must fail Naga validation (BINDINGS flag).
    let binding_broken = "\
@group(0) @binding(0) var<storage, read_write> a: array<u32>;
@group(0) @binding(0) var<storage, read_write> b: array<u32>;
@compute @workgroup_size(1) fn main() { a[0] = b[0]; }
";
    let err =
        parse_and_validate(binding_broken).expect_err("duplicate-binding WGSL must be rejected");
    assert!(
        err.starts_with("validate:"),
        "expected validation error, got: {err}"
    );

    // Negative control 3: mutating a real shader (dropping its entry point
    // name) must not silently keep validating as the original.
    let (name, source, entry) = SHADERS[0];
    let mutated = source.replacen(entry, "renamed_entry", 1);
    assert_ne!(mutated, source, "{name} mutation must change the source");
    let module = parse_and_validate(&mutated).expect("renamed shader still parses");
    assert!(
        !module.entry_points.iter().any(|ep| ep.name == entry),
        "mutated {name} must no longer expose {entry}"
    );
}
