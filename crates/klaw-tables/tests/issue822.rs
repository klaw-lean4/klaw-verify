//! 이슈 #822 재현 시험: `klaw-tables` 의 구간 경계·금액 표기·`all` 교체·입력 잔류·`probe` 경계.
//!
//! 다섯 묶음 — 역전/열린 구간과 첫·마지막 경계 무검사, 금액 표기의 침묵 합산과 `inf` 표기, 단계별
//! 부분 교체와 `prune` 실패 삼킴, `err` 동반 법령 dict·빈 이름·삭제 호 잔류, `probe` 여분 인자와
//! 입출력 실패 — 을 실행 결과(종료 코드·표준오류·산출물)로 고정한다.
//! 고치기 전에는 모두 실패하고, 고친 뒤에는 통과해야 한다.

use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_klaw-tables");
static SEQ: AtomicUsize = AtomicUsize::new(0);

/// 시험마다 따로 쓰는 임시 디렉터리. 끝나면 지운다.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let p = std::env::temp_dir().join(format!(
            "klaw-tables-822-{}-{}-{tag}",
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
        if let Some(d) = p.parent() {
            fs::create_dir_all(d).expect("상위 디렉터리");
        }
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

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// 패닉(종료 코드 101, `panicked`)이 아니라 명시 오류(종료 코드 2)인지 확인한다.
fn assert_explicit_error(o: &Output, what: &str) -> String {
    let e = err(o);
    assert_eq!(
        o.status.code(),
        Some(2),
        "{what}: 종료 코드가 2가 아님. stderr={e}"
    );
    assert!(!e.contains("panicked"), "{what}: 패닉이 남음: {e}");
    assert!(!e.trim().is_empty(), "{what}: 표준오류에 사유가 없음");
    e
}

fn summary(o: &Output) -> Value {
    let s = out(o);
    let line = s.lines().last().unwrap_or("").trim().to_string();
    serde_json::from_str(&line)
        .unwrap_or_else(|e| panic!("표준 출력이 JSON 한 줄이 아님: {e}: {s}"))
}

/// `probe` 에 줄들을 먹이고 결과 줄들을 돌려준다.
fn probe(lines: &[Value]) -> Vec<String> {
    let body: String = lines.iter().map(|v| format!("{}\n", v)).collect();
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
    assert_no_panic(&o, "probe");
    out(&o).lines().map(str::to_string).collect()
}

fn assert_no_panic(o: &Output, what: &str) {
    let e = err(o);
    assert!(!e.contains("panicked"), "{what}: 패닉이 남음: {e}");
    assert_ne!(
        o.status.code(),
        Some(101),
        "{what}: 종료 코드 101(패닉). stderr={e}"
    );
}

fn one_probe(f: &str, a: Value) -> String {
    let mut got = probe(&[json!({"f": f, "a": a})]);
    assert_eq!(got.len(), 1, "probe 결과 한 줄: {got:?}");
    got.remove(0)
}

/// 표 하나(상자 그림)를 담은 법령 하나짜리 JSONL.
fn law_with_box(id: &str, name: &str, box_text: &str) -> String {
    let law = json!({
        "id": id,
        "name": name,
        "kind": "법률",
        "articles": [{
            "code": 2000,
            "title": "세율",
            "text": "제2조(세율)",
            "deleted": false,
            "paras": [{"no": 1, "text": box_text, "items": [], "deleted": false}]
        }]
    });
    format!("{law}\n")
}

// ---------------------------------------------------------------- 1. 구간 경계

#[test]
fn reversed_and_empty_ranges_are_not_ranges_and_upper_only_bounds_are_explicit() {
    // `100만원 초과 50만원 이하` 는 역전 구간이다. 그대로 구간이 되면 `Table.ok` 가 거짓인 표가 된다.
    assert_eq!(
        one_probe("parse_range", json!(["100만원 초과 50만원 이하"])),
        "null"
    );
    assert_eq!(one_probe("parse_range", json!(["0원 이하"])), "null");
    // 상한만 있는 칸은 0원부터의 구간이다. 빈 `lo_kind` 대신 그 뜻을 값으로 남긴다.
    let got: Value = serde_json::from_str(&one_probe("parse_range", json!(["200만원 이하"])))
        .expect("parse_range JSON");
    assert_eq!(
        got,
        json!({"lo": 0, "lo_kind": "이상", "hi": 2000000, "hi_kind": "이하"})
    );
}

#[test]
fn single_row_table_is_kept_and_reports_the_open_bottom_and_top() {
    let d = Dir::new("single");
    // 행이 하나뿐인 구간표. 예전에는 `data.len() < 2` 로 표를 통째로 버려 기록조차 없었다.
    let box_text = "┌────┬────────────────┐\n│과세표준│세율                            │\n├────┼────────────────┤\n│1천만원 초과 5천만원 이하│100만원 + (1천만원을 초과하는 금액의 100분의 20)│\n└────┴────────────────┘";
    let laws = d.write("laws.jsonl", &law_with_box("009101", "소득세법", box_text));
    let out = d.s("out");
    let o = cmd(&["run", "--laws", &laws, "--out", &out]);
    assert_no_panic(&o, "한 행 표");
    let tables: Vec<Value> = fs::read_to_string(d.path("out/brackets.jsonl"))
        .expect("brackets.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).expect("표 JSON"))
        .collect();
    assert_eq!(tables.len(), 1, "한 행 구간표가 사라지면 안 됨: {tables:?}");
    let faults = tables[0]["faults"].as_array().expect("faults");
    let kinds: Vec<&str> = faults.iter().map(|f| f["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        vec!["bracketOpen", "bracketOpen"],
        "첫 행 아래·마지막 행 위의 빈 구간을 드러내야 함: {faults:?}"
    );
    assert!(
        faults.iter().all(|f| f["grade"] == "A"),
        "커널이 확인하는 경계 결함은 A 등급: {faults:?}"
    );
    // 생성된 Lean 은 참인 `Table.ok = false` 정리를 내야 한다(예전에는 거짓인 `= true` 였다).
    let lean =
        fs::read_to_string(d.path("out/lean/KLawC/Brackets/L009101.lean")).expect("brackets Lean");
    assert!(
        lean.contains("Table.ok L009101_t0 = false"),
        "경계 결함의 Lean 정리가 없음: {lean}"
    );
    assert!(
        !lean.contains("Table.ok L009101_t0 = true"),
        "거짓인 ok 정리를 내면 Lean 빌드가 깨진다: {lean}"
    );
}

#[test]
fn malformed_range_cell_is_a_failed_row_instead_of_a_header() {
    // 첫 데이터 행의 구간이 역전이라 읽히지 않는다. 예전에는 머리 행으로 접혀 조용히 사라졌다.
    let d = Dir::new("folded");
    let box_text = "┌────┬────────────────┐\n│과세표준│세율                            │\n├────┼────────────────┤\n│5천만원 초과 1천만원 이하│과세표준의 100분의 10          │\n├────┼────────────────┤\n│1억원 초과│100만원 + (1억원을 초과하는 금액의 100분의 20)│\n└────┴────────────────┘";
    let laws = d.write("laws.jsonl", &law_with_box("009101", "소득세법", box_text));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "역전 구간 행");
    let tables: Vec<Value> = fs::read_to_string(d.path("out/brackets.jsonl"))
        .expect("brackets.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).expect("표 JSON"))
        .collect();
    assert_eq!(tables.len(), 1, "표가 남아야 함: {tables:?}");
    let failed = tables[0]["failed"].as_array().expect("failed");
    assert!(
        failed.iter().any(|f| f["reason"] == "range"),
        "구간을 읽지 못한 행을 `range` 실패로 남겨야 함: {failed:?}"
    );
}

#[test]
fn unclosed_box_is_counted_in_the_summary() {
    let d = Dir::new("unclosed");
    // `┘` 없이 끝나는 상자: 예전에는 표가 조용히 사라지고 흔적도 없었다.
    let box_text = "┌────┬────────────────┐\n│과세표준│세율                            │\n├────┼────────────────┤\n│1천만원 이하│과세표준의 100분의 10          │\n├────┼────────────────┤\n│1천만원 초과│100만원 + (1천만원을 초과하는 금액의 100분의 20)";
    let laws = d.write("laws.jsonl", &law_with_box("009101", "소득세법", box_text));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "닫히지 않은 상자");
    let s = summary(&o);
    assert_eq!(
        s["tax"]["box_problems"], 1,
        "닫히지 않은 상자를 통계로 드러내야 함: {s}"
    );
    assert!(
        err(&o).contains("표 상자가 닫히지 않았다"),
        "경고가 없음: {}",
        err(&o)
    );
}

// ---------------------------------------------------------------- 2. 금액 표기

#[test]
fn money_notation_rejects_empty_stacked_units_and_bad_commas() {
    for bad in [
        json!(""),
        json!(",,"),
        json!("십십"),
        json!("1천1천"),
        json!("천백십"),
        json!("1,0,0만"),
        json!("조억만"),
    ] {
        assert_eq!(
            one_probe("krw", json!([bad])),
            "\"ValueError\"",
            "잘못된 금액 표기가 통과함: {bad}"
        );
    }
    for (ok, want) in [
        (json!("1천2백3십"), "1230"),
        (json!("1만5천"), "15000"),
        (json!("1,000,000"), "1000000"),
        // `백분의 20`·`만분의 2` 같은 비율 표기의 분모는 수 없이 홀로 쓴 단위다.
        (json!("백"), "100"),
        (json!("만"), "10000"),
    ] {
        assert_eq!(one_probe("krw", json!([ok])), want, "금액 {ok}");
    }
}

#[test]
fn huge_fractions_do_not_become_inf() {
    // 분모 대비 분자가 커 2진 부동소수 범위를 넘는 값. 파이썬 float(Fraction) 은 OverflowError 였다.
    let big = format!("1{}", "0".repeat(400));
    let got = one_probe("fmt_g", json!([big, "1"]));
    assert_eq!(got, "\"ValueError\"", "`inf` 로 침묵 변형됨: {got}");
    let got = one_probe("fmt_tax", json!([big, "3"]));
    assert!(!got.contains("inf"), "`inf` 로 침묵 변형됨: {got}");
}

// ---------------------------------------------------------------- 3. all·run 교체

#[test]
fn failed_run_leaves_previous_artifacts_and_no_stage_directory() {
    let d = Dir::new("atomic");
    let out = d.s("out");
    fs::create_dir_all(d.path("out")).unwrap();
    fs::write(d.path("out/brackets.jsonl"), "OLD\n").unwrap();
    fs::write(d.path("out/equiv.jsonl"), "OLD\n").unwrap();
    // 1번째 줄은 표가 있는 정상 법령, 2번째 줄은 읽을 수 없는 법령이다.
    let body = format!(
        "{}{}\n",
        law_with_box(
            "009101",
            "소득세법",
            "┌──┬──┐\n│a│b│\n├──┼──┤\n│1천만원 이하│과세표준의 100분의 10│\n└──┴──┘"
        ),
        r#"{"id":"2","name":"깨진법","articles":"x"}"#
    );
    let laws = d.write("laws.jsonl", &body);
    let o = cmd(&["run", "--laws", &laws, "--out", &out, "--no-lean"]);
    assert_explicit_error(&o, "중간 실패");
    assert_eq!(
        fs::read_to_string(d.path("out/brackets.jsonl")).unwrap(),
        "OLD\n",
        "실패한 실행이 이전 산출물을 바꿈"
    );
    assert_eq!(
        fs::read_to_string(d.path("out/equiv.jsonl")).unwrap(),
        "OLD\n"
    );
    let leftovers: Vec<String> = fs::read_dir(d.path("out"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".klaw-tables-stage"))
        .collect();
    assert!(leftovers.is_empty(), "임시 디렉터리가 남음: {leftovers:?}");
}

#[test]
fn stale_lean_module_is_pruned_from_the_committed_output() {
    let d = Dir::new("prune");
    let laws = d.write(
        "laws.jsonl",
        &law_with_box("009101", "소득세법", "┌──┬──┐\n│a│b│\n├──┼──┤\n│1천만원 이하│과세표준의 100분의 10│\n├──┼──┤\n│1천만원 초과│100만원 + (1천만원을 초과하는 금액의 100분의 20)│\n└──┴──┘"),
    );
    let out = d.s("out");
    assert_no_panic(&cmd(&["run", "--laws", &laws, "--out", &out]), "첫 실행");
    fs::write(d.path("out/lean/KLawC/Brackets/L999999.lean"), "stale\n").unwrap();
    assert_no_panic(&cmd(&["run", "--laws", &laws, "--out", &out]), "둘째 실행");
    assert!(
        !d.path("out/lean/KLawC/Brackets/L999999.lean").exists(),
        "낡은 Lean 모듈이 남음"
    );
    assert!(d.path("out/lean/KLawC/Brackets/L009101.lean").exists());
}

#[test]
fn duplicate_no_lean_is_a_usage_error() {
    let d = Dir::new("dupnolean");
    let laws = d.write(
        "laws.jsonl",
        &law_with_box("1", "시험법", "┌──┬──┐\n│a│b│\n└──┴──┘"),
    );
    for sub in ["run", "all"] {
        let o = cmd(&[
            sub,
            "--laws",
            &laws,
            "--out",
            &d.s("out"),
            "--no-lean",
            "--no-lean",
        ]);
        let e = assert_explicit_error(&o, sub);
        assert!(e.contains("중복된 옵션"), "{sub}: {e}");
    }
}

#[test]
fn laws_file_inside_the_generated_lean_directory_is_refused() {
    let d = Dir::new("leaninput");
    fs::create_dir_all(d.path("out/lean/KLawC/Brackets")).unwrap();
    let laws = d.write(
        "out/lean/KLawC/Brackets/L009101.lean",
        &law_with_box("009101", "소득세법", "┌──┬──┐\n│a│b│\n└──┴──┘"),
    );
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out")]);
    let e = assert_explicit_error(&o, "Lean 자리 입력");
    assert!(e.contains("생성기가 관리하는 Lean 디렉터리"), "{e}");
}

// ---------------------------------------------------------------- 4. 법령 입력 잔류

#[test]
fn stray_err_key_on_a_law_dict_is_not_ignored() {
    let d = Dir::new("strayerr");
    let laws = d.write(
        "laws.jsonl",
        r#"{"id":"1","name":"시험법","articles":[{"code":1000,"text":"제1조(목적) 시험.","deleted":false,"paras":[]}],"err":"부분 실패"}"#,
    );
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    let e = assert_explicit_error(&o, "법령 dict 의 err");
    assert!(e.contains("부분 실패"), "err 사유를 남겨야 함: {e}");

    // `err` 칸은 사유 문자열 칸이다. `0`·`false` 를 오류 줄로 읽지 않고 스키마 위반으로 멈춘다.
    let laws = d.write(
        "laws2.jsonl",
        r#"{"id":"1","name":"시험법","articles":[{"code":1000,"text":"제1조(목적) 시험.","deleted":false,"paras":[]}],"err":0}"#,
    );
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    let e = assert_explicit_error(&o, "err 0");
    assert!(e.contains("err 는 문자열이어야 합니다"), "{e}");

    // 중복된 `err`·`law` 키와 `err: null`·`law: null` 도 침묵으로 지나가지 않는다.
    for (what, tail) in [
        ("중복 err", r#","err":"하나","err":"둘""#),
        ("중복 law", r#","law":null,"law":null"#),
        ("err null", r#","err":null"#),
        ("law null", r#","law":null"#),
    ] {
        let line = format!(
            r#"{{"id":"1","name":"시험법","articles":[{{"code":1000,"text":"제1조(목적) 시험.","deleted":false,"paras":[]}}]{tail}}}"#
        );
        let laws = d.write("laws3.jsonl", &line);
        let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
        let e = assert_explicit_error(&o, what);
        assert!(
            e.contains("래퍼 키"),
            "{what}: 래퍼 키 사유를 남겨야 함: {e}"
        );
    }
}

#[test]
fn empty_name_and_id_are_rejected() {
    let d = Dir::new("identity");
    for (what, line) in [
        (
            "빈 이름",
            r#"{"id":"1","name":"","articles":[{"code":1000,"text":"제1조(목적) 시험.","deleted":false,"paras":[]}]}"#,
        ),
        (
            "빈 id",
            r#"{"id":"","name":"시험법","articles":[{"code":1000,"text":"제1조(목적) 시험.","deleted":false,"paras":[]}]}"#,
        ),
    ] {
        let laws = d.write("laws.jsonl", &format!("{line}\n"));
        let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
        let e = assert_explicit_error(&o, what);
        assert!(
            e.contains("이름이 비어") || e.contains("id 가 빈 문자열"),
            "{what}: {e}"
        );
    }
}

#[test]
fn deleted_item_does_not_enter_a_table() {
    let d = Dir::new("delitem");
    let law = json!({
        "id": "009101", "name": "소득세법", "kind": "법률",
        "articles": [{
            "code": 2000, "text": "제2조(세율)", "deleted": false,
            "paras": [{"no": 1, "text": "① 다음 각 호의 세율을 적용한다.", "deleted": false, "items": [
                {"no": 1000, "text": "1. 과세표준이 1천만원 초과 2천만원 이하인 경우: 과세표준에 100분의 10을 곱한 금액", "subs": [], "deleted": true},
                {"no": 2000, "text": "2. 과세표준이 1천만원 이하인 경우: 과세표준에 100분의 5를 곱한 금액", "subs": [], "deleted": false},
                {"no": 3000, "text": "3. 과세표준이 1천만원 초과인 경우: 50만원 + (1천만원을 초과하는 금액의 100분의 20)", "subs": [], "deleted": false}
            ]}]
        }]
    });
    let laws = d.write("laws.jsonl", &format!("{law}\n"));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "삭제 호");
    let tables: Vec<Value> = fs::read_to_string(d.path("out/brackets.jsonl"))
        .expect("brackets.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).expect("표 JSON"))
        .collect();
    assert_eq!(tables.len(), 1, "삭제 호를 빼고 표를 읽어야 함: {tables:?}");
    let text = fs::read_to_string(d.path("out/brackets.jsonl")).unwrap();
    assert!(
        !text.contains("과세표준에 100분의 10을 곱한 금액"),
        "삭제된 호의 본문이 표에 들어감: {text}"
    );
}

#[test]
fn unknown_key_statistics_count_every_occurrence_and_unescape_keys() {
    let d = Dir::new("unknownkey");
    let body = [
        r#"{"id":"1","name":"시험법","conext":true,"articles":[{"code":1000,"text":"제1조(목적) 시험.","deleted":false,"paras":[]}]}"#,
        r#"{"id":"2","name":"시험법2","\u0063onext":true,"articles":[{"code":1000,"text":"제1조(목적) 시험.","deleted":false,"paras":[]}]}"#,
    ]
    .join("\n");
    let laws = d.write("laws.jsonl", &format!("{body}\n"));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "모르는 키");
    let s = summary(&o);
    assert_eq!(
        s["input"]["unknown_keys"], 2,
        "오타 키는 서로 다른 수가 아니라 발생 건수로 세야 함: {s}"
    );
    assert!(
        err(&o).contains("'conext'"),
        "이스케이프된 키도 오타로 알려야 함: {}",
        err(&o)
    );
}

#[test]
fn code_problems_and_empty_laws_are_counted() {
    let d = Dir::new("codes");
    let dup = json!({
        "id": "1", "name": "시험법", "kind": "법률",
        "articles": [
            {"code": 1000, "text": "제1조(목적) 시험.", "deleted": false, "paras": [
                {"no": 1, "text": "① 다음 각 호와 같다.", "deleted": false, "items": [
                    {"no": 1000, "text": "1. 하나", "subs": [], "deleted": false},
                    {"no": 1000, "text": "2. 둘", "subs": [], "deleted": false}
                ]}
            ]},
            {"code": -5, "text": "제2조(음수) 시험.", "deleted": false, "paras": []}
        ]
    });
    let empty = json!({"id": "2", "name": "빈법", "kind": "법률", "articles": []});
    let laws = d.write("laws.jsonl", &format!("{dup}\n{empty}\n"));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "코드·빈 법령");
    let s = summary(&o);
    assert_eq!(s["input"]["code_problems"], 1, "중복·음수 코드: {s}");
    assert_eq!(s["input"]["empty_law"], 1, "조문 0건 법령: {s}");
    assert!(
        err(&o).contains("겹침"),
        "중복 코드 경고가 없음: {}",
        err(&o)
    );
    assert!(
        err(&o).contains("음수"),
        "음수 코드 경고가 없음: {}",
        err(&o)
    );
    assert!(err(&o).contains("조문도 본문도 없"), "{}", err(&o));
}

// ---------------------------------------------------------------- 5. probe·cli 경계
#[test]
fn probe_rejects_extra_arguments_and_unknown_fields() {
    for line in [
        json!({"f": "krw", "a": ["100", "여분"]}),
        json!({"f": "fmt_g", "a": ["1", "3", "여분"]}),
        json!({"f": "krw", "a": ["100"], "args": []}),
    ] {
        assert_eq!(
            probe(&[line.clone()])[0],
            "\"ValueError\"",
            "여분 인자·칸을 무시함: {line}"
        );
    }
    assert_eq!(one_probe("krw", json!(["100"])), "100");
}

#[test]
fn probe_exits_nonzero_when_stdin_is_not_utf8() {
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
        .write_all(b"{\"f\":\"krw\",\"a\":[\"\xff\"]}\n{\"f\":\"krw\",\"a\":[\"100\"]}\n")
        .expect("깨진 UTF-8");
    let o = child.wait_with_output().expect("probe 결과");
    assert_eq!(
        o.status.code(),
        Some(2),
        "표준 입력을 읽지 못했는데 0 으로 끝남: {}",
        err(&o)
    );
}

#[test]
fn date_year_zero_is_rejected() {
    let d = Dir::new("yearzero");
    let laws = d.write(
        "laws.jsonl",
        &law_with_box("1", "시험법", "┌──┬──┐\n│a│b│\n└──┴──┘"),
    );
    let o = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out"),
        "--date",
        "00000229",
        "--no-lean",
    ]);
    let e = assert_explicit_error(&o, "연도 0");
    assert!(e.contains("연도가 0"), "{e}");
}

#[cfg(unix)]
#[test]
fn files_list_keeps_path_spaces_and_refuses_a_fifo() {
    let d = Dir::new("fileslist");
    let laws = d.write(
        "laws.jsonl",
        &law_with_box("1", "시험법", "┌──┬──┐\n│a│b│\n└──┴──┘"),
    );
    // 앞뒤 공백이 있는 실제 경로를 목록에 넣는다. 예전에는 trim 으로 경로가 바뀌었다.
    let spaced = d.write(" pad.xml ", "<x/>");
    let list = d.write("list.txt", &format!("{spaced}\n"));
    let o = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out"),
        "--files-list",
        &list,
        "--no-lean",
    ]);
    assert_no_panic(&o, "공백 경로");
    // 길이가 0 인 목록 줄만 버린다.
    let fifo = d.path("fifo");
    let made = Command::new("mkfifo").arg(&fifo).status();
    if made.map(|s| s.success()).unwrap_or(false) {
        // 목록 파일 자체가 FIFO 면 예전에는 읽기가 무기한 멈췄다. 열기 전에 거절한다.
        let o = cmd(&[
            "all",
            "--laws",
            &laws,
            "--out",
            &d.s("out"),
            "--files-list",
            &fifo.to_string_lossy(),
            "--no-lean",
        ]);
        let e = assert_explicit_error(&o, "FIFO 목록");
        assert!(e.contains("정규 파일이 아닙니다"), "{e}");
    }
}

#[test]
fn stale_single_file_lean_modules_are_pruned_in_run_and_all() {
    let d = Dir::new("prunesingles");
    let laws = d.write(
        "laws.jsonl",
        &law_with_box(
            "009101",
            "소득세법",
            "┌──┬──┐\n│a│b│\n├──┼──┤\n│1천만원 이하│과세표준의 100분의 10│\n├──┼──┤\n│1천만원 초과│100만원 + (1천만원을 초과하는 금액의 100분의 20)│\n└──┴──┘",
        ),
    );
    let out = d.s("out");
    fs::create_dir_all(d.path("out/lean/KLawC")).unwrap();
    for stale in [
        "Mirrors.lean",
        "Delegs.lean",
        "Surcharges.lean",
        "HoursChecks.lean",
        "Limitations.lean",
        "Quorums.lean",
    ] {
        fs::write(d.path(&format!("out/lean/KLawC/{stale}")), "-- stale\n").unwrap();
    }
    // `run` 은 자신이 담당하는 `Mirrors.lean` 이 0건일 때 정리하고 다른 하위 명령 모듈은 건드리지 않는다.
    let o = cmd(&["run", "--laws", &laws, "--out", &out]);
    assert_no_panic(&o, "run 낡은 Mirrors 정리");
    assert!(o.status.success(), "{}", err(&o));
    assert!(!d.path("out/lean/KLawC/Mirrors.lean").exists());
    assert!(d.path("out/lean/KLawC/Delegs.lean").exists());

    // `all` 은 7개 하위 단계 전체를 관장하므로 0건이 된 단일 Lean 모듈을 모두 정리한다.
    let o = cmd(&["all", "--laws", &laws, "--out", &out]);
    assert_no_panic(&o, "all 낡은 단일 Lean 모듈 정리");
    assert!(o.status.success(), "{}", err(&o));
    for removed in [
        "Mirrors.lean",
        "Delegs.lean",
        "Surcharges.lean",
        "HoursChecks.lean",
        "Limitations.lean",
        "Quorums.lean",
    ] {
        assert!(
            !d.path(&format!("out/lean/KLawC/{removed}")).exists(),
            "낡은 단일 Lean 모듈이 남음: {removed}"
        );
    }
}

#[test]
fn equal_lower_bounds_keep_item_order_and_duplicate_open_ranges_report_gap() {
    let d = Dir::new("dupopen");
    let law = json!({
        "id": "009101", "name": "소득세법", "kind": "법률",
        "articles": [{
            "code": 2000, "text": "제2조(세율)", "deleted": false,
            "paras": [{"no": 1, "text": "① 다음 각 호의 세율을 적용한다.", "deleted": false, "items": [
                {"no": 1000, "text": "1. 과세표준이 1천만원 초과인 경우: 과세표준에 100분의 10을 곱한 금액", "subs": [], "deleted": false},
                {"no": 2000, "text": "2. 과세표준이 1천만원 초과인 경우: 과세표준에 100분의 20을 곱한 금액", "subs": [], "deleted": false}
            ]}]
        }]
    });
    let laws = d.write("laws.jsonl", &format!("{law}\n"));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out")]);
    assert_no_panic(&o, "중복 하한 열린 구간");
    assert!(o.status.success(), "{}", err(&o));
    let tables: Vec<Value> = fs::read_to_string(d.path("out/brackets.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(tables.len(), 1);
    let items: Vec<i64> = tables[0]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["item"].as_i64().unwrap())
        .collect();
    assert_eq!(
        items,
        vec![1000, 2000],
        "같은 하한 행이 내림차순으로 뒤집히면 안 됨"
    );
    let faults = tables[0]["faults"].as_array().unwrap();
    assert!(
        faults
            .iter()
            .any(|f| f["kind"] == "bracketGap" && f["grade"] == "A"),
        "중복 열린 구간이 cumulativeThreshold 로 숨지 않고 bracketGap 결함이 되어야 함: {tables:?}"
    );
}

#[test]
fn nested_and_unclosed_boxes_preserve_outer_tail_and_following_tables() {
    let nested = "┌──┬──────────┐\n│구분│ ┌──┬──┐ │\n│   │ │내│부│ │\n│   │ └──┴──┘ │\n├──┼──────────┤\n│꼬리│남아야함│\n└──┴──────────┘";
    let got: Value = serde_json::from_str(&one_probe("boxes", json!([nested]))).unwrap();
    let arr = got.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert!(
        arr[0].as_str().unwrap().contains("남아야함"),
        "중첩 상자가 첫 ┘ 에서 잘려 바깥 상자 꼬리가 소실됨: {arr:?}"
    );

    let d = Dir::new("unclosed_then_good");
    let text = "┌──┬──┐\n│미닫힘│표│\n\n┌──┬──┐\n│과세표준│세율│\n├──┼──┤\n│1천만원 이하│과세표준의 100분의 10│\n├──┼──┤\n│1천만원 초과│100만원 + (1천만원을 초과하는 금액의 100분의 20)│\n└──┴──┘";
    let laws = d.write("laws.jsonl", &law_with_box("009101", "소득세법", text));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "미닫힘 뒤 정상 표");
    let s = summary(&o);
    assert_eq!(s["tax"]["box_problems"], 1, "{s}");
    assert_eq!(
        s["tax"]["tables"], 1,
        "뒤따르는 정상 표가 소실되면 안 됨: {s}"
    );
}

#[test]
fn money_notation_rejects_trailing_bare_units_and_accepts_comma_decimals() {
    for bad in [
        json!("1조억"),
        json!("1조만"),
        json!("1억만"),
        json!("1만천"),
        json!("1만백"),
        json!("1.2,345만"),
    ] {
        assert_eq!(
            one_probe("krw", json!([bad])),
            "\"ValueError\"",
            "단위 앞 숫자 누락·잘못된 소수 쉼표가 통과함: {bad}"
        );
    }
    assert_eq!(one_probe("krw", json!(["1,000.5만"])), "10005000");
}

#[test]
fn deleted_sub_escaped_stray_err_and_subcommand_cli_boundaries() {
    let d = Dir::new("sub_and_cli");
    // 삭제된 목(`subs[].deleted: true`)의 상자 표가 `units` 본문에 섞여 들어가면 안 된다.
    let del_box = "┌──┬──┐\n│과세표준│세율│\n├──┼──┤\n│1천만원 이하│과세표준의 100분의 10│\n├──┼──┤\n│1천만원 초과│100만원 + (1천만원을 초과하는 금액의 100분의 20)│\n└──┴──┘";
    let law = json!({
        "id": "009101", "name": "소득세법", "kind": "법률",
        "articles": [{
            "code": 2000, "text": "제2조(세율)", "deleted": false,
            "paras": [{"no": 1, "text": "① 다음 각 호와 같다.", "deleted": false, "items": [
                {"no": 1000, "text": "1. 세율 구분", "deleted": false, "subs": [
                    {"no": 1, "text": del_box, "deleted": true},
                    {"no": 2, "text": "나. 살아 있는 목", "deleted": false}
                ]}
            ]}]
        }]
    });
    let laws = d.write("laws.jsonl", &format!("{law}\n"));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "삭제 목 제외");
    let s = summary(&o);
    assert_eq!(
        s["tax"]["tables"], 0,
        "삭제된 목의 표가 검사에 들어가면 안 됨: {s}"
    );

    // 유니코드 이스케이프된 `err` 키(`\u0065rr`)도 법령 dict 에서 무시되지 않아야 한다.
    let esc_err = d.write(
        "esc_err.jsonl",
        "{\"id\":\"1\",\"name\":\"시험법\",\"articles\":[{\"code\":1000,\"text\":\"제1조 시험.\",\"deleted\":false,\"paras\":[]}],\"\\u0065rr\":\"이스케이프 실패\"}\n",
    );
    let o = cmd(&[
        "run",
        "--laws",
        &esc_err,
        "--out",
        &d.s("out2"),
        "--no-lean",
    ]);
    let e = assert_explicit_error(&o, "이스케이프 err");
    assert!(e.contains("이스케이프 실패"), "{e}");

    // 단독 하위 명령도 값 누락·연도 0·중복 `--no-lean` 에서 패닉하지 않고 2 로 멈춘다.
    assert_explicit_error(
        &cmd(&[
            "deleg",
            "--laws",
            &laws,
            "--out",
            &d.s("od"),
            "--date",
            "00000229",
        ]),
        "deleg 연도 0",
    );
    assert_explicit_error(
        &cmd(&[
            "deleg",
            "--laws",
            &laws,
            "--out",
            &d.s("od"),
            "--no-lean",
            "--no-lean",
        ]),
        "deleg 중복 --no-lean",
    );
    assert_explicit_error(&cmd(&["deleg", "--laws"]), "deleg 값 누락");
}

#[test]
fn unclosed_box_tail_is_read_as_a_table_without_losing_rows() {
    // 닫는 `└…┘` 줄만 빠진 상자. 예전에는 상자 전체를 건너뛰어 표와 행이 통째로 소실됐다 (#18).
    let rows_body = "┌────┬────────────────┐\n│과세표준│세율                            │\n├────┼────────────────┤\n│1천만원 이하│과세표준의 100분의 10          │\n├────┼────────────────┤\n│1천만원 초과│100만원 + (1천만원을 초과하는 금액의 100분의 20)│";
    let closed_text = format!("{rows_body}\n└────┴────────────────┘");
    let open_text = rows_body; // `└` 줄이 없다

    // 양성: 닫히지 않은 상자도 꼬리(행들)를 읽어 표로 낸다. 미닫힘 자체는 계속 보고된다.
    let d = Dir::new("unclosed_tail");
    let laws = d.write("open.jsonl", &law_with_box("009101", "소득세법", open_text));
    let o = cmd(&[
        "run",
        "--laws",
        &laws,
        "--out",
        &d.s("out_open"),
        "--no-lean",
    ]);
    assert_no_panic(&o, "미닫힘 상자 꼬리");
    assert!(o.status.success(), "{}", err(&o));
    let s = summary(&o);
    assert_eq!(
        s["tax"]["tables"], 1,
        "미닫힘 상자의 행이 표로 읽혀야 함: {s}"
    );
    assert_eq!(s["tax"]["rows"], 2, "미닫힘 상자의 두 행이 남아야 함: {s}");
    assert_eq!(s["tax"]["row_failed"], 0, "{s}");
    assert_eq!(s["tax"]["faults"], 0, "{s}");
    assert_eq!(
        s["tax"]["box_problems"], 1,
        "미닫힘 자체는 계속 보고돼야 함: {s}"
    );
    assert!(
        err(&o).contains("표 상자가 닫히지 않았다"),
        "미닫힘 경고가 없음: {}",
        err(&o)
    );
    let open_tbl: Value = serde_json::from_str(
        fs::read_to_string(d.path("out_open/brackets.jsonl"))
            .expect("brackets.jsonl")
            .lines()
            .next()
            .expect("표 한 줄"),
    )
    .expect("표 JSON");
    assert_eq!(open_tbl["header"], "과세표준");
    let open_rows = open_tbl["rows"].as_array().expect("rows").clone();
    assert_eq!(open_rows.len(), 2);
    assert_eq!(open_rows[1]["range_text"], "1천만원 초과");
    assert_eq!(open_rows[1]["base"], 1000000);
    assert_eq!(open_rows[1]["num"], 1);
    assert_eq!(open_rows[1]["den"], 5);

    // 음성 대조: 같은 내용의 정상 닫힌 상자는 문제 0건이고 같은 표를 낸다.
    let laws_c = d.write(
        "closed.jsonl",
        &law_with_box("009101", "소득세법", &closed_text),
    );
    let oc = cmd(&[
        "run",
        "--laws",
        &laws_c,
        "--out",
        &d.s("out_closed"),
        "--no-lean",
    ]);
    assert_no_panic(&oc, "닫힌 상자 대조");
    assert!(oc.status.success(), "{}", err(&oc));
    let sc = summary(&oc);
    assert_eq!(sc["tax"]["tables"], 1, "{sc}");
    assert_eq!(sc["tax"]["rows"], 2, "{sc}");
    assert_eq!(
        sc["tax"]["box_problems"], 0,
        "닫힌 상자에서 문제를 세면 안 됨: {sc}"
    );
    assert!(
        !err(&oc).contains("표 상자가 닫히지 않았다"),
        "닫힌 상자에 미닫힘 경고가 나옴: {}",
        err(&oc)
    );
    let closed_tbl: Value = serde_json::from_str(
        fs::read_to_string(d.path("out_closed/brackets.jsonl"))
            .expect("brackets.jsonl")
            .lines()
            .next()
            .expect("표 한 줄"),
    )
    .expect("표 JSON");
    assert_eq!(
        open_rows,
        closed_tbl["rows"].as_array().expect("rows").clone(),
        "미닫힘 꼬리 표가 닫힌 표와 같아야 함"
    );
}

#[test]
fn unclosed_box_tail_stops_before_the_next_box_and_never_invents_a_table() {
    // 미닫힘 조각(표가 아닌 한 줄) 뒤에 정상 닫힌 표. 미닫힘 꼬리가 다음 상자를 삼키거나
    // 정상 표와 섞이면 안 되고, 표가 아닌 꼬리에서 가짜 표를 만들면 안 된다.
    let text = "┌미닫힘\n│구분│메모│\n┌──┬──┐\n│과세표준│세율│\n├──┼──┤\n│1천만원 이하│과세표준의 100분의 10│\n├──┼──┤\n│1천만원 초과│100만원 + (1천만원을 초과하는 금액의 100분의 20)│\n└──┴──┘";
    let d = Dir::new("unclosed_boundary");
    let laws = d.write("laws.jsonl", &law_with_box("009101", "소득세법", text));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "미닫힘 꼬리 경계");
    assert!(o.status.success(), "{}", err(&o));
    let s = summary(&o);
    assert_eq!(
        s["tax"]["box_problems"], 1,
        "미닫힘 하나만 문제로 세야 함: {s}"
    );
    assert_eq!(s["tax"]["tables"], 1, "정상 표 하나만 표로 읽혀야 함: {s}");
    assert_eq!(s["tax"]["rows"], 2, "정상 표의 두 행만 남아야 함: {s}");
    let tbl: Value = serde_json::from_str(
        fs::read_to_string(d.path("out/brackets.jsonl"))
            .expect("brackets.jsonl")
            .lines()
            .next()
            .expect("표 한 줄"),
    )
    .expect("표 JSON");
    assert_eq!(
        tbl["header"], "과세표준",
        "정상 표가 미닫힘 꼬리와 섞임: {tbl}"
    );
    assert_eq!(tbl["rows"][0]["range_text"], "1천만원 이하");
    assert_eq!(tbl["rows"][1]["range_text"], "1천만원 초과");

    // 표와 무관한 미닫힘 조각만 있으면 가짜 표를 만들지 않는다.
    let laws2 = d.write(
        "only_fragment.jsonl",
        &law_with_box("009101", "소득세법", "┌미닫힘\n│구분│메모│\n꼬리 문장"),
    );
    let o2 = cmd(&["run", "--laws", &laws2, "--out", &d.s("out2"), "--no-lean"]);
    assert_no_panic(&o2, "표 아닌 미닫힘 꼬리");
    assert!(o2.status.success(), "{}", err(&o2));
    let s2 = summary(&o2);
    assert_eq!(
        s2["tax"]["tables"], 0,
        "표 아닌 꼬리에서 표를 만들면 안 됨: {s2}"
    );
    assert_eq!(s2["tax"]["box_problems"], 1, "{s2}");

    // `boxes` 프로브의 기존 계약(#69 선형화 동치)은 그대로다: 닫힌 상자만 돌려준다.
    let probed: Value =
        serde_json::from_str(&one_probe("boxes", json!([text]))).expect("boxes JSON");
    assert_eq!(
        probed.as_array().map(|a| a.len()),
        Some(1),
        "probe boxes 는 닫힌 상자만 내야 함: {probed}"
    );
}
