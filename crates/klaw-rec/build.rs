#[path = "../buildsig.rs"]
mod buildsig;

use std::path::Path;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    let base = Path::new(&manifest_dir);
    println!("cargo:rerun-if-changed=../buildsig.rs");

    let mut rels = buildsig::collect_rs_rel(base, "src", &[]);
    rels.push("Cargo.toml".to_string());
    if base.join("../../Cargo.lock").is_file() {
        rels.push("../../Cargo.lock".to_string());
    }
    let refs: Vec<&str> = rels.iter().map(String::as_str).collect();
    let all = buildsig::hash_files(base, &refs, "KLW_REC_ALL");
    println!("cargo:rustc-env=KLAW_REC_CODE_SEM_HASH={all}");
}
