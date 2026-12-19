#[path = "../buildsig.rs"]
mod buildsig;

use std::path::Path;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    let base = Path::new(&manifest_dir);
    let fines = buildsig::hash_files(base, &["src/kfine.rs"], "KLW_NUM_FINES");
    let all = buildsig::hash_files(
        base,
        &[
            "src/lib.rs",
            "src/main.rs",
            "src/kfine.rs",
            "src/kcap.rs",
            "src/karith.rs",
            "src/calls.rs",
            "src/laws.rs",
            "Cargo.toml",
        ],
        "KLW_NUM_ALL",
    );
    println!("cargo:rustc-env=KLAW_NUM_SUB_FINES_HASH={fines}");
    println!("cargo:rustc-env=KLAW_NUM_CODE_SEM_HASH={all}");
}
