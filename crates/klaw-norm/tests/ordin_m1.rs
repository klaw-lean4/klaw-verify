//! M1 (verify#3) 국가법령↔자치법규 충돌 검출 회귀 시험.
//! 생산자 shard_lines 를 거쳐 서로 다른 입력에서 나온 국가·조례 기록이 같은 샤드로 모여
//! 충돌이 검출되는지, 그리고 지자체 간 조례 쌍이 해소·수치 검사에서 빠지는지 견준다.
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_klaw-norm")
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "klaw_norm_m1_{name}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

fn norm_row(
    fam: &str,
    level: i64,
    law: &str,
    law_name: &str,
    art: i64,
    modal: &str,
    subj: &str,
    act: &str,
    idx: i64,
    conds: Value,
    excs: Value,
    deleg: Value,
    art_refs: Value,
) -> Value {
    json!({
        "fam": fam, "level": level, "law": law, "law_name": law_name,
        "art": art, "para": 1, "item": 0, "idx": idx, "role": "주체",
        "mod": modal, "conds": conds, "excs": excs, "qual": [],
        "text": "시험 규정.", "obj_raw": "허가", "readings": 1, "ext": false,
        "subj": subj, "act": act,
        "deleg": deleg, "overrides": [], "refs": art_refs, "art_refs": art_refs, "para_refs": []
    })
}

fn qty_row(fam: &str, level: i64, law: &str, law_name: &str, art: i64, years: i64) -> Value {
    json!({
        "fam": fam, "level": level, "law": law, "law_name": law_name,
        "art": art, "para": 1, "item": 0, "sent": 0, "role": "main",
        "subj": "심의위원회 위원", "act": "임기", "kind": "년",
        "lo": [years, 1], "hi": [years, 1], "lo_open": false, "hi_open": false,
        "mod": "OBL", "conds": [], "qqual": null, "anaph": false, "defin": false,
        "ext": false, "readings": 1, "text": "심의위원회 위원의 임기는 정한다."
    })
}

fn records(norms: Vec<Value>, qtys: Vec<Value>) -> klaw_rec::rec::Records {
    klaw_rec::rec::Records {
        norms,
        qtys,
        defs: vec![],
        typing: vec![],
        dls: vec![],
        qty_dropped: 0,
        local_reserve: Default::default(),
    }
}

fn write_lines(dir: &Path, lines: &[(&'static str, u32, Vec<u8>)]) {
    fs::create_dir_all(dir).unwrap();
    for (kind, n, bytes) in lines {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(format!("{kind}-{n:02}.jsonl")))
            .unwrap();
        f.write_all(bytes).unwrap();
    }
}

fn run(shards: &Path, out: &Path, full: bool) -> Output {
    let mut cmd = Command::new(bin());
    cmd.arg("check")
        .arg("--shards")
        .arg(shards)
        .arg("--out")
        .arg(out);
    if full {
        cmd.arg("--full");
    }
    let r = cmd.output().unwrap();
    assert!(
        r.status.success(),
        "klaw-norm 실패: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    r
}

fn stats(out: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(out.join("check_stats.json")).unwrap()).unwrap()
}

#[test]
fn producer_sharding_groups_national_and_ordinance_and_detects_conflicts() {
    let root = tmpdir("producer");
    let shards = root.join("shards");
    let out = root.join("out");

    // 생산자 배치 그대로: 국가법령과 서울 조례를 서로 다른 입력(Records)으로 처리한다.
    let national = records(
        vec![norm_row(
            "임기시험법", 1, "N0001", "임기시험법", 1000, "OBL", "장관", "허가", 1,
            json!([]), json!([]), json!([]), json!([]),
        )],
        vec![qty_row("임기시험법", 1, "N0001", "임기시험법", 5000, 2)],
    );
    let seoul = records(
        vec![norm_row(
            "임기시험법@서울특별시", 5, "O0001", "서울특별시 임기시험 조례", 3000, "PROH",
            "장관", "허가", 2, json!([]), json!([]), json!([]), json!([]),
        )],
        vec![qty_row(
            "임기시험법@서울특별시", 5, "O0001", "서울특별시 임기시험 조례", 5000, 3,
        )],
    );
    let nl = klaw_rec::shard_lines(&national).unwrap();
    let sl = klaw_rec::shard_lines(&seoul).unwrap();
    assert_eq!(nl.len(), 2, "국가 norm+qty");
    assert_eq!(sl.len(), 2, "조례 norm+qty");

    let mut norm_shards = BTreeSet::new();
    let mut qty_shards = BTreeSet::new();
    for (kind, n, _) in nl.iter().chain(sl.iter()) {
        match *kind {
            "norm" => {
                norm_shards.insert(*n);
            }
            "qty" => {
                qty_shards.insert(*n);
            }
            other => panic!("예상 밖 샤드 종류: {other}"),
        }
    }
    assert_eq!(norm_shards.len(), 1, "국가↔조례 norm 이 한 샤드로 모여야 한다: {norm_shards:?}");
    assert_eq!(qty_shards.len(), 1, "국가↔조례 qty 가 한 샤드로 모여야 한다: {qty_shards:?}");

    write_lines(&shards, &nl);
    write_lines(&shards, &sl);
    run(&shards, &out, true);

    let st = stats(&out);
    assert_eq!(st["conflicts"], 1, "국가↔조례 norm 충돌 1건: {st}");
    assert_eq!(st["quantity_conflicts"], 1, "국가↔조례 수치 충돌 1건: {st}");
    assert_eq!(st["resolved"], 0, "{st}");

    let conf = fs::read_to_string(out.join("conflicts.jsonl")).unwrap();
    let rows: Vec<Value> = conf.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(rows.len(), 1, "{conf}");
    assert_eq!(rows[0]["scope"], "국가-자치 충돌", "scope 분기: {conf}");
    let qty = fs::read_to_string(out.join("quantity_conflicts.jsonl")).unwrap();
    assert_eq!(qty.lines().count(), 1, "{qty}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn delegation_resolves_national_to_ordinance_by_base_fam() {
    let root = tmpdir("deleg");
    let shards = root.join("shards");
    let out = root.join("out");

    // 상위 국가법령 OBL 이 조례에 위임 → 서울 조례 PROH. fam 원본은 다르지만 base fam 이 같다.
    let national = norm_row(
        "환경시험법", 1, "N0001", "환경시험법", 5000, "OBL", "장관", "허가", 1,
        json!([]), json!([]), json!(["위임:조례"]), json!([]),
    );
    let seoul = norm_row(
        "환경시험법@서울특별시", 5, "O0001", "서울특별시 환경시험 조례", 3000, "PROH",
        "장관", "허가", 2, json!([]), json!([]), json!([]), json!(["법 제5조"]),
    );
    let lines = klaw_rec::shard_lines(&records(vec![national, seoul], vec![])).unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].1, lines[1].1, "같은 base fam 그룹으로 한 샤드여야 한다");
    write_lines(&shards, &lines);
    run(&shards, &out, false);

    let st = stats(&out);
    assert_eq!(st["conflicts"], 0, "위임 해소가 충돌로 새면 안 된다: {st}");
    assert_eq!(st["resolved"], 1, "국가→조례 위임 해소 1건: {st}");
    let res = fs::read_to_string(out.join("resolved.jsonl")).unwrap();
    assert!(res.contains("위임 범위 요건"), "위임 근거가 아니다: {res}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cross_org_ordinance_exclusive_conditions_are_not_resolved_or_certified() {
    let root = tmpdir("crossorg");
    let shards = root.join("shards");
    let out = root.join("out");

    // 서울 PERM(조건: 전원 동의) vs 부산 PROH(예외: 전원 동의) — 지자체가 달라 구속 관계가 없다.
    let seoul = norm_row(
        "환경시험법@서울특별시", 5, "O0001", "서울특별시 환경시험 조례", 3000, "PERM",
        "장관", "허가", 1, json!([["전원 동의", false]]), json!([]), json!([]), json!([]),
    );
    let busan = norm_row(
        "환경시험법@부산광역시", 5, "O0002", "부산광역시 환경시험 조례", 3000, "PROH",
        "장관", "허가", 2, json!([]), json!(["전원 동의"]), json!([]), json!([]),
    );
    let lines = klaw_rec::shard_lines(&records(vec![seoul, busan], vec![])).unwrap();
    assert_eq!(lines[0].1, lines[1].1, "base fam 그룹으로 한 샤드");
    write_lines(&shards, &lines);
    run(&shards, &out, true);

    let st = stats(&out);
    assert_eq!(st["conflicts"], 0, "{st}");
    assert_eq!(st["resolved"], 0, "지자체 간 쌍은 해소로 세지 않는다: {st}");
    assert_eq!(st["certs"], 0, "지자체 간 쌍은 인증서도 쓰지 않는다: {st}");
    let certs = fs::read_to_string(out.join("certs.jsonl")).unwrap();
    assert_eq!(certs, "", "{certs}");

    // 대조: 같은 지자체 조례끼리는 조건 배타 해소가 그대로 나와야 한다.
    let seoul2 = norm_row(
        "환경시험법@서울특별시", 5, "O0003", "서울특별시 환경시험 조례", 4000, "PROH",
        "장관", "허가", 3, json!([]), json!(["전원 동의"]), json!([]), json!([]),
    );
    let shards2 = root.join("shards2");
    let out2 = root.join("out2");
    let lines2 = klaw_rec::shard_lines(&records(
        vec![norm_row(
            "환경시험법@서울특별시", 5, "O0001", "서울특별시 환경시험 조례", 3000, "PERM",
            "장관", "허가", 1, json!([["전원 동의", false]]), json!([]), json!([]), json!([]),
        ), seoul2],
        vec![],
    ))
    .unwrap();
    write_lines(&shards2, &lines2);
    run(&shards2, &out2, true);
    let st2 = stats(&out2);
    assert_eq!(st2["conflicts"], 0, "{st2}");
    assert_eq!(st2["resolved"], 1, "같은 지자체 대조군은 해소 1건: {st2}");
    assert_eq!(st2["certs"], 1, "{st2}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ext_context_pairs_do_not_emit_exclusive_results_in_mixed_signature_bucket() {
    let root = tmpdir("extbucket");
    let shards = root.join("shards");
    let out = root.join("out");

    // 같은 pos 서명 버킷에 서울 조례(ext=false)가 섞여 있으면 버킷 전체 건너뛰기가 풀린다.
    // 지자체 간 쌍(서울×부산)은 걸러지고 외부 맥락 쌍(국가 ext=true × 부산 ext=true)만 남는데,
    // 이 쌍은 후보 루프와 같이 대표 선택에서도 빠져 배타 해소·인증서를 만들지 않는다.
    let mut national = norm_row(
        "환경시험법", 1, "N0001", "환경시험법", 3000, "PERM", "장관", "허가", 1,
        json!([["전원 동의", false]]), json!([]), json!([]), json!([]),
    );
    national["ext"] = json!(true);
    let seoul = norm_row(
        "환경시험법@서울특별시", 5, "O0001", "서울특별시 환경시험 조례", 3000, "PERM",
        "장관", "허가", 2, json!([["전원 동의", false]]), json!([]), json!([]), json!([]),
    );
    let mut busan = norm_row(
        "환경시험법@부산광역시", 5, "O0002", "부산광역시 환경시험 조례", 3000, "PROH",
        "장관", "허가", 3, json!([]), json!(["전원 동의"]), json!([]), json!([]),
    );
    busan["ext"] = json!(true);

    let lines = klaw_rec::shard_lines(&records(vec![national, seoul, busan], vec![])).unwrap();
    assert_eq!(lines.len(), 3);
    assert!(
        lines.iter().all(|l| l.1 == lines[0].1),
        "세 기록이 base fam 샤드 하나로 모여야 한다: {lines:?}"
    );
    write_lines(&shards, &lines);
    run(&shards, &out, true);

    let st = stats(&out);
    assert_eq!(st["conflicts"], 0, "{st}");
    assert_eq!(st["resolved"], 0, "외부 맥락(ext=true) 쌍은 배타 해소를 내지 않는다: {st}");
    assert_eq!(st["certs"], 0, "{st}");
    let res = fs::read_to_string(out.join("resolved.jsonl")).unwrap();
    assert_eq!(res, "", "외부 맥락 쌍의 해소 결과가 나오면 안 된다: {res}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cross_org_admin_rules_are_not_quantity_conflicts_102() {
    // verify#102: 서로 다른 기관의 행정규칙(level 4)끼리는 수치 충돌로 보고하지 않는다.
    let root = tmpdir("admrul102");
    let base = "근로자참여및협력증진에관한법률";
    let mk = |org: &str, law: &str, name: &str, n: i64| {
        let mut r = qty_row(&format!("{base}@{org}"), 4, law, name, 5000, n);
        r["subj"] = json!("중재위원회");
        r["act"] = json!("노사대표");
        r["kind"] = json!("인");
        r
    };
    let a = mk("국립과천과학관", "A0001", "국립과천과학관 노사협의회 운영규정", 2);
    let b = mk("국립식량과학원", "A0002", "국립식량과학원 노사협의회 규정", 3);
    let shards = root.join("shards");
    let out = root.join("out");
    let lines = klaw_rec::shard_lines(&records(vec![], vec![a.clone(), b])).unwrap();
    write_lines(&shards, &lines);
    run(&shards, &out, false);
    let st = stats(&out);
    assert_eq!(st["quantity_conflicts"], 0, "기관 간 행정규칙 오탐: {st}");

    // 대조 1: 같은 기관 규정끼리는 그대로 검사한다.
    let c = mk("국립과천과학관", "A0003", "국립과천과학관 노사협의회 운영규정", 3);
    let shards2 = root.join("shards2");
    let out2 = root.join("out2");
    let lines2 = klaw_rec::shard_lines(&records(vec![], vec![a.clone(), c])).unwrap();
    write_lines(&shards2, &lines2);
    run(&shards2, &out2, false);
    assert_eq!(stats(&out2)["quantity_conflicts"], 1, "같은 기관 대조군");

    // 대조 2: 국가법령(@ 없음)↔행정규칙은 그대로 검사한다.
    let mut nat = qty_row(base, 1, "N0001", "근로자참여 및 협력증진에 관한 법률", 5000, 3);
    nat["subj"] = json!("중재위원회");
    nat["act"] = json!("노사대표");
    nat["kind"] = json!("인");
    let shards3 = root.join("shards3");
    let out3 = root.join("out3");
    let lines3 = klaw_rec::shard_lines(&records(vec![], vec![nat, a])).unwrap();
    write_lines(&shards3, &lines3);
    run(&shards3, &out3, false);
    assert_eq!(stats(&out3)["quantity_conflicts"], 1, "국가법령↔행정규칙 대조군");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn level6_admin_rule_is_not_national_local_scope_102() {
    // verify#102: level 6 국가기관 운영규칙은 자치법규가 아니므로 국가-자치 충돌로 표시하지 않는다.
    let root = tmpdir("scope102");
    let shards = root.join("shards");
    let out = root.join("out");
    let national = norm_row(
        "과거사정리법", 1, "N0001", "진실·화해를 위한 과거사정리 기본법", 3000, "OBL",
        "위원장", "허가", 1, json!([]), json!([]), json!([]), json!([]),
    );
    let rule = norm_row(
        "과거사정리법@진실·화해를위한과거사정리위원회", 6, "A0001",
        "진실·화해를 위한 과거사정리위원회 청문회 운영규칙", 3000, "PROH",
        "위원장", "허가", 2, json!([]), json!([]), json!([]), json!([]),
    );
    let lines = klaw_rec::shard_lines(&records(vec![national, rule], vec![])).unwrap();
    write_lines(&shards, &lines);
    run(&shards, &out, true);
    let conf = fs::read_to_string(out.join("conflicts.jsonl")).unwrap();
    let rows: Vec<Value> = conf.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(rows.len(), 1, "{conf}");
    assert_ne!(rows[0]["scope"], "국가-자치 충돌", "level6 행정규칙 오표시: {conf}");
    let _ = fs::remove_dir_all(&root);
}
