//! 이슈 #765 재현 시험: `klaw-tables` 실행 경계(`main.rs`), 입력 역직렬화(`law.rs`), `probe.rs`.
//!
//! 여섯 묶음 — 깨진 법령 객체·err 래퍼의 침묵 폐기, `context` 문자열/오타 뒤집힘, `--files-list`·날짜 침묵,
//! 인자 흡수·중복·패닉, 출력=입력 절삭과 이전 산출물 잔류, `probe` 패닉 — 을 실행 결과(종료 코드·표준오류·산출물)로 고정한다.
//! 고치기 전에는 모두 실패하고, 고친 뒤에는 통과해야 한다.

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const BIN: &str = env!("CARGO_BIN_EXE_klaw-tables");
static SEQ: AtomicUsize = AtomicUsize::new(0);

/// 시험마다 따로 쓰는 임시 디렉터리. 끝나면 지운다.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let p = std::env::temp_dir().join(format!(
            "klaw-tables-765-{}-{}-{tag}",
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

/// 현재 디렉터리를 바꿔 실행한다(상대 경로로 만든 산출물을 보기 위해).
fn cmd_in(dir: &Path, args: &[&str]) -> Output {
    Command::new(BIN)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .expect("klaw-tables 실행")
}

fn probe_stdin(stdin_body: &str, args: &[&str]) -> Output {
    use std::io::Write;
    let mut child = Command::new(BIN)
        .arg("probe")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("probe 실행");
    // 인자를 거부하고 먼저 끝나는 경우 BrokenPipe 가 정상이다.
    let _ = child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(stdin_body.as_bytes());
    child.wait_with_output().expect("probe 결과")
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

fn assert_no_panic(o: &Output, what: &str) {
    let e = err(o);
    assert!(!e.contains("panicked"), "{what}: 패닉이 남음: {e}");
    assert_ne!(
        o.status.code(),
        Some(101),
        "{what}: 종료 코드 101(패닉). stderr={e}"
    );
}

fn summary(o: &Output) -> Value {
    let s = out(o);
    let line = s.lines().last().unwrap_or("").trim().to_string();
    serde_json::from_str(&line)
        .unwrap_or_else(|e| panic!("표준 출력이 JSON 한 줄이 아님: {e}: {s}"))
}

/// 표를 하나 담은 법령(소득세법 견본 축약). `run` 이 `Brackets/L009101.lean` 을 쓰게 한다.
const LAW_WITH_TABLE: &str = r#"{"id": "009101", "name": "소득세법", "kind": "법률", "articles": [{"code": 55000, "title": "세율", "text": "제55조(세율)", "deleted": false, "paras": [{"no": 1, "text": "① 거주자의 종합소득에 대한 소득세는 다음의 세율을 적용한다.\n┌────┬────────────────┐\n│과세표준│세율                            │\n├────┼────────────────┤\n│1천만원 이하│과세표준의 100분의 10          │\n├────┼────────────────┤\n│1천만원 초과│100만원 + (1천만원을 초과하는 금액의 100분의 20)│\n└────┴────────────────┘", "items": [], "deleted": false}], "effective": ""}]}"#;

/// 본문이 빈 문맥 골격(klaw-xml `--ctx` 꼴) 한 줄.
const CONTEXT_SKELETON: &str = r#"{"id": "009103", "name": "지방세법", "kind": "법률", "context": true, "articles": [{"code": 92000, "title": "세율", "text": "", "deleted": false, "paras": [{"no": 1, "text": "", "items": [], "deleted": false}]}]}"#;

// ---------------------------------------------------------------- 1. 깨진 법령 객체·err 래퍼

#[test]
fn broken_law_objects_are_named_errors_not_silent_drops() {
    let cases: [(&str, &str); 7] = [
        (
            "articles 없음",
            r#"{"id":"1","name":"시험법","kind":"법률"}"#,
        ),
        (
            "articles 가 문자열",
            r#"{"id":"2","name":"시험법","kind":"법률","articles":"x"}"#,
        ),
        ("name 없음", r#"{"id":"3","kind":"법률","articles":[]}"#),
        (
            "항의 items 없음",
            r#"{"id":"4","name":"시험법","kind":"법률","articles":[{"code":1000,"text":"제1조 본문","paras":[{"no":1,"text":"항"}]}]}"#,
        ),
        (
            "조 code 가 문자열",
            r#"{"id":"5","name":"시험법","kind":"법률","articles":[{"code":"1000","text":"제1조 본문","paras":[]}]}"#,
        ),
        (
            "id 중복 키",
            r#"{"id":"6","id":"7","name":"시험법","articles":[]}"#,
        ),
        (
            "문맥 골격의 깨진 annexes",
            r#"{"id":"8","name":"시험법","kind":"법률","context":true,"annexes":"x","articles":[]}"#,
        ),
    ];
    let d = Dir::new("broken");
    for (what, line) in cases {
        let laws = d.write("laws.jsonl", &format!("{line}\n"));
        let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out")]);
        let e = assert_explicit_error(&o, what);
        assert!(e.contains("1번째 줄"), "{what}: 줄 번호가 없음: {e}");
    }
}

#[test]
fn null_article_text_is_an_error() {
    let d = Dir::new("nulltext");
    let laws = d.write(
        "laws.jsonl",
        "{\"id\":\"1\",\"name\":\"시험법\",\"kind\":\"법률\",\"articles\":[{\"code\":1000,\"text\":null,\"paras\":[]}]}\n",
    );
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out")]);
    assert_explicit_error(&o, "text: null");
}

#[test]
fn wrapper_err_line_is_not_processed_silently() {
    let d = Dir::new("wraperr");
    let laws = d.write(
        "laws.jsonl",
        "{\"file\":\"a.xml\",\"law\":null,\"err\":\"파싱 실패\"}\n{\"file\":\"b.xml\",\"law\":null,\"err\":\"파싱 실패\"}\n",
    );
    // `run` 은 단독 입구라 쓸 수 있는 법령이 없으면 멈춘다.
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("run"), "--no-lean"]);
    let e = assert_explicit_error(&o, "run");
    assert!(e.contains("a.xml"), "어느 파일인지 없음: {e}");
    assert!(e.contains("파싱 실패"), "사유가 없음: {e}");

    // `all` 은 드라이버가 넣은 전건 err 입력을 경고·통계로 드러내고 계속한다(0 이 아닌 종료는 코퍼스 전체 실패다).
    let o = cmd(&["all", "--laws", &laws, "--out", &d.s("all"), "--no-lean"]);
    assert_no_panic(&o, "all");
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
    let e = err(&o);
    assert!(e.contains("a.xml"), "어느 파일인지 없음: {e}");
    assert!(e.contains("파싱 실패"), "사유가 없음: {e}");
    let s = summary(&o);
    assert_eq!(s["run"]["input"]["err"], 2, "summary: {s}");
    assert_eq!(s["run"]["input"]["empty"], true);
}

#[test]
fn wrapper_err_with_law_is_not_ignored() {
    let d = Dir::new("wraperrlaw");
    let laws = d.write(
        "laws.jsonl",
        "{\"file\":\"a.xml\",\"law\":{\"id\":\"1\",\"name\":\"시험법\",\"kind\":\"법률\",\"articles\":[]},\"err\":\"부분 실패\"}\n",
    );
    // err 가 붙은 줄은 법령이 실려 있어도 처리하지 않고, 그 사실을 파일 이름·사유와 함께 남긴다.
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    let e = assert_explicit_error(&o, "err + law");
    assert!(e.contains("a.xml") && e.contains("부분 실패"), "사유: {e}");
}

#[test]
fn wrapper_with_broken_law_body_is_reported_as_wrapper() {
    let d = Dir::new("wrapbroken");
    let laws = d.write(
        "laws.jsonl",
        "{\"file\":\"a.xml\",\"law\":{\"id\":\"1\",\"name\":\"시험법\",\"kind\":\"법률\",\"articles\":\"x\"},\"err\":null}\n",
    );
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out")]);
    let e = assert_explicit_error(&o, "래퍼 law 스키마 위반");
    assert!(e.contains("law 스키마 위반"), "래퍼로 판정하지 않음: {e}");
}

#[test]
fn run_rejects_empty_input() {
    let d = Dir::new("empty");
    let empty = d.write("empty.jsonl", "");
    let blank = d.write("blank.jsonl", "\n\n   \n");
    for (what, laws) in [("빈 파일", &empty), ("빈 줄만", &blank)] {
        let o = cmd(&["run", "--laws", laws, "--out", &d.s("out"), "--no-lean"]);
        let e = assert_explicit_error(&o, &format!("run {what}"));
        assert!(e.contains("법령이 없습니다"), "run {what}: 사유: {e}");
    }
}

/// `all` 은 파이프라인 입구다. 드라이버가 `--part` 셔드나 전부 못 읽은 코퍼스를 그대로 넣으므로 0건을
/// 종료 코드로 멈추지 않되, "검사했는데 비어 있음"을 경고와 `input` 통계로 드러낸다.
#[test]
fn all_reports_empty_input_in_statistics() {
    let d = Dir::new("emptyall");
    let empty = d.write("empty.jsonl", "");
    let o = cmd(&["all", "--laws", &empty, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "all 빈 입력");
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
    let e = err(&o);
    assert!(
        e.contains("입력이 비어 있습니다"),
        "빈 입력을 알려 주지 않음: {e}"
    );
    let s = summary(&o);
    assert_eq!(s["run"]["input"]["lines"], 0, "summary: {s}");
    assert_eq!(s["run"]["input"]["laws"], 0);
    assert_eq!(s["run"]["input"]["empty"], true);
}

#[test]
fn run_reports_input_statistics() {
    let d = Dir::new("stats");
    let laws = d.write(
        "laws.jsonl",
        &format!("{LAW_WITH_TABLE}\n{CONTEXT_SKELETON}\n\n"),
    );
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "input 통계");
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
    let s = summary(&o);
    let input = &s["input"];
    assert_eq!(input["lines"], 2, "summary: {s}");
    assert_eq!(input["laws"], 2);
    assert_eq!(
        input["context"], 1,
        "문맥 골격으로 건너뛴 줄이 통계에 없음: {s}"
    );
}

// ---------------------------------------------------------------- 2. context 문자열·오타, 중복 이름

#[test]
fn string_values_for_boolean_cells_are_errors() {
    let d = Dir::new("flags");
    let cases: [(&str, &str); 3] = [
        (
            "context 문자열",
            r#"{"id":"1","name":"지방세특례제한법","kind":"법률","context":"false","articles":[]}"#,
        ),
        (
            "조 deleted 문자열",
            r#"{"id":"2","name":"시험법","kind":"법률","articles":[{"code":1000,"text":"제1조 본문","deleted":"false","paras":[]}]}"#,
        ),
        (
            "조 future 문자열",
            r#"{"id":"3","name":"시험법","kind":"법률","articles":[{"code":1000,"text":"제1조 본문","future":"false","paras":[]}]}"#,
        ),
    ];
    for (what, line) in cases {
        let laws = d.write("laws.jsonl", &format!("{line}\n"));
        let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
        let e = assert_explicit_error(&o, what);
        assert!(
            e.contains("true/false"),
            "{what}: 불리언만 받는다는 사유가 없음: {e}"
        );
        assert!(e.contains("1번째 줄"), "{what}: 줄 번호가 없음: {e}");
    }
}

#[test]
fn skeleton_without_context_flag_is_an_error_and_names_the_typo() {
    let d = Dir::new("skeleton");
    // `context` 오타로 골격이 실법령으로 처리되면 mirror 가 빈 본문으로 성립한다.
    let laws = d.write(
        "laws.jsonl",
        &(CONTEXT_SKELETON.replace("\"context\": true", "\"conext\": true") + "\n"),
    );
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    let e = assert_explicit_error(&o, "골격 + context 오타");
    assert!(
        e.contains("conext"),
        "오타로 보이는 키를 알려 주지 않음: {e}"
    );
    assert!(e.contains("지방세법"), "어느 법령인지 없음: {e}");
}

#[test]
fn unknown_key_typo_on_a_real_law_is_warned_once() {
    let d = Dir::new("typo");
    let law = LAW_WITH_TABLE.replacen("{", "{\"conext\": true, ", 1);
    let laws = d.write("laws.jsonl", &format!("{law}\n{law}\n"));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "모르는 키 경고");
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
    let e = err(&o);
    assert!(e.contains("conext"), "모르는 키를 알려 주지 않음: {e}");
    assert_eq!(
        e.matches("conext").count(),
        1,
        "같은 키를 줄마다 되풀이함: {e}"
    );
}

#[test]
fn duplicate_law_names_are_warned_with_the_used_id() {
    let d = Dir::new("dupname");
    let laws = d.write(
        "laws.jsonl",
        "{\"id\":\"11\",\"name\":\"시험법\",\"kind\":\"법률\",\"articles\":[]}\n{\"id\":\"12\",\"name\":\"시험법\",\"kind\":\"법률\",\"articles\":[]}\n",
    );
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "중복 이름 경고");
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
    let e = err(&o);
    assert!(e.contains("같은 이름"), "중복 이름을 알려 주지 않음: {e}");
    assert!(
        e.contains("11") && e.contains("12"),
        "어느 판본으로 대조했는지 없음: {e}"
    );
    let s = summary(&o);
    assert_eq!(s["input"]["dup_name"], 1, "summary: {s}");
}

// ---------------------------------------------------------------- 3. --files-list·날짜 침묵

#[test]
fn missing_files_list_is_an_error() {
    let d = Dir::new("nolist");
    let laws = d.write("laws.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    let missing = d.s("없는목록.txt");
    let o = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out"),
        "--files-list",
        &missing,
        "--no-lean",
    ]);
    let e = assert_explicit_error(&o, "없는 files-list");
    assert!(e.contains("files-list"), "사유: {e}");
}

#[test]
fn directory_files_list_is_an_error() {
    let d = Dir::new("dirlst");
    let laws = d.write("laws.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    let dir = d.path("목록");
    fs::create_dir_all(&dir).unwrap();
    let o = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out"),
        "--files-list",
        &dir.to_string_lossy(),
        "--no-lean",
    ]);
    let e = assert_explicit_error(&o, "디렉터리 files-list");
    assert!(e.contains("디렉터리"), "사유: {e}");
}

#[test]
fn invalid_dates_are_rejected() {
    let d = Dir::new("dates");
    let laws = d.write("laws.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    for (flag, value) in [
        ("--date", "2026-13-45"),
        ("--hours-date", "쓰레기"),
        ("--date", "20261301"),
    ] {
        let o = cmd(&[
            "all",
            "--laws",
            &laws,
            "--out",
            &d.s("out"),
            flag,
            value,
            "--no-lean",
        ]);
        let e = assert_explicit_error(&o, &format!("{flag} {value}"));
        assert!(e.contains("날짜"), "{flag} {value}: 사유: {e}");
        assert!(e.contains(value), "{flag} {value}: 받은 값이 없음: {e}");
    }
}

#[test]
fn valid_dates_are_accepted() {
    let d = Dir::new("dateok");
    let laws = d.write("laws.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    let o = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("out"),
        "--date",
        "20260101",
        "--hours-date",
        "20240229",
        "--no-lean",
    ]);
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
}

// ---------------------------------------------------------------- 4. 인자 경계

#[test]
fn missing_option_value_is_usage_error_without_panic() {
    let d = Dir::new("noval");
    let laws = d.write("laws.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    let cases: [(&[&str], &str); 5] = [
        (&["run", "--laws", &laws, "--out"], "--out 값 없음"),
        (&["run", "--out", "o", "--laws"], "--laws 값 없음"),
        (&["all", "--laws", &laws, "--out"], "all --out 값 없음"),
        (
            &["all", "--laws", &laws, "--out", "o", "--date"],
            "all --date 값 없음",
        ),
        (
            &["all", "--laws", &laws, "--out", "o", "--files-list"],
            "all --files-list 값 없음",
        ),
    ];
    for (args, what) in cases {
        let o = cmd(args);
        let e = assert_explicit_error(&o, what);
        assert!(e.contains("쓰임: klaw-tables"), "{what}: 쓰임이 없음: {e}");
        assert!(e.contains("값이 없습니다"), "{what}: 사유: {e}");
    }
}

#[test]
fn option_flag_absorbed_as_value_is_rejected() {
    let d = Dir::new("absorb");
    let laws = d.write("laws.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    let o = cmd_in(&d.0, &["run", "--laws", &laws, "--out", "--no-lean"]);
    let e = assert_explicit_error(&o, "--out --no-lean");
    assert!(e.contains("--no-lean"), "흡수한 인자를 알려 주지 않음: {e}");
    assert!(
        !d.path("--no-lean").exists(),
        "--no-lean 이름의 디렉터리를 만듦"
    );
}

#[test]
fn duplicate_options_are_rejected() {
    let d = Dir::new("dupopt");
    let laws = d.write("laws.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    let other = d.write("other.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    let o = cmd(&[
        "run",
        "--laws",
        &laws,
        "--out",
        &d.s("a"),
        "--out",
        &d.s("b"),
    ]);
    let e = assert_explicit_error(&o, "중복 --out");
    assert!(e.contains("중복"), "사유: {e}");
    let o = cmd(&["run", "--laws", &laws, "--laws", &other, "--out", &d.s("c")]);
    let e = assert_explicit_error(&o, "중복 --laws");
    assert!(e.contains("중복"), "사유: {e}");
    let o = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &d.s("d"),
        "--date",
        "20260101",
        "--date",
        "20260102",
        "--no-lean",
    ]);
    let e = assert_explicit_error(&o, "중복 --date");
    assert!(e.contains("중복"), "사유: {e}");
}

#[test]
fn jobs_values_are_checked_not_panicking() {
    let d = Dir::new("jobs");
    let laws = d.write("laws.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    for sub in ["run", "all"] {
        for value in ["abc", "-1", "1.5", ""] {
            let o = cmd(&[
                sub,
                "--laws",
                &laws,
                "--out",
                &d.s("out"),
                "--jobs",
                value,
                "--no-lean",
            ]);
            let e = assert_explicit_error(&o, &format!("{sub} --jobs {value:?}"));
            assert!(e.contains("--jobs"), "{sub} --jobs {value:?}: 사유: {e}");
        }
        let o = cmd(&["--jobs=x"].as_slice());
        assert_ne!(o.status.code(), Some(101));
    }
}

#[test]
fn huge_jobs_is_an_explicit_error_in_both_paths() {
    let d = Dir::new("hugejobs");
    let laws = d.write("laws.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    for sub in ["run", "all"] {
        let o = cmd(&[
            sub,
            "--laws",
            &laws,
            "--out",
            &d.s("out"),
            "--jobs",
            "100000",
            "--no-lean",
        ]);
        let e = assert_explicit_error(&o, &format!("{sub} --jobs 100000"));
        assert!(e.contains("--jobs"), "{sub}: 사유: {e}");
    }
}

#[test]
fn bad_law_id_types_are_errors_not_panics() {
    let d = Dir::new("idtype");
    let cases = [
        r#"{"id":1.5,"name":"시험법","kind":"법률","articles":[]}"#,
        r#"{"id":true,"name":"시험법","kind":"법률","articles":[]}"#,
        r#"{"id":null,"name":"시험법","kind":"법률","articles":[]}"#,
        r#"{"id":99999999999999999999,"name":"시험법","kind":"법률","articles":[]}"#,
        r#"{"id":["a"],"name":"시험법","kind":"법률","articles":[]}"#,
    ];
    for (k, line) in cases.iter().enumerate() {
        let laws = d.write("laws.jsonl", &format!("{line}\n"));
        for sub in ["run", "all"] {
            let o = cmd(&[
                sub,
                "--laws",
                &laws,
                "--out",
                &d.s(&format!("o{sub}{k}")),
                "--no-lean",
            ]);
            let e = assert_explicit_error(&o, &format!("{sub} id {line}"));
            assert!(e.contains("법령 id"), "{sub}: 사유: {e}");
        }
    }
}

// ---------------------------------------------------------------- 5. 출력=입력 절삭·이전 산출물 잔류

#[test]
fn laws_path_that_is_an_output_artifact_is_refused_and_kept() {
    let d = Dir::new("overlap");
    let out = d.path("out");
    fs::create_dir_all(&out).unwrap();
    for name in [
        "brackets.jsonl",
        "number_roles.jsonl",
        "equiv.jsonl",
        "mirrors.jsonl",
        "hours.jsonl",
    ] {
        let body = format!("{LAW_WITH_TABLE}\n");
        let input = out.join(name);
        fs::write(&input, &body).unwrap();
        let o = cmd(&[
            "run",
            "--laws",
            &input.to_string_lossy(),
            "--out",
            &out.to_string_lossy(),
            "--no-lean",
        ]);
        let e = assert_explicit_error(&o, &format!("입력 = out/{name}"));
        assert!(e.contains("입력"), "{name}: 사유: {e}");
        assert_eq!(
            fs::read_to_string(&input).unwrap(),
            body,
            "{name}: 입력 파일을 절삭함"
        );
    }
}

#[test]
fn failure_leaves_previous_artifacts_untouched_and_no_partial_files() {
    let d = Dir::new("partial");
    let ok = d.write("ok.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    let out = d.s("out");
    let o = cmd(&["run", "--laws", &ok, "--out", &out, "--no-lean"]);
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
    let before: Vec<(String, String)> = [
        "brackets.jsonl",
        "equiv.jsonl",
        "number_roles.jsonl",
        "mirrors.jsonl",
    ]
    .iter()
    .map(|n| {
        (
            n.to_string(),
            fs::read_to_string(d.path(&format!("out/{n}"))).unwrap_or_default(),
        )
    })
    .collect();
    // 두 번째 줄에서 실패하는 입력.
    let bad = d.write(
        "bad.jsonl",
        &format!("{LAW_WITH_TABLE}\n{{\"id\":1.5,\"name\":\"깨짐\",\"articles\":[]}}\n"),
    );
    let o = cmd(&["run", "--laws", &bad, "--out", &out, "--no-lean"]);
    assert_explicit_error(&o, "중간 줄 실패");
    for (name, body) in before {
        let now = fs::read_to_string(d.path(&format!("out/{name}"))).unwrap_or_default();
        assert_eq!(now, body, "{name}: 실패한 실행이 이전 산출물을 건드림");
    }
    let leftovers: Vec<String> = fs::read_dir(&d.path("out"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "임시 파일이 남음: {leftovers:?}");
}

#[test]
fn no_lean_reports_stale_lean_modules() {
    let d = Dir::new("stalelean");
    let laws = d.write("laws.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    let out = d.s("out");
    let o = cmd(&["run", "--laws", &laws, "--out", &out]);
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
    let generated = d.path("out/lean/KLawC/Brackets/L009101.lean");
    assert!(generated.exists(), "견본이 Lean 모듈을 만들지 않음");
    let o = cmd(&["run", "--laws", &laws, "--out", &out, "--no-lean"]);
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
    let e = err(&o);
    assert!(
        e.contains("갱신되지 않았습니다"),
        "--no-lean 인데 낡은 Lean 사실을 알려 주지 않음: {e}"
    );
    let s = summary(&o);
    assert_eq!(s["lean_stale"], 1, "summary: {s}");
}

// ---------------------------------------------------------------- 6. probe

#[test]
fn probe_rejects_extra_arguments() {
    let o = probe_stdin("{\"f\":\"norm_formula\",\"a\":[\"1+2\"]}\n", &["extra"]);
    let e = assert_explicit_error(&o, "probe 여분 인자");
    assert!(e.contains("쓰임: klaw-tables probe"), "쓰임이 없음: {e}");
    assert!(out(&o).trim().is_empty(), "여분 인자인데 표준 입력을 읽음");
}

#[test]
fn probe_line_errors_follow_the_valueerror_contract() {
    let d = Dir::new("probe");
    let _ = &d;
    let body = concat!(
        "{\"f\":\"nope\",\"a\":[]}\n",
        "\n",
        "not json\n",
        "{\"f\":\"krw\"}\n",
        "{\"f\":\"krw\",\"a\":[5]}\n",
        "{\"f\":\"fmt_tax\",\"a\":[\"1\",\"0\"]}\n",
        "{\"f\":\"parse_formula\",\"a\":[\"x\",\"y\",1.5]}\n",
        "{\"f\":\"norm_formula\",\"a\":[\"1+2\"]}\n",
    );
    let o = probe_stdin(body, &[]);
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
    let stdout = out(&o);
    let lines: Vec<&str> = stdout.lines().map(|l| l.trim()).collect();
    assert_eq!(
        lines,
        vec![
            "\"ValueError\"",
            "\"ValueError\"",
            "\"ValueError\"",
            "\"ValueError\"",
            "\"ValueError\"",
            "\"ValueError\"",
            "\"ValueError\"",
            "\"1+2\"",
        ],
        "줄마다 ValueError 를 돌려주고 계속해야 함: {lines:?}"
    );
}

#[test]
fn probe_rejects_float_arguments_that_were_panicking() {
    let o = probe_stdin("{\"f\":\"parse_formula\",\"a\":[\"x\",\"y\",1.5]}\n", &[]);
    assert_no_panic(&o, "parse_formula 실수 인자");
    assert_eq!(out(&o).trim(), "\"ValueError\"");
}

#[test]
fn probe_formula_and_range_still_work() {
    let o = probe_stdin(
        concat!(
            "{\"f\":\"norm_formula\",\"a\":[\"1천만원 이하\"]}\n",
            "{\"f\":\"krw\",\"a\":[\"1억\"]}\n",
        ),
        &[],
    );
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
    let stdout = out(&o);
    let lines: Vec<&str> = stdout.lines().map(|l| l.trim()).collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[1], "100000000", "krw 결과: {lines:?}");
}

#[test]
fn compact_all_checks_context_skeleton_schema_and_wrapper_err() {
    let d = Dir::new("compact765");
    // 1. compact 빠른 경로(`all`)에서도 래퍼 `err` 가 붙은 문맥 골격 줄을 유효 법령으로 통과시키면 안 된다.
    let err_ctx = d.write(
        "err_ctx.jsonl",
        "{\"file\":\"ctx.xml\",\"law\":{\"id\":\"1\",\"name\":\"문맥법\",\"kind\":\"법률\",\"context\":true,\"articles\":[]},\"err\":\"부분 실패\"}\n",
    );
    let o = cmd(&[
        "all",
        "--laws",
        &err_ctx,
        "--out",
        &d.s("out1"),
        "--no-lean",
    ]);
    assert_no_panic(&o, "all wrapper err + context");
    assert_eq!(o.status.code(), Some(0), "stderr={}", err(&o));
    let e = err(&o);
    assert!(
        e.contains("ctx.xml") && e.contains("부분 실패"),
        "문맥 골격 래퍼의 err 가 경고로 남지 않음: {e}"
    );
    let s = summary(&o);
    assert_eq!(s["run"]["input"]["err"], 1, "summary: {s}");
    assert_eq!(s["run"]["input"]["laws"], 0, "summary: {s}");

    // 2. compact 빠른 경로(`all`)에서도 문맥 골격의 깨진 annexes·articles 를 거부해야 한다.
    for (what, line) in [
        (
            "문맥 골격 깨진 annexes",
            r#"{"id":"8","name":"시험법","kind":"법률","context":true,"annexes":"x","articles":[]}"#,
        ),
        (
            "문맥 골격 깨진 articles",
            r#"{"id":"9","name":"시험법","kind":"법률","context":true,"articles":"x"}"#,
        ),
    ] {
        let broken = d.write("broken_ctx.jsonl", &format!("{line}\n"));
        let o = cmd(&["all", "--laws", &broken, "--out", &d.s("out2"), "--no-lean"]);
        assert_explicit_error(&o, what);
    }
}

#[test]
fn compact_all_checks_context_skeleton_element_schema() {
    let d = Dir::new("compactelem");
    for (what, line) in [
        (
            "articles 원소가 숫자",
            r#"{"id":"8","name":"시험법","kind":"법률","context":true,"articles":[123]}"#,
        ),
        (
            "annexes 원소가 숫자",
            r#"{"id":"8","name":"시험법","kind":"법률","context":true,"annexes":[123],"articles":[]}"#,
        ),
        (
            "article code 가 문자열",
            r#"{"id":"8","name":"시험법","kind":"법률","context":true,"articles":[{"code":"x","text":"","paras":[]}]}"#,
        ),
        (
            "paras 원소가 숫자",
            r#"{"id":"8","name":"시험법","kind":"법률","context":true,"articles":[{"code":1000,"text":"","paras":[123]}]}"#,
        ),
        (
            "article text 가 숫자",
            r#"{"id":"8","name":"시험법","kind":"법률","context":true,"articles":[{"code":1000,"text":123,"paras":[]}]}"#,
        ),
    ] {
        let broken = d.write("broken_elem.jsonl", &format!("{line}\n"));
        let o = cmd(&["all", "--laws", &broken, "--out", &d.s("out"), "--no-lean"]);
        assert_explicit_error(&o, what);
    }
}

#[test]
fn missing_files_list_leaves_previous_artifacts_untouched() {
    let d = Dir::new("listpartial");
    let laws = d.write("laws.jsonl", &format!("{LAW_WITH_TABLE}\n"));
    let out = d.path("out");
    fs::create_dir_all(&out).unwrap();
    let names = [
        "brackets.jsonl",
        "equiv.jsonl",
        "number_roles.jsonl",
        "mirrors.jsonl",
        "hours.jsonl",
    ];
    for n in names {
        fs::write(out.join(n), format!("sentinel-{n}\n")).unwrap();
    }
    let missing = d.s("없는목록.txt");
    let o = cmd(&[
        "all",
        "--laws",
        &laws,
        "--out",
        &out.to_string_lossy(),
        "--files-list",
        &missing,
        "--no-lean",
    ]);
    assert_explicit_error(&o, "없는 files-list (산출물 보존)");
    for n in names {
        assert_eq!(
            fs::read_to_string(out.join(n)).unwrap(),
            format!("sentinel-{n}\n"),
            "{n}: files-list 실패가 이전 산출물을 건드림"
        );
    }
}

#[test]
fn summary_failure_leaves_previous_artifacts_untouched() {
    // 지방세특례제한법과 소득세법이 같은 id 를 쓰면 mirror 계산에서 멈춘다.
    // 그 실패가 brackets·number_roles·equiv 교체 뒤에 오면 새·옛 산출물이 섞인다.
    let d = Dir::new("summarypartial");
    let laws = d.write(
        "laws.jsonl",
        concat!(
            "{\"id\":\"1\",\"name\":\"지방세특례제한법\",\"kind\":\"법률\",\"articles\":[]}\n",
            "{\"id\":\"1\",\"name\":\"소득세법\",\"kind\":\"법률\",\"articles\":[]}\n",
            "{\"id\":\"2\",\"name\":\"조세특례제한법\",\"kind\":\"법률\",\"articles\":[]}\n",
        ),
    );
    let out = d.path("out");
    fs::create_dir_all(&out).unwrap();
    let names = [
        "brackets.jsonl",
        "equiv.jsonl",
        "number_roles.jsonl",
        "mirrors.jsonl",
    ];
    for n in names {
        fs::write(out.join(n), format!("sentinel-{n}\n")).unwrap();
    }
    let o = cmd(&[
        "run",
        "--laws",
        &laws,
        "--out",
        &out.to_string_lossy(),
        "--no-lean",
    ]);
    assert_explicit_error(&o, "mirror 같은 id 실패");
    for n in names {
        assert_eq!(
            fs::read_to_string(out.join(n)).unwrap(),
            format!("sentinel-{n}\n"),
            "{n}: 요약 계산 실패가 이전 산출물을 건드림"
        );
    }
    let leftovers: Vec<String> = fs::read_dir(&out)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "임시 파일이 남음: {leftovers:?}");
}

#[test]
fn subcommand_input_equal_to_its_artifact_is_rejected() {
    let d = Dir::new("suboverlap");
    let body = "{\"id\":\"1\",\"name\":\"시험법\",\"kind\":\"법률\",\"articles\":[]}\n";
    for (sub, artifact) in [
        ("deleg", "deleg.jsonl"),
        ("limit", "limitation.jsonl"),
        ("quorum", "quorum.jsonl"),
        ("surch", "surcharges.jsonl"),
        ("hours", "hours.jsonl"),
        ("amend", "amend_impact.jsonl"),
        ("trty", "treaty_cites.jsonl"),
    ] {
        let out = d.path(sub);
        fs::create_dir_all(&out).unwrap();
        let input = out.join(artifact);
        fs::write(&input, body).unwrap();
        let o = cmd(&[
            sub,
            "--laws",
            &input.to_string_lossy(),
            "--out",
            &out.to_string_lossy(),
            "--no-lean",
        ]);
        let e = assert_explicit_error(&o, &format!("{sub} 입력=산출물"));
        assert!(e.contains("입력"), "{sub}: 사유: {e}");
        assert_eq!(
            fs::read_to_string(&input).unwrap(),
            body,
            "{sub}: 입력 파일을 산출물로 덮어씀"
        );
    }
}
