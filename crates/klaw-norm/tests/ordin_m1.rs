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
) -> Value {
    json!({
        "fam": fam, "term": term, "scope": scope, "scope_key": scope_key,
        "law": law, "law_name": law_name, "art": art, "para": 1, "item": 1000,
        "body": body,
        "text": format!("\"{term}\"란 {body}을 말한다."),
        "ext": ext
    })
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
) -> Value {
    json!({
        "fam": fam, "law": law, "law_name": law_name,
        "art": art, "para": 1, "item": 0, "ext": ext,
        "e_from": e_from, "e_to": e_to, "w": w,
        "text": format!("{e_from}부터 {e_to}까지 {w}일.")
    })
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
            "임기시험법", "공직자", "법", "", "N0001", "임기시험법", 2000,
            "중앙행정기관 소속 정규직 공무원 전원", false,
        )],
        vec![dl_row("임기시험법", "N0001", "임기시험법", 3000, "신청", "통보", -10, false)],
    );
    let seoul_rec = records_def_dl(
        vec![def_row(
            "임기시험법@서울특별시", "공직자", "조례", "", "O0001", "서울특별시 임기시험 조례", 2000,
            "민간 위탁 자문위원 및 외부 명예직 위촉자", false,
        )],
        vec![dl_row(
            "임기시험법@서울특별시", "O0001", "서울특별시 임기시험 조례", 4000, "통보", "신청", 5, false,
        )],
    );
    let busan_same_def = records_def_dl(
        vec![def_row(
            "임기시험법@부산광역시", "공직자", "조례", "", "O0002", "부산광역시 임기시험 조례", 2000,
            "중앙행정기관 소속 정규직 공무원 전원", false,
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
    assert_eq!(st_fwd["definition_conflicts"], 1, "국가↔서울 정의 불일치 1건만: {st_fwd}");
    assert_eq!(st_fwd["farkas_conflicts"], 1, "국가↔서울 기한 모순 1건만: {st_fwd}");

    let dconf_fwd = fs::read_to_string(out_fwd.join("definition_conflicts.jsonl")).unwrap();
    let dconf_rev = fs::read_to_string(out_rev.join("definition_conflicts.jsonl")).unwrap();
    assert_eq!(dconf_fwd, dconf_rev, "입력 순서 역전 시에도 정의 불일치 산출물 바이트 동치");
    let drow: Value = serde_json::from_str(dconf_fwd.lines().next().unwrap()).unwrap();
    assert_eq!(drow["family"], "임기시험법@서울특별시");
    assert_eq!(drow["variants"].as_array().unwrap().len(), 2, "부산 변형이 섞이지 않아야 함: {drow}");

    let fconf_fwd = fs::read_to_string(out_fwd.join("farkas_conflicts.jsonl")).unwrap();
    let fconf_rev = fs::read_to_string(out_rev.join("farkas_conflicts.jsonl")).unwrap();
    assert_eq!(fconf_fwd, fconf_rev, "입력 순서 역전 시에도 기한 모순 산출물 바이트 동치");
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
                "임기시험법@서울특별시", "공직자", "조례", "", "O0001", "서울특별시 임기시험 조례", 2000,
                "서울특별시 산하 지방공기업 임직원 전원", false,
            ),
            def_row(
                "임기시험법@부산광역시", "공직자", "조례", "", "O0002", "부산광역시 임기시험 조례", 2000,
                "부산광역시 민간 자문위원 및 외부 전문가", false,
            ),
            // 지역 범위(조 단위) 조례 정의는 국가법령 전역 정의와도 격리 유지
            def_row(
                "지역범위법", "시설", "법", "", "N0010", "지역범위법", 2000,
                "국가 기간 전력망 설비 전체", false,
            ),
            def_row(
                "지역범위법@서울특별시", "시설", "조", "O0010:5000:0", "O0010", "서울특별시 지역범위 조례", 5000,
                "자치구 주민 문화체육 편의 공간", false,
            ),
        ],
        vec![
            // 서울↔부산 2-간선 교차 순환 (-10 + 5 = -5 < 0 이지만 이종 지자체)
            dl_row("임기시험법@서울특별시", "O0001", "서울 조례", 3000, "신청", "통보", -10, false),
            dl_row("임기시험법@부산광역시", "O0002", "부산 조례", 3000, "통보", "신청", 5, false),
            // 국가 + 서울 + 부산 3-간선 혼합 순환 (-10 + 3 + 3 = -4 < 0 이지만 서울·부산 동시 적용 불가)
            dl_row("임기시험법", "N0001", "임기시험법", 6000, "접수", "심의", -10, false),
            dl_row("임기시험법@서울특별시", "O0001", "서울 조례", 6000, "심의", "공고", 3, false),
            dl_row("임기시험법@부산광역시", "O0002", "부산 조례", 6000, "공고", "접수", 3, false),
        ],
    ))
    .unwrap();

    let shards1 = root.join("shards1");
    let out1 = root.join("out1");
    write_lines(&shards1, &cross_lines);
    run(&shards1, &out1, false);
    let st1 = stats(&out1);
    assert_eq!(st1["definition_conflicts"], 0, "타 지자체 정의 쌍 및 지역 범위 정의는 0건: {st1}");
    assert_eq!(st1["farkas_conflicts"], 0, "타 지자체 2간선·3간선 혼합 기한 순환은 0건: {st1}");

    // 3) 양성 대조 + 타 지자체 비혼입 + 순수 국가 순환 미복제:
    //    - 같은 서울 지자체 안의 두 조례가 충돌할 때 같은 그룹의 부산 조례는 서울 variants 에 끼지 않는다.
    //    - 순수 국가법령 내부 기한 순환(개시<->승인)이 있을 때 무관한 서울/부산 조례 간선이 같은 그룹에 있어도
    //      순수 국가 기한 순환은 fam="임기시험법" 으로 정확히 1건만 방출된다.
    let same_org_and_nat_lines = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법@서울특별시", "전담기구", "조례", "", "O0001", "서울 제1조례", 2000,
                "본청 기획조정실 산하 상설 행정과", false,
            ),
            def_row(
                "임기시험법@서울특별시", "전담기구", "조례", "", "O0003", "서울 제2조례", 2000,
                "외부 민간 위탁 출연 연구원 센터", false,
            ),
            def_row(
                "임기시험법@부산광역시", "전담기구", "조례", "", "O0002", "부산 조례", 2000,
                "부산항만 물류 진흥 특별 위원회", false,
            ),
        ],
        vec![
            dl_row("임기시험법", "N0001", "임기시험법", 1000, "개시", "승인", -10, false),
            dl_row("임기시험법", "N0001", "임기시험법", 2000, "승인", "개시", 4, false),
            dl_row("임기시험법@서울특별시", "O0001", "서울 조례", 3000, "점검", "보고", 7, false),
            dl_row("임기시험법@부산광역시", "O0002", "부산 조례", 3000, "점검", "보고", 9, false),
        ],
    ))
    .unwrap();

    let shards2 = root.join("shards2");
    let out2 = root.join("out2");
    write_lines(&shards2, &same_org_and_nat_lines);
    run(&shards2, &out2, false);
    let st2 = stats(&out2);
    assert_eq!(st2["definition_conflicts"], 1, "같은 지자체(서울) 정의 불일치 1건: {st2}");
    assert_eq!(st2["farkas_conflicts"], 1, "순수 국가 기한 순환 1건(지자체 중복 복제 없음): {st2}");

    let dconf2 = fs::read_to_string(out2.join("definition_conflicts.jsonl")).unwrap();
    let drow2: Value = serde_json::from_str(dconf2.lines().next().unwrap()).unwrap();
    assert_eq!(drow2["family"], "임기시험법@서울특별시");
    assert_eq!(drow2["variants"].as_array().unwrap().len(), 2, "부산 조례 미혼입: {drow2}");
    assert!(!dconf2.contains("부산"), "서울 충돌 카드에 부산 출처가 섞이면 안 됨: {dconf2}");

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
                "임기시험법", "공직자", "법", "", "N0001", "임기시험법", 2000,
                "중앙행정기관 소속 정규직 공무원 전원", false,
            ),
            def_row(
                "임기시험법", "공직자", "법", "", "N0001", "임기시험법", 3000,
                "지방자치단체 소속 공무원 전원", false,
            ),
            def_row(
                "임기시험법@서울특별시", "공직자", "조례", "", "O0001", "서울특별시 임기시험 조례", 2000,
                "중앙행정기관 소속 정규직 공무원 전원", true,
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
    assert_eq!(st1["definition_conflicts"], 1, "국가 카드 1건만(서울 중복 없음): {st1}");
    let dconf1 = fs::read_to_string(out1.join("definition_conflicts.jsonl")).unwrap();
    let drow1: Value = serde_json::from_str(dconf1.lines().next().unwrap()).unwrap();
    assert_eq!(drow1["family"], "임기시험법", "{dconf1}");
    assert!(!dconf1.contains("서울특별시"), "중복 관할 카드가 나오면 안 된다: {dconf1}");

    // INV-10 음성 대조: 같은 국가 불일치에 서울 조례가 기존 국가 군집에 없는 새 변형(ext=true)을
    // 보태면 그 변형은 국가 단독 검사가 보지 못한 것이므로 관할 카드가 방출돼야 한다(2건).
    let lines2 = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법", "공직자", "법", "", "N0001", "임기시험법", 2000,
                "중앙행정기관 소속 정규직 공무원 전원", false,
            ),
            def_row(
                "임기시험법", "공직자", "법", "", "N0001", "임기시험법", 3000,
                "지방자치단체 소속 공무원 전원", false,
            ),
            def_row(
                "임기시험법@서울특별시", "공직자", "조례", "", "O0001", "서울특별시 임기시험 조례", 2000,
                "중앙행정기관 소속 정규직 공무원 전원", true,
            ),
            def_row(
                "임기시험법@서울특별시", "공직자", "조례", "", "O0001", "서울특별시 임기시험 조례", 4000,
                "임기제 공무원 및 무기계약직 근로자 전원", true,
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
    assert_eq!(st2["definition_conflicts"], 2, "새 변형이면 관할 카드도 방출: {st2}");
    let dconf2 = fs::read_to_string(out2.join("definition_conflicts.jsonl")).unwrap();
    let fams: BTreeSet<String> = dconf2
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["family"].as_str().unwrap().to_string())
        .collect();
    assert!(fams.contains("임기시험법") && fams.contains("임기시험법@서울특별시"), "{fams:?}");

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
                "임기시험법", "공직자", "법", "", "N0001", "임기시험법", 2000,
                "중앙행정기관 소속 정규직 공무원 전원", false,
            ),
            def_row(
                "임기시험법", "공직자", "법", "", "N0001", "임기시험법", 3000,
                "지방자치단체 소속 공무원 전원", false,
            ),
            def_row(
                "임기시험법@서울특별시", "공직자", "조례", "", "O0001", "서울특별시 임기시험 조례", 2000,
                "중앙행정기관 소속 정규직 공무원 전원", false,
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
    assert_eq!(st1["definition_conflicts"], 1, "국가 카드 1건만(서울 재진술 중복 없음): {st1}");
    let dconf1 = fs::read_to_string(out1.join("definition_conflicts.jsonl")).unwrap();
    let drow1: Value = serde_json::from_str(dconf1.lines().next().unwrap()).unwrap();
    assert_eq!(drow1["family"], "임기시험법", "{dconf1}");
    assert_eq!(drow1["variants"].as_array().unwrap().len(), 2, "{dconf1}");
    assert!(!dconf1.contains("서울특별시"), "재진술 관할 카드가 나오면 안 된다: {dconf1}");

    // INV-10 음성 대조: 서울 조례가 A를 재진술하면서 새 변형 C도 함께 가지면(3군집 > 국가 2군집)
    // 국가 카드 + 관할 카드(서울 변형 포함) 2건이 돼야 한다.
    let lines2 = klaw_rec::shard_lines(&records_def_dl(
        vec![
            def_row(
                "임기시험법", "공직자", "법", "", "N0001", "임기시험법", 2000,
                "중앙행정기관 소속 정규직 공무원 전원", false,
            ),
            def_row(
                "임기시험법", "공직자", "법", "", "N0001", "임기시험법", 3000,
                "지방자치단체 소속 공무원 전원", false,
            ),
            def_row(
                "임기시험법@서울특별시", "공직자", "조례", "", "O0001", "서울특별시 임기시험 조례", 2000,
                "중앙행정기관 소속 정규직 공무원 전원", false,
            ),
            def_row(
                "임기시험법@서울특별시", "공직자", "조례", "", "O0001", "서울특별시 임기시험 조례", 4000,
                "임기제 공무원 및 무기계약직 근로자 전원", false,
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
    assert_eq!(st2["definition_conflicts"], 2, "새 변형이면 관할 카드도 방출: {st2}");
    let dconf2 = fs::read_to_string(out2.join("definition_conflicts.jsonl")).unwrap();
    let seoul_card: Value = dconf2
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|r| r["family"] == "임기시험법@서울특별시")
        .unwrap_or_else(|| panic!("서울 관할 카드가 없다: {dconf2}"));
    assert_eq!(seoul_card["variants"].as_array().unwrap().len(), 3, "{seoul_card}");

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
            dl_row("임기시험법", "N0001", "임기시험법", 3000, "신청", "통보", -10, false),
            dl_row("임기시험법", "N0001", "임기시험법", 4000, "통보", "신청", 5, false),
            dl_row(
                "임기시험법@서울특별시", "O0001", "서울특별시 임기시험 조례", 4000, "통보", "신청", 5, false,
            ),
        ],
    ))
    .unwrap();
    let shards1 = root.join("shards1");
    let out1 = root.join("out1");
    write_lines(&shards1, &lines);
    run(&shards1, &out1, false);

    let st1 = stats(&out1);
    assert_eq!(st1["farkas_conflicts"], 1, "국가 순환 카드 1건만(서울 재진술 중복 없음): {st1}");
    let fconf1 = fs::read_to_string(out1.join("farkas_conflicts.jsonl")).unwrap();
    let frow1: Value = serde_json::from_str(fconf1.lines().next().unwrap()).unwrap();
    assert_eq!(frow1["fam"], "임기시험법", "{fconf1}");
    assert!(!fconf1.contains("서울특별시"), "재진술 관할 카드가 나오면 안 된다: {fconf1}");

    // INV-10 음성 대조: 서울 조례가 국가 간선과 다른 가중치(+3)의 새 간선을 보태면
    // 국가 순환 1건 + 서울 관할 새 순환 1건(간선 -10 +3 = -7 < 0)으로 2건이 돼야 한다.
    let lines2 = klaw_rec::shard_lines(&records_def_dl(
        vec![],
        vec![
            dl_row("임기시험법", "N0001", "임기시험법", 3000, "신청", "통보", -10, false),
            dl_row("임기시험법", "N0001", "임기시험법", 4000, "통보", "신청", 5, false),
            dl_row(
                "임기시험법@서울특별시", "O0001", "서울특별시 임기시험 조례", 4000, "통보", "신청", 3, false,
            ),
        ],
    ))
    .unwrap();
    let shards2 = root.join("shards2");
    let out2 = root.join("out2");
    write_lines(&shards2, &lines2);
    run(&shards2, &out2, false);

    let st2 = stats(&out2);
    assert_eq!(st2["farkas_conflicts"], 2, "국가 순환 + 서울 새 간선 순환: {st2}");
    let fconf2 = fs::read_to_string(out2.join("farkas_conflicts.jsonl")).unwrap();
    assert!(fconf2.contains("임기시험법@서울특별시"), "서울 관할 카드가 있어야 한다: {fconf2}");
    let seoul_card: Value = fconf2
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|r| r["fam"] == "임기시험법@서울특별시")
        .unwrap_or_else(|| panic!("서울 관할 카드가 없다: {fconf2}"));
    assert!(seoul_card.to_string().contains("서울특별시 임기시험 조례"), "{seoul_card}");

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
                "임기시험법", "공직자", "법", "", "N0001", "임기시험법", 2000,
                "중앙행정기관 소속 정규직 공무원 전원", true,
            ),
            def_row(
                "임기시험법", "공직자", "법", "", "N0001", "임기시험법", 3000,
                "지방자치단체 소속 공무원 전원", false,
            ),
            def_row(
                "임기시험법@서울특별시", "공직자", "조례", "", "O0001", "서울특별시 임기시험 조례", 2000,
                "중앙행정기관 소속 정규직 공무원 전원", false,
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
    assert_eq!(st["definition_conflicts"], 2, "국가 카드 + 서울 관할 카드: {st}");
    let dconf = fs::read_to_string(out.join("definition_conflicts.jsonl")).unwrap();
    let fams: BTreeSet<String> = dconf
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["family"].as_str().unwrap().to_string())
        .collect();
    assert!(fams.contains("임기시험법") && fams.contains("임기시험법@서울특별시"), "{fams:?}");
    let seoul_card: Value = dconf
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|r| r["family"] == "임기시험법@서울특별시")
        .unwrap_or_else(|| panic!("서울 관할 카드가 없다: {dconf}"));
    assert_eq!(seoul_card["variants"].as_array().unwrap().len(), 2, "{seoul_card}");
    assert!(seoul_card.to_string().contains("서울특별시 임기시험 조례"), "{seoul_card}");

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
            dl_row("임기시험법", "N0001", "임기시험법", 3000, "신청", "통보", -10, false),
            dl_row("임기시험법", "N0001", "임기시험법", 4000, "통보", "신청", 5, true),
            dl_row(
                "임기시험법@서울특별시", "O0001", "서울특별시 임기시험 조례", 4000, "통보", "신청", 5, false,
            ),
        ],
    ))
    .unwrap();
    let shards = root.join("shards");
    let out = root.join("out");
    write_lines(&shards, &lines);
    run(&shards, &out, false);

    let st = stats(&out);
    assert_eq!(st["farkas_conflicts"], 2, "국가 순환 + 서울 관할 순환: {st}");
    let fconf = fs::read_to_string(out.join("farkas_conflicts.jsonl")).unwrap();
    let fams: BTreeSet<String> = fconf
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["fam"].as_str().unwrap().to_string())
        .collect();
    assert!(fams.contains("임기시험법") && fams.contains("임기시험법@서울특별시"), "{fams:?}");
    let seoul_card: Value = fconf
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|r| r["fam"] == "임기시험법@서울특별시")
        .unwrap_or_else(|| panic!("서울 관할 카드가 없다: {fconf}"));
    assert!(seoul_card.to_string().contains("서울특별시 임기시험 조례"), "{seoul_card}");

    let _ = fs::remove_dir_all(&root);
}
