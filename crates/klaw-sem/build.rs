#[path = "../buildsig.rs"]
mod buildsig;

use std::fs;
use std::path::{Path, PathBuf};

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut ents: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    ents.sort();
    for p in ents {
        if p.is_dir() {
            collect_rs(&p, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let root = Path::new(&manifest_dir);
    let rust_root = root.parent().unwrap_or(root);
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=../klaw-rec/src");

    let mut files = vec![root.join("Cargo.toml"), rust_root.join("klaw-rec/Cargo.toml")];
    collect_rs(&root.join("src"), &mut files);
    collect_rs(&rust_root.join("klaw-rec/src"), &mut files);
    files.sort();
    files.dedup();

    let rels: Vec<String> = files
        .iter()
        .filter_map(|p| p.strip_prefix(rust_root).ok())
        .map(|r| r.to_string_lossy().replace('\\', "/"))
        .collect();
    let rel_refs: Vec<&str> = rels.iter().map(String::as_str).collect();
    let sem = buildsig::hash_files(rust_root, &rel_refs, "KLW_SEM_ALL");
    println!("cargo:rustc-env=KLAW_JUNYONG_SRC_HASH={sem}");
    println!("cargo:rustc-env=KLAW_SEM_CODE_SEM_HASH={sem}");
}
