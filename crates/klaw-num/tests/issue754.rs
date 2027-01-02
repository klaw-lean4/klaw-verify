//! 이슈 #754 재현 시험: `rust/klaw-num` 의 입력·금액·인용·짝짓기 경계에서 확인된
//! 침묵 실패와 오판. 고치기 전에는 실패해야 한다.
//!
//! 각 시험 이름 앞의 번호는 이슈 본문의 절과 항목을 가리킨다.

use klaw_num::frac::Frac;
use klaw_num::json::J;
use klaw_num::karith::{self, Tok, E};
use klaw_num::kcap::{self, CapsCache};
use klaw_num::kfine;
use klaw_num::laws::{Annex, Article, Law};
use num_bigint::BigInt;
use serde_json::json;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process::{Command, Stdio};

fn bi(v: i64) -> BigInt {
    BigInt::from(v)
}

fn tmpdir(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("klaw-num-754-{}-{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn write(p: &std::path::Path, s: &str) {
    std::fs::write(p, s).unwrap();
}

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_klaw-num")
}

struct Out {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

fn run(args: &[&str], stdin: &str) -> Out {
    use std::io::Write;
    let mut c = Command::new(bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin
        .as_mut()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let o = c.wait_with_output().unwrap();
    Out {
        code: o.status.code(),
        stdout: String::from_utf8_lossy(&o.stdout).to_string(),
        stderr: String::from_utf8_lossy(&o.stderr).to_string(),
    }
}

// ---------------------------------------------------------------- 1. 법령 입력

/// 1.1 `{"file","law","err"}` 래퍼의 `err` 가 채워진 줄은 법령으로 쓰지 않고 알린다.
#[test]
fn issue754_read_laws_reports_err_wrapper() {
    let d = tmpdir("err");
    let law = json!({
        "id": "L754", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 10000, "title": "과태료", "deleted": false, "paras": [],
                      "text": "제10조(과태료) 100만원 이하의 과태료를 부과한다."}],
        "annexes": []
    });
    let line = json!({"file": "broken.xml", "law": law, "err": "XML 파싱 실패"});
    write(&d.join("laws.jsonl"), &format!("{}\n", line));
    let o = run(
        &["fines", "--laws", d.join("laws.jsonl").to_str().unwrap()],
        "",
    );
    assert!(
        o.stdout.trim().is_empty(),
        "err 가 채워진 줄의 법령으로 과태료를 냄: {}",
        o.stdout
    );
    assert!(
        o.stderr.contains("broken.xml") || o.stderr.contains("XML 파싱 실패"),
        "err 를 알리지 않음: {:?}",
        o.stderr
    );
}

/// 1.1 `articles` 키가 없는 법령 dict 를 래퍼로 오인하지 않는다.
#[test]
fn issue754_read_laws_does_not_mistake_law_dict_for_wrapper() {
    let d = tmpdir("nokey");
    write(
        &d.join("laws.jsonl"),
        "{\"id\": \"L754\", \"name\": \"시험법\", \"law\": \"별개 낱말\", \"kind\": \"법률\", \"context\": false, \"articles\": [], \"annexes\": []}\n",
    );
    let o = run(
        &["fines", "--laws", d.join("laws.jsonl").to_str().unwrap()],
        "",
    );
    assert_eq!(
        o.code,
        Some(0),
        "법령 dict 를 래퍼로 오인해 멈춤: {:?}",
        o.stderr
    );
}

/// 1.1 법령 dict 자신이 `file` 키를 가져도(원문 파일 이름) 래퍼로 오인하지 않는다.
#[test]
fn issue754_read_laws_keeps_law_dict_with_file_key() {
    let d = tmpdir("filekey");
    // 시행령 줄에 `file` 키가 있어도 법령으로 읽어야 짝이 나온다.
    let body = sample_tax_like_laws();
    let lines: Vec<String> = body
        .lines()
        .map(|l| {
            let mut v: serde_json::Value = serde_json::from_str(l).unwrap();
            v["file"] = json!("law_x.xml");
            v.to_string()
        })
        .collect();
    write(&d.join("laws.jsonl"), &format!("{}\n", lines.join("\n")));
    let out = d.join("out");
    let o = run(
        &[
            "caps",
            "--laws",
            d.join("laws.jsonl").to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-lean",
        ],
        "",
    );
    assert_eq!(o.code, Some(0), "{:?}", o.stderr);
    assert!(
        o.stdout.contains("\"pairs\": 1"),
        "file 키 때문에 법령을 통째로 건너뜀: {} / {:?}",
        o.stdout,
        o.stderr
    );
}

/// 1.2 배열·문자열이 아닌 값은 빈 목록·빈 문자열로 조용히 바꾸지 않는다.
#[test]
fn issue754_law_from_value_rejects_wrong_types() {
    let cases = [
        json!({"id": "L", "name": "법", "articles": "oops"}),
        json!({"id": "L", "name": "법", "articles": [{"code": 1000, "title": 5}]}),
        json!({"id": "L", "name": "법", "articles": [{"code": 1000, "text": 7}]}),
        json!({"id": "L", "name": "법", "articles": [{"code": 1000, "paras": {}}]}),
        json!({"id": "L", "name": 3}),
        json!({"id": "L", "name": "법", "annexes": [{"kind": 1, "code": 1000, "title": "", "text": 9}]}),
    ];
    for c in &cases {
        let r = catch_unwind(AssertUnwindSafe(|| Law::from_value(c)));
        assert!(r.is_err(), "손상된 입력이 조용히 빈 값으로 바뀜: {c}");
    }
}

/// 1.3 파이썬 truthiness: 숫자 0 은 거짓이다(`0e10`, `0.0e5`).
/// 정체성 참거짓 칸(`context`·`old_version`)은 다른 세 크레이트처럼 JSON true/false 만 받도록
/// 정렬해(#2 validNB-1) 숫자를 멈추고, 파이썬 truthiness 는 조문 참거짓 칸(`deleted`·`future`·
/// `no_sem`)에 그대로 남는다.
#[test]
fn issue754_truthy_zero_numbers_are_false() {
    // arbitrary_precision 은 숫자 원문을 그대로 둔다: `0e10` 은 파이썬 float 0.0 이다.
    let raw = |t: &str| serde_json::from_str::<serde_json::Value>(t).unwrap();
    let l = Law::from_value(&raw(
        r#"{"id": "L", "name": "법", "articles": [{"code": 1000, "deleted": 0.0e5, "paras": []}, {"code": 2000, "deleted": 1, "paras": []}, {"code": 3000, "deleted": false, "future": 0e10, "paras": []}, {"code": 4000, "deleted": false, "future": 1e10, "paras": []}], "annexes": []}"#,
    ));
    assert!(!l.articles[0].deleted, "deleted 0.0e5 가 삭제로 뒤집힘");
    assert!(l.articles[1].deleted);
    assert!(!l.articles[2].future, "future 0e10 이 시행 전으로 뒤집힘");
    assert!(l.articles[3].future, "0 이 아닌 수는 참이어야 함");
    for ctx in ["0e10", "0.0e5", "1e10"] {
        let v = raw(&format!(
            r#"{{"id": "L", "name": "법", "context": {ctx}, "articles": [], "annexes": []}}"#
        ));
        assert!(
            catch_unwind(AssertUnwindSafe(|| Law::from_value(&v))).is_err(),
            "정체성 칸 context {ctx} 가 참거짓으로 접힘"
        );
    }
}

/// 1.4 같은 `id` 의 법령이 두 벌 들어오면 조용히 두 벌 내지 않고 멈춘다.
#[test]
fn issue754_read_laws_rejects_duplicate_ids() {
    let d = tmpdir("dupid");
    write(
        &d.join("laws.jsonl"),
        "{\"id\": \"L754\", \"name\": \"시험법\", \"kind\": \"법률\", \"context\": false, \"articles\": [], \"annexes\": []}\n\
         {\"id\": \"L754\", \"name\": \"시험법\", \"kind\": \"법률\", \"context\": false, \"articles\": [], \"annexes\": []}\n",
    );
    let expected_rid = Law::from_value(&json!({
        "id": "L754",
        "name": "시험법",
        "kind": "법률",
        "context": false,
        "articles": [],
        "annexes": []
    }))
    .record_id()
    .0;
    let o = run(
        &["fines", "--laws", d.join("laws.jsonl").to_str().unwrap()],
        "",
    );
    assert_ne!(o.code, Some(0), "같은 id 의 법령 두 벌이 그대로 나감");
    assert!(
        o.stderr.contains("중복"),
        "중복 id 를 알리지 않음: {:?}",
        o.stderr
    );
    assert!(
        o.stderr.contains(&format!("record_id={expected_rid}")),
        "중복 id 진단에 정확한 record_id 가 빠짐: {:?}",
        o.stderr
    );
    assert!(
        o.stderr
            .contains(&format!("앞선 1번째 줄 record_id={expected_rid}")),
        "중복 id 진단에 선행 줄의 record_id 가 빠짐: {:?}",
        o.stderr
    );

    // 연혁본(`old_version: true`)과 현행본이 같은 `id` 로 충돌할 때도 중복 줄의 실제 `record_id` 를 찍는다.
    let hist_path = d.join("laws_hist_dup.jsonl");
    write(
        &hist_path,
        "{\"id\": \"L754\", \"name\": \"시험법\", \"kind\": \"법률\", \"context\": false, \"articles\": [], \"annexes\": []}\n\
         {\"id\": \"L754\", \"name\": \"시험법\", \"kind\": \"법률\", \"old_version\": true, \"context\": false, \"articles\": [], \"annexes\": []}\n",
    );
    let expected_hist_rid = Law::from_value(&json!({
        "id": "L754",
        "name": "시험법",
        "kind": "법률",
        "old_version": true,
        "context": false,
        "articles": [],
        "annexes": []
    }))
    .record_id()
    .0;
    assert_ne!(expected_rid, expected_hist_rid);
    let o2 = run(&["fines", "--laws", hist_path.to_str().unwrap()], "");
    assert_ne!(o2.code, Some(0));
    assert!(
        o2.stderr
            .contains(&format!("record_id={expected_hist_rid}")),
        "연혁 중복 줄의 record_id 진단 불일치: {:?}",
        o2.stderr
    );
    // 이질 중복(현행 vs 연혁)에서 양쪽 참조를 한 줄에서 비교할 수 있도록 선행 줄의 record_id 도 찍는다.
    assert!(
        o2.stderr
            .contains(&format!("앞선 1번째 줄 record_id={expected_rid}")),
        "연혁 중복 진단에 선행 줄(현행본)의 record_id 가 빠짐: {:?}",
        o2.stderr
    );
    assert!(
        !o2.stderr
            .contains(&format!("앞선 1번째 줄 record_id={expected_hist_rid}")),
        "연혁 중복 진단의 선행 줄 record_id 가 중복 줄의 값으로 잘못 찍힘: {:?}",
        o2.stderr
    );
}

// ---------------------------------------------------------------- 2. 금액

/// 2.1 깨진 쉼표·빈 머리 표기는 0 이 아니라 오류다.
#[test]
fn issue754_krw_rejects_broken_notation() {
    for s in [
        "",
        " ",
        ",",
        ",만",
        "1,2,3",
        ",,",
        "12,34만",
        ",000만",
        "1,000,00만",
        "1,",
    ] {
        assert!(karith::krw(s).is_err(), "깨진 금액 표기가 통과함: {s:?}");
    }
    for s in ["1십2십", "십십", "1천1천", "1백1천"] {
        assert!(
            karith::krw(s).is_err(),
            "자리 순서가 깨진 금액이 통과함: {s:?}"
        );
    }
    assert_eq!(karith::krw("1천2백3십4").unwrap(), bi(1234));
    assert_eq!(karith::krw("1,234").unwrap(), bi(1234));
    assert_eq!(karith::krw("만").unwrap(), bi(10_000));
    assert_eq!(karith::krw("12만").unwrap(), bi(120_000));
    assert_eq!(karith::krw("1억2천만").unwrap(), bi(120_000_000));
    // 쉼표 뒤에 한글 단위가 붙은 정상 금액(#754 재리뷰 차단 2건).
    assert_eq!(karith::krw("1,000만").unwrap(), bi(10_000_000));
    assert_eq!(karith::krw("1억 2,000만").unwrap(), bi(120_000_000));
    assert_eq!(kfine::won("1,000만"), bi(10_000_000));
    assert_eq!(
        kfine::amounts("1,000만원 이하의 과태료를 부과한다.")[0].0,
        bi(10_000_000)
    );
    assert_eq!(
        kfine::amounts("1억 2,000만원 이하의 과태료를 부과한다.")[0].0,
        bi(120_000_000)
    );
}

/// 2.1 유니코드 10진 숫자(전각)는 그대로 읽는다(회귀 방지).
#[test]
fn issue754_krw_keeps_unicode_digits() {
    assert_eq!(karith::krw("１백만").unwrap(), bi(1_000_000));
    assert_eq!(kfine::won("１백만"), bi(1_000_000));
    assert_eq!(kfine::amounts("１００원")[0].0, bi(100));
}

/// 2.2 읽지 못한 글자·겹친 단위가 있는 금액은 숫자 조각을 골라 더하지 않는다.
#[test]
fn issue754_amounts_do_not_sum_digit_fragments() {
    assert!(
        kfine::amounts("abc원").is_empty(),
        "읽지 못한 글자만 있는 금액"
    );
    assert!(
        !kfine::amounts("1abc2원")
            .iter()
            .any(|(v, _, _)| *v == bi(3)),
        "읽지 못한 글자 사이의 숫자를 더함: {:?}",
        kfine::amounts("1abc2원")
    );
    assert!(
        kfine::amounts("1억2억원").is_empty(),
        "겹친 단위 금액: {:?}",
        kfine::amounts("1억2억원")
    );
    assert_eq!(kfine::amounts("1억2천만원").len(), 1);
    assert_eq!(kfine::won("1억2천만"), bi(120_000_000));
    assert_eq!(kfine::won("만"), bi(10_000));
}

/// 2.3 부호 있는 금액은 +로 뒤집지 않는다.
#[test]
fn issue754_amounts_skip_negative_signs() {
    for t in [
        "-100원을 감액한다",
        "−100원을 감액한다",
        "－100원을 감액한다",
    ] {
        assert!(kfine::amounts(t).is_empty(), "음수 금액을 양수로 냄: {t}");
    }
    assert_eq!(kfine::amounts("+100원")[0].0, bi(100));
}

/// 2.4 0 상한은 상한으로 내보내지 않는다.
#[test]
fn issue754_zero_caps_are_not_caps() {
    assert!(kfine::law_caps("0원 이하의 과태료").is_empty());
    assert!(kfine::fine_caps("0원 이하의 과태료를 부과한다.").is_empty());
    assert!(kfine::fine_caps("0원의 과태료를 부과한다.").is_empty());
    let t = "│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 신고 미이행 │ 0원 │\n";
    assert!(
        kfine::table_fines(t).is_empty(),
        "0 금액을 표에서 냄: {:?}",
        kfine::table_fines(t)
    );
}

// ---------------------------------------------------------------- 3. 식 참조

/// 3.1 `⟦E0⟧` 참조가 실패했으면 앞말을 변수로 대체하지 않는다.
#[test]
fn issue754_phrases_do_not_replace_failed_ref() {
    let failed: (Option<E>, Option<String>) = (None, Some("ref".into()));
    assert!(
        karith::phrases("금액⟦E0⟧의 백분의 20", &[failed]).is_empty(),
        "실패한 참조를 변수로 대체해 계산식을 만듦"
    );
    assert!(
        karith::phrases("금액⟦E5⟧의 백분의 20", &[]).is_empty(),
        "범위 밖 참조를 변수로 대체해 계산식을 만듦"
    );
    // 참조가 살아 있으면 그대로 쓴다(회귀 방지)
    let ok = karith::parse_expr("총수입-필요경비", &[], false);
    assert_eq!(karith::phrases("금액⟦E0⟧의 백분의 20", &[ok]).len(), 1);
}

/// 3.2 식 안에 박힌 `⟦E0⟧` 를 지우지 않는다.
#[test]
fn issue754_tokens_keep_inline_ref() {
    assert_eq!(
        karith::parse_expr("금액⟦E0⟧+1", &[], false).1.as_deref(),
        Some("ref"),
        "참조 실패가 변수명으로 접힘"
    );
    let ok: (Option<E>, Option<String>) = (Some(E::Var("총액".into())), None);
    assert!(
        karith::parse_expr("금액⟦E0⟧+1", &[ok], false).0.is_none(),
        "이름에 붙은 참조를 지우고 식을 통과시킴"
    );
    // 괄호 안 참조는 그대로 쓴다(회귀 방지)
    let ok: (Option<E>, Option<String>) = (Some(E::Var("총액".into())), None);
    let (e, why) = karith::parse_expr("(⟦E0⟧)+1", &[ok], false);
    assert_eq!(why, None);
    assert_eq!(
        e,
        Some(E::Bin(
            "add",
            Box::new(E::Var("총액".into())),
            Box::new(E::Num(bi(1), bi(1), ""))
        ))
    );
    assert!(matches!(
        karith::tokens("(⟦E0⟧)+1").as_deref(),
        Some([Tok::Lp(_), Tok::Ref(_), ..])
    ));
}

/// 3.3 범례는 식 앞에 선 범위에서만 붙는다.
#[test]
fn issue754_formulas_legend_is_not_retroactive() {
    let box_text = "┌────────────────────────────┐\n\
                    │ 비율 = A ÷ B               │\n\
                    │ A: 감염병 환자 수          │\n\
                    └────────────────────────────┘\n";
    let fs = karith::formulas(box_text);
    assert_eq!(fs.len(), 1, "{}", fs.len());
    assert!(
        fs[0].legend.is_empty(),
        "식 뒤에 나온 범례가 앞 식에 소급 적용됨: {:?}",
        fs[0].legend
    );
    let box2 = "┌────────────────────────────┐\n\
                │ A: 환자 수                 │\n\
                │ 비율 = A ÷ B               │\n\
                └────────────────────────────┘\n";
    let fs = karith::formulas(box2);
    assert_eq!(
        fs[0].legend.len(),
        1,
        "식 앞 범례가 붙지 않음: {:?}",
        fs[0].legend
    );
}

/// 3.3 칸이 갈린 상자(표)·닫히지 않은 상자는 이유를 남긴다.
#[test]
fn issue754_formulas_report_table_and_unclosed_boxes() {
    let table = "┌────────┬────────┐\n│ 항목   │ 금액   │\n└────────┴────────┘\n";
    let fs = karith::formulas(table);
    assert_eq!(fs.len(), 1, "칸이 갈린 상자를 이유 없이 건너뜀");
    assert_eq!(fs[0].reason.as_deref(), Some("table"));

    let unclosed = "┌────────────────────────────┐\n│ 비율 = A ÷ B               │\n";
    let fs = karith::formulas(unclosed);
    assert_eq!(fs.len(), 1, "닫히지 않은 상자가 아예 보이지 않음");
    assert_eq!(fs[0].reason.as_deref(), Some("unclosed"));
}

/// 3.4 `E::from_j` 는 모르는 단위·0 분모·여분 원소·짧은 배열을 받지 않는다.
#[test]
fn issue754_expr_from_j_validates_shape() {
    let cases = vec![
        J::Arr(vec![J::s("num"), J::i(1), J::i(1), J::s("euro")]),
        J::Arr(vec![J::s("num"), J::i(1), J::i(0), J::s("won")]),
        J::Arr(vec![J::s("num"), J::i(1)]),
        J::Arr(vec![J::s("var")]),
        J::Arr(vec![J::s("var"), J::s("a"), J::s("b")]),
        J::Arr(vec![J::s("num"), J::i(1), J::i(1)]),
        J::Arr(vec![J::s("add"), J::i(1), J::i(2)]),
        J::Arr(vec![J::s("noop"), J::i(1), J::i(2)]),
    ];
    for c in &cases {
        let r = catch_unwind(AssertUnwindSafe(|| E::from_j(c)));
        assert_eq!(r.ok(), Some(None), "잘못된 식 트리를 받아들임: {c:?}");
    }
    assert_eq!(
        E::from_j(&J::Arr(vec![J::s("num"), J::i(1), J::i(1), J::s("won")])),
        Some(E::Num(bi(1), bi(1), "won"))
    );
    // 분모 0 을 받아 두면 show 가 패닉한다
    assert_eq!(karith::show(Some(&E::Num(bi(1), bi(1), "won"))), "1원");
}

// ---------------------------------------------------------------- 4. 과태료 대조

fn fine_law(name: &str, kind: &str, articles: Vec<Article>) -> Law {
    let mut codes: Vec<i64> = articles.iter().map(|a| a.code).collect();
    codes.sort();
    codes.dedup();
    Law {
        id: format!("ID_{}", name.replace(' ', "_")),
        name: name.to_string(),
        kind: Some(kind.to_string()),
        context: false,
        articles,
        annexes: vec![],
        codes_sorted: codes,
        ..Default::default()
    }
}

/// 4.2 한 문장에 벌금·징역·금고가 있어도 그 문장의 과태료 금액은 남는다.
#[test]
fn issue754_criminal_words_do_not_drop_whole_sentence() {
    let s = "1천만원 이하의 벌금 또는 500만원 이하의 과태료를 부과한다.";
    let got = kfine::sentence_fines(s);
    assert!(
        got.contains(&bi(5_000_000)),
        "과태료 금액이 사라짐: {got:?}"
    );
    assert!(
        !got.contains(&bi(10_000_000)),
        "벌금 금액을 과태료로 씀: {got:?}"
    );
    let got = kfine::local_fines(s, "과태료");
    assert!(
        got.iter().any(|(v, _)| *v == bi(5_000_000)),
        "지방 조례 문장에서 과태료 금액이 사라짐: {got:?}"
    );
    assert!(
        !got.iter().any(|(v, _)| *v == bi(10_000_000)),
        "벌금 금액을 과태료로 씀: {got:?}"
    );
    // 벌금에 붙은 금액은 여전히 과태료가 아니다.
    let got = kfine::sentence_fines("500만원 이하의 벌금에 처한다.");
    assert!(got.is_empty(), "{got:?}");
}

fn annex_pair_laws() -> Vec<Law> {
    let parent = fine_law(
        "시험법",
        "법률",
        vec![
            Article {
                code: 10000,
                title: "과태료".into(),
                text: Some("제10조(과태료) 100만원 이하의 과태료를 부과한다.".into()),
                ..Default::default()
            },
            Article {
                code: 20000,
                title: "과태료".into(),
                text: Some("제20조(과태료) 500만원 이하의 과태료를 부과한다.".into()),
                ..Default::default()
            },
        ],
    );
    let mut dec = fine_law(
        "시험법 시행령",
        "대통령령",
        vec![
            Article {
                code: 3000,
                title: "부과기준".into(),
                text: Some(
                    "제3조(부과기준) 법 제10조에 따른 과태료의 부과기준은 별표 1과 같다.".into(),
                ),
                ..Default::default()
            },
            Article {
                code: 4000,
                title: "부과기준".into(),
                text: Some(
                    "제4조(부과기준) 법 제20조에 따른 과태료의 부과기준은 별표 1과 같다.".into(),
                ),
                ..Default::default()
            },
        ],
    );
    dec.annexes = vec![Annex {
        kind: 1,
        code: 1000,
        title: "과태료의 부과기준".into(),
        text: "(단위: 만원)\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 신고 미이행 │ 300 │\n│ 2 │ 거짓 보고 │ 600 │\n".into(),
    }];
    vec![parent, dec]
}

/// 4.3 같은 별표를 서로 다른 상한으로 인용한 단위가 여럿이면 상한을 한데 섞지 않고 표시한다.
#[test]
fn issue754_annex_context_is_not_merged_across_citations() {
    let laws = annex_pair_laws();
    let ctx = kfine::Ctx::new(&laws);
    let mut memo = kfine::Memo::default();
    let recs: Vec<serde_json::Value> = kfine::law_fines(&ctx, &mut memo, 1)
        .iter()
        .map(|j| serde_json::from_str(&j.dump()).unwrap())
        .collect();
    assert_eq!(recs.len(), 2, "{recs:?}");
    for r in &recs {
        assert_eq!(
            r["ambiguous"],
            json!(true),
            "상한이 섞였는데 표시가 없음: {r}"
        );
        let reasons: Vec<String> = r["amb_reason"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_string())
            .collect();
        assert!(
            reasons.iter().any(|x| x == "annex-caps-differ"),
            "상한이 갈렸다는 이유가 없음: {reasons:?}"
        );
    }
}

/// 4.3 본문에서 인용되지 않은 별표도 행이 스스로 근거를 대면 처리한다.
#[test]
fn issue754_uncited_annex_rows_with_own_citation_are_processed() {
    let parent = fine_law(
        "시험법",
        "법률",
        vec![Article {
            code: 10000,
            title: "과태료".into(),
            text: Some("제10조(과태료) 100만원 이하의 과태료를 부과한다.".into()),
            ..Default::default()
        }],
    );
    let mut dec = fine_law(
        "시험법 시행령",
        "대통령령",
        vec![Article {
            code: 3000,
            title: "부과기준".into(),
            text: Some("제3조(부과기준) 과태료의 부과기준은 별표 2와 같다.".into()),
            ..Default::default()
        }],
    );
    dec.annexes = vec![Annex {
        kind: 1,
        code: 1000,
        title: "과태료의 부과기준".into(),
        text: "(단위: 만원)\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 법 제10조 위반 │ 300 │\n".into(),
    }];
    let laws = [parent, dec];
    let ctx = kfine::Ctx::new(&laws);
    let mut memo = kfine::Memo::default();
    let recs: Vec<serde_json::Value> = kfine::law_fines(&ctx, &mut memo, 1)
        .iter()
        .map(|j| serde_json::from_str(&j.dump()).unwrap())
        .collect();
    assert_eq!(
        recs.len(),
        1,
        "본문에서 인용되지 않은 별표를 통째로 건너뜀: {recs:?}"
    );
    assert_eq!(recs[0]["cap"], json!(1_000_000));
}

/// 4.3 같은 번호의 별표가 둘이면 각각 따로 처리하고 표시한다.
#[test]
fn issue754_duplicate_annex_numbers_are_distinguished() {
    let parent = fine_law(
        "시험법",
        "법률",
        vec![Article {
            code: 10000,
            title: "과태료".into(),
            text: Some("제10조(과태료) 100만원 이하의 과태료를 부과한다.".into()),
            ..Default::default()
        }],
    );
    let mut dec = fine_law(
        "시험법 시행령",
        "대통령령",
        vec![Article {
            code: 3000,
            title: "부과기준".into(),
            text: Some(
                "제3조(부과기준) 법 제10조에 따른 과태료의 부과기준은 별표 1과 같다.".into(),
            ),
            ..Default::default()
        }],
    );
    dec.annexes = vec![
        Annex {
            kind: 1,
            code: 1000,
            title: "과태료의 부과기준".into(),
            text: "(단위: 만원)\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 신고 미이행 │ 50 │\n".into(),
        },
        Annex {
            kind: 1,
            code: 1000,
            title: "과태료의 부과기준(둘째)".into(),
            text: "(단위: 만원)\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 거짓 보고 │ 80 │\n".into(),
        },
    ];
    let laws = [parent, dec];
    let ctx = kfine::Ctx::new(&laws);
    let mut memo = kfine::Memo::default();
    let recs: Vec<serde_json::Value> = kfine::law_fines(&ctx, &mut memo, 1)
        .iter()
        .map(|j| serde_json::from_str(&j.dump()).unwrap())
        .collect();
    assert_eq!(
        recs.len(),
        2,
        "같은 번호의 별표 둘을 한 맥락으로 접음: {recs:?}"
    );
    for r in &recs {
        let reasons: Vec<String> = r["amb_reason"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_string())
            .collect();
        assert!(
            reasons.iter().any(|x| x == "annex-duplicate-number"),
            "{reasons:?}"
        );
    }
}

/// 4.4 금액보다 뒤에 선 단위 선언은 앞 금액에 소급하지 않는다.
#[test]
fn issue754_table_unit_is_not_retroactive() {
    let t = "│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 신고 미이행 │ 500 │\n(단위: 만원)\n";
    assert!(
        kfine::table_fines(t).is_empty(),
        "뒤에 선 단위가 앞 금액에 소급 적용됨: {:?}",
        kfine::table_fines(t)
    );
}

/// 4.4 단위 선언이 없는 다음 표는 앞 표의 단위를 잇지 않는다.
#[test]
fn issue754_table_unit_does_not_leak_to_next_table() {
    let t = "(단위: 만원)\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 신고 미이행 │ 500 │\n\
             \n비고: 위 금액은 연간 기준이다.\n\
             │ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 지연 보고 │ 700 │\n";
    assert_eq!(
        kfine::table_fines(t),
        vec![bi(5_000_000)],
        "앞 표의 단위가 다음 표에 이어짐: {:?}",
        kfine::table_fines(t)
    );
}

/// 4.5 `제0항` 은 항 지정으로 받지 않는다.
#[test]
fn issue754_zero_paragraph_is_malformed() {
    let xs = kfine::parent_cites_ex("법 제10조제0항에 따른 과태료", &[10000]);
    assert_eq!(xs.len(), 1);
    assert!(
        xs[0].1.is_none() && xs[0].2,
        "제0항을 항 지정으로 받음: {:?}",
        xs[0]
    );
}

/// 4.5 역방향 조 범위는 끝 조만 조용히 넣지 않고 표시한다.
#[test]
fn issue754_reversed_article_range_is_flagged() {
    let xs = kfine::parent_cites_ex("법 제12조부터 제10조까지의 과태료", &[10000, 11000, 12000]);
    assert!(
        xs.iter().any(|x| x.2),
        "역방향 범위가 표시 없이 통과함: {xs:?}"
    );
    assert!(
        !xs.iter().any(|x| x.0 == 10000),
        "역방향 범위의 끝 조만 조용히 넣음: {xs:?}"
    );
}

// ---------------------------------------------------------------- 5. 짝짓기

/// 5.1 조·별표 갈래 인코딩도 0~999 로 묶어 위치가 겹치지 않는다.
#[test]
fn issue754_article_branch_encoding_does_not_collide() {
    assert_ne!(
        kcap::loc("제1조의1000"),
        kcap::loc("제2조"),
        "제1조의1000 이 제2조와 같은 코드"
    );
    assert_ne!(kcap::loc("제1조의1000").0, 2000);
    assert_eq!(kcap::loc("제1조의2").0, 1002);
    let xs = kfine::parent_cites_ex("별표 1의1000에 따른 과태료", &[1000, 2000]);
    assert!(
        xs.iter().all(|x| x.0 != 2000),
        "별표 1의1000 이 별표 2 와 같은 코드: {xs:?}"
    );
}

/// 5.2 `법 제5조 및 제2항` 처럼 첫 항이 없는 연쇄도 뒤 항을 버리지 않는다.
#[test]
fn issue754_definition_chain_keeps_para_without_first_para() {
    let defs =
        kcap::definitions("법 제5조 및 제2항에서 “대통령령으로 정하는 금액”이란 500만원을 말한다.");
    assert!(
        defs.iter().any(|d| d.1 == Some((5000, 2, 0))),
        "첫 항이 없는 연쇄에서 뒤 항을 버림: {defs:?}"
    );
}

/// 5.3 `같은 조` 참조가 앞 참조의 호 지정을 0 으로 떨어뜨리지 않는다.
#[test]
fn issue754_same_article_ref_keeps_item() {
    let defs = kcap::definitions(
        "법 제2조제1항제3호에서 “대통령령으로 정하는 기준”이란 100분의 10을 말한다. \
         같은 조에서 “대통령령으로 정하는 비율”이란 100분의 5를 말한다.",
    );
    assert_eq!(defs.len(), 2, "{defs:?}");
    assert_eq!(
        defs[1].1,
        Some((2000, 1, 3000)),
        "같은 조 참조가 호를 0으로 떨어뜨림: {:?}",
        defs[1].1
    );
}

/// 5.4 빈 이름으로는 대통령령 위임 문구를 한도로 잡지 않는다.
#[test]
fn issue754_caps_for_rejects_empty_name() {
    let text = "요율은 100분의 30 이하의 범위에서 대통령령으로 정하는 비율로 한다.";
    for name in ["", "   "] {
        assert!(
            kcap::caps_for(text, name, &mut CapsCache).is_empty(),
            "빈 이름이 게이트를 통과함: {name:?}"
        );
    }
    assert_eq!(kcap::caps_for(text, "비율", &mut CapsCache).len(), 1);
}

/// 5.5 같은 한도를 이름의 `의` 접미사마다 다시 세어 짝을 잃지 않는다.
#[test]
fn issue754_caps_named_does_not_double_count() {
    let parent = fine_law(
        "시험법",
        "법률",
        vec![Article {
            code: 3000,
            title: "한도".into(),
            text: Some(
                "제3조(한도) 이 법에서 100분의 30 이하의 범위에서 대통령령으로 정하는 가산금의 비율을 말한다.".into(),
            ),
            ..Default::default()
        }],
    );
    let dec = fine_law(
        "시험법 시행령",
        "대통령령",
        vec![Article {
            code: 2000,
            title: "비율".into(),
            text: Some("제2조(비율) 법 제3조에서 “대통령령으로 정하는 가산금의 비율”이란 100분의 40을 말한다.".into()),
            ..Default::default()
        }],
    );
    let laws = [parent, dec];
    let (pairs, why) = kcap::scan(&laws, 1).unwrap();
    assert_eq!(
        pairs.len(),
        1,
        "같은 한도를 두 번 세어 짝을 잃음: pairs={} why={why:?}",
        pairs.len()
    );
    assert!(!pairs[0].ok, "40% > 30% 는 위반이어야 함");
}

/// 5.6 하한이 상한보다 큰 구간은 상한으로 쓰지 않는다.
#[test]
fn issue754_reversed_range_is_not_a_cap() {
    let caps = kcap::caps_for(
        "금액은 5억원부터 1억원까지의 범위에서 대통령령으로 정하는 금액",
        "금액",
        &mut CapsCache,
    );
    assert!(caps.is_empty(), "뒤집힌 구간을 한도로 씀: {caps:?}");
}

/// 5.7 `fmt` 는 금액을 절삭하지 않고, 모르는 종류를 비율로 취급하지 않는다.
#[test]
fn issue754_fmt_rounds_and_rejects_unknown_kind() {
    assert_eq!(kcap::fmt("won", &Frac::new(bi(3), bi(2))), "2원");
    assert_eq!(kcap::fmt("won", &Frac::new(bi(1), bi(2))), "0원");
    assert_ne!(kcap::fmt("euro", &Frac::new(bi(3), bi(2))), "150%");
}

/// 5.8 아주 작은 비율의 float 변환이 패닉하지 않고, 무한대·NaN 은 유한 분수가 되지 않는다.
#[test]
fn issue754_frac_float_edges() {
    let tiny = Frac::new(bi(1), num_traits::pow(bi(10), 400usize));
    let r = catch_unwind(AssertUnwindSafe(|| tiny.to_f64()));
    assert_eq!(r.ok(), Some(0.0), "아주 작은 비율의 float 변환이 패닉함");
    let big = Frac::new(num_traits::pow(bi(10), 400usize), bi(1));
    let r = catch_unwind(AssertUnwindSafe(|| big.to_f64()));
    assert!(
        matches!(r, Err(_)) || r.unwrap().is_infinite(),
        "넘치는 비율이 유한값으로 바뀜"
    );
    // 지수가 float 범위 안이어도 가수와의 곱이 넘치는 구간(#754 재리뷰 차단 1건).
    let edge = Frac::new(num_traits::pow(bi(2), 1024usize), bi(1));
    assert_eq!(
        edge.to_f64(),
        f64::INFINITY,
        "넘치는 비율이 패닉하거나 유한값이 됨"
    );
    let edge_neg = Frac::new(-num_traits::pow(bi(2), 1024usize), bi(1));
    assert_eq!(
        edge_neg.to_f64(),
        f64::NEG_INFINITY,
        "음의 넘치는 비율이 패닉하거나 유한값이 됨"
    );
    assert!(Frac::new(num_traits::pow(bi(2), 1023usize), bi(1))
        .to_f64()
        .is_finite());
    let r = catch_unwind(AssertUnwindSafe(|| Frac::from_f64(f64::INFINITY)));
    assert!(r.is_err(), "무한대가 거대한 유한 분수로 바뀜");
    let r = catch_unwind(AssertUnwindSafe(|| Frac::from_f64(f64::NAN)));
    assert!(r.is_err(), "NaN 이 분수로 바뀜");
    assert!(
        Frac::parse("1e10000000").is_none(),
        "거대한 지수를 크기 제한 없이 만듦"
    );
}

// ---------------------------------------------------------------- 6. 실행 경계

/// 6.1 명령과 무관한 옵션·중복 옵션·값 자리의 다음 옵션·거대한 `--jobs` 를 받지 않는다.
#[test]
fn issue754_cli_rejects_bad_options() {
    let d = tmpdir("args");
    write(&d.join("laws.jsonl"), "");
    let laws = d.join("laws.jsonl").to_str().unwrap().to_string();
    let out = d.join("out").to_str().unwrap().to_string();
    for (args, what) in [
        (
            vec!["fines", "--laws", &laws, "--out", &out],
            "fines 에 --out",
        ),
        (vec!["call", "--laws", &laws], "call 에 --laws"),
        (
            vec!["caps", "--laws", "--no-lean", "--out", &out],
            "값 자리의 다음 옵션",
        ),
        (vec!["fines", "--laws", &laws, "--laws", &laws], "중복 옵션"),
        (
            vec!["caps", "--laws", &laws, "--out", &out, "--jobs", "2000"],
            "거대한 --jobs",
        ),
        (
            vec!["fines", "--laws", &laws, "--no-lean"],
            "fines 에 --no-lean",
        ),
    ] {
        let o = run(&args, "");
        assert_eq!(
            o.code,
            Some(2),
            "{what} 을(를) 받아들임 (code={:?}, stderr={:?})",
            o.code,
            o.stderr
        );
    }
}

/// 6.2 `call` 은 빈 줄·깨진 JSON·실수 인자 하나에 전체를 잃지 않는다.
#[test]
fn issue754_call_survives_bad_lines() {
    let input = "\n{\"fn\":\"karith.krw\",\"args\":[1.5]}\n깨진 JSON\n{\"fn\":\"karith.krw\",\"args\":[\"1만\"]}\n{\"fn\":\"karith.krw\",\"args\":\"x\"}\n";
    let o = run(&["call"], input);
    assert_eq!(o.code, Some(0), "한 줄 때문에 전체가 멈춤: {:?}", o.stderr);
    // #817: 빈 줄도 한 줄로 답한다(입력 5줄 → 출력 5줄).
    let lines: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(lines.len(), 5, "줄마다 한 결과가 나와야 함: {:?}", o.stdout);
    assert!(lines[0].starts_with("{\"err\""), "빈 줄: {}", lines[0]);
    assert!(lines[1].starts_with("{\"err\""), "실수 인자: {}", lines[1]);
    assert!(lines[2].starts_with("{\"err\""), "깨진 JSON: {}", lines[2]);
    assert_eq!(lines[3], "{\"ok\": 10000}");
    assert!(
        lines[4].starts_with("{\"err\""),
        "배열 아닌 args: {}",
        lines[4]
    );
}

/// 6.3 `caps` 는 Lean 을 먼저 쓰고, 실패하면 caps.jsonl 을 남기지 않는다.
#[test]
fn issue754_caps_writes_lean_before_caps_jsonl() {
    let d = tmpdir("capsorder");
    write(&d.join("laws.jsonl"), &sample_tax_like_laws());
    let out = d.join("out");
    std::fs::create_dir_all(out.join("lean")).unwrap();
    // lean/KLawC 자리에 파일을 두어 Lean 쓰기가 실패하게 한다.
    write(&out.join("lean").join("KLawC"), "not a dir");
    let o = run(
        &[
            "caps",
            "--laws",
            d.join("laws.jsonl").to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
        "",
    );
    assert_ne!(o.code, Some(0), "Lean 쓰기 실패를 성공으로 보고함");
    assert!(
        !out.join("caps.jsonl").exists(),
        "Lean 쓰기에 실패했는데 caps.jsonl 만 새로 남음"
    );
}

/// 6.3 `--no-lean` 이어도 낡은 Caps.lean 을 새 결과와 함께 남기지 않는다.
#[test]
fn issue754_caps_removes_stale_lean_with_no_lean() {
    let d = tmpdir("capsstale");
    write(&d.join("laws.jsonl"), &sample_tax_like_laws());
    let out = d.join("out");
    let lean = out.join("lean").join("KLawC");
    std::fs::create_dir_all(&lean).unwrap();
    write(&lean.join("Caps.lean"), "낡은 한도\n");
    let o = run(
        &[
            "caps",
            "--laws",
            d.join("laws.jsonl").to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-lean",
        ],
        "",
    );
    assert_eq!(o.code, Some(0), "{:?}", o.stderr);
    assert!(
        !lean.join("Caps.lean").exists(),
        "낡은 Caps.lean 이 새 결과와 함께 남음"
    );
}

/// 6.4 `write_if_changed` 는 고정 이름 임시 파일의 미리 심은 링크를 따라가지 않는다.
#[test]
fn issue754_write_if_changed_does_not_follow_planted_symlink() {
    let d = tmpdir("wifc");
    let target = d.join("Caps.lean");
    let victim = d.join("victim.txt");
    write(&victim, "원본\n");
    // 예전 구현이 쓰는 고정 이름 임시 파일 자리에 링크를 심는다.
    let _ = std::os::unix::fs::symlink(&victim, d.join("Caps.lean.tmp"));
    kcap::write_if_changed(&target, "새 내용\n").unwrap();
    assert_eq!(
        std::fs::read_to_string(&victim).unwrap(),
        "원본\n",
        "심은 링크를 따라 씀"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "새 내용\n");
}

/// 6.4 파일 이름 없는 경로는 패닉이 아니라 오류다(#754 재리뷰 비차단 3건).
#[test]
fn issue754_write_if_changed_rejects_path_without_file_name() {
    for p in ["..", "/", ""] {
        assert!(
            kcap::write_if_changed(std::path::Path::new(p), "새 내용\n").is_err(),
            "파일 이름 없는 경로 {p:?} 를 받아들임"
        );
    }
}

/// 6.3 `caps.jsonl` 도 임시 파일 교체로 써서 미리 심은 링크를 따라가지 않는다
/// (#754 재리뷰 비차단 4건).
#[test]
fn issue754_caps_jsonl_write_does_not_follow_planted_symlink() {
    let d = tmpdir("capslink");
    write(&d.join("laws.jsonl"), &sample_tax_like_laws());
    let out = d.join("out");
    std::fs::create_dir_all(&out).unwrap();
    let victim = d.join("victim.txt");
    write(&victim, "원본\n");
    std::os::unix::fs::symlink(&victim, out.join("caps.jsonl")).unwrap();
    let o = run(
        &[
            "caps",
            "--laws",
            d.join("laws.jsonl").to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-lean",
        ],
        "",
    );
    assert_eq!(o.code, Some(0), "{:?}", o.stderr);
    assert_eq!(
        std::fs::read_to_string(&victim).unwrap(),
        "원본\n",
        "심은 링크를 따라 씀"
    );
    assert!(
        !std::fs::symlink_metadata(out.join("caps.jsonl"))
            .unwrap()
            .file_type()
            .is_symlink(),
        "caps.jsonl 이 링크로 남음"
    );
    assert!(!std::fs::read_to_string(out.join("caps.jsonl"))
        .unwrap()
        .is_empty());
}

/// 6.3 시험용: 짝이 하나 나오는 최소 법령 묶음
fn sample_tax_like_laws() -> String {
    let parent = json!({
        "id": "L_A", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{
            "code": 3000, "title": "한도", "deleted": false, "paras": [],
            "text": "제3조(한도) 요율은 100분의 30 이하의 범위에서 대통령령으로 정하는 비율로 한다."
        }],
        "annexes": []
    });
    let dec = json!({
        "id": "L_B", "name": "시험법 시행령", "kind": "대통령령", "context": false,
        "articles": [{
            "code": 2000, "title": "비율", "deleted": false, "paras": [],
            "text": "제2조(비율) 법 제3조에서 “대통령령으로 정하는 비율”이란 100분의 40을 말한다."
        }],
        "annexes": []
    });
    format!("{}\n{}\n", parent, dec)
}
