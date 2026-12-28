//! 이슈 #69 시험: `klaw-tables` 본문 상자 추출기 `ktax::boxes` 선형화의 동치·성능 고정.
//!
//! 양성(정상·중첩·인접 상자 출력), 음성(닫히지 않은 `┌` 반복·혼합 입력의 경고와 `tax.box_problems`,
//! 경고 상한), 선형화 전 이중 루프 구현과의 무작위 대조, 그리고 닫히지 않은 `┌` 가 겹치는 최악
//! 입력의 선형 시간(입력 2배 비율)을 실행 결과로 고정한다.

use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

const BIN: &str = env!("CARGO_BIN_EXE_klaw-tables");
static SEQ: AtomicUsize = AtomicUsize::new(0);

/// 시험마다 따로 쓰는 임시 디렉터리. 끝나면 지운다.
struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let p = std::env::temp_dir().join(format!(
            "klaw-tables-69-{}-{}-{tag}",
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
    let s = String::from_utf8_lossy(&o.stdout);
    let line = s.lines().last().unwrap_or("").trim().to_string();
    serde_json::from_str(&line)
        .unwrap_or_else(|e| panic!("표준 출력이 JSON 한 줄이 아님: {e}: {s}"))
}

/// `probe` 에 줄들을 먹이고 (결과 JSON 줄들, 표준오류)를 돌려준다.
fn probe(lines: &[Value]) -> (Vec<Value>, String) {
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
    let e = err(&o);
    assert_no_panic(&o, "probe");
    let got = String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("probe JSON"))
        .collect();
    (got, e)
}

fn boxes_probe(cases: &[&str]) -> (Vec<Value>, String) {
    let lines: Vec<Value> = cases
        .iter()
        .map(|c| json!({"f": "boxes", "a": [c]}))
        .collect();
    probe(&lines)
}

/// 선형화 전 `boxes()` 구현(이중 루프). 동치 대조의 기준으로만 시험에서 쓴다 (#69).
/// 같은 상자 목록과 상자 문제 수(겹침 + 닫히지 않음)를 돌려준다.
fn legacy_boxes(text: &str) -> (Vec<&str>, i64) {
    let mut out = Vec::new();
    let mut problems: i64 = 0;
    let mut pos = 0;
    while let Some(i) = text[pos..].find('┌') {
        let s = pos + i;
        let rest = &text[s + '┌'.len_utf8()..];
        let mut depth = 1usize;
        let mut nested = false;
        let mut matched_end: Option<usize> = None;
        for (rel, ch) in rest.char_indices() {
            if ch == '┌' {
                depth += 1;
                nested = true;
            } else if ch == '┘' {
                depth -= 1;
                if depth == 0 {
                    matched_end = Some(s + '┌'.len_utf8() + rel + '┘'.len_utf8());
                    break;
                }
            }
        }
        match matched_end {
            Some(e) => {
                if nested {
                    problems += 1;
                }
                out.push(&text[s..e]);
                pos = e;
            }
            None => {
                problems += 1;
                pos = s + '┌'.len_utf8();
            }
        }
    }
    (out, problems)
}

/// 상자 그림 하나를 담은 법령 하나짜리 JSONL.
fn law_with_text(id: &str, name: &str, text: &str) -> String {
    let law = json!({
        "id": id,
        "name": name,
        "kind": "법률",
        "articles": [{
            "code": 2000,
            "title": "세율",
            "text": "제2조(세율)",
            "deleted": false,
            "paras": [{"no": 1, "text": text, "items": [], "deleted": false}]
        }]
    });
    format!("{law}\n")
}

/// 결정적 LCG 로 만든 무작위 문자열들. 시험이 실행마다 같은 입력을 쓰게 한다.
fn random_texts(count: usize, max_len: usize, alphabet: &[char], seed: u64) -> Vec<String> {
    let mut state = seed;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize
    };
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let len = next() % (max_len + 1);
        let mut s = String::new();
        for _ in 0..len {
            s.push(alphabet[next() % alphabet.len()]);
        }
        out.push(s);
    }
    out
}

// ---------------------------------------------------------------- 1. 양성 (INV-10)

#[test]
fn boxes_positive_normal_nested_adjacent_cases_keep_exact_output() {
    let normal = "┌──┬──┐\n│a│b│\n└──┴──┘";
    let padded = "머리 ┌─┐\n└─┘ 꼬리";
    let adjacent = "┌─┐\n└─┘┌─┐\n└─┘";
    let nested = "┌──┬──────────┐\n│구분│ ┌──┬──┐ │\n│   │ │내│부│ │\n│   │ └──┴──┘ │\n├──┼──────────┤\n│꼬리│남아야함│\n└──┴──────────┘";
    let deep = "┌a┌b┌c┘d┘e┘";
    let stray_close = "┘┌┘";
    let tight = "┌┘┌┘";
    let (got, e) = boxes_probe(&[normal, padded, adjacent, nested, deep, stray_close, tight]);
    assert_eq!(
        got,
        vec![
            json!([normal]),
            json!(["┌─┐\n└─┘"]),
            json!(["┌─┐\n└─┘", "┌─┐\n└─┘"]),
            json!([nested]),
            json!(["┌a┌b┌c┘d┘e┘"]),
            json!(["┌┘"]),
            json!(["┌┘", "┌┘"]),
        ],
        "상자 목록이 선형화 전과 다름"
    );
    // 겹침 경고는 중첩 입력 둘에서만 한 번씩 난다. 맞붙은 상자 `┌┘┌┘` 는 겹침이 아니다.
    assert_eq!(e.matches("표 상자가 겹쳐 있다").count(), 2, "{e}");
    assert!(!e.contains("닫히지 않았다"), "{e}");
}

// ---------------------------------------------------------------- 2. 음성 (INV-10)

#[test]
fn boxes_negative_unclosed_repeats_and_mixed_keep_legacy_results() {
    let five = "┌".repeat(5);
    let (got, e) = boxes_probe(&[&five, "┌┌┘┌", "┌a┌b┘c", "┌┘┌"]);
    assert_eq!(
        got,
        vec![json!([]), json!(["┌┘"]), json!(["┌b┘"]), json!(["┌┘"])],
        "미닫힘·혼합 입력의 상자 목록이 선형화 전과 다름"
    );
    // 5 + 2 + 1 + 1 = 9 개의 닫히지 않은 상자. 경고 상한(10) 안이라 전부 낸다.
    assert_eq!(e.matches("표 상자가 닫히지 않았다").count(), 9, "{e}");
    assert!(!e.contains("겹쳐 있다"), "{e}");
}

#[test]
fn unclosed_and_mixed_texts_report_every_box_problem_and_cap_warnings() {
    let d = Dir::new("mixed");
    let laws = d.write(
        "laws.jsonl",
        &format!(
            "{}{}",
            law_with_text("1", "가법", &"┌".repeat(7)),
            law_with_text("2", "나법", "머리\n┌a┌b┘c\n꼬리")
        ),
    );
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "미닫힘·혼합");
    let s = summary(&o);
    assert_eq!(s["tax"]["box_problems"], 8, "{s}");
    assert_eq!(s["tax"]["tables"], 0, "{s}");
    let e = err(&o);
    assert_eq!(e.matches("표 상자가 닫히지 않았다").count(), 8, "{e}");
    assert!(!e.contains("겹쳐 있다"), "{e}");

    // 30개면 통계는 30 그대로고 경고는 앞 10개 + 안내 한 줄에서 멈춘다.
    let d2 = Dir::new("cap");
    let laws2 = d2.write("laws.jsonl", &law_with_text("3", "다법", &"┌".repeat(30)));
    let o2 = cmd(&["run", "--laws", &laws2, "--out", &d2.s("out"), "--no-lean"]);
    assert_no_panic(&o2, "경고 상한");
    let s2 = summary(&o2);
    assert_eq!(s2["tax"]["box_problems"], 30, "{s2}");
    let e2 = err(&o2);
    assert_eq!(e2.matches("표 상자가 닫히지 않았다").count(), 10, "{e2}");
    assert_eq!(e2.matches("표 상자 문제가 더 있습니다").count(), 1, "{e2}");
    assert_eq!(
        e2.lines().filter(|l| l.contains("경고:")).count(),
        11,
        "{e2}"
    );
}

#[test]
fn mixed_unclosed_nested_and_good_table_keep_box_problems_and_tables() {
    let d = Dir::new("mixed_ok");
    let text = "┌미닫힘\n┌안쪽┘\n┌──┬──┐\n│과세표준│세율│\n├──┼──┤\n│1천만원 이하│과세표준의 100분의 10│\n├──┼──┤\n│1천만원 초과│100만원 + (1천만원을 초과하는 금액의 100분의 20)│\n└──┴──┘";
    let laws = d.write("laws.jsonl", &law_with_text("009101", "소득세법", text));
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "미닫힘·중첩·정상 표");
    let s = summary(&o);
    assert_eq!(s["tax"]["box_problems"], 1, "{s}");
    assert_eq!(
        s["tax"]["tables"], 1,
        "뒤따르는 정상 표가 소실되면 안 됨: {s}"
    );
    let e = err(&o);
    assert_eq!(e.matches("표 상자가 닫히지 않았다").count(), 1, "{e}");
    assert!(
        !e.contains("겹쳐 있다"),
        "안쪽 상자는 맞게 닫혀 겹침이 아님: {e}"
    );
}

// ---------------------------------------------------------------- 3. 선형화 전 구현과 대조

#[test]
fn boxes_linear_equals_legacy_on_exhaustive_and_random_texts() {
    // (a) 길이 0..=8 의 모든 문자열 over {┌, ┘, a}: 9841 개.
    let mut cases: Vec<String> = Vec::new();
    let alphabet = ['┌', '┘', 'a'];
    for len in 0..=8usize {
        for code in 0..3usize.pow(len as u32) {
            let mut c = code;
            let mut s = String::new();
            for _ in 0..len {
                s.push(alphabet[c % 3]);
                c /= 3;
            }
            cases.push(s);
        }
    }
    // (b) 다중 바이트 문자·줄바꿈이 섞인 결정적 무작위 문자열 20,000개 (길이 0..=40).
    cases.extend(random_texts(
        20_000,
        40,
        &['┌', '┘', 'a', '│', '\n', '┐', ' '],
        0x9E37_79B9_7F4A_7C15,
    ));
    assert_eq!(cases.len(), 9_841 + 20_000);

    let mut mismatches: Vec<String> = Vec::new();
    for chunk in cases.chunks(1_000) {
        let lines: Vec<Value> = chunk
            .iter()
            .map(|c| json!({"f": "boxes", "a": [c]}))
            .collect();
        let (got, _e) = probe(&lines);
        assert_eq!(got.len(), chunk.len(), "probe 결과 줄 수");
        for (text, value) in chunk.iter().zip(got.iter()) {
            let got_strings: Vec<&str> = value
                .as_array()
                .expect("boxes 결과 배열")
                .iter()
                .map(|v| v.as_str().expect("상자 문자열"))
                .collect();
            let (want, _problems) = legacy_boxes(text);
            if got_strings != want {
                mismatches.push(format!("{text:?}: got {got_strings:?} want {want:?}"));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "선형화 전과 다른 결과 {}건: {:?}",
        mismatches.len(),
        &mismatches[..mismatches.len().min(5)]
    );
}

#[test]
fn boxes_random_corpus_problem_count_equals_legacy_sum() {
    let cases = random_texts(
        150,
        24,
        &['┌', '┘', 'a', '│', '\n', '┐', ' '],
        0xD1B5_4A32_D192_ED03,
    );
    let mut body = String::new();
    let mut want: i64 = 0;
    for (i, text) in cases.iter().enumerate() {
        want += legacy_boxes(text).1;
        body.push_str(&law_with_text(
            &(i + 1).to_string(),
            &format!("시험법{}", i + 1),
            if text.is_empty() { "빈" } else { text },
        ));
    }
    assert!(
        want > 0,
        "무작위 표본에 상자 문제가 하나도 없으면 대조가 무의미함"
    );
    let d = Dir::new("random_stats");
    let laws = d.write("laws.jsonl", &body);
    let o = cmd(&["run", "--laws", &laws, "--out", &d.s("out"), "--no-lean"]);
    assert_no_panic(&o, "무작위 상자 본문");
    let s = summary(&o);
    assert_eq!(
        s["tax"]["box_problems"], want,
        "무작위 150개 본문의 상자 문제 수가 선형화 전 합과 다름: {s}"
    );
}

// ---------------------------------------------------------------- 4. 선형 시간 회귀

#[test]
fn boxes_unclosed_repeat_time_scales_linearly_with_input() {
    // 닫히지 않은 `┌` 만 겹치는 최악 입력. 선형화 전에는 8천 글자 1.07s → 1만6천 글자 4.09s(3.8배)로
    // 이차였고, 선형 구현은 20만 글자 0.039s → 40만 글자 0.075s(1.9배)다 (#69).
    let elapsed = |len: usize| -> f64 {
        let payload = format!("{}\n", json!({"f": "boxes", "a": ["┌".repeat(len)]}));
        let mut best = f64::MAX;
        for _ in 0..5 {
            let t0 = Instant::now();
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
                .write_all(payload.as_bytes())
                .expect("probe 입력");
            let o = child.wait_with_output().expect("probe 결과");
            assert_no_panic(&o, "선형 시간 probe");
            assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "[]");
            best = best.min(t0.elapsed().as_secs_f64());
        }
        best
    };
    let n = 200_000usize;
    let t1 = elapsed(n);
    let t2 = elapsed(2 * n);
    let ratio = t2 / t1;
    assert!(
        ratio < 2.8,
        "입력 2배({n} → {})에 시간이 {ratio:.2}배({t1:.4}s → {t2:.4}s): 선형이면 약 2배여야 함 (#69)",
        2 * n
    );
}
