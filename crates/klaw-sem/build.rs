use std::fs;
use std::path::{Path, PathBuf};

const FNV_OFFSET: u64 = 0xcbf29ce484222325;

fn fnv1a64(data: &[u8], mut h: u64) -> u64 {
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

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

    let mut files = vec![
        root.join("Cargo.toml"),
        root.join("build.rs"),
        rust_root.join("klaw-rec/Cargo.toml"),
    ];
    collect_rs(&root.join("src"), &mut files);
    collect_rs(&rust_root.join("klaw-rec/src"), &mut files);
    files.sort();
    files.dedup();

    let mut h = FNV_OFFSET;
    for f in &files {
        if f.is_file() {
            println!("cargo:rerun-if-changed={}", f.display());
            if let Ok(rel) = f.strip_prefix(rust_root) {
                let rel_norm = rel.to_string_lossy().replace('\\', "/");
                h = fnv1a64(rel_norm.as_bytes(), h);
                h = fnv1a64(&[0], h);
            }
            if let Ok(bytes) = fs::read(f) {
                h = fnv1a64(&bytes, h);
                h = fnv1a64(&[0xff], h);
            }
        }
    }
    println!("cargo:rustc-env=KLAW_JUNYONG_SRC_HASH={h:016x}");
}
