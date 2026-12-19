#[path = "../buildsig.rs"]
mod buildsig;

use std::path::Path;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    let base = Path::new(&manifest_dir);
    let files = [
        "src/lib.rs",
        "src/main.rs",
        "src/rec.rs",
        "src/recpkl.rs",
        "src/qty.rs",
        "src/pyre.rs",
        "src/stats.rs",
        "src/text.rs",
        "src/util.rs",
        "Cargo.toml",
    ];
    let all = buildsig::hash_files(base, &files, "KLW_REC_ALL");
    println!("cargo:rustc-env=KLAW_REC_CODE_SEM_HASH={all}");
}
