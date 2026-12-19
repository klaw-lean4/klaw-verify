#[path = "../buildsig.rs"]
mod buildsig;

use std::path::Path;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    let base = Path::new(&manifest_dir);
    println!("cargo:rerun-if-changed=../buildsig.rs");

    let all_rs = buildsig::collect_rs_rel(base, "src", &[]);
    assert!(
        all_rs.iter().any(|r| r == "src/kfine.rs"),
        "klaw-num/build.rs: src/kfine.rs missing from src/"
    );

    let mut core_rels: Vec<String> = all_rs
        .iter()
        .filter(|r| r.as_str() != "src/kfine.rs")
        .cloned()
        .collect();
    core_rels.push("Cargo.toml".to_string());
    if base.join("../../Cargo.lock").is_file() {
        core_rels.push("../../Cargo.lock".to_string());
    }
    let core_refs: Vec<&str> = core_rels.iter().map(String::as_str).collect();
    let core_hash = buildsig::hash_files(base, &core_refs, "KLW_NUM_CORE");

    let raw_fines = buildsig::hash_files(base, &["src/kfine.rs"], "KLW_NUM_RAW_FINES");
    let fines = buildsig::hash_str(
        &format!("{core_hash}|src/kfine.rs|{raw_fines}"),
        "KLW_NUM_FINES",
    );

    let mut all_rels = all_rs;
    all_rels.push("Cargo.toml".to_string());
    if base.join("../../Cargo.lock").is_file() {
        all_rels.push("../../Cargo.lock".to_string());
    }
    let all_refs: Vec<&str> = all_rels.iter().map(String::as_str).collect();
    let all = buildsig::hash_files(base, &all_refs, "KLW_NUM_ALL");

    println!("cargo:rustc-env=KLAW_NUM_SUB_FINES_HASH={fines}");
    println!("cargo:rustc-env=KLAW_NUM_CODE_SEM_HASH={all}");
}
