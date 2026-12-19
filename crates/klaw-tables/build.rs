#[path = "../buildsig.rs"]
mod buildsig;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// 정규화된 Rust 토큰 스트림(`#[cfg(test)]`·주석 제거 완료)에서
/// `crate::<sub_mod>` 또는 `super::<sub_mod>` 형태의 직접 서브패스 코드 참조를 추출한다 (`#51` B1).
/// `buildsig::normalize_rust_tokens` 는 토큰을 단일 공백으로 연결(`crate :: ktax`, `crate :: { ktax , kmirror :: Num }`)하므로
/// 공백 분리 토큰 시퀀스 기준으로 직접 참조 및 중괄호 그룹 임포트를 모두 추출한다 (`#51` Round 2 B1).
fn detect_direct_subpass_deps(norm_tokens: &str, self_mod: &str, known_mods: &[&str]) -> BTreeSet<String> {
    let toks: Vec<&str> = norm_tokens.split_whitespace().collect();
    let mut deps = BTreeSet::new();
    let mut i = 0usize;
    while i + 2 < toks.len() {
        if (toks[i] == "crate" || toks[i] == "super") && toks[i + 1] == "::" {
            let third = toks[i + 2];
            if third == "{" {
                let mut depth = 1usize;
                let mut at_item_head = true;
                let mut j = i + 3;
                while j < toks.len() && depth > 0 {
                    match toks[j] {
                        "{" => {
                            depth += 1;
                            at_item_head = false;
                        }
                        "}" => {
                            depth -= 1;
                            at_item_head = false;
                        }
                        "," if depth == 1 => {
                            at_item_head = true;
                        }
                        cand if depth == 1 && at_item_head => {
                            if cand != self_mod && known_mods.contains(&cand) {
                                deps.insert(cand.to_string());
                            }
                            at_item_head = false;
                        }
                        _ => {
                            if depth == 1 {
                                at_item_head = false;
                            }
                        }
                    }
                    j += 1;
                }
                i = j;
                continue;
            } else if third != self_mod && known_mods.contains(&third) {
                deps.insert(third.to_string());
            }
        }
        i += 1;
    }
    deps
}

fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".into());
    let base = Path::new(&manifest_dir);
    println!("cargo:rerun-if-changed=../buildsig.rs");

    let subs: [(&str, &str, &str, &str); 10] = [
        ("ktax", "KTAX", "src/ktax.rs", "KLAW_TABLES_SUB_KTAX_HASH"),
        ("kequiv", "KEQUIV", "src/kequiv.rs", "KLAW_TABLES_SUB_KEQUIV_HASH"),
        ("ktrty", "KTRTY", "src/ktrty.rs", "KLAW_TABLES_SUB_KTRTY_HASH"),
        ("kdeleg", "KDELEG", "src/kdeleg.rs", "KLAW_TABLES_SUB_KDELEG_HASH"),
        ("ksurch", "KSURCH", "src/ksurch.rs", "KLAW_TABLES_SUB_KSURCH_HASH"),
        ("klimit", "KLIMIT", "src/klimit.rs", "KLAW_TABLES_SUB_KLIMIT_HASH"),
        ("kmirror", "KMIRROR", "src/kmirror.rs", "KLAW_TABLES_SUB_KMIRROR_HASH"),
        ("kamend", "KAMEND", "src/kamend.rs", "KLAW_TABLES_SUB_KAMEND_HASH"),
        ("kquorum", "KQUORUM", "src/kquorum.rs", "KLAW_TABLES_SUB_KQUORUM_HASH"),
        ("khours", "KHOURS", "src/khours.rs", "KLAW_TABLES_SUB_KHOURS_HASH"),
    ];
    let known_mods: Vec<&str> = subs.iter().map(|(m, _, _, _)| *m).collect();

    let all_rs = buildsig::collect_rs_rel(base, "src", &[]);
    for (_, _, sub_file, _) in subs {
        assert!(
            all_rs.iter().any(|r| r == sub_file),
            "klaw-tables/build.rs: subpass source {sub_file} missing from src/"
        );
    }

    let mut core_rels: Vec<String> = all_rs
        .iter()
        .filter(|r| !subs.iter().any(|(_, _, sf, _)| *sf == r.as_str()))
        .cloned()
        .collect();
    core_rels.push("Cargo.toml".to_string());
    if base.join("../../Cargo.lock").is_file() {
        core_rels.push("../../Cargo.lock".to_string());
    }
    let core_refs: Vec<&str> = core_rels.iter().map(String::as_str).collect();
    let core_hash = buildsig::hash_files(base, &core_refs, "KLW_TBL_CORE");

    let mut raw_by_mod: BTreeMap<&str, String> = BTreeMap::new();
    let mut direct_deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (mod_name, tag, sub_file, _) in subs {
        let raw_sub = buildsig::hash_files(base, &[sub_file], &format!("KLW_TBL_RAW_{tag}"));
        raw_by_mod.insert(mod_name, raw_sub);
        let src_text = fs::read_to_string(base.join(sub_file))
            .unwrap_or_else(|e| panic!("klaw-tables/build.rs: failed reading {sub_file}: {e}"));
        let norm = buildsig::normalize_rust_tokens(&src_text);
        let mut deps = detect_direct_subpass_deps(&norm, mod_name, &known_mods);
        // 명시적 최소 의존 불변식 고정 (과소 무효화 방지 안전망, #51 B1)
        match mod_name {
            "kequiv" | "ksurch" | "kmirror" => {
                deps.insert("ktax".to_string());
            }
            "kamend" => {
                deps.insert("ktax".to_string());
                deps.insert("kmirror".to_string());
            }
            _ => {}
        }
        direct_deps.insert(mod_name.to_string(), deps);
    }

    for (mod_name, tag, sub_file, env_key) in subs {
        // 전이적 서브패스 코드 의존 클로저 계산
        let mut closure: BTreeSet<String> = BTreeSet::new();
        let mut stack: Vec<String> = direct_deps
            .get(mod_name)
            .into_iter()
            .flatten()
            .cloned()
            .collect();
        while let Some(dep) = stack.pop() {
            if dep != mod_name && closure.insert(dep.clone()) {
                if let Some(nexts) = direct_deps.get(&dep) {
                    for n in nexts {
                        if !closure.contains(n) {
                            stack.push(n.clone());
                        }
                    }
                }
            }
        }
        let mut material = format!("{core_hash}|{sub_file}|{}", raw_by_mod[mod_name]);
        for dep_mod in &closure {
            material.push_str(&format!("|dep:{dep_mod}:{}", raw_by_mod[dep_mod.as_str()]));
        }
        let combined = buildsig::hash_str(&material, &format!("KLW_TBL_{tag}"));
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
