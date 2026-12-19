#[path = "../buildsig.rs"]
mod buildsig;

use std::path::Path;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let root = Path::new(&manifest_dir);
    let rust_root = root.parent().expect("crates dir");
    println!("cargo:rerun-if-changed=../buildsig.rs");

    // klaw-sem/src/tests.rs 는 #[cfg(test)] mod tests 전용 파일이므로 생산 해시에서 제외한다 (#38).
    let mut rels = buildsig::collect_rs_rel(rust_root, "klaw-sem/src", &["klaw-sem/src/tests.rs"]);
    rels.extend(buildsig::collect_rs_rel(rust_root, "klaw-rec/src", &[]));
    rels.push("klaw-sem/Cargo.toml".to_string());
    rels.push("klaw-rec/Cargo.toml".to_string());
    if rust_root.join("../Cargo.lock").is_file() {
        rels.push("../Cargo.lock".to_string());
    }
    rels.sort();
    rels.dedup();

    let rel_refs: Vec<&str> = rels.iter().map(String::as_str).collect();
    let sem = buildsig::hash_files(rust_root, &rel_refs, "KLW_SEM_ALL");
    println!("cargo:rustc-env=KLAW_JUNYONG_SRC_HASH={sem}");
    println!("cargo:rustc-env=KLAW_SEM_CODE_SEM_HASH={sem}");
}
