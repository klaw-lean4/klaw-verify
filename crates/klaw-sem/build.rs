#[path = "../buildsig.rs"]
mod buildsig;

use std::path::Path;

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let root = Path::new(&manifest_dir);
    let rust_root = root.parent().expect("crates dir");

    let common_sem_meta: &[&str] = &[
        "klaw-sem/Cargo.toml",
        "klaw-rec/Cargo.toml",
        "../Cargo.toml",
        "../rust-toolchain.toml",
        "buildsig.rs",
        "klaw-sem/build.rs",
        "klaw-rec/build.rs",
        "../Cargo.lock#klaw-sem",
    ];
    let common_rec_meta: &[&str] = &[
        "klaw-sem/Cargo.toml",
        "klaw-rec/Cargo.toml",
        "../Cargo.toml",
        "../rust-toolchain.toml",
        "buildsig.rs",
        "klaw-sem/build.rs",
        "klaw-rec/build.rs",
        "../Cargo.lock#klaw-rec",
    ];

    // klaw-sem/src/tests.rs 는 #[cfg(test)] mod tests 전용 파일이므로 생산 해시에서 제외한다 (#38).
    let mut rels = buildsig::collect_rs_rel(rust_root, "klaw-sem/src", &["klaw-sem/src/tests.rs"]);
    let rec_rels = buildsig::collect_rs_rel(rust_root, "klaw-rec/src", &[]);
    rels.extend(rec_rels.iter().cloned());
    for m in common_sem_meta {
        rels.push((*m).to_string());
    }
    rels.sort();
    rels.dedup();

    let rel_refs: Vec<&str> = rels.iter().map(String::as_str).collect();
    let sem = buildsig::hash_files(rust_root, &rel_refs, "KLW_SEM_ALL");

    // worker 해시도 `sem.rs` 경유로 `klaw-rec` 의미에 직접 의존하므로 rec_rels 전수(klaw-rec/src/**)를 포함한다 (#38 validNB-1).
    let mut worker_files: Vec<String> = vec![
        "klaw-sem/src/lib.rs".into(),
        "klaw-sem/src/main.rs".into(),
        "klaw-sem/src/sem.rs".into(),
        "klaw-sem/src/unit_cas.rs".into(),
        "klaw-sem/src/manifest.rs".into(),
        "klaw-sem/src/pyjson.rs".into(),
        "klaw-sem/src/total.rs".into(),
    ];
    worker_files.extend(rec_rels.iter().cloned());
    for m in common_sem_meta {
        worker_files.push((*m).to_string());
    }
    worker_files.sort();
    worker_files.dedup();
    let worker_refs: Vec<&str> = worker_files.iter().map(String::as_str).collect();
    let worker_hash = buildsig::hash_files(rust_root, &worker_refs, "KLW_SEM_WORKER");

    // 유닛 단위 문장 분석(Earley·품사 격자·IR 직렬화)에 영향을 주는 코어 해시 (#54 B3):
    // `junyong`/`chains`/`penalty`/`main.rs` 글루/`tests.rs` 만 바뀐 경우에는 이 해시가 불변이므로
    // `prepare_sem_dir_for_run` 이 영(0) 델타 `CodeDeltaSpec` 을 안전하게 자동 파생할 수 있다.
    // (단 `ksem-front`/`klaw-knp` 태그, 루트 프로파일, 툴체인, buildsig, `klaw-rec/src/**` 변경 시에는 즉시 회전해야 과소 무효화가 없다.)
    // `unit_core_files` 는 `lib.rs`·`sem.rs`·`unit_cas`·`manifest`·`total`·`pyjson` 과 `klaw-rec/src/**` 전이 폐쇄,
    // `common_sem_meta`(klaw-sem·klaw-rec·루트 매니페스트, 툴체인, `buildsig.rs`, 양쪽 `build.rs`, `Cargo.lock#klaw-sem`)를
    // 모두 포함하므로 `klaw-rec` 의미가 바뀌면 이 해시도 회전한다 (#38 validNB-1). `junyong`/`chains`/`penalty`/`main.rs` 글루/`tests.rs` 는
    // 여전히 제외되어 이들만 바뀐 경우 영(0) 델타 자동 파생이 승계된다.
    let mut unit_core_files: Vec<String> = vec![
        "klaw-sem/src/lib.rs".into(),
        "klaw-sem/src/sem.rs".into(),
        "klaw-sem/src/unit_cas.rs".into(),
        "klaw-sem/src/manifest.rs".into(),
        "klaw-sem/src/pyjson.rs".into(),
        "klaw-sem/src/total.rs".into(),
    ];
    unit_core_files.extend(rec_rels.iter().cloned());
    for m in common_sem_meta {
        unit_core_files.push((*m).to_string());
    }
    unit_core_files.sort();
    unit_core_files.dedup();
    let unit_core_refs: Vec<&str> = unit_core_files.iter().map(String::as_str).collect();
    let unit_core_hash = buildsig::hash_files(rust_root, &unit_core_refs, "KLW_SEM_UNIT_CORE");

    // `rec`·`junyong`·`chains`·`penalty` 서브해시도 실제로 호출·링크하는 `klaw-rec` 및 공유 모듈/잠금 클로저를
    // 전이 폐쇄로 포함해 과소 무효화를 차단한다 (`#38` 과소 무효화 금지 원칙).
    let mut rec_files: Vec<String> = rec_rels.clone();
    for m in common_rec_meta {
        rec_files.push((*m).to_string());
    }
    rec_files.sort();
    rec_files.dedup();
    let rec_refs: Vec<&str> = rec_files.iter().map(String::as_str).collect();
    let rec_hash = buildsig::hash_files(rust_root, &rec_refs, "KLW_SEM_REC");

    let mut junyong_files: Vec<String> = vec![
        "klaw-sem/src/junyong.rs".into(),
        "klaw-sem/src/pyjson.rs".into(),
        "klaw-sem/src/sem.rs".into(),
        "klaw-sem/src/lib.rs".into(),
    ];
    junyong_files.extend(rec_rels.iter().cloned());
    for m in common_sem_meta {
        junyong_files.push((*m).to_string());
    }
    junyong_files.sort();
    junyong_files.dedup();
    let junyong_refs: Vec<&str> = junyong_files.iter().map(String::as_str).collect();
    let junyong_hash = buildsig::hash_files(rust_root, &junyong_refs, "KLW_SEM_JUNYONG");

    let mut chains_files: Vec<String> = vec!["klaw-sem/src/chains.rs".into()];
    chains_files.extend(rec_rels.iter().cloned());
    for m in common_sem_meta {
        chains_files.push((*m).to_string());
    }
    chains_files.sort();
    chains_files.dedup();
    let chains_refs: Vec<&str> = chains_files.iter().map(String::as_str).collect();
    let chains_hash = buildsig::hash_files(rust_root, &chains_refs, "KLW_SEM_CHAINS");

    let mut penalty_files: Vec<String> = vec![
        "klaw-sem/src/penalty.rs".into(),
        "klaw-sem/src/pyjson.rs".into(),
        "klaw-sem/src/total.rs".into(),
    ];
    penalty_files.extend(rec_rels.iter().cloned());
    for m in common_sem_meta {
        penalty_files.push((*m).to_string());
    }
    penalty_files.sort();
    penalty_files.dedup();
    let penalty_refs: Vec<&str> = penalty_files.iter().map(String::as_str).collect();
    let penalty_hash = buildsig::hash_files(rust_root, &penalty_refs, "KLW_SEM_PENALTY");

    println!("cargo:rustc-env=KLAW_JUNYONG_SRC_HASH={sem}");
    println!("cargo:rustc-env=KLAW_SEM_CODE_SEM_HASH={sem}");
    println!("cargo:rustc-env=KLAW_SEM_SUB_WORKER_HASH={worker_hash}");
    println!("cargo:rustc-env=KLAW_SEM_UNIT_CORE_HASH={unit_core_hash}");
    println!("cargo:rustc-env=KLAW_SEM_SUB_REC_HASH={rec_hash}");
    println!("cargo:rustc-env=KLAW_SEM_SUB_JUNYONG_HASH={junyong_hash}");
    println!("cargo:rustc-env=KLAW_SEM_SUB_CHAINS_HASH={chains_hash}");
    println!("cargo:rustc-env=KLAW_SEM_SUB_PENALTY_HASH={penalty_hash}");
}
