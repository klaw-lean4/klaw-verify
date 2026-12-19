#[path = "../buildsig.rs"]
mod buildsig;

use std::path::Path;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    let base = Path::new(&manifest_dir);
    println!("cargo:rerun-if-changed=../buildsig.rs");

    let subs: [(&str, &str, &str); 10] = [
        ("KTAX", "src/ktax.rs", "KLAW_TABLES_SUB_KTAX_HASH"),
        ("KEQUIV", "src/kequiv.rs", "KLAW_TABLES_SUB_KEQUIV_HASH"),
        ("KTRTY", "src/ktrty.rs", "KLAW_TABLES_SUB_KTRTY_HASH"),
        ("KDELEG", "src/kdeleg.rs", "KLAW_TABLES_SUB_KDELEG_HASH"),
        ("KSURCH", "src/ksurch.rs", "KLAW_TABLES_SUB_KSURCH_HASH"),
        ("KLIMIT", "src/klimit.rs", "KLAW_TABLES_SUB_KLIMIT_HASH"),
        ("KMIRROR", "src/kmirror.rs", "KLAW_TABLES_SUB_KMIRROR_HASH"),
        ("KAMEND", "src/kamend.rs", "KLAW_TABLES_SUB_KAMEND_HASH"),
        ("KQUORUM", "src/kquorum.rs", "KLAW_TABLES_SUB_KQUORUM_HASH"),
        ("KHOURS", "src/khours.rs", "KLAW_TABLES_SUB_KHOURS_HASH"),
    ];

    let all_rs = buildsig::collect_rs_rel(base, "src", &[]);
    for (_, sub_file, _) in subs {
        assert!(
            all_rs.iter().any(|r| r == sub_file),
            "klaw-tables/build.rs: subpass source {sub_file} missing from src/"
        );
    }

    let mut core_rels: Vec<String> = all_rs
        .iter()
        .filter(|r| !subs.iter().any(|(_, sf, _)| *sf == r.as_str()))
        .cloned()
        .collect();
    core_rels.push("Cargo.toml".to_string());
    if base.join("../../Cargo.lock").is_file() {
        core_rels.push("../../Cargo.lock".to_string());
    }
    let core_refs: Vec<&str> = core_rels.iter().map(String::as_str).collect();
    let core_hash = buildsig::hash_files(base, &core_refs, "KLW_TBL_CORE");

    for (tag, sub_file, env_key) in subs {
        let raw_sub = buildsig::hash_files(base, &[sub_file], &format!("KLW_TBL_RAW_{tag}"));
        let combined = buildsig::hash_str(
            &format!("{core_hash}|{sub_file}|{raw_sub}"),
            &format!("KLW_TBL_{tag}"),
        );
        println!("cargo:rustc-env={env_key}={combined}");
    }

    let mut all_rels = all_rs;
    all_rels.push("Cargo.toml".to_string());
    if base.join("../../Cargo.lock").is_file() {
        all_rels.push("../../Cargo.lock".to_string());
    }
    let all_refs: Vec<&str> = all_rels.iter().map(String::as_str).collect();
    let all = buildsig::hash_files(base, &all_refs, "KLW_TBL_ALL");
    println!("cargo:rustc-env=KLAW_TABLES_CODE_SEM_HASH={all}");
}
