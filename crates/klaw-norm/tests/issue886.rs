//! #886 회귀 시험: 구간 대표 정규화·타입 검증·변형 대표성·기한 정규 대표·이름 일관성·중복 키·scope·하드링크·정리·탐침
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_klaw-norm")
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "klaw_norm_886_{name}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

fn write_shards(dir: &Path, norm: &[String], qty: &[String], def: &[String], dl: &[String]) {
    fs::create_dir_all(dir).unwrap();
    for (pre, lines) in [("norm", norm), ("qty", qty), ("def", def), ("dl", dl)] {
        let body = lines.iter().map(|l| format!("{l}\n")).collect::<String>();
        fs::write(dir.join(format!("{pre}-00.jsonl")), body).unwrap();
    }
}

fn run(shards: &Path, out: &Path, extra: &[&str]) -> Output {
    Command::new(bin())
        .arg("check")
        .arg("--shards")
        .arg(shards)
        .arg("--out")
        .arg(out)
        .args(extra)
        .output()
        .unwrap()
}

fn norm_rec(law: &str, name: &str, modal: &str, art: i64, idx: i64) -> String {
    serde_json::json!({
        "fam": "시험법", "subj": "장관", "act": "허가", "law": law, "law_name": name,
        "art": art, "para": 1, "item": 0, "idx": idx, "level": 1, "role": "주체",
        "mod": modal, "conds": [], "excs": [], "qual": [], "text": "장관은 허가해야 한다.",
        "obj_raw": "허가", "readings": 1, "ext": false
    })
    .to_string()
}

fn qty_rec(
    subj: &str,
    law: &str,
    art: i64,
    lo: serde_json::Value,
    hi: serde_json::Value,
    hi_open: bool,
    text: &str,
) -> String {
    serde_json::json!({
        "fam": "시험법", "subj": subj, "act": "|정하다", "kind": "명",
        "law": law, "law_name": "시험법", "level": 1, "art": art, "para": 1, "item": 0,
        "lo": lo, "hi": hi, "lo_open": false, "hi_open": hi_open,
        "mod": "OBL", "conds": [], "qqual": null, "anaph": false, "defin": true,
        "ext": false, "readings": 1, "text": text
    })
    .to_string()
}

#[test]
fn qty_dedup_normalizes_interval_value_and_ignores_hi_open_without_hi() {
    let root = tmpdir("qty_dedup");
    let shards = root.join("shards");
    let out = root.join("out");
    let mut lines = Vec::new();
    // 같은 값 1..1 의 다른 표기([2,2], [1,1]) 는 한 대표로 합쳐져 2..2 와의 충돌이 한 번만 난다
    lines.push(qty_rec(
        "위원회의 위원",
        "000001",
        1000,
        serde_json::json!([2, 2]),
        serde_json::json!([2, 2]),
        false,
        "위원회의 위원 임기는 1년이다.",
    ));
    lines.push(qty_rec(
        "위원회의 위원",
        "000001",
        1000,
        serde_json::json!([1, 1]),
        serde_json::json!([1, 1]),
        false,
        "위원회의 위원 임기는 1년이다.",
    ));
    lines.push(qty_rec(
        "위원회의 위원",
        "000002",
        2000,
        serde_json::json!([2, 1]),
        serde_json::json!([2, 1]),
        false,
        "위원회의 위원 임기는 2년이다.",
    ));
    // 상한이 없는 구간은 hi_open 차이로 대표가 갈리지 않는다
    lines.push(qty_rec(
        "다른위원회의 위원",
        "000001",
        3000,
        serde_json::json!([5, 1]),
        serde_json::Value::Null,
        true,
        "다른위원회의 위원 기한은 5명 이상이다.",
    ));
    lines.push(qty_rec(
        "다른위원회의 위원",
        "000001",
        3000,
        serde_json::json!([5, 1]),
        serde_json::Value::Null,
        false,
        "다른위원회의 위원 기한은 5명 이상이다.",
    ));
    lines.push(qty_rec(
        "다른위원회의 위원",
        "000002",
        4000,
        serde_json::json!([1, 1]),
        serde_json::json!([4, 1]),
        false,
        "다른위원회의 위원 기한은 4명 이하이다.",
    ));
    write_shards(&shards, &[], &lines, &[], &[]);
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let rows = fs::read_to_string(out.join("quantity_conflicts.jsonl")).unwrap();
    assert_eq!(
        rows.lines().count(),
        2,
        "대표 중복 제거 뒤 충돌이 한 번씩만 나와야 한다: {rows}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn qty_and_norm_law_art_para_types_are_validated() {
    let root = tmpdir("types");
    let shards = root.join("shards");
    let out = root.join("out");
    // Qty: law 숫자, art 참거짓, art 문자열, para 문자열
    let base = qty_rec(
        "위원회의 위원",
        "000001",
        1000,
        serde_json::json!([1, 1]),
        serde_json::json!([2, 1]),
        false,
        "값",
    );
    for (k, v) in [
        ("law", serde_json::json!(1)),
        ("art", serde_json::json!(true)),
        ("art", serde_json::json!("1000")),
        ("para", serde_json::json!("1")),
    ] {
        let mut rec: serde_json::Value = serde_json::from_str(&base).unwrap();
        rec[k] = v.clone();
        write_shards(&shards, &[], &[rec.to_string()], &[], &[]);
        let r = run(&shards, &out, &[]);
        assert!(!r.status.success(), "qty {k}={v} 는 거부돼야 한다");
    }
    // Norm: law 숫자, art 참거짓, para 참거짓
    let nbase = norm_rec("000001", "시험법", "OBL", 1000, 1);
    for (k, v) in [
        ("law", serde_json::json!(1)),
        ("art", serde_json::json!(true)),
        ("para", serde_json::json!(true)),
    ] {
        let mut rec: serde_json::Value = serde_json::from_str(&nbase).unwrap();
        rec[k] = v.clone();
        write_shards(&shards, &[rec.to_string()], &[], &[], &[]);
        let r = run(&shards, &out, &[]);
        assert!(!r.status.success(), "norm {k}={v} 는 거부돼야 한다");
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn def_variants_show_largest_and_report_omitted_members() {
    let root = tmpdir("defvar");
    let shards = root.join("shards");
    let out = root.join("out");
    let bodies = [
        "산림 보호 구역 안의 모든 토지와 건축물",
        "수질 오염 방지 시설을 운영하는 사업장",
        "항만 배후 단지에 입주한 물류 기업",
        "도시 철도 승강장 안전 설비의 전부",
        "농업용 저수지 둑의 상시 관리 구역",
        "전력 계통 예비 설비의 물리적 범위",
        "통신 구간 접속 장비의 설치 공간",
    ];
    let mut lines = Vec::new();
    let mut n = 0;
    // 작은 변형 일곱 개(각 2건)를 먼저, 큰 변형(10건)을 마지막에 둔다
    for body in bodies.iter() {
        for _ in 0..2 {
            lines.push(
                serde_json::json!({
                    "fam": "시험법", "term": "공직자", "scope": "법", "scope_key": "",
                    "law": "000001", "law_name": "시험법", "art": 2000, "para": 1, "item": 1000,
                    "body": body, "text": format!("\"공직자\"란 {body}를 말한다."), "ext": false
                })
                .to_string(),
            );
            n += 1;
        }
    }
    let big = "대형 변형 정의 본문: 중앙 행정 기관 소속 공무원 및 공공 기관 임직원 전원";
    for _ in 0..10 {
        lines.push(
            serde_json::json!({
                "fam": "시험법", "term": "공직자", "scope": "법", "scope_key": "",
                "law": "000002", "law_name": "시험법", "art": 2000, "para": 1, "item": 1000,
                "body": big, "text": format!("\"공직자\"란 {big}을 말한다."), "ext": false
            })
            .to_string(),
        );
        n += 1;
    }
    assert_eq!(n, 24);
    write_shards(&shards, &[], &[], &lines, &[]);
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let rows = fs::read_to_string(out.join("definition_conflicts.jsonl")).unwrap();
    let row: serde_json::Value = serde_json::from_str(rows.lines().next().unwrap()).unwrap();
    let vars = row["variants"].as_array().unwrap();
    assert_eq!(vars.len(), 6);
    assert_eq!(vars[0]["count"], 10, "최대 변형이 앞에 와야 한다: {rows}");
    assert_eq!(row["variants_omitted"], 2);
    assert_eq!(
        row["variants_omitted_members"], 4,
        "빠진 변형 두 개(각 2건)의 합: {rows}"
    );
    let _ = fs::remove_dir_all(&root);
}

fn dl_record(
    from: &str,
    to: &str,
    w: i64,
    law_name: &str,
    art: i64,
    text: &str,
) -> serde_json::Value {
    serde_json::json!({
        "fam": "기한시험법", "law": "000001", "law_name": law_name,
        "art": art, "para": 1, "item": 0, "ext": false,
        "e_from": from, "e_to": to, "w": w, "text": text
    })
}

#[test]
fn dl_representative_source_and_sources_order_are_order_independent() {
    let root = tmpdir("dlrep");
    let shards = root.join("shards");
    let a1 = dl_record(
        "신청",
        "통보",
        -10,
        "나법",
        2000,
        "신청일부터 10일 전에 통보",
    );
    let a2 = dl_record("신청", "통보", -10, "가법", 1000, "신청 전 10일까지 통보");
    let b = dl_record(
        "통보",
        "신청",
        5,
        "기한시험법",
        1000,
        "통보일부터 5일 내 신청",
    );
    let fwd = [a1.clone(), a2.clone(), b.clone()];
    let rev = [a2.clone(), a1.clone(), b.clone()];
    write_shards(
        &shards,
        &[],
        &[],
        &[],
        &fwd.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
    );
    let out_fwd = root.join("out_fwd");
    let r = run(&shards, &out_fwd, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    write_shards(
        &shards,
        &[],
        &[],
        &[],
        &rev.iter().map(|v| v.to_string()).collect::<Vec<_>>(),
    );
    let out_rev = root.join("out_rev");
    let r = run(&shards, &out_rev, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let f1 = fs::read_to_string(out_fwd.join("farkas_conflicts.jsonl")).unwrap();
    let f2 = fs::read_to_string(out_rev.join("farkas_conflicts.jsonl")).unwrap();
    assert_eq!(f1.lines().count(), 1, "{f1}");
    assert_eq!(
        f1, f2,
        "입력 순서를 바꾸면 대표 출처·sources 순서가 같아야 한다"
    );
    let row: serde_json::Value = serde_json::from_str(f1.lines().next().unwrap()).unwrap();
    let c = row["constraints"].as_array().unwrap();
    let edge = c.iter().find(|x| x["w"] == -10).unwrap();
    assert_eq!(
        edge["law"], "가법",
        "내용 기준 정규 대표(가법)여야 한다: {edge}"
    );
    let srcs = edge["sources"].as_array().unwrap();
    assert_eq!(srcs[0]["law"], "가법");
    assert_eq!(srcs[1]["law"], "나법");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dl_event_names_are_trimmed_and_discarded_records_are_validated() {
    let root = tmpdir("dlevents");
    let shards = root.join("shards");
    let out = root.join("out");
    // 말미 공백이 있어도 같은 사건으로 묶여 순환이 잡힌다
    let a = dl_record(
        "신청 ",
        "통보",
        -10,
        "기한시험법",
        1000,
        "신청 10일 전 통보",
    );
    let b = dl_record("통보", "신청", 5, "기한시험법", 2000, "통보 5일 내 신청");
    write_shards(&shards, &[], &[], &[], &[a.to_string(), b.to_string()]);
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let rows = fs::read_to_string(out.join("farkas_conflicts.jsonl")).unwrap();
    assert_eq!(
        rows.lines().count(),
        1,
        "공백 뒤 사건 이름이 순환으로 잡혀야 한다: {rows}"
    );
    assert!(
        rows.contains("\"from\": \"신청\""),
        "사건 이름을 다듬어 낸다: {rows}"
    );

    // 버려지는 자기 간선(가중치 0 이상) 레코드도 깨진 법령 이름·조를 거부한다
    let mut bad_name = dl_record("신청", "신청", 0, "기한시험법", 1000, "자기 간선");
    bad_name.as_object_mut().unwrap().remove("law_name");
    write_shards(&shards, &[], &[], &[], &[bad_name.to_string()]);
    assert!(
        !run(&shards, &out, &[]).status.success(),
        "법령 이름 없는 버려지는 레코드는 거부"
    );
    let mut bad_art = dl_record("신청", "신청", 0, "기한시험법", 1000, "자기 간선");
    bad_art["art"] = serde_json::json!("1000");
    write_shards(&shards, &[], &[], &[], &[bad_art.to_string()]);
    assert!(
        !run(&shards, &out, &[]).status.success(),
        "조가 문자열인 버려지는 레코드는 거부"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn grouper_rejects_law_name_mismatch_within_and_across_groups() {
    let root = tmpdir("lawname");
    let shards = root.join("shards");
    let out = root.join("out");
    // 한 후보 안에서 같은 법령 ID 의 이름이 다르다
    let lines = vec![
        norm_rec("000001", "가법", "OBL", 1000, 1),
        norm_rec("000001", "나법", "PROH", 2000, 2),
    ];
    write_shards(&shards, &lines, &[], &[], &[]);
    assert!(
        !run(&shards, &out, &[]).status.success(),
        "한 후보 안 같은 법령 ID 이름 불일치"
    );
    // 서로 다른 그룹(다른 subj/act)에서 같은 법령 ID 가 다른 이름으로 등장한다
    let mut lines = Vec::new();
    let mk = |subj: &str, act: &str, law: &str, name: &str, modal: &str, art: i64, idx: i64| {
        serde_json::json!({
            "fam": "시험법", "subj": subj, "act": act, "law": law, "law_name": name,
            "art": art, "para": 1, "item": 0, "idx": idx, "level": 1, "role": "주체",
            "mod": modal, "conds": [], "excs": [], "qual": [], "text": "내용.",
            "obj_raw": "행위", "readings": 1, "ext": false
        })
        .to_string()
    };
    lines.push(mk("장관", "허가", "000001", "가법", "OBL", 1000, 1));
    lines.push(mk("장관", "허가", "000002", "나법", "PROH", 2000, 2));
    lines.push(mk("청장", "승인", "000001", "다른법", "OBL", 3000, 3));
    lines.push(mk("청장", "승인", "000003", "라법", "PROH", 4000, 4));
    write_shards(&shards, &lines, &[], &[], &[]);
    assert!(
        !run(&shards, &out, &[]).status.success(),
        "다른 그룹 사이 같은 법령 ID 이름 불일치"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn shard_duplicate_key_and_def_scope_mismatch_are_errors() {
    let root = tmpdir("keys");
    let shards = root.join("shards");
    let out = root.join("out");
    // Qty 줄에 lo 키가 두 번 나온다
    let dup = r#"{"fam":"시험법","subj":"위원회의 위원","act":"|정하다","kind":"명","law":"000001","law_name":"시험법","art":1000,"para":1,"item":0,"lo":[1,1],"lo":[2,1],"hi":null,"lo_open":false,"hi_open":false,"mod":"OBL","conds":[],"qqual":null,"anaph":false,"defin":true,"ext":false,"readings":1,"text":"값"}"#;
    write_shards(&shards, &[], &[dup.to_string()], &[], &[]);
    let r = run(&shards, &out, &[]);
    assert!(!r.status.success(), "중복 키는 오류여야 한다");
    assert!(
        String::from_utf8_lossy(&r.stderr).contains("중복 키"),
        "{}",
        String::from_utf8_lossy(&r.stderr)
    );

    // Def scope 와 scope_key 불일치
    let mk_def = |scope: serde_json::Value, sk: serde_json::Value| {
        let mut v = serde_json::json!({
            "fam": "시험법", "term": "공직자", "scope": scope, "scope_key": sk,
            "law": "000001", "law_name": "시험법", "art": 2000, "para": 1, "item": 1000,
            "body": "소속 공무원을 말한다", "text": "정의", "ext": false
        });
        v.as_object_mut().unwrap();
        v.to_string()
    };
    for (scope, sk) in [
        (serde_json::json!("법"), serde_json::json!("000001:2000:1")),
        (serde_json::json!("항"), serde_json::json!("")),
        (serde_json::json!("항"), serde_json::json!("000001:2000:2")),
        (serde_json::json!("없는범위"), serde_json::json!("")),
    ] {
        write_shards(&shards, &[], &[], &[mk_def(scope.clone(), sk.clone())], &[]);
        assert!(
            !run(&shards, &out, &[]).status.success(),
            "{scope} {sk} 는 불일치"
        );
    }
    // 생산자 계약에 맞는 지역 범위는 통과하고 그룹도 된다
    let good = vec![
        mk_def(serde_json::json!("항"), serde_json::json!("000001:2000:1")),
        {
            let mut v: serde_json::Value = serde_json::from_str(&mk_def(
                serde_json::json!("항"),
                serde_json::json!("000001:2000:1"),
            ))
            .unwrap();
            v["body"] = serde_json::json!("선출직 정무직 위원만을 말한다");
            v.to_string()
        },
    ];
    write_shards(&shards, &[], &[], &good, &[]);
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert_eq!(
        fs::read_to_string(out.join("definition_conflicts.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn hardlink_duplicate_detected_and_failure_cleans_temp_dir() {
    let root = tmpdir("hardlink");
    let shards = root.join("shards");
    write_shards(&shards, &[], &[], &[], &[]);
    fs::hard_link(shards.join("norm-00.jsonl"), shards.join("norm-01.jsonl")).unwrap();
    let out = root.join("out");
    let r = run(&shards, &out, &[]);
    assert!(
        !r.status.success(),
        "하드링크로 같은 inode 를 가리키는 샤드는 중복이다"
    );
    assert!(String::from_utf8_lossy(&r.stderr).contains("같은 샤드 파일"));

    // 처리 중 패닉이 나면 임시 디렉터리가 남지 않는다
    let root2 = tmpdir("tmpclean");
    let shards2 = root2.join("shards");
    let mut bad: serde_json::Value =
        serde_json::from_str(&norm_rec("000001", "시험법", "OBL", 1000, 1)).unwrap();
    bad["mod"] = serde_json::json!("MAYBE");
    write_shards(&shards2, &[bad.to_string()], &[], &[], &[]);
    let out2 = root2.join("out");
    let r = run(&shards2, &out2, &[]);
    assert!(!r.status.success(), "잘못된 mod 는 실패해야 한다");
    let leftovers: Vec<String> = fs::read_dir(&out2)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".klaw-norm-tmp-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "실패 뒤 임시 디렉터리가 남았다: {leftovers:?}"
    );
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&root2);
}

#[cfg(unix)]
#[test]
fn dangling_symlink_output_into_shards_rejected_before_creation() {
    use std::os::unix::fs::symlink;
    let root = tmpdir("dangling");
    let shards = root.join("shards");
    write_shards(&shards, &[], &[], &[], &[]);
    let link = root.join("outlink");
    symlink(shards.join("newdir"), &link).unwrap();
    let out = link.join("sub");
    let r = run(&shards, &out, &[]);
    assert!(
        !r.status.success(),
        "입력 안을 가리키는 깨진 링크 출력 경로는 거부돼야 한다"
    );
    assert!(
        !shards.join("newdir").exists(),
        "거부 전에 입력 안에 디렉터리를 만들면 안 된다"
    );
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn non_utf8_arg_is_usage_error_and_probe_reports_flush_and_input_errors() {
    use std::io::Write;
    use std::os::unix::ffi::OsStringExt;
    let bad = std::ffi::OsString::from_vec(vec![b'x', 0xff]);
    let out = Command::new(bin()).arg("check").arg(bad).output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(2),
        "비UTF-8 인자는 사용법 오류이어야 한다: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!String::from_utf8_lossy(&out.stderr).contains("panicked"));

    // 작은 출력이 flush 에서 실패하면 종료 코드 0 이 아니다
    if Path::new("/dev/full").exists() {
        let full = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let mut child = Command::new(bin())
            .arg("probe-qty")
            .stdin(Stdio::piped())
            .stdout(Stdio::from(full))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all("\"3년 이내\"\n".as_bytes())
            .unwrap();
        let r = child.wait_with_output().unwrap();
        assert!(
            !r.status.success(),
            "flush 실패를 종료 코드 0 으로 숨기면 안 된다"
        );
    }

    // 입력 오류로 끝나기 전에 앞부분 정상 출력을 비운다
    let mut child = Command::new(bin())
        .arg("probe-qty")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut si = child.stdin.take().unwrap();
        si.write_all("\"3년 이내\"\nnot json\n".as_bytes()).unwrap();
    }
    let r = child.wait_with_output().unwrap();
    assert_eq!(r.status.code(), Some(2));
    let so = String::from_utf8_lossy(&r.stdout);
    assert!(
        so.starts_with('['),
        "앞부분 정상 출력이 남아야 한다: {so:?}"
    );
}

#[cfg(unix)]
#[test]
fn many_norm_shards_do_not_keep_all_side_files_open() {
    // 옆 기록 파일을 샤드 수만큼 열어 두면 열린 파일 제한에서 실패하며,
    // 캐시에서 밀려난 초기 샤드의 첫 후보(00)와 마지막 샤드의 B등급 대표(47)도 정확히 다시 읽어야 한다.
    let root = tmpdir("fd");
    let shards = root.join("shards");
    fs::create_dir_all(&shards).unwrap();
    for i in 0..48 {
        let p = shards.join(format!("norm-{i:02}.jsonl"));
        let mut a: serde_json::Value =
            serde_json::from_str(&norm_rec("000001", "가법", "OBL", 1000, i + 1)).unwrap();
        let mut b: serde_json::Value =
            serde_json::from_str(&norm_rec("000002", "나법", "PROH", 2000, 100 + i)).unwrap();
        if i < 47 {
            // 0..46 은 읽기 의존(C 등급), 47 은 엄격 B 등급 대표
            a["readings"] = serde_json::json!(2);
            a["text"] = serde_json::json!(format!("초기 후보 본문 {i}"));
            b["text"] = serde_json::json!(format!("상대 후보 본문 {i}"));
        } else {
            a["text"] = serde_json::json!("최종 B등급 대표 가법 본문");
            b["text"] = serde_json::json!("최종 B등급 대표 나법 본문");
        }
        let lines = [a.to_string(), b.to_string()];
        fs::write(
            &p,
            lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
        )
        .unwrap();
    }
    for pre in ["qty", "def", "dl"] {
        fs::write(shards.join(format!("{pre}-00.jsonl")), "").unwrap();
    }
    let out = root.join("out");
    let r = Command::new("sh")
        .arg("-c")
        .arg("ulimit -n 32; exec \"$@\"")
        .arg("sh")
        .arg(bin())
        .args([
            "check",
            "--shards",
            shards.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--jobs",
            "1",
        ])
        .output()
        .unwrap();
    assert!(
        r.status.success(),
        "옆 기록 파일을 모두 열어 두면 안 된다: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    let stats: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("check_stats.json")).unwrap()).unwrap();
    assert_eq!(stats["conflicts"], 48);
    assert_eq!(stats["conflict_groups"], 1);
    let grp: serde_json::Value = serde_json::from_str(
        fs::read_to_string(out.join("conflict_groups.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(grp["x"]["law"], "가법");
    assert_eq!(grp["y"]["law"], "나법");
    assert_eq!(grp["grade"], "B");
    assert_eq!(grp["members"], 48);
    assert_eq!(grp["rep"]["a"]["text"], "최종 B등급 대표 가법 본문");
    assert_eq!(grp["rep"]["b"]["text"], "최종 B등급 대표 나법 본문");
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn out_traversing_missing_subdir_inside_shards_via_dotdot_rejected_without_polluting_shards() {
    use std::os::unix::fs::symlink;
    let root = tmpdir("dotdot_shards");
    let shards = root.join("shards");
    write_shards(&shards, &[], &[], &[], &[]);
    // 직접 `<shards>/ghost/../../outside_out` 로 지정하면 최종 경로는 밖이지만 create_dir_all 이 shards/ghost 를 만들 수 있다
    let tricky = shards
        .join("ghost")
        .join("..")
        .join("..")
        .join("outside_out");
    let r = run(&shards, &tricky, &[]);
    assert!(
        !r.status.success(),
        "입력 안 미존재 하위 경로를 거치는 --out 은 거부돼야 한다"
    );
    assert!(
        !shards.join("ghost").exists(),
        "입력 디렉터리 안에 빈 폴더가 생기면 안 된다"
    );

    // 심볼릭 링크 경유 `<link_to_shards>/ghost2/../../outside_out2` 도 마찬가지다
    let link = root.join("slink");
    symlink(&shards, &link).unwrap();
    let tricky_link = link
        .join("ghost2")
        .join("..")
        .join("..")
        .join("outside_out2");
    let r2 = run(&shards, &tricky_link, &[]);
    assert!(
        !r2.status.success(),
        "링크 경유 입력 내부 미존재 경로 우회도 거부돼야 한다"
    );
    assert!(
        !shards.join("ghost2").exists(),
        "링크 경유에서도 입력 안에 폴더가 생기면 안 된다"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn dl_duplicate_active_sets_do_not_trigger_false_truncation() {
    // 분리된 음수 2-순환 8개: 고유 활성 집합은 3^8 = 6,561 (<= 8,192)개이지만
    // 스택 pop 횟수는 1 + 2*(3^8 - 2^8) = 12,611 (> 8,192)회다.
    // 중복 활성 집합을 라운드로 세지 않으므로 절단 없이 8건 모두 방출돼야 한다.
    let root = tmpdir("dl_notrunc");
    let shards = root.join("shards");
    let out = root.join("out");
    let mut lines = Vec::new();
    for c in 0..8i64 {
        let u = format!("사건가{c}");
        let v = format!("사건나{c}");
        lines.push(dl_record(&u, &v, -10, "기한시험법", (c + 1) * 1000, "10일 전").to_string());
        lines.push(dl_record(&v, &u, 5, "기한시험법", (c + 1) * 1000 + 1, "5일 내").to_string());
    }
    write_shards(&shards, &[], &[], &[], &lines);
    let r = run(&shards, &out, &[]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let stats: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("check_stats.json")).unwrap()).unwrap();
    assert_eq!(stats["farkas_conflicts"], 8);
    assert_eq!(
        stats["dl_cycle_truncated_groups"], 0,
        "중복 활성 집합 때문에 거짓 절단되면 안 된다: {stats}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn def_single_group_validation_and_order_independent_representatives() {
    let root = tmpdir("def_rep_single");
    let shards = root.join("shards");
    let out = root.join("out");

    // 1건짜리 정의 그룹이어도 깨진 필드(law_name 누락, ext 타입 오류, 섹션 비정수 item)는 거부된다
    for bad in [
        serde_json::json!({
            "fam": "시험법", "term": "단독용어", "scope": "법", "scope_key": "",
            "law": "000001", "art": 2000, "para": 1, "item": 0,
            "body": "본문", "text": "정의", "ext": false
        }),
        serde_json::json!({
            "fam": "시험법", "term": "단독용어", "scope": "법", "scope_key": "",
            "law": "000001", "law_name": "시험법", "art": 600_001_000i64, "para": 1, "item": "깨진호",
            "body": "본문", "text": "정의", "ext": false
        }),
        serde_json::json!({
            "fam": "시험법", "term": "단독용어", "scope": "법", "scope_key": "",
            "law": "000001", "law_name": "시험법", "art": 2000, "para": 1, "item": false,
            "body": "본문", "text": "정의", "ext": false
        }),
    ] {
        write_shards(&shards, &[], &[], &[bad.to_string()], &[]);
        assert!(
            !run(&shards, &out, &[]).status.success(),
            "깨진 1건 정의 레코드는 거부돼야 한다: {bad}"
        );
    }

    // 같은 변형 안에 ext 와 비ext·여러 법령이 섞여도 입력 순서와 무관하게 비외부 정규 대표를 고르며,
    // 전역 범위(법 대 영)는 같은 (fam, term, "") 그룹으로 묶인다.
    let d_ext = serde_json::json!({
        "fam": "시험법", "term": "공직자", "scope": "법", "scope_key": "",
        "law": "000000", "law_name": "외부법", "art": 1000, "para": 1, "item": 0,
        "body": "중앙 행정 기관 소속 공무원 전원을 말한다", "text": "외부 정의", "ext": true
    });
    let d_nonext = serde_json::json!({
        "fam": "시험법", "term": "공직자", "scope": "영", "scope_key": "",
        "law": "000002", "law_name": "시험법 시행령", "art": 2000, "para": 1, "item": 0,
        "body": "중앙 행정 기관 소속 공무원 전원을 말한다", "text": "시행령 정의", "ext": false
    });
    let d_other = serde_json::json!({
        "fam": "시험법", "term": "공직자", "scope": "법", "scope_key": "",
        "law": "000001", "law_name": "시험법", "art": 2000, "para": 1, "item": 0,
        "body": "선출직 정무직 위원만을 말한다", "text": "법률 정의", "ext": false
    });
    let out1 = root.join("out1");
    let out2 = root.join("out2");
    write_shards(
        &shards,
        &[],
        &[],
        &[d_ext.to_string(), d_nonext.to_string(), d_other.to_string()],
        &[],
    );
    assert!(run(&shards, &out1, &[]).status.success());
    write_shards(
        &shards,
        &[],
        &[],
        &[d_other.to_string(), d_nonext.to_string(), d_ext.to_string()],
        &[],
    );
    assert!(run(&shards, &out2, &[]).status.success());
    let s1 = fs::read_to_string(out1.join("definition_conflicts.jsonl")).unwrap();
    let s2 = fs::read_to_string(out2.join("definition_conflicts.jsonl")).unwrap();
    assert_eq!(s1, s2, "정의 변형 대표는 입력 순서와 무관해야 한다");
    assert!(
        s1.contains("시행령 정의") && !s1.contains("외부 정의"),
        "비외부 정의가 대표여야 한다: {s1}"
    );

    // 수량 대표도 [2,2] 와 [1,1] 입력 순서가 바뀌어도 같은 출력을 낸다
    let q_a = qty_rec(
        "위원회의 위원",
        "000001",
        1000,
        serde_json::json!([2, 2]),
        serde_json::json!([2, 2]),
        false,
        "1년",
    );
    let q_b = qty_rec(
        "위원회의 위원",
        "000001",
        1000,
        serde_json::json!([1, 1]),
        serde_json::json!([1, 1]),
        false,
        "1년",
    );
    let q_c = qty_rec(
        "위원회의 위원",
        "000002",
        2000,
        serde_json::json!([2, 1]),
        serde_json::json!([2, 1]),
        false,
        "2년",
    );
    let qout1 = root.join("qout1");
    let qout2 = root.join("qout2");
    write_shards(
        &shards,
        &[],
        &[q_a.clone(), q_b.clone(), q_c.clone()],
        &[],
        &[],
    );
    assert!(run(&shards, &qout1, &[]).status.success());
    write_shards(&shards, &[], &[q_b, q_a, q_c], &[], &[]);
    assert!(run(&shards, &qout2, &[]).status.success());
    assert_eq!(
        fs::read_to_string(qout1.join("quantity_conflicts.jsonl")).unwrap(),
        fs::read_to_string(qout2.join("quantity_conflicts.jsonl")).unwrap(),
        "수량 대표도 중복 표현 순서와 무관해야 한다"
    );
    let _ = fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn more_edge_cases_nested_dup_escaped_key_scopes_idx_argv0_and_probe_ratio() {
    use std::io::Write;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::symlink;

    let root = tmpdir("edges_more");
    let shards = root.join("shards");
    let out = root.join("out");

    // 1. 유니코드 이스케이프 중복 키("lo" 대 "\u006co") 및 중첩 객체 안 중복 키 거부, 큰 정수(> u64::MAX) 허용
    let esc_dup = r#"{"fam":"시험법","subj":"위원회의 위원","act":"|정하다","kind":"명","law":"000001","law_name":"시험법","art":1000,"para":1,"item":0,"lo":[1,1],"\u006co":[2,1],"hi":null,"lo_open":false,"hi_open":false,"mod":"OBL","conds":[],"qqual":null,"anaph":false,"defin":true,"ext":false,"readings":1,"text":"값"}"#;
    write_shards(&shards, &[], &[esc_dup.to_string()], &[], &[]);
    assert!(
        !run(&shards, &out, &[]).status.success(),
        "유니코드 이스케이프 중복 키는 거부돼야 한다"
    );

    let nested_dup = r#"{"fam":"시험법","subj":"위원회의 위원","act":"|정하다","kind":"명","law":"000001","law_name":"시험법","art":1000,"para":1,"item":0,"lo":[1,1],"hi":null,"lo_open":false,"hi_open":false,"mod":"OBL","conds":[],"qqual":null,"anaph":false,"defin":true,"ext":false,"readings":1,"text":"값","extra":{"a":1,"a":2}}"#;
    write_shards(&shards, &[], &[nested_dup.to_string()], &[], &[]);
    assert!(
        !run(&shards, &out, &[]).status.success(),
        "중첩 객체 중복 키도 거부돼야 한다"
    );

    // 다른 샤드 종류의 열쇠 이름(norm 의 term, def 의 subj) 아래 중첩된 중복 키도 우회되지 않아야 한다
    let cross_kind_norm_dup = r#"{"fam":"시험법","subj":"장관","act":"허가","law":"000001","law_name":"시험법","art":1000,"para":1,"item":0,"idx":1,"level":1,"role":"주체","mod":"OBL","conds":[],"excs":[],"qual":[],"text":"장관은 허가해야 한다.","obj_raw":"허가","readings":1,"ext":false,"term":{"a":1,"a":2}}"#;
    write_shards(&shards, &[cross_kind_norm_dup.to_string()], &[], &[], &[]);
    let r_ck1 = run(&shards, &out, &[]);
    assert!(
        !r_ck1.status.success(),
        "norm 레코드의 term 중첩 중복 키도 거부돼야 한다"
    );
    assert!(String::from_utf8_lossy(&r_ck1.stderr).contains("중복 키"));

    let cross_kind_def_dup = r#"{"fam":"시험법","term":"공직자","scope":"법","scope_key":"","law":"000001","law_name":"시험법","art":2000,"para":1,"item":0,"body":"본문","text":"정의","ext":false,"subj":[{"x":1,"x":2}]}"#;
    write_shards(&shards, &[], &[], &[cross_kind_def_dup.to_string()], &[]);
    let r_ck2 = run(&shards, &out, &[]);
    assert!(
        !r_ck2.status.success(),
        "def 레코드의 subj 배열 안 중첩 중복 키도 거부돼야 한다"
    );
    assert!(String::from_utf8_lossy(&r_ck2.stderr).contains("중복 키"));

    // 음수 art·para 거부
    for (k, v) in [("art", -1000i64), ("para", -1i64)] {
        let mut neg_q: serde_json::Value = serde_json::from_str(&qty_rec(
            "위원회의 위원",
            "000001",
            1000,
            serde_json::json!([1, 1]),
            serde_json::Value::Null,
            false,
            "값",
        ))
        .unwrap();
        neg_q[k] = serde_json::json!(v);
        write_shards(&shards, &[], &[neg_q.to_string()], &[], &[]);
        assert!(
            !run(&shards, &out, &[]).status.success(),
            "음수 {k}={v} 는 거부돼야 한다"
        );
    }

    let big_qty = qty_rec(
        "위원회의 위원",
        "000001",
        1000,
        serde_json::json!([100_000_000_000_000_000_000_000i128, 1]),
        serde_json::Value::Null,
        false,
        "큰 수",
    );
    write_shards(&shards, &[], &[big_qty], &[], &[]);
    assert!(
        run(&shards, &out, &[]).status.success(),
        "u64 를 넘는 큰 유리수 구간도 통과해야 한다"
    );

    // 2. scope 조·장·절 정합과 scope 누락 + 비어 있지 않은 scope_key 거부, Norm 비정수 idx, 빈 사건 이름 거부
    for sc in ["조", "장", "절"] {
        let ok_def = serde_json::json!({
            "fam": "시험법", "term": "용어", "scope": sc, "scope_key": "000001:2000:0",
            "law": "000001", "law_name": "시험법", "art": 2000, "para": 3, "item": 0,
            "body": "뜻을 말한다", "text": "정의", "ext": false
        });
        write_shards(&shards, &[], &[], &[ok_def.to_string()], &[]);
        assert!(
            run(&shards, &out, &[]).status.success(),
            "{sc} 지역 범위는 {sc} 키로 통과해야 한다"
        );
    }
    let no_scope_with_key = serde_json::json!({
        "fam": "시험법", "term": "용어", "scope_key": "000001:2000:0",
        "law": "000001", "law_name": "시험법", "art": 2000, "para": 1, "item": 0,
        "body": "뜻을 말한다", "text": "정의", "ext": false
    });
    write_shards(&shards, &[], &[], &[no_scope_with_key.to_string()], &[]);
    assert!(
        !run(&shards, &out, &[]).status.success(),
        "scope 없이 scope_key 만 있으면 거부"
    );

    let mut bad_idx: serde_json::Value =
        serde_json::from_str(&norm_rec("000001", "시험법", "OBL", 1000, 1)).unwrap();
    bad_idx["idx"] = serde_json::json!("1");
    write_shards(&shards, &[bad_idx.to_string()], &[], &[], &[]);
    assert!(
        !run(&shards, &out, &[]).status.success(),
        "문자열 idx 는 거부"
    );

    let blank_ev = dl_record("   ", "통보", -5, "기한시험법", 1000, "공백 사건");
    write_shards(&shards, &[], &[], &[], &[blank_ev.to_string()]);
    assert!(
        !run(&shards, &out, &[]).status.success(),
        "공백뿐인 사건 이름은 거부"
    );

    // 3. 비UTF-8 실행 파일 이름(argv[0])은 정상 인자와 함께 실행 가능해야 한다
    write_shards(&shards, &[], &[], &[], &[]);
    let non_utf8_bin = root.join(std::ffi::OsString::from_vec(vec![b'k', b'n', 0xfe]));
    symlink(bin(), &non_utf8_bin).unwrap();
    let r = Command::new(&non_utf8_bin)
        .arg("check")
        .arg("--shards")
        .arg(&shards)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert!(
        r.status.success(),
        "비UTF-8 argv[0] 만으로 실패하면 안 된다: {}",
        String::from_utf8_lossy(&r.stderr)
    );

    // 4. probe-ratio 닫힌 파이프 종료 코드 0 및 flush 오류 비영 종료
    if Path::new("/dev/full").exists() {
        let full = fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap();
        let mut child = Command::new(bin())
            .arg("probe-ratio")
            .stdin(Stdio::piped())
            .stdout(Stdio::from(full))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"[\"a\", \"b\"]\n")
            .unwrap();
        assert!(!child.wait_with_output().unwrap().status.success());
    }
    let mut child = Command::new(bin())
        .arg("probe-ratio")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    {
        let mut si = child.stdin.take().unwrap();
        for _ in 0..5000 {
            if si.write_all(b"[\"abc\", \"abd\"]\n").is_err() {
                break;
            }
        }
    }
    assert!(child.wait_with_output().unwrap().status.success());

    // 5. 같은 출력 디렉터리 동시 실행 직렬화: 두 프로세스가 함께 돌아도 모두 정상 종료되고 산출물이 온전하다
    let nlines = vec![
        norm_rec("000001", "가법", "OBL", 1000, 1),
        norm_rec("000002", "나법", "PROH", 2000, 2),
    ];
    write_shards(&shards, &nlines, &[], &[], &[]);
    let c1 = Command::new(bin())
        .args([
            "check",
            "--shards",
            shards.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .spawn()
        .unwrap();
    let c2 = Command::new(bin())
        .args([
            "check",
            "--shards",
            shards.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ])
        .spawn()
        .unwrap();
    assert!(c1.wait_with_output().unwrap().status.success());
    assert!(c2.wait_with_output().unwrap().status.success());
    let stats: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("check_stats.json")).unwrap()).unwrap();
    assert_eq!(stats["conflicts"], 1);

    // 6. 실행 중 입력 세대 변경 탐지: 처리 도중 새 샤드가 생기면 교체 직전 세대 검사로 거부하고 기존 산출물을 보존한다
    let mut heavy = Vec::new();
    for i in 0..800i64 {
        heavy.push(norm_rec(
            "000001",
            "가법",
            if i % 2 == 0 { "OBL" } else { "PROH" },
            1000 + i * 1000,
            i + 1,
        ));
    }
    let gen_shards = root.join("gen_shards");
    write_shards(&gen_shards, &heavy, &[], &[], &[]);
    let child = Command::new(bin())
        .args([
            "check",
            "--shards",
            gen_shards.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--jobs",
            "1",
        ])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // 임시 디렉터리가 생성될 때까지(= 초기 스냅샷 확정 직후) 기다린 뒤 새 샤드를 추가한다
    let mut mutated = false;
    for _ in 0..2000 {
        let has_tmp = fs::read_dir(&out).unwrap().filter_map(|e| e.ok()).any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".klaw-norm-tmp-")
        });
        if has_tmp {
            fs::write(gen_shards.join("dl-01.jsonl"), "").unwrap();
            mutated = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_micros(250));
    }
    let gen_res = child.wait_with_output().unwrap();
    assert!(mutated, "실행 중 임시 디렉터리 포착 실패");
    assert!(
        !gen_res.status.success(),
        "실행 중 샤드 추가는 입력 세대 불일치로 실패해야 한다"
    );
    assert!(
        String::from_utf8_lossy(&gen_res.stderr).contains("샤드 입력 세대가 실행 중에 바뀌었다"),
        "{}",
        String::from_utf8_lossy(&gen_res.stderr)
    );
    // 기존 out 의 check_stats.json(충돌 1건)은 덮어쓰이지 않고 그대로 남아야 하며 임시 디렉터리도 없어야 한다
    let kept: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(out.join("check_stats.json")).unwrap()).unwrap();
    assert_eq!(kept["conflicts"], 1);
    let leftovers: Vec<String> = fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".klaw-norm-tmp-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "세대 불일치 실패 뒤 임시 디렉터리가 남으면 안 된다: {leftovers:?}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn carbon_review_boundaries_886() {
    let root = tmpdir("carbon");
    let shards = root.join("shards");
    let out = root.join("out");
    // 항 범위인데 para 0 인 손상 레코드는 거부
    let bad_para = serde_json::json!({
        "fam": "시험법", "term": "용어", "scope": "항", "scope_key": "000001:2000:0",
        "law": "000001", "law_name": "시험법", "art": 2000, "para": 0, "item": 0,
        "body": "뜻을 말한다", "text": "정의", "ext": false
    });
    write_shards(&shards, &[], &[], &[bad_para.to_string()], &[]);
    assert!(
        !run(&shards, &out, &[]).status.success(),
        "항 범위 para 0 은 거부"
    );
    // item null 은 호 없음(0)으로 통과, idx·sent 음수는 거부
    let mut n: serde_json::Value =
        serde_json::from_str(&norm_rec("000001", "시험법", "OBL", 1000, 1)).unwrap();
    n["item"] = serde_json::Value::Null;
    write_shards(&shards, &[n.to_string()], &[], &[], &[]);
    let r = run(&shards, &out, &[]);
    assert!(
        r.status.success(),
        "item null: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    for (k, v) in [("idx", -1), ("sent", -1)] {
        let mut bad: serde_json::Value =
            serde_json::from_str(&norm_rec("000001", "시험법", "OBL", 1000, 1)).unwrap();
        bad[k] = serde_json::json!(v);
        write_shards(&shards, &[bad.to_string()], &[], &[], &[]);
        assert!(!run(&shards, &out, &[]).status.success(), "{k} 음수는 거부");
    }
    // 하드링크 중복으로 거부될 때 빈 출력 폴더가 생기지 않는다
    let root2 = tmpdir("carbon_out");
    let shards2 = root2.join("shards");
    write_shards(&shards2, &[], &[], &[], &[]);
    fs::hard_link(shards2.join("norm-00.jsonl"), shards2.join("norm-01.jsonl")).unwrap();
    let out2 = root2.join("out");
    assert!(!run(&shards2, &out2, &[]).status.success());
    assert!(
        !out2.exists(),
        "입력 검증 실패 시 출력 폴더를 만들지 않는다"
    );
    // 변형 동률 순서는 군집 첫 등장 본문이 아니라 정규 대표 본문 기준이라 역순 입력과 같다
    let common = "공통 정의 본문 ".repeat(12);
    let mk_def = |law: &str, body: String| {
        serde_json::json!({
            "fam": "시험법", "term": "용어", "scope": "법", "scope_key": "",
            "law": law, "law_name": "시험법", "art": 2000, "para": 1, "item": 0,
            "body": body, "text": body, "ext": false
        })
        .to_string()
    };
    let lines = vec![
        mk_def("000002", format!("힣{common}")),
        mk_def("000001", format!("가{common}")),
        mk_def(
            "000003",
            "전혀 다른 마 변형 본문으로 구성된 정의 내용이다".to_string(),
        ),
        mk_def(
            "000004",
            "전혀 다른 마 변형 본문으로 구성된 정의 내용이다".to_string(),
        ),
    ];
    let mut outputs = Vec::new();
    for ls in [
        lines.clone(),
        lines.iter().rev().cloned().collect::<Vec<_>>(),
    ] {
        write_shards(&shards, &[], &[], &ls, &[]);
        let r = run(&shards, &out, &[]);
        assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
        outputs.push(fs::read_to_string(out.join("definition_conflicts.jsonl")).unwrap());
    }
    assert_eq!(
        outputs[0], outputs[1],
        "입력 역순에도 변형 순서가 같아야 한다"
    );
    let row: serde_json::Value = serde_json::from_str(outputs[0].lines().next().unwrap()).unwrap();
    assert!(
        row["variants"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with('가'),
        "{row}"
    );
    let _ = fs::remove_dir_all(&root);
    let _ = fs::remove_dir_all(&root2);
}
