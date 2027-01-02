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
            "임기시험법",
            1,
            "N0001",
            "임기시험법",
            1000,
            "OBL",
            "장관",
            "허가",
            1,
            json!([]),
            json!([]),
            json!([]),
            json!([]),
        )],
        vec![qty_row("임기시험법", 1, "N0001", "임기시험법", 5000, 2)],
    );
    let seoul = records(
        vec![norm_row(
            "임기시험법@서울특별시",
            5,
            "O0001",
            "서울특별시 임기시험 조례",
            3000,
            "PROH",
            "장관",
            "허가",
            2,
            json!([]),
            json!([]),
            json!([]),
            json!([]),
        )],
        vec![qty_row(
            "임기시험법@서울특별시",
            5,
            "O0001",
            "서울특별시 임기시험 조례",
            5000,
            3,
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
    assert_eq!(
        norm_shards.len(),
        1,
        "국가↔조례 norm 이 한 샤드로 모여야 한다: {norm_shards:?}"
    );
    assert_eq!(
        qty_shards.len(),
        1,
        "국가↔조례 qty 가 한 샤드로 모여야 한다: {qty_shards:?}"
    );

    write_lines(&shards, &nl);
    write_lines(&shards, &sl);
    run(&shards, &out, true);

    let st = stats(&out);
    assert_eq!(st["conflicts"], 1, "국가↔조례 norm 충돌 1건: {st}");
    assert_eq!(st["quantity_conflicts"], 1, "국가↔조례 수치 충돌 1건: {st}");
    assert_eq!(st["resolved"], 0, "{st}");

    let conf = fs::read_to_string(out.join("conflicts.jsonl")).unwrap();
    let rows: Vec<Value> = conf
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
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
    // 위임 원자는 손으로 넣지 않고 생산자 `klaw_rec::text::deleg_atoms` 출력을 그대로 쓴다 (#93).
    let producer_deleg = klaw_rec::text::deleg_atoms(&["조례로 정하는 바에 따라"], &[]);
    assert_eq!(
        producer_deleg,
        vec!["위임:조례".to_string()],
        "생산자가 위임:조례 원자를 방출해야 한다"
    );
    let national = norm_row(
        "환경시험법",
        1,
        "N0001",
        "환경시험법",
        5000,
        "OBL",
        "장관",
        "허가",
        1,
        json!([]),
        json!([]),
        json!(producer_deleg),
        json!([]),
    );
    let seoul = norm_row(
        "환경시험법@서울특별시",
        5,
        "O0001",
        "서울특별시 환경시험 조례",
        3000,
        "PROH",
        "장관",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!(["법 제5조"]),
    );
    let lines = klaw_rec::shard_lines(&records(vec![national, seoul], vec![])).unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0].1, lines[1].1,
        "같은 base fam 그룹으로 한 샤드여야 한다"
    );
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
        "환경시험법@서울특별시",
        5,
        "O0001",
        "서울특별시 환경시험 조례",
        3000,
        "PERM",
        "장관",
        "허가",
        1,
        json!([["전원 동의", false]]),
        json!([]),
        json!([]),
        json!([]),
    );
    let busan = norm_row(
        "환경시험법@부산광역시",
        5,
        "O0002",
        "부산광역시 환경시험 조례",
        3000,
        "PROH",
        "장관",
        "허가",
        2,
        json!([]),
        json!(["전원 동의"]),
        json!([]),
        json!([]),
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
        "환경시험법@서울특별시",
        5,
        "O0003",
        "서울특별시 환경시험 조례",
        4000,
        "PROH",
        "장관",
        "허가",
        3,
        json!([]),
        json!(["전원 동의"]),
        json!([]),
        json!([]),
    );
    let shards2 = root.join("shards2");
    let out2 = root.join("out2");
    let lines2 = klaw_rec::shard_lines(&records(
        vec![
            norm_row(
                "환경시험법@서울특별시",
                5,
                "O0001",
                "서울특별시 환경시험 조례",
                3000,
                "PERM",
                "장관",
                "허가",
                1,
                json!([["전원 동의", false]]),
                json!([]),
                json!([]),
                json!([]),
            ),
            seoul2,
        ],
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
        "환경시험법",
        1,
        "N0001",
        "환경시험법",
        3000,
        "PERM",
        "장관",
        "허가",
        1,
        json!([["전원 동의", false]]),
        json!([]),
        json!([]),
        json!([]),
    );
    national["ext"] = json!(true);
    let seoul = norm_row(
        "환경시험법@서울특별시",
        5,
        "O0001",
        "서울특별시 환경시험 조례",
        3000,
        "PERM",
        "장관",
        "허가",
        2,
        json!([["전원 동의", false]]),
        json!([]),
        json!([]),
        json!([]),
    );
    let mut busan = norm_row(
        "환경시험법@부산광역시",
        5,
        "O0002",
        "부산광역시 환경시험 조례",
        3000,
        "PROH",
        "장관",
        "허가",
        3,
        json!([]),
        json!(["전원 동의"]),
        json!([]),
        json!([]),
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
    assert_eq!(
        st["resolved"], 0,
        "외부 맥락(ext=true) 쌍은 배타 해소를 내지 않는다: {st}"
    );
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
    let a = mk(
        "국립과천과학관",
        "A0001",
        "국립과천과학관 노사협의회 운영규정",
        2,
    );
    let b = mk(
        "국립식량과학원",
        "A0002",
        "국립식량과학원 노사협의회 규정",
        3,
    );
    let shards = root.join("shards");
    let out = root.join("out");
    let lines = klaw_rec::shard_lines(&records(vec![], vec![a.clone(), b])).unwrap();
    write_lines(&shards, &lines);
    run(&shards, &out, false);
    let st = stats(&out);
    assert_eq!(st["quantity_conflicts"], 0, "기관 간 행정규칙 오탐: {st}");

    // 대조 1: 같은 기관 규정끼리는 그대로 검사한다.
    let c = mk(
        "국립과천과학관",
        "A0003",
        "국립과천과학관 노사협의회 운영규정",
        3,
    );
    let shards2 = root.join("shards2");
    let out2 = root.join("out2");
    let lines2 = klaw_rec::shard_lines(&records(vec![], vec![a.clone(), c])).unwrap();
    write_lines(&shards2, &lines2);
    run(&shards2, &out2, false);
    assert_eq!(stats(&out2)["quantity_conflicts"], 1, "같은 기관 대조군");

    // 대조 2: 국가법령(@ 없음)↔행정규칙은 그대로 검사한다.
    let mut nat = qty_row(
        base,
        1,
        "N0001",
        "근로자참여 및 협력증진에 관한 법률",
        5000,
        3,
    );
    nat["subj"] = json!("중재위원회");
    nat["act"] = json!("노사대표");
    nat["kind"] = json!("인");
    let shards3 = root.join("shards3");
    let out3 = root.join("out3");
    let lines3 = klaw_rec::shard_lines(&records(vec![], vec![nat, a])).unwrap();
    write_lines(&shards3, &lines3);
    run(&shards3, &out3, false);
    assert_eq!(
        stats(&out3)["quantity_conflicts"],
        1,
        "국가법령↔행정규칙 대조군"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn level6_admin_rule_is_not_national_local_scope_102() {
    // verify#102: level 6 국가기관 운영규칙은 자치법규가 아니므로 국가-자치 충돌로 표시하지 않는다.
    let root = tmpdir("scope102");
    let shards = root.join("shards");
    let out = root.join("out");
    let national = norm_row(
        "과거사정리법",
        1,
        "N0001",
        "진실·화해를 위한 과거사정리 기본법",
        3000,
        "OBL",
        "위원장",
        "허가",
        1,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    let rule = norm_row(
        "과거사정리법@진실·화해를위한과거사정리위원회",
        6,
        "A0001",
        "진실·화해를 위한 과거사정리위원회 청문회 운영규칙",
        3000,
        "PROH",
        "위원장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    let lines = klaw_rec::shard_lines(&records(vec![national, rule], vec![])).unwrap();
    write_lines(&shards, &lines);
    run(&shards, &out, true);
    let conf = fs::read_to_string(out.join("conflicts.jsonl")).unwrap();
    let rows: Vec<Value> = conf
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 1, "{conf}");
    assert_ne!(
        rows[0]["scope"], "국가-자치 충돌",
        "level6 행정규칙 오표시: {conf}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn autonomous_rule_scope_and_admin_rule_name_validnb_104() {
    // verify#104 validNB-1·2 (INV-10 양성·음성 쌍):
    // 자치규칙(level 6, 법령명에 조례 없음, doc 없음)과의 충돌은 국가-자치 충돌로,
    // 법령명에 조례가 들어간 level 4 국가기관 행정규칙과의 충돌은 그렇게 표시하지 않는다.
    let run_scope = |tag: &str, lower: Value| -> String {
        let root = tmpdir(tag);
        let shards = root.join("shards");
        let out = root.join("out");
        let national = norm_row(
            "공유재산법",
            1,
            "N0001",
            "공유재산 및 물품 관리법",
            3000,
            "OBL",
            "시장",
            "허가",
            1,
            json!([]),
            json!([]),
            json!([]),
            json!([]),
        );
        let lines = klaw_rec::shard_lines(&records(vec![national, lower], vec![])).unwrap();
        write_lines(&shards, &lines);
        run(&shards, &out, true);
        let conf = fs::read_to_string(out.join("conflicts.jsonl")).unwrap();
        let rows: Vec<Value> = conf
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows.len(), 1, "{tag}: {conf}");
        let scope = rows[0]["scope"].as_str().unwrap().to_string();
        let _ = fs::remove_dir_all(&root);
        scope
    };
    // 양성: 자치규칙은 국가-자치 충돌
    let autonomous = norm_row(
        "공유재산법@성남시",
        6,
        "A0001",
        "성남시 공유재산 관리 규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(run_scope("scope104a", autonomous), "국가-자치 충돌");
    // 음성: 조례안 검토 지침(level 4 국가기관 행정규칙)은 국가-자치 충돌이 아니다
    let admin = norm_row(
        "공유재산법@행정안전부",
        4,
        "A0002",
        "조례안 검토 지침",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_ne!(run_scope("scope104b", admin), "국가-자치 충돌");
    // 2차 validNB-1 (M8 통합 고정): 조례시행규칙 접미 단독 분기 양성 및 level 4·무접미 음성 대조
    let suffix_only = norm_row(
        "공유재산법",
        6,
        "A0003",
        "공유재산 관리 조례 시행규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(run_scope("scope104c", suffix_only), "국가-자치 충돌");
    let suffix_level4 = norm_row(
        "공유재산법@행정안전부",
        4,
        "A0004",
        "공유재산 관리 조례 시행규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(run_scope("scope104d", suffix_level4), "상위법 충돌");
    let plain_no_org = norm_row(
        "공유재산법",
        6,
        "A0005",
        "공유재산 관리 규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(run_scope("scope104e", plain_no_org), "상위법 충돌");
    // 2차 validNB-1 (M10 통합 고정): 자치단체명 제목 접두 단독 분기 — 지자체 org 가 아닌
    // 국가기관 org·@ 없음 양성과, 제목 접두·지자체 기관 모두 없는 음성 대조.
    let title_prefix_agency_org = norm_row(
        "공유재산법@국토교통부",
        6,
        "A0006",
        "성남시 공유재산 관리 규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(
        run_scope("scope104f", title_prefix_agency_org),
        "국가-자치 충돌"
    );
    let title_prefix_no_org = norm_row(
        "공유재산법",
        6,
        "A0007",
        "성남시 공유재산 관리 규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(
        run_scope("scope104g", title_prefix_no_org),
        "국가-자치 충돌"
    );
    let plain_agency_org = norm_row(
        "공유재산법@국토교통부",
        6,
        "A0008",
        "공유재산 관리 규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(run_scope("scope104h", plain_agency_org), "상위법 충돌");
    // 3차 validNB-1·2 (띄어쓰기 strip_org·NON_AREA 및 붙여쓰기 2글자 접두 오탐/양성 통합 고정):
    let spaced_org_suf = norm_row(
        "공유재산법@교육부",
        6,
        "A0009",
        "경기도교육감 소속 지방공무원 인사규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(run_scope("scope104i", spaced_org_suf), "국가-자치 충돌");
    let spaced_non_area = norm_row(
        "공유재산법@국토교통부",
        6,
        "A0010",
        "도시철도 운전규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(run_scope("scope104j", spaced_non_area), "상위법 충돌");
    let compact_false_pos_gun = norm_row(
        "공유재산법@국방부",
        6,
        "A0011",
        "해군사관학교운영규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(run_scope("scope104k", compact_false_pos_gun), "상위법 충돌");
    let compact_false_pos_gu = norm_row(
        "공유재산법@국가유산청",
        6,
        "A0012",
        "반구대암각화보존규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(run_scope("scope104l", compact_false_pos_gu), "상위법 충돌");
    let compact_false_pos_do = norm_row(
        "공유재산법@법무부",
        6,
        "A0013",
        "교도관직무규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(run_scope("scope104m", compact_false_pos_do), "상위법 충돌");
    let compact_two_char_gu = norm_row(
        "공유재산법@국토교통부",
        6,
        "A0014",
        "중구공유재산관리규칙",
        3000,
        "PROH",
        "시장",
        "허가",
        2,
        json!([]),
        json!([]),
        json!([]),
        json!([]),
    );
    assert_eq!(
        run_scope("scope104n", compact_two_char_gu),
        "국가-자치 충돌"
    );
}

#[test]
fn org_trailing_space_same_org_quantity_conflict_validnb_104() {
    // verify#104 validNB-3 (INV-10 양성·음성 쌍): 기관명 뒤 공백 변형은 같은
    // 기관으로 보아 수치 충돌 검사를 유지하고, 다른 기관은 여전히 제외한다.
    let root = tmpdir("orgtrim104");
    let base = "근로자참여및협력증진에관한법률";
    let mk = |org: &str, law: &str, n: i64| {
        let mut r = qty_row(
            &format!("{base}@{org}"),
            4,
            law,
            "노사협의회 운영규정",
            5000,
            n,
        );
        r["subj"] = json!("중재위원회");
        r["act"] = json!("노사대표");
        r["kind"] = json!("인");
        r
    };
    // 양성: 뒤 공백만 다른 같은 기관끼리는 충돌 1건
    let a = mk("국립과천과학관", "A0001", 2);
    let b = mk("국립과천과학관 ", "A0002", 3);
    let shards = root.join("shards");
    let out = root.join("out");
    let lines = klaw_rec::shard_lines(&records(vec![], vec![a.clone(), b])).unwrap();
    write_lines(&shards, &lines);
    run(&shards, &out, false);
    assert_eq!(
        stats(&out)["quantity_conflicts"],
        1,
        "뒤 공백 같은 기관 대조군"
    );
    // 음성: trim 뒤에도 다른 기관이면 제외 0건
    let c = mk("국립식량과학원 ", "A0003", 3);
    let shards2 = root.join("shards2");
    let out2 = root.join("out2");
    let lines2 = klaw_rec::shard_lines(&records(vec![], vec![a, c])).unwrap();
    write_lines(&shards2, &lines2);
    run(&shards2, &out2, false);
    assert_eq!(
        stats(&out2)["quantity_conflicts"],
        0,
        "다른 기관 제외 대조군"
    );
    let _ = fs::remove_dir_all(&root);
}

fn def_row(
    fam: &str,
    term: &str,
    scope: &str,
    scope_key: &str,
    law: &str,
    law_name: &str,
    art: i64,
    body: &str,
    ext: bool,
    ordinance: bool,
) -> Value {
    let mut o = json!({
        "fam": fam, "term": term, "scope": scope, "scope_key": scope_key,
        "law": law, "law_name": law_name, "art": art, "para": 1, "item": 1000,
        "body": body,
        "text": format!("\"{term}\"란 {body}을 말한다."),
        "ext": ext
    });
    if ordinance {
        o["ordinance"] = json!(true);
    }
    o
}

fn dl_row(
    fam: &str,
    law: &str,
    law_name: &str,
    art: i64,
    e_from: &str,
    e_to: &str,
    w: i64,
    ext: bool,
    ordinance: bool,
) -> Value {
    let mut o = json!({
        "fam": fam, "law": law, "law_name": law_name,
        "art": art, "para": 1, "item": 0, "ext": ext,
        "e_from": e_from, "e_to": e_to, "w": w,
        "text": format!("{e_from}부터 {e_to}까지 {w}일.")
    });
    if ordinance {
        o["ordinance"] = json!(true);
    }
    o
}

fn records_def_dl(defs: Vec<Value>, dls: Vec<Value>) -> klaw_rec::rec::Records {
    klaw_rec::rec::Records {
        norms: vec![],
        qtys: vec![],
        defs,
        typing: vec![],
        dls,
        qty_dropped: 0,
        local_reserve: Default::default(),
    }
}

#[test]
fn producer_def_and_dl_shards_group_national_and_ordinance_and_skip_cross_org_m1() {
    let root = tmpdir("def_dl_m1");

    // 1) 양성(INV-10): 생산자 shard_lines 를 거쳐 국가법령↔서울 조례 정의·기한이 같은 샤드로 모이고
    //    충돌이 검출되며, 국가법령과 일치하는 부산 조례 정의는 충돌로 나오지 않는다.
    //    또한 입력 순서(국가→조례 vs 조례→국가)를 뒤집어도 산출물 바이트가 동일해야 한다(INV-06).
    let nat_rec = records_def_dl(
        vec![def_row(
            "임기시험법",
            "공직자",
            "법",
            "",
            "N0001",
            "임기시험법",
            2000,
            "중앙행정기관 소속 정규직 공무원 전원",
            false,
            false,
        )],
        vec![dl_row(
            "임기시험법",
            "N0001",
            "임기시험법",
            3000,
            "신청",
            "통보",
            -10,
            false,
            false,
        )],
    );
    let seoul_rec = records_def_dl(
        vec![def_row(
            "임기시험법@서울특별시",
            "공직자",
            "조례",
            "",
            "O0001",
            "서울특별시 임기시험 조례",
            2000,
            "민간 위탁 자문위원 및 외부 명예직 위촉자",
            false,
            true,
        )],
        vec![dl_row(
            "임기시험법@서울특별시",
            "O0001",
            "서울특별시 임기시험 조례",
            4000,
            "통보",
            "신청",
            5,
            false,
            true,
        )],
    );
    let busan_same_def = records_def_dl(
        vec![def_row(
            "임기시험법@부산광역시",
            "공직자",
            "조례",
            "",
            "O0002",
            "부산광역시 임기시험 조례",
            2000,
            "중앙행정기관 소속 정규직 공무원 전원",
            false,
            true,
        )],
        vec![],
    );

    let nl = klaw_rec::shard_lines(&nat_rec).unwrap();
    let sl = klaw_rec::shard_lines(&seoul_rec).unwrap();
    let bl = klaw_rec::shard_lines(&busan_same_def).unwrap();
    assert_eq!(nl[0].1, sl[0].1, "국가↔조례 def 샤드 번호 일치");
    assert_eq!(nl[0].1, bl[0].1, "부산 조례 def 샤드 번호 일치");
    assert_eq!(nl[1].1, sl[1].1, "국가↔조례 dl 샤드 번호 일치");

    let shards_fwd = root.join("shards_fwd");
    let out_fwd = root.join("out_fwd");
    write_lines(&shards_fwd, &nl);
    write_lines(&shards_fwd, &sl);
    write_lines(&shards_fwd, &bl);
    run(&shards_fwd, &out_fwd, false);

    let shards_rev = root.join("shards_rev");
    let out_rev = root.join("out_rev");
    write_lines(&shards_rev, &bl);
    write_lines(&shards_rev, &sl);
    write_lines(&shards_rev, &nl);
    run(&shards_rev, &out_rev, false);

    let st_fwd = stats(&out_fwd);
    assert_eq!(
        st_fwd["definition_conflicts"], 1,
        "국가↔서울 정의 불일치 1건만: {st_fwd}"
    );
    assert_eq!(
        st_fwd["farkas_conflicts"], 1,
        "국가↔서울 기한 모순 1건만: {st_fwd}"
    );

    let dconf_fwd = fs::read_to_string(out_fwd.join("definition_conflicts.jsonl")).unwrap();
    let dconf_rev = fs::read_to_string(out_rev.join("definition_conflicts.jsonl")).unwrap();
    assert_eq!(
        dconf_fwd, dconf_rev,
        "입력 순서 역전 시에도 정의 불일치 산출물 바이트 동치"
    );
    let drow: Value = serde_json::from_str(dconf_fwd.lines().next().unwrap()).unwrap();
    assert_eq!(drow["family"], "임기시험법@서울특별시");
    assert_eq!(
        drow["variants"].as_array().unwrap().len(),
        2,
        "부산 변형이 섞이지 않아야 함: {drow}"
    );

    let fconf_fwd = fs::read_to_string(out_fwd.join("farkas_conflicts.jsonl")).unwrap();
    let fconf_rev = fs::read_to_string(out_rev.join("farkas_conflicts.jsonl")).unwrap();
    assert_eq!(
        fconf_fwd, fconf_rev,
        "입력 순서 역전 시에도 기한 모순 산출물 바이트 동치"
    );
    let frow: Value = serde_json::from_str(fconf_fwd.lines().next().unwrap()).unwrap();
    assert_eq!(frow["fam"], "임기시험법@서울특별시");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn cross_org_ordinance_def_and_dl_pairs_and_three_way_cycles_are_skipped_m1() {
    let root = tmpdir("def_dl_cross_skip");

    // 2) 음성 1(타 지자체 쌍 skip): 국가법령 없이 서울 조례와 부산 조례가 서로 다른 정의·상반된 기한을 가져도
    //    서로를 구속하지 않으므로 definition_conflicts=0, farkas_conflicts=0 이어야 한다.
    //    음성 2(3-간선 혼합 순환 skip): 국가(A->B, -10) + 서울(B->C, +3) + 부산(C->A, +3) 은
    //    단일 관할권에서 동시에 성립할 수 없으므로 farkas_conflicts=0 이어야 한다.
    let cross_lines = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법@서울특별시",
                "공직자",
                "조례",
                "",
                "O0001",
                "서울특별시 임기시험 조례",
                2000,
                "서울특별시 산하 지방공기업 임직원 전원",
                false,
                true,
            ),
            def_row(
                "임기시험법@부산광역시",
                "공직자",
                "조례",
                "",
                "O0002",
                "부산광역시 임기시험 조례",
                2000,
                "부산광역시 민간 자문위원 및 외부 전문가",
                false,
                true,
            ),
            // 지역 범위(조 단위) 조례 정의는 국가법령 전역 정의와도 격리 유지
            def_row(
                "지역범위법",
                "시설",
                "법",
                "",
                "N0010",
                "지역범위법",
                2000,
                "국가 기간 전력망 설비 전체",
                false,
                false,
            ),
            def_row(
                "지역범위법@서울특별시",
                "시설",
                "조",
                "O0010:5000:0",
                "O0010",
                "서울특별시 지역범위 조례",
                5000,
                "자치구 주민 문화체육 편의 공간",
                false,
                true,
            ),
        ],
        vec![
            // 서울↔부산 2-간선 교차 순환 (-10 + 5 = -5 < 0 이지만 이종 지자체)
            dl_row(
                "임기시험법@서울특별시",
                "O0001",
                "서울 조례",
                3000,
                "신청",
                "통보",
                -10,
                false,
                true,
            ),
            dl_row(
                "임기시험법@부산광역시",
                "O0002",
                "부산 조례",
                3000,
                "통보",
                "신청",
                5,
                false,
                true,
            ),
            // 국가 + 서울 + 부산 3-간선 혼합 순환 (-10 + 3 + 3 = -4 < 0 이지만 서울·부산 동시 적용 불가)
            dl_row(
                "임기시험법",
                "N0001",
                "임기시험법",
                6000,
                "접수",
                "심의",
                -10,
                false,
                false,
            ),
            dl_row(
                "임기시험법@서울특별시",
                "O0001",
                "서울 조례",
                6000,
                "심의",
                "공고",
                3,
                false,
                true,
            ),
            dl_row(
                "임기시험법@부산광역시",
                "O0002",
                "부산 조례",
                6000,
                "공고",
                "접수",
                3,
                false,
                true,
            ),
        ],
    ))
    .unwrap();

    let shards1 = root.join("shards1");
    let out1 = root.join("out1");
    write_lines(&shards1, &cross_lines);
    run(&shards1, &out1, false);
    let st1 = stats(&out1);
    assert_eq!(
        st1["definition_conflicts"], 0,
        "타 지자체 정의 쌍 및 지역 범위 정의는 0건: {st1}"
    );
    assert_eq!(
        st1["farkas_conflicts"], 0,
        "타 지자체 2간선·3간선 혼합 기한 순환은 0건: {st1}"
    );

    // 3) 양성 대조 + 타 지자체 비혼입 + 순수 국가 순환 미복제:
    //    - 같은 서울 지자체 안의 두 조례가 충돌할 때 같은 그룹의 부산 조례는 서울 variants 에 끼지 않는다.
    //    - 순수 국가법령 내부 기한 순환(개시<->승인)이 있을 때 무관한 서울/부산 조례 간선이 같은 그룹에 있어도
    //      순수 국가 기한 순환은 fam="임기시험법" 으로 정확히 1건만 방출된다.
    let same_org_and_nat_lines = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법@서울특별시",
                "전담기구",
                "조례",
                "",
                "O0001",
                "서울 제1조례",
                2000,
                "본청 기획조정실 산하 상설 행정과",
                false,
                true,
            ),
            def_row(
                "임기시험법@서울특별시",
                "전담기구",
                "조례",
                "",
                "O0003",
                "서울 제2조례",
                2000,
                "외부 민간 위탁 출연 연구원 센터",
                false,
                true,
            ),
            def_row(
                "임기시험법@부산광역시",
                "전담기구",
                "조례",
                "",
                "O0002",
                "부산 조례",
                2000,
                "부산항만 물류 진흥 특별 위원회",
                false,
                true,
            ),
        ],
        vec![
            dl_row(
                "임기시험법",
                "N0001",
                "임기시험법",
                1000,
                "개시",
                "승인",
                -10,
                false,
                false,
            ),
            dl_row(
                "임기시험법",
                "N0001",
                "임기시험법",
                2000,
                "승인",
                "개시",
                4,
                false,
                false,
            ),
            dl_row(
                "임기시험법@서울특별시",
                "O0001",
                "서울 조례",
                3000,
                "점검",
                "보고",
                7,
                false,
                true,
            ),
            dl_row(
                "임기시험법@부산광역시",
                "O0002",
                "부산 조례",
                3000,
                "점검",
                "보고",
                9,
                false,
                true,
            ),
        ],
    ))
    .unwrap();

    let shards2 = root.join("shards2");
    let out2 = root.join("out2");
    write_lines(&shards2, &same_org_and_nat_lines);
    run(&shards2, &out2, false);
    let st2 = stats(&out2);
    assert_eq!(
        st2["definition_conflicts"], 1,
        "같은 지자체(서울) 정의 불일치 1건: {st2}"
    );
    assert_eq!(
        st2["farkas_conflicts"], 1,
        "순수 국가 기한 순환 1건(지자체 중복 복제 없음): {st2}"
    );

    let dconf2 = fs::read_to_string(out2.join("definition_conflicts.jsonl")).unwrap();
    let drow2: Value = serde_json::from_str(dconf2.lines().next().unwrap()).unwrap();
    assert_eq!(drow2["family"], "임기시험법@서울특별시");
    assert_eq!(
        drow2["variants"].as_array().unwrap().len(),
        2,
        "부산 조례 미혼입: {drow2}"
    );
    assert!(
        !dconf2.contains("부산"),
        "서울 충돌 카드에 부산 출처가 섞이면 안 됨: {dconf2}"
    );

    let fconf2 = fs::read_to_string(out2.join("farkas_conflicts.jsonl")).unwrap();
    let frow2: Value = serde_json::from_str(fconf2.lines().next().unwrap()).unwrap();
    assert_eq!(frow2["fam"], "임기시험법");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn def_national_conflict_with_matching_ext_ordinance_is_not_duplicated_m1() {
    let root = tmpdir("def_nat_conflict_ext");

    // INV-10 양성: 국가법령 두 정의가 이미 불일치(A vs B, definition_conflicts=1)이고
    // 서울 조례 정의가 A와 같되 외부 맥락(ext=true)으로만 기존 국가 군집에 얹히면
    // 국가 단독 카드 1건 외에 관할 카드(임기시험법@서울특별시)를 중복 방출하지 않는다.
    let lines = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법",
                "공직자",
                "법",
                "",
                "N0001",
                "임기시험법",
                2000,
                "중앙행정기관 소속 정규직 공무원 전원",
                false,
                false,
            ),
            def_row(
                "임기시험법",
                "공직자",
                "법",
                "",
                "N0001",
                "임기시험법",
                3000,
                "지방자치단체 소속 공무원 전원",
                false,
                false,
            ),
            def_row(
                "임기시험법@서울특별시",
                "공직자",
                "조례",
                "",
                "O0001",
                "서울특별시 임기시험 조례",
                2000,
                "중앙행정기관 소속 정규직 공무원 전원",
                true,
                true,
            ),
        ],
        vec![],
    ))
    .unwrap();
    let shards1 = root.join("shards1");
    let out1 = root.join("out1");
    write_lines(&shards1, &lines);
    run(&shards1, &out1, false);

    let st1 = stats(&out1);
    assert_eq!(
        st1["definition_conflicts"], 1,
        "국가 카드 1건만(서울 중복 없음): {st1}"
    );
    let dconf1 = fs::read_to_string(out1.join("definition_conflicts.jsonl")).unwrap();
    let drow1: Value = serde_json::from_str(dconf1.lines().next().unwrap()).unwrap();
    assert_eq!(drow1["family"], "임기시험법", "{dconf1}");
    assert!(
        !dconf1.contains("서울특별시"),
        "중복 관할 카드가 나오면 안 된다: {dconf1}"
    );

    // INV-10 음성 대조: 같은 국가 불일치에 서울 조례가 기존 국가 군집에 없는 새 변형(ext=true)을
    // 보태면 그 변형은 국가 단독 검사가 보지 못한 것이므로 관할 카드가 방출돼야 한다(2건).
    let lines2 = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법",
                "공직자",
                "법",
                "",
                "N0001",
                "임기시험법",
                2000,
                "중앙행정기관 소속 정규직 공무원 전원",
                false,
                false,
            ),
            def_row(
                "임기시험법",
                "공직자",
                "법",
                "",
                "N0001",
                "임기시험법",
                3000,
                "지방자치단체 소속 공무원 전원",
                false,
                false,
            ),
            def_row(
                "임기시험법@서울특별시",
                "공직자",
                "조례",
                "",
                "O0001",
                "서울특별시 임기시험 조례",
                2000,
                "중앙행정기관 소속 정규직 공무원 전원",
                true,
                true,
            ),
            def_row(
                "임기시험법@서울특별시",
                "공직자",
                "조례",
                "",
                "O0001",
                "서울특별시 임기시험 조례",
                4000,
                "임기제 공무원 및 무기계약직 근로자 전원",
                true,
                true,
            ),
        ],
        vec![],
    ))
    .unwrap();
    let shards2 = root.join("shards2");
    let out2 = root.join("out2");
    write_lines(&shards2, &lines2);
    run(&shards2, &out2, false);

    let st2 = stats(&out2);
    assert_eq!(
        st2["definition_conflicts"], 2,
        "새 변형이면 관할 카드도 방출: {st2}"
    );
    let dconf2 = fs::read_to_string(out2.join("definition_conflicts.jsonl")).unwrap();
    let fams: BTreeSet<String> = dconf2
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["family"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert!(
        fams.contains("임기시험법") && fams.contains("임기시험법@서울특별시"),
        "{fams:?}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn def_national_conflict_restated_by_non_ext_ordinance_is_not_duplicated_m1() {
    let root = tmpdir("def_nat_conflict_restate");

    // INV-10 양성: 국가법령 A vs B 불일치에 서울 조례가 A와 같은 비외부(ext=false) 정의를 가져도
    // 새 변형을 보태지 않는 재진술이므로 국가 단독 카드 1건만 방출한다.
    let lines = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법",
                "공직자",
                "법",
                "",
                "N0001",
                "임기시험법",
                2000,
                "중앙행정기관 소속 정규직 공무원 전원",
                false,
                false,
            ),
            def_row(
                "임기시험법",
                "공직자",
                "법",
                "",
                "N0001",
                "임기시험법",
                3000,
                "지방자치단체 소속 공무원 전원",
                false,
                false,
            ),
            def_row(
                "임기시험법@서울특별시",
                "공직자",
                "조례",
                "",
                "O0001",
                "서울특별시 임기시험 조례",
                2000,
                "중앙행정기관 소속 정규직 공무원 전원",
                false,
                true,
            ),
        ],
        vec![],
    ))
    .unwrap();
    let shards1 = root.join("shards1");
    let out1 = root.join("out1");
    write_lines(&shards1, &lines);
    run(&shards1, &out1, false);

    let st1 = stats(&out1);
    assert_eq!(
        st1["definition_conflicts"], 1,
        "국가 카드 1건만(서울 재진술 중복 없음): {st1}"
    );
    let dconf1 = fs::read_to_string(out1.join("definition_conflicts.jsonl")).unwrap();
    let drow1: Value = serde_json::from_str(dconf1.lines().next().unwrap()).unwrap();
    assert_eq!(drow1["family"], "임기시험법", "{dconf1}");
    assert_eq!(drow1["variants"].as_array().unwrap().len(), 2, "{dconf1}");
    assert!(
        !dconf1.contains("서울특별시"),
        "재진술 관할 카드가 나오면 안 된다: {dconf1}"
    );

    // INV-10 음성 대조: 서울 조례가 A를 재진술하면서 새 변형 C도 함께 가지면(3군집 > 국가 2군집)
    // 국가 카드 + 관할 카드(서울 변형 포함) 2건이 돼야 한다.
    let lines2 = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법",
                "공직자",
                "법",
                "",
                "N0001",
                "임기시험법",
                2000,
                "중앙행정기관 소속 정규직 공무원 전원",
                false,
                false,
            ),
            def_row(
                "임기시험법",
                "공직자",
                "법",
                "",
                "N0001",
                "임기시험법",
                3000,
                "지방자치단체 소속 공무원 전원",
                false,
                false,
            ),
            def_row(
                "임기시험법@서울특별시",
                "공직자",
                "조례",
                "",
                "O0001",
                "서울특별시 임기시험 조례",
                2000,
                "중앙행정기관 소속 정규직 공무원 전원",
                false,
                true,
            ),
            def_row(
                "임기시험법@서울특별시",
                "공직자",
                "조례",
                "",
                "O0001",
                "서울특별시 임기시험 조례",
                4000,
                "임기제 공무원 및 무기계약직 근로자 전원",
                false,
                true,
            ),
        ],
        vec![],
    ))
    .unwrap();
    let shards2 = root.join("shards2");
    let out2 = root.join("out2");
    write_lines(&shards2, &lines2);
    run(&shards2, &out2, false);

    let st2 = stats(&out2);
    assert_eq!(
        st2["definition_conflicts"], 2,
        "새 변형이면 관할 카드도 방출: {st2}"
    );
    let dconf2 = fs::read_to_string(out2.join("definition_conflicts.jsonl")).unwrap();
    let seoul_card: Value = dconf2
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|r| r["family"] == "임기시험법@서울특별시")
        .unwrap_or_else(|| panic!("서울 관할 카드가 없다: {dconf2}"));
    assert_eq!(
        seoul_card["variants"].as_array().unwrap().len(),
        3,
        "{seoul_card}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dl_national_cycle_restated_by_non_ext_ordinance_edge_is_not_duplicated_m1() {
    let root = tmpdir("dl_nat_cycle_restate");

    // INV-10 양성: 국가법령 순환(신청→통보 -10, 통보→신청 +5)이 이미 방출되는데 서울 조례가
    // 같은 간선(통보→신청 +5)을 비외부(ext=false)로 재진술하면 국가 카드 1건만 방출한다.
    let lines = klaw_rec::shard_lines(&records_def_dl(
        vec![],
        vec![
            dl_row(
                "임기시험법",
                "N0001",
                "임기시험법",
                3000,
                "신청",
                "통보",
                -10,
                false,
                false,
            ),
            dl_row(
                "임기시험법",
                "N0001",
                "임기시험법",
                4000,
                "통보",
                "신청",
                5,
                false,
                false,
            ),
            dl_row(
                "임기시험법@서울특별시",
                "O0001",
                "서울특별시 임기시험 조례",
                4000,
                "통보",
                "신청",
                5,
                false,
                true,
            ),
        ],
    ))
    .unwrap();
    let shards1 = root.join("shards1");
    let out1 = root.join("out1");
    write_lines(&shards1, &lines);
    run(&shards1, &out1, false);

    let st1 = stats(&out1);
    assert_eq!(
        st1["farkas_conflicts"], 1,
        "국가 순환 카드 1건만(서울 재진술 중복 없음): {st1}"
    );
    let fconf1 = fs::read_to_string(out1.join("farkas_conflicts.jsonl")).unwrap();
    let frow1: Value = serde_json::from_str(fconf1.lines().next().unwrap()).unwrap();
    assert_eq!(frow1["fam"], "임기시험법", "{fconf1}");
    assert!(
        !fconf1.contains("서울특별시"),
        "재진술 관할 카드가 나오면 안 된다: {fconf1}"
    );

    // INV-10 음성 대조: 서울 조례가 국가 간선과 다른 가중치(+3)의 새 간선을 보태면
    // 국가 순환 1건 + 서울 관할 새 순환 1건(간선 -10 +3 = -7 < 0)으로 2건이 돼야 한다.
    let lines2 = klaw_rec::shard_lines(&records_def_dl(
        vec![],
        vec![
            dl_row(
                "임기시험법",
                "N0001",
                "임기시험법",
                3000,
                "신청",
                "통보",
                -10,
                false,
                false,
            ),
            dl_row(
                "임기시험법",
                "N0001",
                "임기시험법",
                4000,
                "통보",
                "신청",
                5,
                false,
                false,
            ),
            dl_row(
                "임기시험법@서울특별시",
                "O0001",
                "서울특별시 임기시험 조례",
                4000,
                "통보",
                "신청",
                3,
                false,
                true,
            ),
        ],
    ))
    .unwrap();
    let shards2 = root.join("shards2");
    let out2 = root.join("out2");
    write_lines(&shards2, &lines2);
    run(&shards2, &out2, false);

    let st2 = stats(&out2);
    assert_eq!(
        st2["farkas_conflicts"], 2,
        "국가 순환 + 서울 새 간선 순환: {st2}"
    );
    let fconf2 = fs::read_to_string(out2.join("farkas_conflicts.jsonl")).unwrap();
    assert!(
        fconf2.contains("임기시험법@서울특별시"),
        "서울 관할 카드가 있어야 한다: {fconf2}"
    );
    let seoul_card: Value = fconf2
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|r| r["fam"] == "임기시험법@서울특별시")
        .unwrap_or_else(|| panic!("서울 관할 카드가 없다: {fconf2}"));
    assert!(
        seoul_card.to_string().contains("서울특별시 임기시험 조례"),
        "{seoul_card}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn def_ext_only_national_cluster_joined_by_non_ext_ordinance_emits_jurisdiction_card_m1() {
    let root = tmpdir("def_ext_only_nat_join");

    // INV-10 과잉억제 가드 고정: 국가법령 A(ext=true 군집) vs B(ext=false) 불일치에 서울 조례가
    // A와 같은 비외부(ext=false) 정의를 보태면, A 군집에는 비외부 국가 정의가 없어 서울 정의가
    // 그 군집의 첫 비외부 출처가 된다. 재진술 억제(org_restates_only)의 has_nat_non_ext 조건이
    // 빠지면 이 관할 카드가 국가 카드에 묻혀 사라지므로 국가+서울 2건을 고정한다.
    let lines = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법",
                "공직자",
                "법",
                "",
                "N0001",
                "임기시험법",
                2000,
                "중앙행정기관 소속 정규직 공무원 전원",
                true,
                false,
            ),
            def_row(
                "임기시험법",
                "공직자",
                "법",
                "",
                "N0001",
                "임기시험법",
                3000,
                "지방자치단체 소속 공무원 전원",
                false,
                false,
            ),
            def_row(
                "임기시험법@서울특별시",
                "공직자",
                "조례",
                "",
                "O0001",
                "서울특별시 임기시험 조례",
                2000,
                "중앙행정기관 소속 정규직 공무원 전원",
                false,
                true,
            ),
        ],
        vec![],
    ))
    .unwrap();
    let shards = root.join("shards");
    let out = root.join("out");
    write_lines(&shards, &lines);
    run(&shards, &out, false);

    let st = stats(&out);
    assert_eq!(
        st["definition_conflicts"], 2,
        "국가 카드 + 서울 관할 카드: {st}"
    );
    let dconf = fs::read_to_string(out.join("definition_conflicts.jsonl")).unwrap();
    let fams: BTreeSet<String> = dconf
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["family"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert!(
        fams.contains("임기시험법") && fams.contains("임기시험법@서울특별시"),
        "{fams:?}"
    );
    let seoul_card: Value = dconf
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|r| r["family"] == "임기시험법@서울특별시")
        .unwrap_or_else(|| panic!("서울 관할 카드가 없다: {dconf}"));
    assert_eq!(
        seoul_card["variants"].as_array().unwrap().len(),
        2,
        "{seoul_card}"
    );
    assert!(
        seoul_card.to_string().contains("서울특별시 임기시험 조례"),
        "{seoul_card}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dl_ext_only_national_edge_restated_by_non_ext_ordinance_emits_jurisdiction_card_m1() {
    let root = tmpdir("dl_ext_only_nat_restate");

    // INV-10 과잉억제 가드 고정: 국가법령 순환 간선 중 통보→신청 +5 가 ext=true 출처뿐이고
    // 서울 조례가 같은 간선을 비외부(ext=false)로 재진술하면, 그 간선의 첫 비외부 출처는 서울이다.
    // 재진술 억제(org_restates_only)의 edge_nat_non_ext 조건이 빠지면 서울 관할 카드가
    // 국가 순환 카드에 묻혀 사라지므로 국가+서울 2건을 고정한다.
    let lines = klaw_rec::shard_lines(&records_def_dl(
        vec![],
        vec![
            dl_row(
                "임기시험법",
                "N0001",
                "임기시험법",
                3000,
                "신청",
                "통보",
                -10,
                false,
                false,
            ),
            dl_row(
                "임기시험법",
                "N0001",
                "임기시험법",
                4000,
                "통보",
                "신청",
                5,
                true,
                false,
            ),
            dl_row(
                "임기시험법@서울특별시",
                "O0001",
                "서울특별시 임기시험 조례",
                4000,
                "통보",
                "신청",
                5,
                false,
                true,
            ),
        ],
    ))
    .unwrap();
    let shards = root.join("shards");
    let out = root.join("out");
    write_lines(&shards, &lines);
    run(&shards, &out, false);

    let st = stats(&out);
    assert_eq!(
        st["farkas_conflicts"], 2,
        "국가 순환 + 서울 관할 순환: {st}"
    );
    let fconf = fs::read_to_string(out.join("farkas_conflicts.jsonl")).unwrap();
    let fams: BTreeSet<String> = fconf
        .lines()
        .map(|l| {
            serde_json::from_str::<Value>(l).unwrap()["fam"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect();
    assert!(
        fams.contains("임기시험법") && fams.contains("임기시험법@서울특별시"),
        "{fams:?}"
    );
    let seoul_card: Value = fconf
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|r| r["fam"] == "임기시험법@서울특별시")
        .unwrap_or_else(|| panic!("서울 관할 카드가 없다: {fconf}"));
    assert!(
        seoul_card.to_string().contains("서울특별시 임기시험 조례"),
        "{seoul_card}"
    );

    let _ = fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------------------
// 실제 생산자 모양 회귀 (verify#3 M1, 행정규칙 격리 유지·자치법규만 접기):
// - 행정규칙 `부모법률명@부처`는 자치법규가 아니므로 `@기관` 격리를 유지한다(음성).
// - 자치법규 `조례명@지자체`만 base fam 으로 접혀 같은 지자체 안에서 비교되고,
//   다른 지자체는 섞이지 않는다(양성).
// ---------------------------------------------------------------------------

const BUPYEONG_LAW: &str = "부패방지및국민권익위원회의설치와운영에관한법률";
const BUPYEONG_NAME: &str = "부패방지 및 국민권익위원회의 설치와 운영에 관한 법률";
const GOSEONG_FAM: &str = "고성군건축조례@경상남도 고성군";

fn shaped_def_row(
    fam: &str,
    term: &str,
    scope: &str,
    law: &str,
    law_name: &str,
    art: i64,
    body: &str,
    ordinance: bool,
) -> Value {
    let mut o = json!({
        "fam": fam, "term": term, "scope": scope, "scope_key": "",
        "law": law, "law_name": law_name, "art": art, "para": 1, "item": 1000,
        "body": body,
        "text": format!("\"{term}\"란 {body}을 말한다."),
        "ext": false
    });
    if ordinance {
        o["ordinance"] = json!(true);
    }
    o
}

fn shaped_dl_row(
    fam: &str,
    law: &str,
    law_name: &str,
    art: i64,
    e_from: &str,
    e_to: &str,
    w: i64,
    ordinance: bool,
) -> Value {
    let mut o = json!({
        "fam": fam, "law": law, "law_name": law_name, "art": art, "para": 1, "item": 0,
        "ext": false, "e_from": e_from, "e_to": e_to, "w": w,
        "text": format!("{e_from}부터 {e_to}까지 {w}일.")
    });
    if ordinance {
        o["ordinance"] = json!(true);
    }
    o
}

#[test]
fn admin_rule_parent_law_fam_at_ministry_stays_isolated_from_national_law_m1() {
    let root = tmpdir("admin_rule_isolated");

    // 음성(실제 모양): 행정규칙은 `부모법률명@부처` fam 을 쓰지만 자치법규가 아니므로
    // `@재외동포청` 격리를 풀면 안 된다. 국가법령 정의·기한과 부처 지침이 섞이면 오탐 카드가 생긴다.
    let nat_rec = records_def_dl(
        vec![shaped_def_row(
            BUPYEONG_LAW,
            "부패행위",
            "법",
            "N0001",
            BUPYEONG_NAME,
            2000,
            "뇌물을 수수·요구 또는 약속하는 행위",
            false,
        )],
        vec![
            shaped_dl_row(
                BUPYEONG_LAW,
                "N0001",
                BUPYEONG_NAME,
                3000,
                "신청",
                "통보",
                -10,
                false,
            ),
            shaped_dl_row(
                BUPYEONG_LAW,
                "N0001",
                BUPYEONG_NAME,
                4000,
                "통보",
                "신청",
                5,
                false,
            ),
        ],
    );
    let admin_fam = format!("{BUPYEONG_LAW}@재외동포청");
    let admin_name = "부패방지 및 국민권익위원회의 설치와 운영에 관한 법률 운영지침";
    let admin_rec = records_def_dl(
        vec![shaped_def_row(
            &admin_fam,
            "부패행위",
            "법",
            "ADM1",
            admin_name,
            2000,
            "법 제2조제4호의 어느 하나에 해당하는 행위",
            false,
        )],
        vec![shaped_dl_row(
            &admin_fam, "ADM1", admin_name, 4000, "통보", "신청", 3, false,
        )],
    );

    let nl = klaw_rec::shard_lines(&nat_rec).unwrap();
    let al = klaw_rec::shard_lines(&admin_rec).unwrap();
    // 생산자: 행정규칙 def·dl 레코드는 접히지 않고 원본 fam(`…@재외동포청`) 샤드로 간다.
    assert_ne!(
        nl[0].1, al[0].1,
        "행정규칙 def 샤드가 국가법령과 갈라져야 한다"
    );
    assert_ne!(
        nl[1].1, al[1].1,
        "행정규칙 dl 샤드가 국가법령과 갈라져야 한다"
    );
    assert_eq!(
        al[0].1,
        klaw_rec::shard_of(&format!("{admin_fam}|부패행위"))
    );
    assert_eq!(al[1].1, klaw_rec::shard_of(&admin_fam));

    let shards = root.join("shards");
    let out = root.join("out");
    write_lines(&shards, &nl);
    write_lines(&shards, &al);
    run(&shards, &out, false);
    let st = stats(&out);
    assert_eq!(
        st["definition_conflicts"], 0,
        "국가법령↔부처 지침 정의 카드가 나오면 안 된다: {st}"
    );
    assert_eq!(st["farkas_conflicts"], 1, "국가 기한 순환 1건만: {st}");
    let fconf = fs::read_to_string(out.join("farkas_conflicts.jsonl")).unwrap();
    assert_eq!(fconf.lines().count(), 1, "{fconf}");
    let frow: Value = serde_json::from_str(fconf.lines().next().unwrap()).unwrap();
    assert_eq!(
        frow["fam"], BUPYEONG_LAW,
        "부처 지침 카드가 나오면 안 된다: {fconf}"
    );
    assert!(!fconf.contains("재외동포청"), "{fconf}");

    // 소비자 그룹 열쇠도 갈라야 한다: 같은 샤드 번호(0)로 합쳐 써도 결과가 같아야 한다.
    let merged_shards = root.join("merged_shards");
    let merged_out = root.join("merged_out");
    let flat: Vec<(&'static str, u32, Vec<u8>)> = nl
        .into_iter()
        .chain(al)
        .map(|(k, _, b)| (k, 0u32, b))
        .collect();
    write_lines(&merged_shards, &flat);
    run(&merged_shards, &merged_out, false);
    let st2 = stats(&merged_out);
    assert_eq!(
        st2["definition_conflicts"], 0,
        "그룹 열쇠가 갈라져야 한다: {st2}"
    );
    assert_eq!(
        st2["farkas_conflicts"], 1,
        "그룹 열쇠가 갈라져야 한다: {st2}"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn real_ordinance_shape_folds_by_base_fam_and_skips_cross_org_m1() {
    let root = tmpdir("real_ordinance_shape");

    // 양성(실제 모양): 자치법규 `고성군건축조례@경상남도 고성군` 은 `ordinance: true` 표지로
    // base fam `고성군건축조례` 로 접힌다. 같은 지자체 조례 안 정의 불일치·기한 순환은 검출되고,
    // 다른 지자체(`@경상남도 창녕군`) 레코드는 섞이지 않는다.
    // 국가법령 `건축법` 은 base fam 이 달라(조례 자기 이름) 그룹이 합쳐지지 않는다.
    let rec = records_def_dl(
        vec![
            shaped_def_row(
                GOSEONG_FAM,
                "건축물",
                "조례",
                "ORD1",
                "고성군 건축 조례",
                2000,
                "주거용 외의 용도로 쓰이는 공작물",
                true,
            ),
            shaped_def_row(
                GOSEONG_FAM,
                "건축물",
                "조례",
                "ORD2",
                "고성군 건축 조례",
                3000,
                "농업용 창고를 뺀 모든 공작물",
                true,
            ),
            shaped_def_row(
                "고성군건축조례@경상남도 창녕군",
                "건축물",
                "조례",
                "ORD3",
                "창녕군 건축 조례",
                2000,
                "창녕군이 정하는 대형 공작물",
                true,
            ),
            shaped_def_row(
                "건축법",
                "건축물",
                "법",
                "N0002",
                "건축법",
                2000,
                "토지에 정착하는 공작물 중 지붕과 기둥 또는 벽이 있는 것",
                false,
            ),
        ],
        vec![
            shaped_dl_row(
                GOSEONG_FAM,
                "ORD1",
                "고성군 건축 조례",
                4000,
                "신청",
                "통보",
                -10,
                true,
            ),
            shaped_dl_row(
                GOSEONG_FAM,
                "ORD2",
                "고성군 건축 조례",
                4000,
                "통보",
                "신청",
                5,
                true,
            ),
            shaped_dl_row(
                "고성군건축조례@경상남도 창녕군",
                "ORD3",
                "창녕군 건축 조례",
                4000,
                "통보",
                "신청",
                3,
                true,
            ),
        ],
    );
    let lines = klaw_rec::shard_lines(&rec).unwrap();
    // 생산자: 조례 def·dl 은 base fam `고성군건축조례` 샤드로 접힌다.
    let def_line = lines.iter().find(|(k, _, _)| *k == "def").unwrap();
    let dl_line = lines.iter().find(|(k, _, _)| *k == "dl").unwrap();
    assert_eq!(def_line.1, klaw_rec::shard_of("고성군건축조례|건축물"));
    assert_eq!(dl_line.1, klaw_rec::shard_of("고성군건축조례"));

    let shards = root.join("shards");
    let out = root.join("out");
    write_lines(&shards, &lines);
    run(&shards, &out, false);

    let st = stats(&out);
    assert_eq!(
        st["definition_conflicts"], 1,
        "고성군 조례 내부 정의 불일치 1건만: {st}"
    );
    assert_eq!(
        st["farkas_conflicts"], 1,
        "고성군 조례 내부 기한 순환 1건만: {st}"
    );

    let dconf = fs::read_to_string(out.join("definition_conflicts.jsonl")).unwrap();
    let drow: Value = serde_json::from_str(dconf.lines().next().unwrap()).unwrap();
    assert_eq!(drow["family"], GOSEONG_FAM, "{dconf}");
    assert_eq!(
        drow["variants"].as_array().unwrap().len(),
        2,
        "창녕·국가 변형 미혼입: {drow}"
    );
    assert!(!dconf.contains("창녕"), "{dconf}");
    assert!(
        !dconf.contains("건축법"),
        "실제 조례는 base fam 이 달라 국가법령과 합쳐지지 않는다: {dconf}"
    );

    let fconf = fs::read_to_string(out.join("farkas_conflicts.jsonl")).unwrap();
    let frow: Value = serde_json::from_str(fconf.lines().next().unwrap()).unwrap();
    assert_eq!(frow["fam"], GOSEONG_FAM, "{fconf}");
    assert!(!fconf.contains("창녕"), "{fconf}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn def_record_with_non_bool_ordinance_is_rejected_strict_typing() {
    // 표지 `ordinance` 는 있으면 반드시 불리언이어야 한다(엄격 타이핑, fail-closed).
    let root = tmpdir("ordinance_typing");
    let shards = root.join("shards");
    let out = root.join("out");
    let row = serde_json::json!({
        "fam": GOSEONG_FAM, "term": "건축물", "scope": "조례", "scope_key": "",
        "law": "ORD1", "law_name": "고성군 건축 조례", "art": 2000, "para": 1, "item": 1000,
        "body": "주거용 외의 용도로 쓰이는 공작물",
        "text": "\"건축물\"란 주거용 외의 용도로 쓰이는 공작물을 말한다.",
        "ext": false, "ordinance": "true"
    });
    write_lines(&shards, &[("def", 0u32, format!("{row}\n").into_bytes())]);
    let r = Command::new(bin())
        .arg("check")
        .arg("--shards")
        .arg(&shards)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        !r.status.success(),
        "비불리언 ordinance 표지는 거부돼야 한다"
    );
    let err = String::from_utf8_lossy(&r.stderr);
    assert!(
        err.contains("키 \"ordinance\" 가 불리언이 아니다"),
        "stderr={err}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dl_record_with_non_bool_ordinance_is_rejected_strict_typing() {
    let root = tmpdir("dl_ordinance_typing");
    let shards = root.join("shards");
    let out = root.join("out");
    let row = serde_json::json!({
        "fam": GOSEONG_FAM, "law": "ORD1", "law_name": "고성군 건축 조례",
        "art": 4000, "para": 1, "item": 0, "e_from": "신청", "e_to": "통보", "w": 5,
        "text": "신청한 날부터 5일 이내에 통보해야 한다.", "ext": false, "ordinance": 1
    });
    write_lines(&shards, &[("dl", 0u32, format!("{row}\n").into_bytes())]);
    let r = Command::new(bin())
        .args(["check", "--shards"])
        .arg(&shards)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert!(!r.status.success());
    let err = String::from_utf8_lossy(&r.stderr);
    assert!(
        err.contains("키 \"ordinance\" 가 불리언이 아니다"),
        "stderr={err}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn plain_rule_kind_autonomous_gets_marker_and_folds_def_dl_into_base_fam_m1() {
    let root = tmpdir("plain_rule_kind_autonomous");
    // 양성(INV-10): 자치법규종류 실측값 `규칙` + 지자체명 제목(`성남시 … 규칙`)은 생산자가
    // def·dl 레코드에 ordinance: true 를 싣고, 소비자 그룹 열쇠가 base fam 으로 접혀
    // 같은 자치규칙 안 정의 불일치·기한 순환을 base fam 라벨로 방출한다.
    let law = json!({
        "id": "SIGC2",
        "name": "성남시 공유재산 관리 규칙",
        "kind": "규칙",
        "org": "경기도 성남시",
        "articles": []
    });
    let ctx = klaw_rec::rec::law_ctx(&law, None, None).unwrap();
    assert_eq!(ctx.level, 6);
    assert_eq!(ctx.fam, "성남시공유재산관리규칙@경기도 성남시");
    let res0 = vec![
        json!({"ok": true, "art": 2000, "para": 1, "item": 0, "mok": 0, "sent": 0, "clause": 0, "role": "main", "unit": "para",
            "text": "\"공유재산\"이란 지방자치단체가 소유하는 재산을 말한다.", "refs": [],
            "ir": [{"mod": "DEF", "term": "공유재산", "body": "지방자치단체가 소유하는 재산"}]}),
        json!({"ok": true, "art": 3000, "para": 1, "item": 0, "mok": 0, "sent": 0, "clause": 0, "role": "main", "unit": "para",
            "text": "\"공유재산\"이란 지방자치단체가 관리하는 모든 물건을 말한다.", "refs": [],
            "ir": [{"mod": "DEF", "term": "공유재산", "body": "지방자치단체가 관리하는 모든 물건"}]}),
        json!({"ok": true, "art": 4000, "para": 1, "item": 0, "mok": 0, "sent": 0, "clause": 0, "role": "main", "unit": "para",
            "text": "신청인은 신청일 10일 전까지 통보해야 한다.", "refs": [], "ir": []}),
        json!({"ok": true, "art": 5000, "para": 1, "item": 0, "mok": 0, "sent": 0, "clause": 0, "role": "main", "unit": "para",
            "text": "통보한 날부터 5일 이내에 신청해야 한다.", "refs": [], "ir": []}),
    ];
    let recs = klaw_rec::rec::law_records(&law, &res0, &ctx, None).unwrap();
    assert_eq!(recs.defs.len(), 2, "defs: {:?}", recs.defs);
    assert_eq!(recs.dls.len(), 2, "dls: {:?}", recs.dls);
    assert!(
        recs.defs.iter().all(|d| d["ordinance"] == json!(true)),
        "defs: {:?}",
        recs.defs
    );
    assert!(
        recs.dls.iter().all(|d| d["ordinance"] == json!(true)),
        "dls: {:?}",
        recs.dls
    );

    let lines = klaw_rec::shard_lines(&recs).unwrap();
    let def_line = lines.iter().find(|(k, _, _)| *k == "def").unwrap();
    let dl_line = lines.iter().find(|(k, _, _)| *k == "dl").unwrap();
    assert_eq!(
        def_line.1,
        klaw_rec::shard_of("성남시공유재산관리규칙|공유재산")
    );
    assert_eq!(dl_line.1, klaw_rec::shard_of("성남시공유재산관리규칙"));

    let shards = root.join("shards");
    let out = root.join("out");
    write_lines(&shards, &lines);
    run(&shards, &out, false);
    let st = stats(&out);
    assert_eq!(st["definition_conflicts"], 1, "{st}");
    assert_eq!(st["farkas_conflicts"], 1, "{st}");
    let dconf = fs::read_to_string(out.join("definition_conflicts.jsonl")).unwrap();
    let drow: Value = serde_json::from_str(dconf.lines().next().unwrap()).unwrap();
    assert_eq!(
        drow["family"], "성남시공유재산관리규칙@경기도 성남시",
        "{dconf}"
    );
    assert_eq!(drow["variants"].as_array().unwrap().len(), 2, "{drow}");
    let fconf = fs::read_to_string(out.join("farkas_conflicts.jsonl")).unwrap();
    let frow: Value = serde_json::from_str(fconf.lines().next().unwrap()).unwrap();
    assert_eq!(
        frow["fam"], "성남시공유재산관리규칙@경기도 성남시",
        "{fconf}"
    );

    // 음성(INV-10): 같은 종류 `규칙` 이지만 지자체명 제목이 아닌 일반 규칙은 표지가 없어
    // 원본 fam(`국립대학교규칙@국립대학교`) 격리를 유지하고, 자치규칙 샤드와 섞이지 않는다.
    let univ = json!({
        "id": "UNIVC2",
        "name": "국립대학교 규칙",
        "kind": "규칙",
        "level": 6,
        "org": "국립대학교",
        "articles": []
    });
    let uctx = klaw_rec::rec::law_ctx(&univ, None, None).unwrap();
    let urecs = klaw_rec::rec::law_records(&univ, &res0, &uctx, None).unwrap();
    assert!(
        urecs.defs.iter().all(|d| d.get("ordinance").is_none()),
        "{:?}",
        urecs.defs
    );
    assert!(
        urecs.dls.iter().all(|d| d.get("ordinance").is_none()),
        "{:?}",
        urecs.dls
    );
    let ulines = klaw_rec::shard_lines(&urecs).unwrap();
    let udef = ulines.iter().find(|(k, _, _)| *k == "def").unwrap();
    let udl = ulines.iter().find(|(k, _, _)| *k == "dl").unwrap();
    assert_eq!(
        udef.1,
        klaw_rec::shard_of("국립대학교규칙@국립대학교|공유재산")
    );
    assert_eq!(udl.1, klaw_rec::shard_of("국립대학교규칙@국립대학교"));
    assert_ne!(udef.1, def_line.1);
    assert_ne!(udl.1, dl_line.1);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn def_and_dl_org_whitespace_trim_and_whitespace_only_reject_validnb_104() {
    let root = tmpdir("def_dl_trim104");
    let pos_lines = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법@성남시",
                "전담기구",
                "조례",
                "",
                "O0001",
                "성남 제1조례",
                2000,
                "본청 기획조정실 산하 상설 행정과",
                false,
                true,
            ),
            def_row(
                "임기시험법@성남시 ",
                "전담기구",
                "조례",
                "",
                "O0002",
                "성남 제2조례",
                2000,
                "외부 민간 위탁 출연 연구원 센터",
                false,
                true,
            ),
        ],
        vec![
            dl_row(
                "임기시험법@성남시",
                "O0001",
                "성남 제1조례",
                3000,
                "신청",
                "통보",
                -10,
                false,
                true,
            ),
            dl_row(
                "임기시험법@ 성남시\t",
                "O0002",
                "성남 제2조례",
                4000,
                "통보",
                "신청",
                5,
                false,
                true,
            ),
        ],
    ))
    .unwrap();
    let shards_pos = root.join("shards_pos");
    let out_pos = root.join("out_pos");
    write_lines(&shards_pos, &pos_lines);
    run(&shards_pos, &out_pos, false);
    let st_pos = stats(&out_pos);
    assert_eq!(st_pos["definition_conflicts"], 1, "{st_pos}");
    assert_eq!(st_pos["farkas_conflicts"], 1, "{st_pos}");
    let dconf = fs::read_to_string(out_pos.join("definition_conflicts.jsonl")).unwrap();
    let drow: Value = serde_json::from_str(dconf.lines().next().unwrap()).unwrap();
    assert_eq!(drow["family"], "임기시험법@성남시", "{dconf}");
    let fconf = fs::read_to_string(out_pos.join("farkas_conflicts.jsonl")).unwrap();
    let frow: Value = serde_json::from_str(fconf.lines().next().unwrap()).unwrap();
    assert_eq!(frow["fam"], "임기시험법@성남시", "{fconf}");

    let neg_lines = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법@성남시 ",
                "전담기구",
                "조례",
                "",
                "O0001",
                "성남 조례",
                2000,
                "본청 기획조정실 산하 상설 행정과",
                false,
                true,
            ),
            def_row(
                "임기시험법@수원시\t",
                "전담기구",
                "조례",
                "",
                "O0003",
                "수원 조례",
                2000,
                "외부 민간 위탁 출연 연구원 센터",
                false,
                true,
            ),
            def_row(
                "건축법@경상남도 고성군",
                "건축물",
                "조례",
                "",
                "O0010",
                "고성 제1조례",
                2000,
                "주거용 외의 용도로 쓰이는 공작물",
                false,
                true,
            ),
            def_row(
                "건축법@경상남도  고성군",
                "건축물",
                "조례",
                "",
                "O0011",
                "고성 제2조례",
                2000,
                "농업용 창고를 뺀 모든 공작물",
                false,
                true,
            ),
        ],
        vec![
            dl_row(
                "임기시험법@성남시 ",
                "O0001",
                "성남 조례",
                3000,
                "신청",
                "통보",
                -10,
                false,
                true,
            ),
            dl_row(
                "임기시험법@수원시\t",
                "O0003",
                "수원 조례",
                4000,
                "통보",
                "신청",
                5,
                false,
                true,
            ),
            dl_row(
                "건축법@경상남도 고성군",
                "O0010",
                "고성 제1조례",
                3000,
                "접수",
                "심의",
                -10,
                false,
                true,
            ),
            dl_row(
                "건축법@경상남도  고성군",
                "O0011",
                "고성 제2조례",
                4000,
                "심의",
                "접수",
                5,
                false,
                true,
            ),
        ],
    ))
    .unwrap();
    let shards_neg = root.join("shards_neg");
    let out_neg = root.join("out_neg");
    write_lines(&shards_neg, &neg_lines);
    run(&shards_neg, &out_neg, false);
    let st_neg = stats(&out_neg);
    assert_eq!(st_neg["definition_conflicts"], 0, "{st_neg}");
    assert_eq!(st_neg["farkas_conflicts"], 0, "{st_neg}");

    let bad_cases: [(&str, Value); 4] = [
        (
            "norm",
            norm_row(
                "임기시험법@  ",
                4,
                "A1",
                "규정",
                1000,
                "OBL",
                "시장",
                "허가",
                1,
                json!([]),
                json!([]),
                json!([]),
                json!([]),
            ),
        ),
        ("qty", qty_row("임기시험법@  ", 4, "A1", "규정", 1000, 2)),
        (
            "def",
            def_row(
                "임기시험법@  ",
                "용어",
                "조례",
                "",
                "O1",
                "조례",
                2000,
                "본문",
                false,
                true,
            ),
        ),
        (
            "dl",
            dl_row(
                "임기시험법@  ",
                "O1",
                "조례",
                3000,
                "신청",
                "통보",
                5,
                false,
                true,
            ),
        ),
    ];
    for (kind, row) in bad_cases {
        let sdir = root.join(format!("bad_{kind}_shards"));
        let odir = root.join(format!("bad_{kind}_out"));
        write_lines(&sdir, &[(kind, 0u32, format!("{row}\n").into_bytes())]);
        let r = Command::new(bin())
            .args(["check", "--shards"])
            .arg(&sdir)
            .arg("--out")
            .arg(&odir)
            .output()
            .unwrap();
        assert!(
            !r.status.success(),
            "{kind}: 공백뿐인 기관 접미는 거부돼야 한다"
        );
        let err = String::from_utf8_lossy(&r.stderr);
        assert!(
            err.contains("fam 지자체 접미가 비어 있다"),
            "{kind}: stderr={err}"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn producer_matches_consumer_shard_fam_criteria_validnb_104() {
    // verify#104 2차 validNB-2 (INV-10 양성·음성 쌍):
    // 1) 공백뿐인 기관 접미는 생산자 klaw-rec 도 소비자 klaw-norm 과 같은 기준으로
    //    네 샤드 종류 모두 거부한다(fail-closed).
    // 2) 자치법규가 아닌 def·dl 은 `fam@trim(기관)` 열쇠로 샤딩되어 기관명 공백 변형
    //    레코드가 같은 샤드에서 비교된다.
    let bad = [
        records(
            vec![norm_row(
                "임기시험법@  ",
                4,
                "A1",
                "규정",
                1000,
                "OBL",
                "시장",
                "허가",
                1,
                json!([]),
                json!([]),
                json!([]),
                json!([]),
            )],
            vec![],
        ),
        records(
            vec![],
            vec![qty_row("임기시험법@  ", 4, "A1", "규정", 1000, 2)],
        ),
        records_def_dl(
            vec![def_row(
                "임기시험법@ \t",
                "용어",
                "법",
                "",
                "O1",
                "조례",
                2000,
                "본문",
                false,
                false,
            )],
            vec![],
        ),
        records_def_dl(
            vec![],
            vec![dl_row(
                "임기시험법@  ",
                "O1",
                "조례",
                3000,
                "신청",
                "통보",
                5,
                false,
                false,
            )],
        ),
    ];
    for (i, r) in bad.iter().enumerate() {
        let err = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            klaw_rec::shard_lines(r)
        })) {
            Ok(_) => panic!("kind={i}: 공백뿐인 기관 접미는 생산자도 거부해야 한다"),
            Err(e) => e,
        };
        let msg = err
            .downcast_ref::<String>()
            .map(|s| s.as_str())
            .or_else(|| err.downcast_ref::<&str>().copied())
            .unwrap_or("");
        assert!(
            msg.contains("fam 지자체 접미가 비어 있다"),
            "kind={i} msg={msg:?}"
        );
    }

    // 양성: 비자치 def 두 건의 기관명 공백 변형은 같은 샤드로 모여 정의 충돌 1건.
    let root = tmpdir("prod_consumer_104");
    let def_pos = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "근로자참여법@국립과천과학관",
                "전담기구",
                "법",
                "",
                "A0001",
                "노사협의회 운영규정",
                2000,
                "본청 기획조정실 산하 상설 행정과",
                false,
                false,
            ),
            def_row(
                "근로자참여법@ 국립과천과학관 ",
                "전담기구",
                "법",
                "",
                "A0002",
                "노사협의회 운영규정",
                2000,
                "외부 민간 위탁 출연 연구원 센터",
                false,
                false,
            ),
        ],
        vec![],
    ))
    .unwrap();
    assert_eq!(def_pos.len(), 2);
    assert_eq!(
        def_pos[0].1,
        klaw_rec::shard_of("근로자참여법@국립과천과학관|전담기구"),
        "비자치 def 샤드 열쇠"
    );
    assert_eq!(
        def_pos[0].1, def_pos[1].1,
        "공백 변형 def 가 같은 샤드로 모여야 한다"
    );
    let shards_pos = root.join("def_pos_shards");
    let out_pos = root.join("def_pos_out");
    write_lines(&shards_pos, &def_pos);
    run(&shards_pos, &out_pos, false);
    assert_eq!(
        stats(&out_pos)["definition_conflicts"],
        1,
        "비자치 def 양성"
    );
    let dconf = fs::read_to_string(out_pos.join("definition_conflicts.jsonl")).unwrap();
    let drow: Value = serde_json::from_str(dconf.lines().next().unwrap()).unwrap();
    assert_eq!(drow["family"], "근로자참여법@국립과천과학관", "{dconf}");

    // 양성: 비자치 dl 두 건의 기관명 공백 변형도 같은 샤드로 모여 기한 순환 1건.
    let dl_pos = klaw_rec::shard_lines(&records_def_dl(
        vec![],
        vec![
            dl_row(
                "근로자참여법@국립과천과학관",
                "A0001",
                "노사협의회 운영규정",
                3000,
                "신청",
                "통보",
                -10,
                false,
                false,
            ),
            dl_row(
                "근로자참여법@ 국립과천과학관 ",
                "A0002",
                "노사협의회 운영규정",
                4000,
                "통보",
                "신청",
                5,
                false,
                false,
            ),
        ],
    ))
    .unwrap();
    assert_eq!(dl_pos.len(), 2);
    assert_eq!(
        dl_pos[0].1,
        klaw_rec::shard_of("근로자참여법@국립과천과학관"),
        "비자치 dl 샤드 열쇠"
    );
    assert_eq!(
        dl_pos[0].1, dl_pos[1].1,
        "공백 변형 dl 이 같은 샤드로 모여야 한다"
    );
    let shards_dl = root.join("dl_pos_shards");
    let out_dl = root.join("dl_pos_out");
    write_lines(&shards_dl, &dl_pos);
    run(&shards_dl, &out_dl, false);
    assert_eq!(stats(&out_dl)["farkas_conflicts"], 1, "비자치 dl 양성");
    let fconf = fs::read_to_string(out_dl.join("farkas_conflicts.jsonl")).unwrap();
    let frow: Value = serde_json::from_str(fconf.lines().next().unwrap()).unwrap();
    assert_eq!(frow["fam"], "근로자참여법@국립과천과학관", "{fconf}");

    // 음성: trim 뒤에도 다른 기관이면 다른 샤드로 가고 충돌 0건.
    let other_org = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "근로자참여법@국립과천과학관",
                "전담기구",
                "법",
                "",
                "A0001",
                "노사협의회 운영규정",
                2000,
                "본청 기획조정실 산하 상설 행정과",
                false,
                false,
            ),
            def_row(
                "근로자참여법@국립식량과학원 ",
                "전담기구",
                "법",
                "",
                "A0003",
                "노사협의회 운영규정",
                2000,
                "외부 민간 위탁 출연 연구원 센터",
                false,
                false,
            ),
        ],
        vec![dl_row(
            "근로자참여법@국립식량과학원 ",
            "A0003",
            "노사협의회 운영규정",
            4000,
            "통보",
            "신청",
            5,
            false,
            false,
        )],
    ))
    .unwrap();
    assert_ne!(other_org[0].1, other_org[1].1, "다른 기관 def 는 다른 샤드");
    let shards_neg = root.join("neg_shards");
    let out_neg = root.join("neg_out");
    write_lines(&shards_neg, &other_org);
    run(&shards_neg, &out_neg, false);
    let st_neg = stats(&out_neg);
    assert_eq!(
        st_neg["definition_conflicts"], 0,
        "다른 기관 def 제외: {st_neg}"
    );
    assert_eq!(st_neg["farkas_conflicts"], 0, "다른 기관 dl 제외: {st_neg}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ordinance_statutory_reservation_abstains_instead_of_national_conflict_m1() {
    // M1 verify#3: fam 격리 해제로 만난 국가법령↔조례 쌍에서 조례 금지의 일반 유보
    // "법령에 따른 경우"는 상위 국가법령을 가리키는 법률유보 예외다. 원자 수준에서 그 예외에
    // 드는지 가를 수 없으므로 충돌로 내지 않고 판단 보류(abstain)로 보낸다.
    let root = tmpdir("ordin_reserve");
    let bare_law = klaw_rec::text::exc_atom("법령에 따른 경우", &[]);
    assert_eq!(bare_law, "법령에따른", "생산자 유보 원자 형식");
    let guide_only = klaw_rec::text::exc_atom("지침에 따른 경우", &[]);
    assert_eq!(guide_only, "지침에따른", "생산자 유지 원자 형식");

    let national_obl = || {
        norm_row(
            "환경시험법",
            1,
            "N0001",
            "환경시험법",
            5000,
            "OBL",
            "장관",
            "허가",
            1,
            json!([]),
            json!([]),
            json!([]),
            json!([]),
        )
    };
    let seoul = |modal: &str, excs: Value, idx: i64| {
        norm_row(
            "환경시험법@서울특별시",
            5,
            "O0001",
            "서울특별시 환경시험 조례",
            3000,
            modal,
            "장관",
            "허가",
            idx,
            json!([]),
            excs,
            json!([]),
            json!([]),
        )
    };

    // 1) 양성: 조례 PROH + "법령에 따른 경우" → 판단 보류 1건, 충돌 0건.
    let lines = klaw_rec::shard_lines(&records(
        vec![national_obl(), seoul("PROH", json!([bare_law]), 2)],
        vec![],
    ))
    .unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0].1, lines[1].1,
        "국가↔조례가 같은 base fam 샤드로 모여야 한다"
    );
    let shards_pos = root.join("pos_shards");
    let out_pos = root.join("pos_out");
    write_lines(&shards_pos, &lines);
    run(&shards_pos, &out_pos, false);
    let st = stats(&out_pos);
    assert_eq!(
        st["conflicts"], 0,
        "법률유보 예외는 국가-자치 충돌로 내지 않는다: {st}"
    );
    assert_eq!(st["resolved"], 0, "{st}");
    assert_eq!(st["abstained"], 1, "판단 보류 1건: {st}");
    let ab = fs::read_to_string(out_pos.join("abstained.jsonl")).unwrap();
    assert_eq!(ab.lines().count(), 1, "{ab}");
    let abrow: Value = serde_json::from_str(ab.lines().next().unwrap()).unwrap();
    assert!(abrow["why"].as_str().unwrap().contains("판단 보류"), "{ab}");
    assert!(
        abrow["b"].to_string().contains("서울특별시 환경시험 조례"),
        "조례 쪽이 보류 상대여야 한다: {ab}"
    );
    assert_eq!(
        fs::read_to_string(out_pos.join("conflicts.jsonl")).unwrap(),
        "",
        "충돌 산출물이 비어야 한다"
    );

    // 2) 양성 대조(INV-10): 같은 쌍에서 유보 예외가 없으면 종전대로 국가-자치 충돌 1건.
    let shards_plain = root.join("plain_shards");
    let out_plain = root.join("plain_out");
    let lines_plain = klaw_rec::shard_lines(&records(
        vec![national_obl(), seoul("PROH", json!([]), 2)],
        vec![],
    ))
    .unwrap();
    write_lines(&shards_plain, &lines_plain);
    run(&shards_plain, &out_plain, false);
    let st_plain = stats(&out_plain);
    assert_eq!(
        st_plain["conflicts"], 1,
        "유보 없는 대조군은 충돌 1건: {st_plain}"
    );
    assert_eq!(st_plain["abstained"], 0, "{st_plain}");
    let conf = fs::read_to_string(out_plain.join("conflicts.jsonl")).unwrap();
    let crow: Value = serde_json::from_str(conf.lines().next().unwrap()).unwrap();
    assert_eq!(crow["scope"], "국가-자치 충돌", "{conf}");

    // 3) 음성: "지침에 따른 경우"만 있는 조례 유보는 법령 유보가 아니라 충돌로 남는다.
    let shards_guide = root.join("guide_shards");
    let out_guide = root.join("guide_out");
    let lines_guide = klaw_rec::shard_lines(&records(
        vec![national_obl(), seoul("PROH", json!([guide_only]), 2)],
        vec![],
    ))
    .unwrap();
    write_lines(&shards_guide, &lines_guide);
    run(&shards_guide, &out_guide, false);
    let st_guide = stats(&out_guide);
    assert_eq!(
        st_guide["conflicts"], 1,
        "지침 유보는 법령 유보가 아니다: {st_guide}"
    );
    assert_eq!(st_guide["abstained"], 0, "{st_guide}");

    // 4) 음성(방향): 국가법령 쪽 금지의 "법령에 따른 경우" 유보는 하위 조례를 보류하지 않는다.
    let nat_proh = norm_row(
        "환경시험법",
        1,
        "N0001",
        "환경시험법",
        5000,
        "PROH",
        "장관",
        "허가",
        1,
        json!([]),
        json!([bare_law]),
        json!([]),
        json!([]),
    );
    let seoul_perm = seoul("PERM", json!([]), 2);
    let shards_dir = root.join("dir_shards");
    let out_dir = root.join("dir_out");
    let lines_dir = klaw_rec::shard_lines(&records(vec![nat_proh, seoul_perm], vec![])).unwrap();
    write_lines(&shards_dir, &lines_dir);
    run(&shards_dir, &out_dir, false);
    let st_dir = stats(&out_dir);
    assert_eq!(
        st_dir["conflicts"], 1,
        "국가법령 유보는 조례 상대를 보류하지 않는다: {st_dir}"
    );
    assert_eq!(st_dir["abstained"], 0, "{st_dir}");

    // 5) 양성(복합 유보): "법령 및 지침에 따른 경우" 생산자 원자도 법령 유보로 보류한다.
    let law_and_guide = klaw_rec::text::exc_atom("법령 및 지침에 따른 경우", &[]);
    assert_eq!(
        law_and_guide, "및(법령,지침에따른)",
        "생산자 복합 유보 원자 형식"
    );
    let shards_mix = root.join("mix_shards");
    let out_mix = root.join("mix_out");
    let lines_mix = klaw_rec::shard_lines(&records(
        vec![national_obl(), seoul("PROH", json!([law_and_guide]), 2)],
        vec![],
    ))
    .unwrap();
    write_lines(&shards_mix, &lines_mix);
    run(&shards_mix, &out_mix, false);
    let st_mix = stats(&out_mix);
    assert_eq!(
        st_mix["conflicts"], 0,
        "복합 법령 유보도 충돌로 내지 않는다: {st_mix}"
    );
    assert_eq!(st_mix["abstained"], 1, "{st_mix}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ordinance_bare_law_reservation_producer_consumer_nb182() {
    // verify#182 NB-1: 생산자 exc_atom 이 내는 "법률에 따른 경우" 원자가 조례 금지의 예외에
    // 붙으면 법률(level 1) 상대만 판단 보류하고, 시행령·시행규칙(level 2–3) 상대는 종전대로
    // 국가-자치 충돌로 남는다. PR #182 테스트는 `법령` 원자만 다뤘고 `법률` 원자의
    // 생산자→소비자 경로는 비어 있었다.
    let root = tmpdir("ordin_law_reserve_nb182");
    let law_only = klaw_rec::text::exc_atom("법률에 따른 경우", &[]);
    assert_eq!(law_only, "법률에따른", "생산자 법률 유보 원자 형식");
    let law_and_guide = klaw_rec::text::exc_atom("법률 및 지침에 따른 경우", &[]);
    assert_eq!(
        law_and_guide, "및(법률,지침에따른)",
        "생산자 복합 법률 유보 원자 형식"
    );
    let statute_only = klaw_rec::text::exc_atom("법령에 따른 경우", &[]);
    assert_eq!(statute_only, "법령에따른", "생산자 법령 유보 원자 형식");

    let national = |level: i64, law: &str, law_name: &str, modal: &str| {
        norm_row(
            "환경시험법",
            level,
            law,
            law_name,
            5000,
            modal,
            "장관",
            "허가",
            1,
            json!([]),
            json!([]),
            json!([]),
            json!([]),
        )
    };
    let seoul = |modal: &str, excs: Value| {
        norm_row(
            "환경시험법@서울특별시",
            5,
            "O0001",
            "서울특별시 환경시험 조례",
            3000,
            modal,
            "장관",
            "허가",
            2,
            json!([]),
            excs,
            json!([]),
            json!([]),
        )
    };
    let run_case = |name: &str, rows: Vec<Value>| -> (Value, PathBuf) {
        let shards = root.join(format!("{name}_shards"));
        let out = root.join(format!("{name}_out"));
        let lines = klaw_rec::shard_lines(&records(rows, vec![])).unwrap();
        write_lines(&shards, &lines);
        run(&shards, &out, false);
        (stats(&out), out)
    };

    // 1) 양성: 법률(level 1) 상대 + 조례 PROH "법률에 따른 경우" → 판단 보류 1건, 충돌 0건.
    let (st_law, out_law) = run_case(
        "law",
        vec![
            national(1, "N0001", "환경시험법", "OBL"),
            seoul("PROH", json!([law_only])),
        ],
    );
    assert_eq!(
        st_law["conflicts"], 0,
        "법률 유보는 법률 상대를 국가-자치 충돌로 내지 않는다: {st_law}"
    );
    assert_eq!(st_law["abstained"], 1, "판단 보류 1건: {st_law}");
    let ab = fs::read_to_string(out_law.join("abstained.jsonl")).unwrap();
    assert_eq!(ab.lines().count(), 1, "{ab}");
    let abrow: Value = serde_json::from_str(ab.lines().next().unwrap()).unwrap();
    assert!(abrow["why"].as_str().unwrap().contains("판단 보류"), "{ab}");
    assert!(
        abrow["b"].to_string().contains("서울특별시 환경시험 조례"),
        "조례 쪽이 보류 상대여야 한다: {ab}"
    );
    assert_eq!(
        fs::read_to_string(out_law.join("conflicts.jsonl")).unwrap(),
        "",
        "충돌 산출물이 비어야 한다"
    );

    // 2) 양성 대조(INV-03): 같은 쌍에서 유보 예외가 없으면 종전대로 국가-자치 충돌 1건.
    let (st_plain, _) = run_case(
        "plain",
        vec![
            national(1, "N0001", "환경시험법", "OBL"),
            seoul("PROH", json!([])),
        ],
    );
    assert_eq!(
        st_plain["conflicts"], 1,
        "유보 없는 대조군은 충돌 1건: {st_plain}"
    );
    assert_eq!(st_plain["abstained"], 0, "{st_plain}");

    // 3) 음성(NB-1): 시행령(level 2)·시행규칙(level 3) 상대는 법률이 아니므로 충돌로 남는다.
    for (name, lv, law, law_name) in [
        ("decree", 2i64, "N0002", "환경시험법 시행령"),
        ("rule", 3i64, "N0003", "환경시험법 시행규칙"),
    ] {
        let (st, out) = run_case(
            name,
            vec![
                national(lv, law, law_name, "OBL"),
                seoul("PROH", json!([law_only])),
            ],
        );
        assert_eq!(
            st["conflicts"], 1,
            "level {lv} 상대는 법률 유보에 들지 않는다: {st}"
        );
        assert_eq!(st["abstained"], 0, "level {lv} 상대는 보류가 아니다: {st}");
        let conf = fs::read_to_string(out.join("conflicts.jsonl")).unwrap();
        let crow: Value = serde_json::from_str(conf.lines().next().unwrap()).unwrap();
        assert_eq!(crow["scope"], "국가-자치 충돌", "{conf}");
    }

    // 4) 대조: 같은 시행령(level 2) 상대라도 "법령에 따른 경우" 유보라면 판단 보류한다
    //    (같은 쌍 모양이 도달·비교된다는 비공허 대조).
    let (st_decree_beop, _) = run_case(
        "decree_beop",
        vec![
            national(2, "N0002", "환경시험법 시행령", "OBL"),
            seoul("PROH", json!([statute_only])),
        ],
    );
    assert_eq!(
        st_decree_beop["conflicts"], 0,
        "법령 유보는 시행령 상대를 보류한다: {st_decree_beop}"
    );
    assert_eq!(st_decree_beop["abstained"], 1, "{st_decree_beop}");

    // 5) 양성(복합 유보): "법률 및 지침에 따른 경우" 생산자 원자도 법률 상대만 보류한다.
    let (st_mix, _) = run_case(
        "mix",
        vec![
            national(1, "N0001", "환경시험법", "OBL"),
            seoul("PROH", json!([law_and_guide])),
        ],
    );
    assert_eq!(
        st_mix["conflicts"], 0,
        "복합 법률 유보도 법률 상대를 충돌로 내지 않는다: {st_mix}"
    );
    assert_eq!(st_mix["abstained"], 1, "{st_mix}");
    let (st_mix_decree, _) = run_case(
        "mix_decree",
        vec![
            national(2, "N0002", "환경시험법 시행령", "OBL"),
            seoul("PROH", json!([law_and_guide])),
        ],
    );
    assert_eq!(
        st_mix_decree["conflicts"], 1,
        "복합 법률 유보도 시행령 상대는 충돌이다: {st_mix_decree}"
    );
    assert_eq!(st_mix_decree["abstained"], 0, "{st_mix_decree}");

    let _ = fs::remove_dir_all(&root);
}
#[test]
fn parent_law_fam_attachment_from_chain_pairs_national_and_ordinance_m1() {
    // verify#3 M1 후속: 실제 데이터에서는 조례 fam 이 자기 이름(`조례명@지자체`)이라
    // fam 격리 해제(#88/#92)만으로는 국가법령 가족 그룹에 닿지 못한다. 생산자
    // klaw-rec 가 인용 사슬(`--chains`)의 모법을 붙여 `모법fam@지자체` 로 내면
    // 국가법령↔조례가 한 그룹에서 충돌 검사된다. INV-10 양성·음성 대조.
    let root = tmpdir("parentfam");
    let mk_law = |id: &str, name: &str, kind: &str, org: Option<&str>, art: i64| {
        let mut o = json!({
            "id": id, "name": name, "kind": kind,
            "articles": [{"code": art, "title": "", "text": "", "deleted": false, "paras": []}]
        });
        if let Some(org) = org {
            o["org"] = json!(org);
        }
        o
    };
    let sem_row = |law: &str, art: i64, modal: &str| {
        json!({
            "law": law, "art": art, "para": 1, "item": 0, "mok": 0,
            "sent": 1, "unit": "para", "role": "main", "ok": true,
            "text": "시험 규정.", "refs": [], "readings": 1,
            "ir": [{
                "mod": modal, "subj": "장관", "obj": "허가", "verb": "허가하",
                "conds": [], "excs": [], "args": []
            }]
        })
    };
    let national = mk_law("N0001", "임기시험법", "법률", None, 1000);
    let ordinance = mk_law(
        "O0001",
        "서울특별시 임기시험 조례",
        "조례",
        Some("서울특별시"),
        3000,
    );
    let nat_rows = vec![sem_row("N0001", 1000, "OBL")];
    let ord_rows = vec![sem_row("O0001", 3000, "PROH")];

    let run_case = |name: &str,
                    parent: Option<&str>|
     -> (
        Value,
        PathBuf,
        Vec<(&'static str, u32, Vec<u8>)>,
        Vec<(&'static str, u32, Vec<u8>)>,
    ) {
        let mut chains = serde_json::Map::new();
        if let Some(parent) = parent {
            chains.insert("O0001".into(), json!([parent, "서울특별시 임기시험 조례"]));
        }
        let ch_opt = if parent.is_some() {
            Some(&chains)
        } else {
            None
        };
        let (_, nat_recs) =
            klaw_rec::process_rows(&national, &nat_rows, ch_opt, None, None).unwrap();
        let (_, ord_recs) =
            klaw_rec::process_rows(&ordinance, &ord_rows, ch_opt, None, None).unwrap();
        assert_eq!(nat_recs.norms[0]["fam"], "임기시험법", "국가법령 fam");
        let nl = klaw_rec::shard_lines(&nat_recs).unwrap();
        let ol = klaw_rec::shard_lines(&ord_recs).unwrap();
        let shards = root.join(format!("{name}_shards"));
        let out = root.join(format!("{name}_out"));
        write_lines(&shards, &nl);
        write_lines(&shards, &ol);
        run(&shards, &out, true);
        (stats(&out), out, nl, ol)
    };

    // 1) 양성: 사슬 모법 부착 → 같은 가족 샤드에서 국가-자치 충돌 1건.
    let (st_pos, out_pos, nl, ol) = run_case("pos", Some("임기시험법"));
    assert_eq!(
        ol[0].1, nl[0].1,
        "부착된 조례가 국가법령과 같은 norm 샤드로 모인다"
    );
    assert_eq!(st_pos["conflicts"], 1, "국가↔조례 충돌 1건: {st_pos}");
    let conf = fs::read_to_string(out_pos.join("conflicts.jsonl")).unwrap();
    let rows: Vec<Value> = conf
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows[0]["scope"], "국가-자치 충돌", "scope 분기: {conf}");
    let counts = st_pos["conflict_counts"].as_object().unwrap();
    assert_eq!(counts.len(), 1, "충돌 등급·종류·범위 한 가지: {st_pos}");
    let (ckey, cval) = counts.iter().next().unwrap();
    assert!(ckey.ends_with("/국가-자치 충돌"), "scope 분류: {ckey}");
    assert_eq!(
        cval, 1,
        "조례 기록의 fam 이 국가법령 가족으로 부착돼야 성립: {st_pos}"
    );

    // 2) INV-10 음성: 사슬이 없으면 조례는 자기 fam 에 남아 비교되지 않는다.
    let (st_no_chain, _, _, _) = run_case("nochain", None);
    assert_eq!(
        st_no_chain["conflicts"], 0,
        "사슬 없는 조례는 국가법령과 안 견준다: {st_no_chain}"
    );

    // 3) INV-10 음성: 다른 모법 가족에 붙으면 임기시험법과 안 견준다(사슬 내용이 부착을 좌우).
    let (st_other, _, _, _) = run_case("otherparent", Some("다른시험법"));
    assert_eq!(
        st_other["conflicts"], 0,
        "다른 모법 가족 부착 시 무충돌: {st_other}"
    );

    // 4) INV-10 음성(#253 validNB-1): 조례 제1조 본문이 「임기시험법」을 직접 위임·약칭 인용해도
    // 사슬이 없으면 본문 추론 폴백 없이 자기 fam(`서울특별시임기시험조례@서울특별시`)을 유지해 무충돌이어야 한다.
    let ordinance_citing = json!({
        "id": "O0001",
        "name": "서울특별시 임기시험 조례",
        "kind": "조례",
        "org": "서울특별시",
        "articles": [
            {
                "code": 1000,
                "title": "제1조(목적)",
                "text": "이 조례는 「임기시험법」(이하 \"법\"이라 한다) 제10조에서 위임된 사항을 규정한다.",
                "deleted": false,
                "paras": []
            },
            {"code": 3000, "title": "", "text": "", "deleted": false, "paras": []}
        ]
    });
    let run_custom =
        |name: &str, ord_doc: &Value, chain_slice: Option<&[&str]>| -> (Value, String) {
            let mut chains = serde_json::Map::new();
            if let Some(items) = chain_slice {
                chains.insert("O0001".into(), json!(items));
            }
            let ch_opt = if chain_slice.is_some() {
                Some(&chains)
            } else {
                None
            };
            let (_, nat_recs) =
                klaw_rec::process_rows(&national, &nat_rows, ch_opt, None, None).unwrap();
            let (_, ord_recs) =
                klaw_rec::process_rows(ord_doc, &ord_rows, ch_opt, None, None).unwrap();
            let ord_fam = ord_recs.norms[0]["fam"].as_str().unwrap().to_string();
            let nl = klaw_rec::shard_lines(&nat_recs).unwrap();
            let ol = klaw_rec::shard_lines(&ord_recs).unwrap();
            let shards = root.join(format!("{name}_shards"));
            let out = root.join(format!("{name}_out"));
            write_lines(&shards, &nl);
            write_lines(&shards, &ol);
            run(&shards, &out, true);
            (stats(&out), ord_fam)
        };
    let (st_citing_nochain, fam_citing_nochain) =
        run_custom("citing_nochain", &ordinance_citing, None);
    assert_eq!(
        fam_citing_nochain, "서울특별시임기시험조례@서울특별시",
        "사슬 없는 본문 인용 조례는 자기 fam 유지"
    );
    assert_eq!(
        st_citing_nochain["conflicts"], 0,
        "사슬 없는 본문 인용 조례는 국가법령과 충돌 비교되지 않는다: {st_citing_nochain}"
    );

    // 5) 다중 조상 root 선택 핀(#253 validNB-2): pre-self 가 아닌 첫 비헌법 최상위 조상(root) 가족에 붙는다.
    let (st_root_match, fam_root_match) = run_custom(
        "multi_root_match",
        &ordinance_citing,
        Some(&[
            "대한민국헌법",
            "임기시험법",
            "하위위임시험법",
            "서울특별시 임기시험 조례",
        ]),
    );
    assert_eq!(fam_root_match, "임기시험법@서울특별시");
    assert_eq!(
        st_root_match["conflicts"], 1,
        "최상위 비헌법 조상이 임기시험법이면 국가-자치 충돌 1건: {st_root_match}"
    );
    let (st_root_other, fam_root_other) = run_custom(
        "multi_root_other",
        &ordinance_citing,
        Some(&["다른시험법", "임기시험법", "서울특별시 임기시험 조례"]),
    );
    assert_eq!(fam_root_other, "다른시험법@서울특별시");
    assert_eq!(
        st_root_other["conflicts"], 0,
        "pre-self 가 임기시험법이어도 최상위 조상이 다른시험법이면 무충돌: {st_root_other}"
    );
    let _ = fs::remove_dir_all(&root);
}
