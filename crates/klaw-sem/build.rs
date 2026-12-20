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
    let rec_rels = buildsig::collect_rs_rel(rust_root, "klaw-rec/src", &[]);
    rels.extend(rec_rels.iter().cloned());
    rels.push("klaw-sem/Cargo.toml".to_string());
    rels.push("klaw-rec/Cargo.toml".to_string());
    let has_lock = rust_root.join("../Cargo.lock").is_file();
    if has_lock {
        rels.push("../Cargo.lock".to_string());
    }
    rels.sort();
    rels.dedup();

    let rel_refs: Vec<&str> = rels.iter().map(String::as_str).collect();
    let sem = buildsig::hash_files(rust_root, &rel_refs, "KLW_SEM_ALL");

    let mut worker_files = vec![
        "klaw-sem/src/lib.rs",
        "klaw-sem/src/main.rs",
        "klaw-sem/src/sem.rs",
        "klaw-sem/src/unit_cas.rs",
        "klaw-sem/src/manifest.rs",
        "klaw-sem/src/pyjson.rs",
        "klaw-sem/src/total.rs",
        "klaw-sem/Cargo.toml",
    ];
    if has_lock {
        worker_files.push("../Cargo.lock");
    }
    let worker_hash = buildsig::hash_files(rust_root, &worker_files, "KLW_SEM_WORKER");

    // 유닛 단위 문장 분석(Earley·품사 격자·IR 직렬화)에 영향을 주는 코어 해시 (#54 B3):
    // `junyong`/`chains`/`penalty`/`klaw-rec`/`main.rs` 글루만 바뀐 경우에는 이 해시가 불변이므로
    // `prepare_sem_dir_for_run` 이 영(0) 델타 `CodeDeltaSpec` 을 안전하게 자동 파생할 수 있다.
    let mut unit_core_files = vec![
        "klaw-sem/src/lib.rs",
        "klaw-sem/src/sem.rs",
        "klaw-sem/src/pyjson.rs",
        "klaw-sem/Cargo.toml",
    ];
    if has_lock {
        unit_core_files.push("../Cargo.lock");
    }
    let unit_core_hash = buildsig::hash_files(rust_root, &unit_core_files, "KLW_SEM_UNIT_CORE");

    let rec_refs: Vec<&str> = rec_rels.iter().map(String::as_str).collect();
    let rec_hash = buildsig::hash_files(rust_root, &rec_refs, "KLW_SEM_REC");
    let junyong_hash = buildsig::hash_files(
        rust_root,
        &["klaw-sem/src/junyong.rs", "klaw-sem/Cargo.toml"],
        "KLW_SEM_JUNYONG",
    );
    let chains_hash = buildsig::hash_files(
        rust_root,
        &["klaw-sem/src/chains.rs", "klaw-sem/Cargo.toml"],
        "KLW_SEM_CHAINS",
    );
    let penalty_hash = buildsig::hash_files(
        rust_root,
        &["klaw-sem/src/penalty.rs", "klaw-sem/Cargo.toml"],
        "KLW_SEM_PENALTY",
    );

    println!("cargo:rustc-env=KLAW_JUNYONG_SRC_HASH={sem}");
    println!("cargo:rustc-env=KLAW_SEM_CODE_SEM_HASH={sem}");
    println!("cargo:rustc-env=KLAW_SEM_SUB_WORKER_HASH={worker_hash}");
    println!("cargo:rustc-env=KLAW_SEM_UNIT_CORE_HASH={unit_core_hash}");
    println!("cargo:rustc-env=KLAW_SEM_SUB_REC_HASH={rec_hash}");
    println!("cargo:rustc-env=KLAW_SEM_SUB_JUNYONG_HASH={junyong_hash}");
    println!("cargo:rustc-env=KLAW_SEM_SUB_CHAINS_HASH={chains_hash}");
    println!("cargo:rustc-env=KLAW_SEM_SUB_PENALTY_HASH={penalty_hash}");
}
