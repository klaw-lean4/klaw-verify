#[path = "../buildsig.rs"]
mod buildsig;

use std::path::Path;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    let base = Path::new(&manifest_dir);
    let subs: [(&str, &str, &str); 10] = [
        ("KTAX", "src/ktax.rs", "KLAW_TABLES_SUB_KTAX_HASH"),
        ("KEQUIV", "src/kequiv.rs", "KLAW_TABLES_SUB_KEQUIV_HASH"),
        ("KCAP", "src/ktrty.rs", "KLAW_TABLES_SUB_KCAP_HASH"),
        ("KDELEG", "src/kdeleg.rs", "KLAW_TABLES_SUB_KDELEG_HASH"),
        ("KSURCH", "src/ksurch.rs", "KLAW_TABLES_SUB_KSURCH_HASH"),
        ("KLIMIT", "src/klimit.rs", "KLAW_TABLES_SUB_KLIMIT_HASH"),
        ("KMIRROR", "src/kmirror.rs", "KLAW_TABLES_SUB_KMIRROR_HASH"),
        ("KAMEND", "src/kamend.rs", "KLAW_TABLES_SUB_KAMEND_HASH"),
        ("KQUORUM", "src/kquorum.rs", "KLAW_TABLES_SUB_KQUORUM_HASH"),
        ("KHOURS", "src/khours.rs", "KLAW_TABLES_SUB_KHOURS_HASH"),
    ];
    let mut all_parts = String::new();
    for (tag, file, env_key) in subs {
        let h = buildsig::hash_files(base, &[file], &format!("KLW_TBL_{tag}"));
        println!("cargo:rustc-env={env_key}={h}");
        all_parts.push_str(&h);
        all_parts.push('|');
    }
    let core = buildsig::hash_files(
        base,
        &["src/main.rs", "src/law.rs", "src/specs.rs", "Cargo.toml"],
        "KLW_TBL_CORE",
    );
    all_parts.push_str(&core);
    let all = buildsig::hash_str(&all_parts, "KLW_TBL_ALL");
    println!("cargo:rustc-env=KLAW_TABLES_CODE_SEM_HASH={all}");
}
