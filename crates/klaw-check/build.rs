#[path = "../buildsig.rs"]
mod buildsig;

use std::path::Path;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let root = Path::new(&manifest_dir);
    println!("cargo:rerun-if-changed=../buildsig.rs");

    let mut rels = buildsig::collect_rs_rel(root, "src", &[]);
    buildsig::push_common_crate_build_meta(&mut rels, "klaw-check");
    let rel_refs: Vec<&str> = rels.iter().map(String::as_str).collect();
    let sem = buildsig::hash_files(root, &rel_refs, "KLW_CHECK_ALL");
    println!("cargo:rustc-env=KLAW_CHECK_SRC_HASH={sem}");
    println!("cargo:rustc-env=KLAW_CHECK_CODE_SEM_HASH={sem}");
}
