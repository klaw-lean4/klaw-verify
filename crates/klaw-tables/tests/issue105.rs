//! 이슈 #105 재현 시험: 원문의 잘못된 쉼표 숫자 표기(`1,0000분의 1`) 하나가
//! `klaw-tables` 샤드 전체를 실패시키던 경계.
//!
//! 원문 실측: 계량기구조령 제386조제2항의 `1,0000분의 1` 은 선행 판본의
//! `1,000분의 1` 에 0 이 하나 추가된 오타라, 숫자열을 그대로 읽어
//! 10,000분의 1 로 만들면 의미가 달라진다. 따라서 `krw` 의 엄격한 쉼표
//! 검증은 유지하고, 추출 경계에서 해당 항목만 값을 만들지 않고 건너뛰되
//! 경고와 요약 통계(`tax.bad_numbers`)로 드러나야 한다 (INV-02·INV-10).

use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_klaw-tables");
static SEQ: AtomicUsize = AtomicUsize::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let p = std::env::temp_dir().join(format!(
            "klaw-tables-105-{}-{}-{tag}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("임시 디렉터리");
        Dir(p)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn s(&self, name: &str) -> String {
        self.path(name).to_string_lossy().into_owned()
    }
    fn write(&self, name: &str, body: &str) -> String {
        let p = self.path(name);
        fs::write(&p, body).expect("시험 입력 쓰기");
        p.to_string_lossy().into_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cmd(args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("klaw-tables 실행")
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn summary(o: &Output) -> Value {
    let s = String::from_utf8_lossy(&o.stdout).into_owned();
    let line = s.lines().last().unwrap_or("").trim().to_string();
    serde_json::from_str(&line).unwrap_or_else(|e| panic!("요약 JSON 이 아님: {e}: {s}"))
}

fn probe(lines: &[Value]) -> Vec<String> {
    let body: String = lines.iter().map(|v| format!("{v}\n")).collect();
    let mut child = Command::new(BIN)
        .arg("probe")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("probe 실행");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(body.as_bytes())
        .expect("probe 입력");
    let o = child.wait_with_output().expect("probe 결과");
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

fn one_probe(f: &str, a: Value) -> String {
    let mut got = probe(&[json!({"f": f, "a": a})]);
    assert_eq!(got.len(), 1, "probe 결과 한 줄: {got:?}");
    got.remove(0)
}

fn law_with_para(id: &str, name: &str, text: &str) -> String {
    let law = json!({
        "id": id,
        "name": name,
        "kind": "법률",
        "articles": [{
            "code": 386000,
            "title": "정도표기",
            "text": "제386조(정도표기)",
            "deleted": false,
            "paras": [{"no": 2, "text": text, "items": [], "deleted": false}]
        }]
    });
    format!("{law}\n")
}

#[test]
fn bad_comma_rate_and_money_are_skipped_counted_and_not_fatal() {
    // Negative: 잘못된 쉼표 비율·금액은 값을 만들지 않는다.
    // Positive: 이웃한 정상 비율·금액은 그대로 추출된다.
    let d = Dir::new("body");
    let text = "정도는 나타나는 압력의 500분의 1(램의 단면적이 큰 것은 1,0000분의 1)이며 \
                수수료는 31,0000원 이상 1,000원 이하로 한다.";
    let laws = d.write("laws.jsonl", &law_with_para("002219", "계량기구조령", text));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "잘못된 쉼표 하나가 샤드 전체를 실패시킴: {}",
        err(&o)
    );
    let s = summary(&o);
    assert_eq!(
        s["tax"]["bad_numbers"], 2,
        "건너뛴 잘못된 숫자 표기 2건이 요약 통계에 남아야 함: {s}"
    );
    let e = err(&o);
    assert!(e.contains("1,0000"), "비율 경고가 없음: {e}");
    assert!(e.contains("31,0000"), "금액 경고가 없음: {e}");
    let roles: Vec<Value> = fs::read_to_string(d.path("out/number_roles.jsonl"))
        .expect("number_roles.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).expect("number_roles JSON"))
        .collect();
    let vals: Vec<Value> = roles.iter().map(|r| r["val"].clone()).collect();
    assert!(
        vals.contains(&json!([1, 500])),
        "정상 비율 500분의 1 이 추출돼야 함: {roles:?}"
    );
    assert!(
        vals.contains(&json!([1000, 1])),
        "정상 금액 1,000원이 추출돼야 함: {roles:?}"
    );
    assert!(
        !vals.contains(&json!([1, 10000])),
        "1,0000분의 1 을 10,000분의 1 로 만들면 안 됨: {roles:?}"
    );
    assert!(
        !vals.contains(&json!([310000, 1])),
        "31,0000원을 310,000원으로 만들면 안 됨: {roles:?}"
    );
}

#[test]
fn bad_comma_in_tax_table_rows_is_failed_row_not_fatal() {
    let d = Dir::new("table");
    let box_text = "┌──────────────────────┬────────────────────────────────────────┐\n\
                    │과세표준              │세율                                    │\n\
                    ├──────────────────────┼────────────────────────────────────────┤\n\
                    │1,0000만원 이하       │과세표준의 100분의 10                   │\n\
                    ├──────────────────────┼────────────────────────────────────────┤\n\
                    │1천만원 초과 5천만원 이하│100만원 + (1천만원을 초과하는 금액의 1,0000분의 20)│\n\
                    ├──────────────────────┼────────────────────────────────────────┤\n\
                    │5천만원 초과          │200만원 + (5천만원을 초과하는 금액의 100분의 30)│\n\
                    └──────────────────────┴────────────────────────────────────────┘";
    let laws = d.write("laws.jsonl", &law_with_para("009101", "소득세법", box_text));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "표 칸의 잘못된 쉼표가 샤드 전체를 실패시킴: {}",
        err(&o)
    );
    let s = summary(&o);
    // validNB-1: 표 칸 본문도 `extract_numbers` 스캔에 들어가므로 `parse_range`·
    // `parse_formula` 가 같은 표기를 다시 세면 2건이 4로 이중 계수된다.
    // 잘못된 표기 2건은 정확히 2로 세어져야 한다.
    assert_eq!(
        s["tax"]["bad_numbers"].as_i64(),
        Some(2),
        "건너뛴 잘못된 표기 2건이 정확히 한 번씩만 집계돼야 함: {s}"
    );
    let e = err(&o);
    let warn_lines = e
        .lines()
        .filter(|l| l.contains("잘못된 숫자 표기를 건너뜁니다"))
        .count();
    assert_eq!(warn_lines, 2, "경고도 표기당 한 번씩(2줄)만 나와야 함: {e}");
    let tables: Vec<Value> = fs::read_to_string(d.path("out/brackets.jsonl"))
        .expect("brackets.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).expect("표 JSON"))
        .collect();
    assert_eq!(tables.len(), 1, "표가 남아야 함: {tables:?}");
    assert_eq!(
        tables[0]["rows"].as_array().map(Vec::len),
        Some(1),
        "정상 행 하나는 읽혀야 함: {tables:?}"
    );
    let reasons: Vec<&str> = tables[0]["failed"]
        .as_array()
        .expect("failed")
        .iter()
        .filter_map(|f| f["reason"].as_str())
        .collect();
    assert!(
        reasons.contains(&"range"),
        "잘못된 구간 행이 failed 에 남아야 함: {reasons:?}"
    );
    assert!(
        reasons.contains(&"badNumber"),
        "잘못된 수식 행이 failed 에 남아야 함: {reasons:?}"
    );
}

#[test]
fn krw_stays_strict_and_range_formula_boundaries_downgrade() {
    // krw 자체의 엄격 검증(#822)은 유지한다.
    assert_eq!(one_probe("krw", json!(["1,0000"])), "\"ValueError\"");
    assert_eq!(one_probe("krw", json!(["10,000"])), "10000");
    // 구간·수식 경계에서는 전체 오류가 아니라 읽지 못한 항목으로 강등한다.
    assert_eq!(one_probe("parse_range", json!(["1,0000만원 이하"])), "null");
    assert_eq!(
        one_probe(
            "parse_formula",
            json!(["과세표준의 1,0000분의 20", "세율", 0])
        ),
        "\"badNumber\""
    );
    // Positive 대조: 정상 표기는 그대로 읽힌다.
    let got: Value = serde_json::from_str(&one_probe("parse_range", json!(["1,000만원 이하"])))
        .expect("parse_range JSON");
    assert_eq!(got["hi"], 10_000_000, "{got}");
}

#[test]
fn bad_comma_rate_in_amendment_is_not_fatal() {
    let d = Dir::new("amend");
    let law = json!({
        "id": "009101",
        "name": "소득세법",
        "kind": "법률",
        "amendment": "제10조 중 \"1,000분의 10\"을 \"1,0000분의 10\"으로 한다.",
        "articles": [{
            "code": 10000,
            "title": "",
            "text": "제10조 본문",
            "deleted": false,
            "paras": []
        }]
    });
    // 잘못된 쉼표 금액도 비율과 마찬가지로 경고·집계 경로를 타야 한다 (NB-1).
    let law_money = json!({
        "id": "009102",
        "name": "소득세법",
        "kind": "법률",
        "amendment": "제10조 중 \"1,000원\"을 \"31,0000원\"으로 한다.",
        "articles": [{
            "code": 10000,
            "title": "",
            "text": "제10조 본문",
            "deleted": false,
            "paras": []
        }]
    });
    let laws = d.write("laws.jsonl", &format!("{law}\n{law_money}\n"));
    let o = cmd(&["amend", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "개정문의 잘못된 쉼표 비율이 전체를 실패시킴: {}",
        err(&o)
    );
    assert!(
        err(&o).contains("1,0000"),
        "건너뛴 표기 경고가 없음: {}",
        err(&o)
    );
    assert!(
        err(&o).contains("31,0000"),
        "개정문 금액의 건너뛴 표기 경고가 없음: {}",
        err(&o)
    );
    // validNB-3: `amend` 요약에도 건너뛴 개정문 표기 수가 딸려야 한다(비율 1 + 금액 1).
    let s = summary(&o);
    assert_eq!(
        s["bad_numbers"].as_i64(),
        Some(2),
        "개정문 잘못된 표기 2건이 amend.bad_numbers 로 나와야 함: {s}"
    );
}

#[test]
fn bad_comma_money_in_amendment_is_counted_and_neighbour_kept() {
    // NB-1: 개정문 금액 분기도 비율 분기와 같은 집계 경로(note_bad_number)를
    // 거쳐야 한다. 잘못된 금액 표기는 경고·bad_numbers 집계에 남고 값을
    // 만들지 않으며, 인접한 정상 금액 치환은 그대로 추출된다 (INV-02·INV-10).
    let d = Dir::new("amend-money");
    let law = json!({
        "id": "009101",
        "name": "소득세법",
        "kind": "법률",
        "amendment": "제10조 중 \"1,000원\"을 \"31,0000원\"으로, \"2,000원\"을 \"3,000원\"으로 한다.",
        "articles": [{
            "code": 10000,
            "title": "",
            "text": "제10조 본문",
            "deleted": false,
            "paras": []
        }]
    });
    let laws = d.write("laws.jsonl", &format!("{law}\n"));
    let o = cmd(&["amend", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "개정문의 잘못된 쉼표 금액이 전체를 실패시킴: {}",
        err(&o)
    );
    // note_bad_number 가 남기는 경고가 곧 bad_numbers 집계 경로의 증거다.
    assert!(
        err(&o).contains("31,0000"),
        "건너뛴 금액 표기 경고·집계가 없음: {}",
        err(&o)
    );
    // validNB-3: `amend` 요약의 `bad_numbers` 가 건너뛴 개정문 표기 1건을 정확히 센다.
    let s = summary(&o);
    assert_eq!(
        s["bad_numbers"].as_i64(),
        Some(1),
        "개정문 잘못된 금액 1건이 amend.bad_numbers 로 나와야 함: {s}"
    );
    let items: Vec<Value> = fs::read_to_string(d.path("out/amend_impact.jsonl"))
        .expect("amend_impact.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).expect("amend_impact JSON"))
        .collect();
    assert_eq!(items.len(), 2, "두 치환이 모두 남아야 함: {items:?}");
    let bad = items
        .iter()
        .find(|it| it["new_text"] == "31,0000원")
        .expect("잘못된 금액 치환 항목");
    assert_eq!(
        bad["unit"],
        Value::Null,
        "잘못된 금액은 값을 만들면 안 됨: {bad}"
    );
    assert_eq!(bad["new_value"], Value::Null, "{bad}");
    assert_eq!(bad["reason"], "numeric_value_not_scalar", "{bad}");
    let good = items
        .iter()
        .find(|it| it["new_text"] == "3,000원")
        .expect("정상 금액 치환 항목");
    assert_eq!(good["unit"], "won", "인접 정상 금액 추출 유지: {good}");
    assert_eq!(good["old_value"], json!([2000, 1]), "{good}");
    assert_eq!(good["new_value"], json!([3000, 1]), "{good}");
}

#[test]
fn bad_comma_in_item_table_rows_is_counted_once_and_neighbour_kept() {
    // validNB-1 의 호 나열(items) 표 경로 대조: 잘못된 구간 표기 1건은
    // 구간 없음 실패 행(`noMoneyRange`)으로 강등되고, 잘못된 비율 수식 1건은
    // 값을 만들지 않고 통계에 남으며, 인접한 정상 호는 그대로 읽힌다.
    // 두 표기가 각각 정확히 한 번씩만 집계돼 `tax.bad_numbers == 2` 여야 한다
    // (INV-02·INV-10).
    let d = Dir::new("items");
    let item = |no: i64, text: &str| json!({"no": no, "text": text, "subs": [], "deleted": false});
    let law = json!({
        "id": "009203",
        "name": "소득세법",
        "kind": "법률",
        "articles": [{
            "code": 55002,
            "title": "세율",
            "text": "제55조(세율)",
            "deleted": false,
            "paras": [{
                "no": 1,
                "text": "",
                "deleted": false,
                "items": [
                    item(1, "1. 과세표준이 1,0000만원 이하인 경우: 100분의 10"),
                    item(2, "2. 과세표준이 1,000만원 초과 2,000만원 이하인 경우: 1,0000분의 20"),
                    item(3, "3. 과세표준이 2,000만원 초과 3,000만원 이하인 경우: 100분의 30")
                ]
            }]
        }]
    });
    let laws = d.write("laws.jsonl", &format!("{law}\n"));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "호 나열 표의 잘못된 쉼표가 샤드 전체를 실패시킴: {}",
        err(&o)
    );
    let s = summary(&o);
    assert_eq!(
        s["tax"]["bad_numbers"].as_i64(),
        Some(2),
        "호 나열 표의 잘못된 표기 2건이 정확히 한 번씩만 집계돼야 함: {s}"
    );
    let e = err(&o);
    let warn_lines = e
        .lines()
        .filter(|l| l.contains("잘못된 숫자 표기를 건너뜁니다"))
        .count();
    assert_eq!(warn_lines, 2, "경고는 표기당 한 번씩만 나와야 함: {e}");
    let tables: Vec<Value> = fs::read_to_string(d.path("out/brackets.jsonl"))
        .expect("brackets.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).expect("표 JSON"))
        .collect();
    assert_eq!(tables.len(), 1, "호 나열 표가 남아야 함: {tables:?}");
    let failed = tables[0]["failed"].as_array().expect("failed");
    assert!(
        failed.iter().any(|f| f["reason"] == "noMoneyRange"),
        "잘못된 구간 호가 failed 에 남아야 함: {failed:?}"
    );
    let rows = tables[0]["rows"].as_array().expect("rows");
    assert!(
        rows.iter().any(|r| r["rate"] == "3/10"),
        "인접 정상 비율 행이 유지돼야 함: {rows:?}"
    );
    let bad_formula = rows
        .iter()
        .find(|r| r["formula_text"] == "1,0000분의 20")
        .expect("잘못된 비율 수식 행");
    assert!(
        !bad_formula["rate"].as_str().unwrap_or("").contains("10000"),
        "1,0000분의 20 을 1/10000 로 만들면 안 됨: {bad_formula}"
    );
    assert_eq!(
        bad_formula["num"],
        json!(0),
        "잘못된 비율 수식은 값을 만들지 않아야 함: {bad_formula}"
    );
    assert_eq!(bad_formula["den"], json!(1), "{bad_formula}");
}

fn tree_bytes(dir: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    fn walk(root: &std::path::Path, cur: &std::path::Path, out: &mut Vec<(String, Vec<u8>)>) {
        let mut ents: Vec<PathBuf> = fs::read_dir(cur)
            .expect("read_dir")
            .map(|e| e.expect("entry").path())
            .collect();
        ents.sort();
        for p in ents {
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                out.push((rel, fs::read(&p).expect("read")));
            }
        }
    }
    let mut v = Vec::new();
    walk(dir, dir, &mut v);
    v
}

fn warn_lines(o: &Output) -> usize {
    err(o)
        .lines()
        .filter(|l| l.contains("잘못된 숫자 표기를 건너뜁니다"))
        .count()
}

#[test]
fn all_cache_cold_warm_selective_keep_bad_numbers_zero_diff() {
    // validNB-1: `all` 캐시 모드에서 콜드/웜/선택(ktax 팩만 미스, kmirror 팩 히트) 실행 모두
    // `run.tax.bad_numbers` 가 본문·표 추출 스캔 값 그대로 3 이고 요약·산출물이 0-Diff 여야 한다.
    let d = Dir::new("all-cache");
    let box_text = "┌──────────────────────┬────────────────────────────────────────┐\n\
                    │과세표준              │세율                                    │\n\
                    ├──────────────────────┼────────────────────────────────────────┤\n\
                    │1,0000만원 이하       │과세표준의 100분의 10                   │\n\
                    ├──────────────────────┼────────────────────────────────────────┤\n\
                    │1천만원 초과 5천만원 이하│100만원 + (1천만원을 초과하는 금액의 1,0000분의 20)│\n\
                    ├──────────────────────┼────────────────────────────────────────┤\n\
                    │5천만원 초과          │200만원 + (5천만원을 초과하는 금액의 100분의 30)│\n\
                    └──────────────────────┴────────────────────────────────────────┘";
    let law = json!({
        "id": "009901",
        "name": "시험세법",
        "kind": "법률",
        "articles": [{
            "code": 386000,
            "title": "세율",
            "text": "제386조(세율)",
            "deleted": false,
            "paras": [
                {"no": 1, "text": "수수료는 31,0000원 이상으로 한다. 정상 금액 1,000원도 있다.", "items": [], "deleted": false},
                {"no": 2, "text": box_text, "items": [], "deleted": false}
            ]
        }]
    });
    let laws = d.write("laws.jsonl", &format!("{law}\n"));
    let cache = d.s("cache");

    // 1) 비캐시 기준 실행
    let o_ref = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out_ref"),
        "--no-lean",
    ]);
    assert_eq!(
        o_ref.status.code(),
        Some(0),
        "비캐시 all 실패: {}",
        err(&o_ref)
    );
    let s_ref = summary(&o_ref);
    assert_eq!(
        s_ref["run"]["tax"]["bad_numbers"].as_i64(),
        Some(3),
        "본문 1 + 표 2 = 3 이어야 함: {s_ref}"
    );
    let tree_ref = tree_bytes(&d.path("out_ref"));

    // 2) 콜드 캐시 실행: 비캐시와 0-Diff
    let o_cold = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out_cold"),
        "--cache-dir",
        &cache,
        "--no-lean",
    ]);
    assert_eq!(
        o_cold.status.code(),
        Some(0),
        "콜드 all 실패: {}",
        err(&o_cold)
    );
    assert_eq!(summary(&o_cold), s_ref, "콜드 캐시 요약이 비캐시와 달라짐");
    assert_eq!(
        tree_bytes(&d.path("out_cold")),
        tree_ref,
        "콜드 캐시 산출물이 비캐시와 달라짐"
    );
    assert_eq!(
        summary(&o_cold)["run"]["tax"]["bad_numbers"].as_i64(),
        Some(3)
    );

    // 3) 웜 캐시 실행: 0-Diff
    let o_warm = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out_warm"),
        "--cache-dir",
        &cache,
        "--no-lean",
    ]);
    assert_eq!(
        o_warm.status.code(),
        Some(0),
        "웜 all 실패: {}",
        err(&o_warm)
    );
    assert_eq!(summary(&o_warm), s_ref, "웜 캐시 요약이 비캐시와 달라짐");
    assert_eq!(
        tree_bytes(&d.path("out_warm")),
        tree_ref,
        "웜 캐시 산출물이 비캐시와 달라짐"
    );
    assert_eq!(
        summary(&o_warm)["run"]["tax"]["bad_numbers"].as_i64(),
        Some(3)
    );

    // 4) 선택 실행: ktax 팩만 지워 ktax 서브패스만 미스로 만든다(kmirror 팩은 히트).
    //    ktax 패에 bad_numbers 0 이 기록되면 요약이 0 으로 떨어지고 다음 웜 실행도 0 이 된다.
    let tdir = d.path("cache/tables_v1");
    let mut removed = 0usize;
    for ent in fs::read_dir(&tdir).expect("tables_v1").flatten() {
        let nm = ent.file_name().to_string_lossy().into_owned();
        if nm.starts_with("ktax_") && nm.ends_with(".pack") {
            fs::remove_file(ent.path()).expect("ktax pack 삭제");
            removed += 1;
        }
    }
    assert_eq!(removed, 1, "ktax 캐시 팩 하나를 지워야 함");
    let o_sel = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out_sel"),
        "--cache-dir",
        &cache,
        "--no-lean",
    ]);
    assert_eq!(
        o_sel.status.code(),
        Some(0),
        "선택 all 실패: {}",
        err(&o_sel)
    );
    assert_eq!(
        summary(&o_sel),
        s_ref,
        "ktax 단독 재실행 요약이 비캐시와 달라짐"
    );
    assert_eq!(
        summary(&o_sel)["run"]["tax"]["bad_numbers"].as_i64(),
        Some(3),
        "선택 실행에서 bad_numbers 가 0 으로 떨어짐: {}",
        summary(&o_sel)
    );
    assert_eq!(
        warn_lines(&o_sel),
        3,
        "선택 실행에서 본문·표 경고 3줄이 나와야 함: {}",
        err(&o_sel)
    );
    assert_eq!(
        tree_bytes(&d.path("out_sel")),
        tree_ref,
        "선택 실행 산출물이 비캐시와 달라짐"
    );
    let ktax_after = fs::read_dir(&tdir)
        .expect("tables_v1")
        .flatten()
        .filter(|e| {
            let nm = e.file_name().to_string_lossy().into_owned();
            nm.starts_with("ktax_") && nm.ends_with(".pack")
        })
        .count();
    assert_eq!(ktax_after, 1, "선택 실행이 ktax 캐시 팩을 다시 썼어야 함");

    // 5) 선택 실행 이후 웜 실행: 다시 쓴 ktax 팩이 3 을 담고 있어야 0-Diff 가 유지된다.
    let o_warm2 = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out_warm2"),
        "--cache-dir",
        &cache,
        "--no-lean",
    ]);
    assert_eq!(
        o_warm2.status.code(),
        Some(0),
        "선택 후 웜 all 실패: {}",
        err(&o_warm2)
    );
    assert_eq!(
        summary(&o_warm2),
        s_ref,
        "선택 실행 뒤 웜 요약이 비캐시와 달라짐(ktax 팩 오염)"
    );
    assert_eq!(
        summary(&o_warm2)["run"]["tax"]["bad_numbers"].as_i64(),
        Some(3),
        "선택 실행이 기록한 ktax 팩의 bad_numbers 가 0 으로 오염됨"
    );
    assert_eq!(tree_bytes(&d.path("out_warm2")), tree_ref);
}

#[test]
fn all_amendment_bad_numbers_go_to_amend_summary_and_cache_zero_diff() {
    // validNB-3: 개정문의 잘못된 표기는 `amend.bad_numbers` 로 요약에 남고, `run.tax.bad_numbers`
    // (본문 추출 스냅샷)에는 섞이지 않는다. 콜드/웜 캐시에서도 비캐시와 0-Diff.
    let d = Dir::new("all-amend-bad");
    let law = json!({
        "id": "009101",
        "name": "소득세법",
        "kind": "법률",
        "amendment": "제10조 중 \"1,000원\"을 \"31,0000원\"으로, \"100분의 10\"을 \"1,0000분의 10\"으로 한다.",
        "articles": [{
            "code": 10000,
            "title": "",
            "text": "제10조(세금) 수수료는 31,0000원 이상으로 한다.",
            "deleted": false,
            "paras": []
        }]
    });
    let laws = d.write("laws.jsonl", &format!("{law}\n"));
    let cache = d.s("cache");

    let o_ref = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out_ref"),
        "--no-lean",
    ]);
    assert_eq!(
        o_ref.status.code(),
        Some(0),
        "비캐시 all 실패: {}",
        err(&o_ref)
    );
    let s_ref = summary(&o_ref);
    assert_eq!(
        s_ref["run"]["tax"]["bad_numbers"].as_i64(),
        Some(1),
        "tax.bad_numbers 는 본문 표기 1건만 센다: {s_ref}"
    );
    assert_eq!(
        s_ref["amend"]["bad_numbers"].as_i64(),
        Some(2),
        "개정문 잘못된 표기 2건이 amend.bad_numbers 로 나와야 함: {s_ref}"
    );
    assert!(
        err(&o_ref).contains("31,0000"),
        "본문·개정문 경고가 없음: {}",
        err(&o_ref)
    );
    assert!(
        err(&o_ref).contains("1,0000"),
        "개정문 비율 경고가 없음: {}",
        err(&o_ref)
    );
    let tree_ref = tree_bytes(&d.path("out_ref"));

    let o_cold = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out_cold"),
        "--cache-dir",
        &cache,
        "--no-lean",
    ]);
    assert_eq!(
        o_cold.status.code(),
        Some(0),
        "콜드 all 실패: {}",
        err(&o_cold)
    );
    assert_eq!(
        summary(&o_cold),
        s_ref,
        "콜드 캐시 요약이 비캐시와 달라짐(amend.bad_numbers 포함)"
    );
    assert_eq!(tree_bytes(&d.path("out_cold")), tree_ref);

    let o_warm = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out_warm"),
        "--cache-dir",
        &cache,
        "--no-lean",
    ]);
    assert_eq!(
        o_warm.status.code(),
        Some(0),
        "웜 all 실패: {}",
        err(&o_warm)
    );
    assert_eq!(
        summary(&o_warm),
        s_ref,
        "웜 캐시 요약이 비캐시와 달라짐(amend.bad_numbers 포함)"
    );
    assert_eq!(
        summary(&o_warm)["amend"]["bad_numbers"].as_i64(),
        Some(2),
        "웜 캐시에서 amend.bad_numbers 가 유지돼야 함"
    );
    assert_eq!(tree_bytes(&d.path("out_warm")), tree_ref);
}
