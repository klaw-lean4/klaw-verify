//! 이슈 #817 재현 시험: `rust/klaw-num` 의 위치 인코딩·역전 구간·금액·법령 입력·call 경계·
//! 계산식·값 읽기에서 남아 있던 침묵 실패와 오판. 고치기 전에는 실패해야 한다.
//!
//! 각 시험 이름의 번호는 이슈 본문의 절을 가리킨다.

use klaw_num::frac::Frac;
use klaw_num::json::J;
use klaw_num::karith::{self, E};
use klaw_num::kcap::{self, CapsCache};
use klaw_num::kfine;
use klaw_num::laws::{self, Annex, Article, Law, Para};
use klaw_num::pyre;
use num_bigint::BigInt;
use serde_json::json;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process::{Command, Stdio};

fn bi(v: i64) -> BigInt {
    BigInt::from(v)
}

fn tmpdir(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("klaw-num-817-{}-{}", std::process::id(), tag));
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

fn fine_law(id: &str, name: &str, kind: &str, context: bool, articles: Vec<Article>) -> Law {
    let mut codes: Vec<i64> = articles
        .iter()
        .filter(|a| !a.deleted)
        .map(|a| a.code)
        .collect();
    codes.sort();
    codes.dedup();
    Law {
        id: id.to_string(),
        name: name.to_string(),
        kind: Some(kind.to_string()),
        context,
        articles,
        annexes: vec![],
        codes_sorted: codes,
        ..Default::default()
    }
}

fn simple_law_json(id: &str, name: &str, context: bool, text: &str) -> serde_json::Value {
    json!({
        "id": id, "name": name, "kind": "법률", "context": context,
        "articles": [{"code": 10000, "title": "과태료", "deleted": false, "paras": [], "text": text}],
        "annexes": []
    })
}

// ---------------------------------------------------------------- 1. 위치 인코딩

/// 1.1 표현할 수 없는 갈래·음수 갈래는 기본 위치(0)로 접지 않고 `INVALID_CODE` 로 표시한다.
#[test]
fn issue817_branch_and_item_encoding_reject_unrepresentable() {
    use laws::{encode_branch, INVALID_CODE};
    assert_eq!(encode_branch(1, 0), 1000);
    assert_eq!(encode_branch(1, 999), 1999);
    assert_eq!(
        encode_branch(1, 1000),
        INVALID_CODE,
        "제1조의1000 이 제1조와 같은 코드가 됨"
    );
    assert_eq!(
        encode_branch(1, -1),
        INVALID_CODE,
        "음수 갈래가 기본 위치로 접힘"
    );
    assert_eq!(encode_branch(-1, 0), INVALID_CODE);
    assert_ne!(encode_branch(1, 1000), encode_branch(1, 0));

    assert_eq!(kcap::encode_item(1, 0), 1000);
    assert_eq!(kcap::encode_item(1, 999), 1999);
    assert_eq!(
        kcap::encode_item(1, 1000),
        INVALID_CODE,
        "제1호의1000 이 제1호와 같아짐"
    );
    assert_eq!(kcap::encode_item(1, -1), INVALID_CODE);
    assert_eq!(
        kcap::encode_item(0, 5),
        INVALID_CODE,
        "제0호가 호 지정 없음으로 접힘"
    );

    assert_ne!(kcap::loc("제1조의1000"), kcap::loc("제1조"));
    assert_ne!(kcap::loc("제1조의1000"), kcap::loc("제2조"));
    assert_ne!(
        kcap::loc("제2조제1항제1호의1000"),
        kcap::loc("제2조제1항제1호")
    );
    assert_eq!(kcap::loc("제2조제1항제1호의1000").2, INVALID_CODE);
    assert_eq!(kcap::loc("제1조의2").0, 1002);

    // 1.3 음수 코드를 `제-1조의999` 처럼 되돌려 쓰지 않는다.
    assert!(!kcap::locstr(INVALID_CODE, 0, 0).contains("제-"));
    assert_eq!(kcap::locstr(INVALID_CODE, 0, 0), "알 수 없는 위치");
    assert_eq!(kcap::locstr(1000, -1, 0), "알 수 없는 위치");
    assert_eq!(kcap::artlabel(INVALID_CODE), "알 수 없는 위치");
    assert_eq!(kcap::locstr(2000, 1, 1002), "제2조제1항제1호의2");
}

/// 1.2 숫자가 아닌 글자·빈 문자열·i64 밖 번호는 `None` 이고, 두 거대 번호가 같은 값으로 포화하지 않는다.
#[test]
fn issue817_int_sat_is_strict() {
    assert_eq!(pyre::int_sat("12"), Some(12));
    assert_eq!(pyre::int_sat("0"), Some(0));
    assert_eq!(pyre::int_sat("١٢"), Some(12));
    assert_eq!(
        pyre::int_sat("1a2"),
        None,
        "숫자가 아닌 글자를 건너뛰어 12로 읽음"
    );
    assert_eq!(pyre::int_sat("-5"), None, "음수 부호를 건너뛰어 5로 읽음");
    assert_eq!(pyre::int_sat(""), None, "빈 문자열을 0으로 읽음");
    assert_eq!(pyre::int_sat(" 5"), None);
    assert_eq!(
        pyre::int_sat("99999999999999999999"),
        None,
        "i64 밖 번호를 포화시킴"
    );
    assert_eq!(pyre::int_sat("9223372036854775807"), Some(i64::MAX));
    assert_eq!(pyre::int_sat("9223372036854775808"), None);

    // 거대 조 번호 두 개가 같은 위치(기본 위치나 포화값)로 무너지지 않는다.
    let a = kcap::loc("제99999999999999999999조");
    let b = kcap::loc("제88888888888888888888조");
    assert_eq!(a.0, laws::INVALID_CODE);
    assert_eq!(b.0, laws::INVALID_CODE);
    assert_ne!(a, kcap::loc("제1조"));
    // 항 번호가 i64 밖이면 항 지정 실패로 표시한다.
    let t = "법 제10조제99999999999999999999항";
    let (ps, bad) = kfine::paras_at_ex(t, t.find("제999").unwrap());
    assert!(
        ps.is_none() && bad,
        "거대 항 번호가 항 지정으로 통과함: {ps:?} bad={bad}"
    );
}

// ---------------------------------------------------------------- 2. 뒤집힌 구간

/// 2.1 `이상…이하` 경로도 하한>상한이면 한도가 아니다.
#[test]
fn issue817_reversed_ile_ihan_range_is_not_cap() {
    let rev = "금액은 5억원 이상 1억원 이하의 범위에서 대통령령으로 정하는 금액";
    assert!(
        kcap::caps_for(rev, "금액", &mut CapsCache).is_empty(),
        "뒤집힌 구간이 하한 5억·상한 1억 한도로 나감"
    );
    let fwd = "금액은 1억원 이상 5억원 이하의 범위에서 대통령령으로 정하는 금액";
    let caps = kcap::caps_for(fwd, "금액", &mut CapsCache);
    assert_eq!(caps.len(), 1, "{caps:?}");
    assert_eq!(caps[0].bounds.len(), 2);
    assert_eq!(
        caps[0].bounds[0],
        (false, false, Frac::from_i64(100_000_000))
    );
    assert_eq!(
        caps[0].bounds[1],
        (true, false, Frac::from_i64(500_000_000))
    );

    let rate_rev = "기준은 100분의 20 이상 100분의 10 이하의 범위에서 대통령령으로 정한다.";
    assert!(
        kcap::caps_named(rate_rev, "기준", &mut CapsCache).is_empty(),
        "caps_named 가 뒤집힌 비율 구간을 한도로 받음"
    );
    let rate_fwd = "기준은 100분의 10 이상 100분의 20 이하의 범위에서 대통령령으로 정한다.";
    let cs = kcap::caps_named(rate_fwd, "기준", &mut CapsCache);
    assert_eq!(cs.len(), 1, "{cs:?}");
    assert_eq!(cs[0].bounds.len(), 2);
}

// ---------------------------------------------------------------- 3. 금액

/// 3.1 `조` 단위를 읽고, 3.2 정수가 아닌 금액은 반올림하지 않는다.
#[test]
fn issue817_money_jo_unit_and_no_rounding() {
    assert_eq!(kfine::won("1조"), bi(1_000_000_000_000));
    assert_eq!(kfine::won("1조 5억"), bi(1_000_500_000_000));
    assert_eq!(kfine::won_checked("1조원"), Err("읽지 못한 글자"));
    assert_eq!(
        kfine::amounts("1조원 이하의 과태료")[0].0,
        bi(1_000_000_000_000)
    );
    assert_eq!(
        kfine::fine_caps("1조원 이하의 과태료를 부과한다."),
        vec![bi(1_000_000_000_000)]
    );
    assert_eq!(
        kcap::value("1조원"),
        Some(("won", Frac::from_i64(1_000_000_000_000)))
    );

    // 비정수 금액은 반올림해 접지 않고 오류다(`krw` 와 같음).
    assert!(kfine::won_checked("2.5").is_err(), "2.5원이 2원으로 접힘");
    assert!(kfine::won_checked("0.4").is_err(), "0.4원이 0으로 접힘");
    assert!(kfine::amounts("2.5원").is_empty());
    assert!(kfine::fine_caps("2.5원 이하의 과태료를 부과한다.").is_empty());
    assert_eq!(kfine::won_checked("1.5억"), Ok(bi(150_000_000)));
    assert_eq!(kfine::won_checked("1.5만"), Ok(bi(15_000)));
}

/// 3.3 부호와 금액 사이 공백이 있어도 음수로 본다.
#[test]
fn issue817_sign_with_whitespace_is_negative() {
    for t in ["- 100원을 감액한다", "△ 100원", "−  100원", "－\t100원"] {
        assert!(
            kfine::amounts(t).is_empty(),
            "부호와 공백이 떨어진 음수 금액을 양수로 냄: {t} -> {:?}",
            kfine::amounts(t)
        );
    }
    assert_eq!(kfine::amounts("+ 100원")[0].0, bi(100));
    assert!(kfine::amounts("-100원").is_empty());
}

/// 3.4 깨진 금액이 뒤의 정상 금액을 삼키지 않는다.
#[test]
fn issue817_broken_amount_does_not_swallow_following_amount() {
    let got: Vec<BigInt> = kfine::amounts("1억2억 3만원")
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert_eq!(
        got,
        vec![bi(30_000)],
        "깨진 금액이 뒤의 3만원까지 삼킴: {got:?}"
    );
    let got = kfine::sentence_fines("과태료를 1억2억 3만원 부과한다.");
    assert_eq!(got, vec![bi(30_000)], "문장 경로도 삼킴: {got:?}");
    // 상한 경로(`X원 이하의 과태료`)도 같은 금액을 끌어낸다.
    assert_eq!(
        kfine::law_caps("1억2억 3만원 이하의 과태료"),
        vec![bi(30_000)]
    );
    assert_eq!(
        kfine::fine_caps("과태료는 1억2억 3만원 이하의 과태료를 부과한다."),
        vec![bi(30_000)],
        "상한 경로가 깨진 금액과 함께 뒤 금액을 버림: {:?}",
        kfine::fine_caps("과태료는 1억2억 3만원 이하의 과태료를 부과한다.")
    );
}

// ---------------------------------------------------------------- 3.5~3.7 표

/// 3.5 단위 칸의 쉼표 묶음을 검사하고, 3.6 결과를 문서 순서로 내며, 3.7 첫 열 휴리스틱이 헤더를 덮지 않는다.
#[test]
fn issue817_table_unit_cell_commas_order_and_header() {
    let commas = "(단위: 만원)\n\
                  │ 순번 │ 위반행위 │ 과태료 │\n\
                  │ 1 │ 신고 미이행 │ 1,2,3 │\n\
                  │ 2 │ 거짓 보고 │ 1,234 │\n";
    assert_eq!(
        kfine::table_fines(commas),
        vec![bi(12_340_000)],
        "깨진 쉼표 칸(1,2,3)을 123만원으로 읽음: {:?}",
        kfine::table_fines(commas)
    );

    let order = "(단위: 만원)\n\
                 │ 순번 │ 위반행위 │ 과태료 │\n\
                 │ 1 │ 신고 미이행 │ 500 │\n\
                 │ 2 │ 수수료 100원 │ 300 │\n";
    let vals = kfine::table_fines(order);
    assert_eq!(
        vals,
        vec![bi(5_000_000), bi(100), bi(3_000_000)],
        "표 금액이 문서 순서가 아님: {vals:?}"
    );

    let header = "(단위: 만원)\n\
                  │ 과태료 │ 위반행위 │\n\
                  │ 500 │ 신고 미이행 │\n";
    assert_eq!(
        kfine::table_fines(header),
        vec![bi(5_000_000)],
        "헤더가 과태료인 첫 금액 열을 순번 열로 제외함: {:?}",
        kfine::table_fines(header)
    );
}

// ---------------------------------------------------------------- 4. 법령 입력

/// 4.1 문맥 법령이 중간에 끼어도 비문맥 같은 이름 중복을 알린다.
#[test]
fn issue817_duplicate_name_warning_with_context_between() {
    let d = tmpdir("dupname");
    let a = simple_law_json(
        "LA",
        "시험법",
        false,
        "제10조(과태료) 100만원 이하의 과태료를 부과한다.",
    );
    let ctx = simple_law_json("LC", "시험법", true, "");
    let b = simple_law_json(
        "LB",
        "시험법",
        false,
        "제10조(과태료) 200만원 이하의 과태료를 부과한다.",
    );
    write(&d.join("laws.jsonl"), &format!("{a}\n{ctx}\n{b}\n"));
    let o = run(
        &["fines", "--laws", d.join("laws.jsonl").to_str().unwrap()],
        "",
    );
    assert!(
        o.stderr.contains("법령 이름이 중복된다"),
        "비문맥→문맥→비문맥 중복 경고가 없음: stderr={:?}",
        o.stderr
    );
    // 문맥 법령이 뒤에 하나 붙는 정상 예외는 경고하지 않는다.
    let d2 = tmpdir("dupname-ctx");
    write(&d2.join("laws.jsonl"), &format!("{a}\n{ctx}\n"));
    let o2 = run(
        &["fines", "--laws", d2.join("laws.jsonl").to_str().unwrap()],
        "",
    );
    assert!(
        !o2.stderr.contains("법령 이름이 중복된다"),
        "문맥 예외를 중복으로 알림: {:?}",
        o2.stderr
    );
}

/// 4.2 `err` 는 null 또는 문자열만 받고, 빈 문자열도 오류다. `law: null` 은 사유를 남긴다.
#[test]
fn issue817_wrapper_err_and_null_law() {
    // 빈 문자열 err 는 건너뛴다(예전에는 법령으로 처리).
    let d = tmpdir("errblank");
    let law = simple_law_json(
        "L",
        "시험법",
        false,
        "제10조(과태료) 100만원 이하의 과태료를 부과한다.",
    );
    write(
        &d.join("laws.jsonl"),
        &format!("{}\n", json!({"file": "f.xml", "law": law, "err": ""})),
    );
    let o = run(
        &["fines", "--laws", d.join("laws.jsonl").to_str().unwrap()],
        "",
    );
    assert!(
        o.stdout.trim().is_empty(),
        "빈 err 인 줄을 법령으로 처리함: {}",
        o.stdout
    );
    assert_ne!(o.code, Some(0), "법령이 비었는데 성공으로 끝남");
    assert!(
        o.stderr.contains("err"),
        "빈 err 를 알리지 않음: {:?}",
        o.stderr
    );

    // 공백뿐인 err 도 오류다.
    let d = tmpdir("errspace");
    write(
        &d.join("laws.jsonl"),
        &format!("{}\n", json!({"file": "f.xml", "law": law, "err": "   "})),
    );
    let o = run(
        &["fines", "--laws", d.join("laws.jsonl").to_str().unwrap()],
        "",
    );
    assert!(
        o.stdout.trim().is_empty(),
        "공백 err 인 줄을 법령으로 처리함"
    );

    // err: "0" · "false" (문자열)는 오류 메시지로 건너뛴다.
    for e in ["0", "false"] {
        let d = tmpdir(&format!("errstr{}", e));
        write(
            &d.join("laws.jsonl"),
            &format!("{}\n", json!({"file": "f.xml", "law": law, "err": e})),
        );
        let o = run(
            &["fines", "--laws", d.join("laws.jsonl").to_str().unwrap()],
            "",
        );
        assert!(
            o.stdout.trim().is_empty(),
            "err {e:?} 인 줄을 법령으로 처리함"
        );
        assert_ne!(o.code, Some(0));
    }

    // 숫자 0·참거짓 false 는 문자열이 아니므로 멈춘다(형과 무관하게 건너뛰지 않는다).
    for e in [json!(0), json!(false)] {
        let d = tmpdir("errnonstr");
        write(
            &d.join("laws.jsonl"),
            &format!(
                "{}\n",
                json!({"file": "f.xml", "law": serde_json::Value::Null, "err": e})
            ),
        );
        let o = run(
            &["fines", "--laws", d.join("laws.jsonl").to_str().unwrap()],
            "",
        );
        assert_ne!(
            o.code,
            Some(0),
            "err {e} 를 건너뛰며 성공함: {:?}",
            o.stderr
        );
        assert!(
            o.stderr.contains("err"),
            "err 형 오류를 알리지 않음: {:?}",
            o.stderr
        );
    }

    // law: null 인 줄은 사유 없이 사라지지 않는다.
    let d = tmpdir("lawnull");
    write(
        &d.join("laws.jsonl"),
        &format!(
            "{}\n",
            json!({"file": "f.xml", "law": serde_json::Value::Null, "err": serde_json::Value::Null})
        ),
    );
    let o = run(
        &["fines", "--laws", d.join("laws.jsonl").to_str().unwrap()],
        "",
    );
    assert!(
        o.stderr.contains("law 가 null"),
        "law: null 사유가 없음: {:?}",
        o.stderr
    );
    assert_ne!(o.code, Some(0));
}

/// 4.3 없는 name·articles·annexes, 빈 id, 참거짓 조 코드를 받지 않는다.
#[test]
fn issue817_law_from_value_requires_core_fields() {
    let cases = [
        json!({"name": "법", "articles": [], "annexes": []}),
        json!({"id": "", "name": "법", "articles": [], "annexes": []}),
        json!({"id": "L", "articles": [], "annexes": []}),
        json!({"id": "L", "name": "", "articles": [], "annexes": []}),
        json!({"id": "L", "name": "법", "annexes": []}),
        json!({"id": "L", "name": "법", "articles": []}),
        json!({"id": "L", "name": "법", "articles": [], "annexes": null}),
        json!({"id": "L", "name": "법", "articles": [{"code": true, "paras": []}], "annexes": []}),
        json!({"id": "L", "name": "법", "articles": [{"code": 1000, "deleted": true, "paras": []}], "annexes": []}).clone(),
    ];
    for (i, c) in cases.iter().enumerate() {
        // 마지막 사례(삭제 조 하나)는 정상 입력이므로 거른다.
        if i == 8 {
            assert!(catch_unwind(AssertUnwindSafe(|| Law::from_value(c))).is_ok());
            continue;
        }
        let r = catch_unwind(AssertUnwindSafe(|| Law::from_value(c)));
        assert!(r.is_err(), "빈 법령을 성공 처리함: {c}");
    }
    assert_eq!(laws::level_of(Some("법률"), "민법"), 1);
}

/// 4.4 같은 조 코드·항 번호·별표 번호 중복은 실제 말뭉치에도 존재하므로 전체 실행을 패닉으로 멈추지 않고
/// `dup_articles`·`dup_paras` 와 모호성 표지(`ambiguous`·`duplicate-target`·`annex-duplicate-number`·`ambiguousCap`)로 남긴다.
/// 삭제된 조의 코드는 `codes_sorted` 에 남지 않는다.
#[test]
fn issue817_duplicate_codes_and_deleted_article_codes() {
    let dup_art_parent = Law::from_value(&json!({
        "id": "P_DA", "name": "시험법", "kind": "법률", "context": false,
        "articles": [
            {"code": 10000, "title": "과태료", "deleted": false, "paras": [], "text": "제10조(과태료) 100만원 이하의 과태료를 부과한다."},
            {"code": 10000, "title": "과태료", "deleted": false, "paras": [], "text": "제10조(과태료) 100만원 이하의 과태료를 부과한다."}
        ],
        "annexes": []
    }));
    assert!(
        dup_art_parent.dup_articles.contains(&10000),
        "중복 조 코드가 기록되지 않음"
    );
    let dec = Law::from_value(&json!({
        "id": "D_DA", "name": "시험법 시행령", "kind": "대통령령", "context": false,
        "articles": [
            {"code": 3000, "title": "부과기준", "deleted": false, "paras": [], "text": "제3조(부과기준) 법 제10조에 따른 과태료는 200만원으로 하며 별표 1과 같다."}
        ],
        "annexes": [
            {"kind": 1, "code": 1000, "title": "별표 1", "text": "(단위: 만원)\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 법 제10조 위반 │ 150 │\n"},
            {"kind": 1, "code": 1000, "title": "별표 1(후면)", "text": "(단위: 만원)\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 기타 위반 │ 50 │\n"}
        ]
    }));
    let laws = [dup_art_parent, dec];
    let ctx = kfine::Ctx::new(&laws);
    let mut memo = kfine::Memo::default();
    let recs: Vec<serde_json::Value> = kfine::law_fines(&ctx, &mut memo, 1)
        .iter()
        .map(|j| serde_json::from_str(&j.dump()).unwrap())
        .collect();
    assert_eq!(recs.len(), 3, "{recs:?}");
    // 같은 상한(100만원)이 두 벌 잡혀도 조 번호가 중복이면 침묵 병합 대신 ambiguous=true 로 표시한다.
    assert_eq!(
        recs[0]["ambiguous"],
        json!(true),
        "중복 조 상한이 모호성 없이 합쳐짐: {:?}",
        recs[0]
    );
    let r1_reasons: Vec<&str> = recs[1]["amb_reason"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(r1_reasons.contains(&"duplicate-target"), "{r1_reasons:?}");
    assert!(
        r1_reasons.contains(&"annex-duplicate-number"),
        "{r1_reasons:?}"
    );

    let dup_para_parent = Law::from_value(&json!({
        "id": "P_DP", "name": "항중복법", "kind": "법률", "context": false,
        "articles": [{
            "code": 3000, "title": "한도", "deleted": false, "text": "제3조(한도)",
            "paras": [
                {"no": 1, "deleted": false, "items": [], "text": "① 요율은 100분의 30 이하의 범위에서 대통령령으로 정하는 비율로 한다."},
                {"no": 1, "deleted": false, "items": [], "text": "① 요율은 100분의 30 이하의 범위에서 대통령령으로 정하는 비율로 한다."}
            ]
        }],
        "annexes": []
    }));
    assert!(
        dup_para_parent.dup_paras.contains(&(3000, 1)),
        "중복 항 번호가 기록되지 않음"
    );
    let dup_para_dec = Law::from_value(&json!({
        "id": "D_DP", "name": "항중복법 시행령", "kind": "대통령령", "context": false,
        "articles": [{
            "code": 2000, "title": "비율", "deleted": false, "paras": [],
            "text": "제2조(비율) 법 제3조제1항에서 “대통령령으로 정하는 비율”이란 100분의 20을 말한다."
        }],
        "annexes": []
    }));
    let (pairs, why) = kcap::scan(&[dup_para_parent, dup_para_dec], 1).unwrap();
    assert!(
        pairs.is_empty(),
        "중복 항 번호 한도를 조용히 짝지음: {}",
        pairs.len()
    );
    assert!(
        why.iter().any(|(k, n)| k == "ambiguousCap" && *n == 1),
        "{why:?}"
    );

    // 같은 항 번호 중 하나만 삭제된 경우(영덕군 조례 제8조 ①삭제 + ①현행) 현행 항이 삭제 항으로 지워지지 않는다.
    let del_and_live_para = Law::from_value(&json!({
        "id": "P_DL", "name": "삭제공존법", "kind": "법률", "context": true,
        "articles": [{
            "code": 8000, "title": "과태료", "deleted": false, "text": "",
            "paras": [
                {"no": 1, "text": "", "deleted": true, "items": []},
                {"no": 1, "text": "", "deleted": false, "items": []}
            ],
            "fine_text": {
                "all": "제8조(과태료) 삭제 300만원 이하의 과태료를 부과한다.",
                "paras": [[1, "삭제"], [1, "300만원 이하의 과태료를 부과한다."]]
            }
        }],
        "annexes": []
    }));
    assert!(
        del_and_live_para.articles[0].deleted_paras.is_empty(),
        "현행 사본이 있는 항 번호를 삭제로 지움"
    );

    let l = Law::from_value(&json!({"id": "L", "name": "법", "articles": [
        {"code": 10000, "deleted": false, "text": "제10조(과태료) 100만원 이하의 과태료를 부과한다.", "paras": []},
        {"code": 11000, "deleted": true, "text": "제11조(과태료) 500만원 이하의 과태료를 부과한다.", "paras": []},
        {"code": 12000, "deleted": false, "text": "제12조(과태료) 1000만원 이하의 과태료를 부과한다.", "paras": []}
    ], "annexes": []}));
    assert_eq!(
        l.codes_sorted,
        vec![10000, 12000],
        "삭제된 조 코드가 범위 전개에 남음"
    );
    let xs: Vec<i64> = kfine::parent_cites("법 제10조부터 제12조까지", &l.codes_sorted)
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert!(
        !xs.contains(&11000),
        "삭제된 조 코드가 범위 전개로 들어감: {xs:?}"
    );
    assert!(xs.contains(&10000) && xs.contains(&12000), "{xs:?}");
}

/// 4.5 문맥 골격의 `fine_text` 가 삭제된 항의 본문을 되살리지 않는다(삭제 항 번호 보존 확인).
#[test]
fn issue817_context_fine_text_keeps_deleted_para_marked() {
    let law = json!({
        "id": "LP", "name": "시험법", "kind": "법률", "context": true,
        "articles": [{
            "code": 10000, "title": "과태료", "deleted": false, "text": "",
            "paras": [{"no": 1, "text": "", "deleted": false, "items": []}, {"no": 2, "text": "", "deleted": true, "items": []}],
            "fine_text": {
                "all": "제10조(과태료) 100만원 이하의 과태료를 부과한다. 900만원 이하의 과태료를 부과한다.",
                "paras": [[1, "100만원 이하의 과태료를 부과한다."], [2, "900만원 이하의 과태료를 부과한다."]]
            }
        }],
        "annexes": []
    });
    let l = Law::from_value(&law);
    assert_eq!(
        l.articles[0].deleted_paras,
        vec![2],
        "삭제된 항 번호를 보존하지 않음"
    );
    assert!(
        l.articles[0].paras.is_empty(),
        "문맥 골격은 빈 항 트리를 적재하지 않는다"
    );

    let dec = fine_law(
        "LD",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 3000,
            title: "부과기준".into(),
            text: Some(
                "제3조(부과기준) 법 제10조 및 제10조제2항에 따른 과태료는 500만원으로 한다.".into(),
            ),
            ..Default::default()
        }],
    );
    let laws = [l, dec];
    let ctx = kfine::Ctx::new(&laws);
    let mut memo = kfine::Memo::default();
    let recs: Vec<serde_json::Value> = kfine::law_fines(&ctx, &mut memo, 1)
        .iter()
        .map(|j| serde_json::from_str(&j.dump()).unwrap())
        .collect();
    assert_eq!(recs.len(), 1, "{recs:?}");
    assert_eq!(
        recs[0]["cap"],
        json!(1_000_000),
        "삭제된 항의 fine_text 본문(900만원)이 상한으로 되살아남: {recs:?}"
    );
}

// ---------------------------------------------------------------- 5. call·실행 경계

/// 5.1 여분 인자와 형 오류를 조용히 접지 않는다.
#[test]
fn issue817_call_strict_arity_and_types() {
    let lines = [
        json!({"fn": "karith.krw", "args": ["1만", 2]}), // 여분 인자
        json!({"fn": "karith.krw", "args": []}),         // 인자 부족
        json!({"fn": "kfine.local_fines", "args": ["과태료"]}), // title 누락
        json!({"fn": "kcap.caps_for", "args": [1, "금액"]}), // 인자 형
        json!({"fn": "level_of", "args": [1, "민법"]}),  // 종류 형
        json!({"fn": "level_of", "args": ["법률", 5]}),  // 이름 형
        json!({"fn": "karith.parse_expr", "args": ["총액+1", [[["var", "총액"], 5]], false]}), // 이유 형
        json!({"fn": "karith.show", "args": []}), // 인자 없음
        json!({"fn": "karith.show", "args": [null]}), // null
        json!({"fn": "karith.krw", "args": ["1만"]}), // 정상
    ];
    let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let o = run(&["call"], &input);
    assert_eq!(o.code, Some(0), "{:?}", o.stderr);
    let out: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(out.len(), lines.len(), "{}", o.stdout);
    for (i, line) in out.iter().enumerate() {
        if i == lines.len() - 1 {
            assert!(line.starts_with("{\"ok\""), "정상 호출이 실패함: {line}");
        } else {
            assert!(
                line.starts_with("{\"err\""),
                "{}번째 줄이 오류로 거부되지 않음: {line}",
                i
            );
        }
    }
    // level_of 종류는 null 을 허용한다.
    let o = run(
        &["call"],
        "{\"fn\":\"level_of\",\"args\":[null,\"시험법 시행령\"]}\n",
    );
    assert_eq!(o.stdout.trim(), "{\"ok\": 2}");
    // E::from_j 오류를 show 가 `?` 로 숨기지 않는다.
    let o = run(
        &["call"],
        "{\"fn\":\"karith.show\",\"args\":[[\"num\",1,-1,\"won\"]]}\n",
    );
    assert!(
        o.stdout.starts_with("{\"err\""),
        "음수 분모를 받음: {}",
        o.stdout
    );
}

/// 5.2 `call` 은 빈 줄에도 한 줄씩 답한다.
#[test]
fn issue817_call_blank_lines_keep_line_correspondence() {
    let input = "\n  \n{\"fn\":\"karith.krw\",\"args\":[\"1만\"]}\n\n";
    let o = run(&["call"], input);
    assert_eq!(o.code, Some(0), "{:?}", o.stderr);
    let out: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(
        out.len(),
        4,
        "입력 4줄과 출력 줄 수가 어긋남: {:?}",
        o.stdout
    );
    assert!(out[0].starts_with("{\"err\""));
    assert!(out[1].starts_with("{\"err\""));
    assert_eq!(out[2], "{\"ok\": 10000}");
    assert!(out[3].starts_with("{\"err\""));
}

/// 5.3 표준출력 마지막 flush 실패를 종료 코드 0 으로 숨기지 않는다.
#[test]
fn issue817_stdout_flush_failure_is_nonzero() {
    let full = std::path::Path::new("/dev/full");
    if !full.exists() {
        return;
    }
    let f = std::fs::OpenOptions::new().write(true).open(full).unwrap();
    let mut c = Command::new(bin())
        .args(["call"])
        .stdin(Stdio::piped())
        .stdout(Stdio::from(f))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    c.stdin
        .as_mut()
        .unwrap()
        .write_all(b"{\"fn\":\"karith.krw\",\"args\":[\"1\"]}\n")
        .unwrap();
    let o = c.wait_with_output().unwrap();
    assert_ne!(
        o.status.code(),
        Some(0),
        "/dev/full 쓰기 실패인데 성공으로 끝남"
    );
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("실패") || err.contains("flush"),
        "쓰기 실패를 알리지 않음: {err:?}"
    );
}

/// 5.4 `caps --out` 이 입력 법령 파일과 겹치면 덮어쓰지 않고 거절한다.
#[test]
fn issue817_caps_rejects_out_overlapping_input() {
    let d = tmpdir("overlap");
    let laws_p = d.join("caps.jsonl");
    write(&laws_p, &sample_laws());
    let o = run(
        &[
            "caps",
            "--laws",
            laws_p.to_str().unwrap(),
            "--out",
            d.to_str().unwrap(),
            "--no-lean",
        ],
        "",
    );
    assert_eq!(
        o.code,
        Some(2),
        "입력을 덮어쓰는 --out 을 받아들임: stdout={} stderr={:?}",
        o.stdout,
        o.stderr
    );
    assert_eq!(
        std::fs::read_to_string(&laws_p).unwrap(),
        sample_laws(),
        "입력 법령 파일이 산출물로 덮어써짐"
    );

    // Caps.lean 자리와 겹치는 경우도 거절한다.
    let d2 = tmpdir("overlap-lean");
    let lean = d2.join("lean").join("KLawC");
    std::fs::create_dir_all(&lean).unwrap();
    let lp = lean.join("Caps.lean");
    write(&lp, &sample_laws());
    let o = run(
        &[
            "caps",
            "--laws",
            lp.to_str().unwrap(),
            "--out",
            d2.to_str().unwrap(),
        ],
        "",
    );
    assert_eq!(o.code, Some(2), "{:?}", o.stderr);
    assert_eq!(std::fs::read_to_string(&lp).unwrap(), sample_laws());

    // 겹치지 않으면 정상이다.
    let d3 = tmpdir("nooverlap");
    let inp = d3.join("laws.jsonl");
    write(&inp, &sample_laws());
    let out = d3.join("out");
    let o = run(
        &[
            "caps",
            "--laws",
            inp.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-lean",
        ],
        "",
    );
    assert_eq!(o.code, Some(0), "{:?}", o.stderr);
    assert!(o.stdout.contains("\"pairs\": 1"), "{}", o.stdout);
}

/// 5.5 빈 법령 파일은 오류다(짝 0건 성공도, 기존 Caps.lean 삭제도 하지 않는다).
#[test]
fn issue817_empty_laws_is_error() {
    let d = tmpdir("empty");
    let empty = d.join("laws.jsonl");
    write(&empty, "");
    let o = run(&["fines", "--laws", empty.to_str().unwrap()], "");
    assert_eq!(
        o.code,
        Some(1),
        "빈 입력 fines 가 성공으로 끝남: {:?}",
        o.stderr
    );
    assert!(o.stderr.contains("하나도"), "{:?}", o.stderr);
    assert!(o.stdout.trim().is_empty());

    let out = d.join("out");
    let lean = out.join("lean").join("KLawC");
    std::fs::create_dir_all(&lean).unwrap();
    write(&lean.join("Caps.lean"), "낡은 한도\n");
    let o = run(
        &[
            "caps",
            "--laws",
            empty.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
        "",
    );
    assert_eq!(
        o.code,
        Some(1),
        "빈 입력 caps 가 성공으로 끝남: {} {:?}",
        o.stdout,
        o.stderr
    );
    assert_eq!(
        std::fs::read_to_string(lean.join("Caps.lean")).unwrap(),
        "낡은 한도\n",
        "빈 입력에 기존 Caps.lean 을 지움"
    );
}

fn sample_laws() -> String {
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
    format!("{parent}\n{dec}\n")
}

// ---------------------------------------------------------------- 6. 계산식·값 읽기·짝짓기

/// 6.1 범례만 있는 상자·빈 상자는 이유를 남기고, `비고` 뒤 연속 줄은 remark 로 남는다.
#[test]
fn issue817_formulas_legend_only_empty_and_remark() {
    let legend_only = "┌────────────┐\n│ A: 환자 수 │\n└────────────┘\n";
    let fs = karith::formulas(legend_only);
    assert_eq!(fs.len(), 1, "범례만 있는 상자가 이유 없이 사라짐");
    assert_eq!(fs[0].reason.as_deref(), Some("noFormula"));
    assert_eq!(fs[0].legend.len(), 1);

    let empty = "┌────┐\n└────┘\n";
    let fs = karith::formulas(empty);
    assert_eq!(fs.len(), 1, "빈 상자가 이유 없이 사라짐");
    assert_eq!(fs[0].reason.as_deref(), Some("noFormula"));

    let remark = "┌──────────────────────────────┐\n\
                  │ 비율 = A ÷ B                 │\n\
                  │ 비고: A는 환자 수             │\n\
                  │       B는 병상 수             │\n\
                  └──────────────────────────────┘\n";
    let fs = karith::formulas(remark);
    assert_eq!(fs.len(), 2, "식과 비고가 함께 나와야 함: len={}", fs.len());
    assert!(fs[0].reason.is_none(), "식이 실패함: {:?}", fs[0].reason);
    assert_eq!(fs[1].reason.as_deref(), Some("remark"));
    assert!(
        fs[1].text.contains("B는 병상 수"),
        "비고 연속 줄이 버려짐: {:?}",
        fs[1].text
    );
}

/// 6.2 `values` 의 rate_of 경로는 기준 이름이 비면 `ends_with("")` 로 통과하지 않는다.
#[test]
fn issue817_values_empty_base_is_mismatch() {
    let r = kcap::values("()의 100분의 20", "기준", &[], None).unwrap();
    assert_eq!(r, Err("baseMismatch"), "빈 기준 이름이 대조를 통과함");
    let r = kcap::values("금액의 100분의 20", "다른기준", &[], None).unwrap();
    assert_eq!(r, Err("baseMismatch"));
    let r = kcap::values("금액의 100분의 20", "기준금액", &[], None).unwrap();
    assert!(r.is_ok(), "{r:?}");
}

/// 6.3 모법을 못 찾으면 사유를 남기고, 조·항에 겹친 같은 한도는 ambiguous 로 접지 않는다.
#[test]
fn issue817_scan_no_parent_and_dedup_identical_caps() {
    let orphan = fine_law("D1", "없는법 시행령", "대통령령", false, vec![]);
    let (pairs, why) = kcap::scan(&[orphan], 1).unwrap();
    assert!(pairs.is_empty());
    assert!(
        why.iter().any(|(k, n)| k == "noParent" && *n == 1),
        "모법 없음이 조용히 사라짐: {why:?}"
    );

    let cap_text = "요율은 100분의 30 이하의 범위에서 대통령령으로 정하는 비율로 한다.";
    let parent = fine_law(
        "P1",
        "시험법",
        "법률",
        false,
        vec![Article {
            code: 3000,
            title: "한도".into(),
            text: Some(format!("제3조(한도) {cap_text}")),
            paras: vec![Para {
                no: 1,
                text: format!("① {cap_text}").into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    );
    let dec = fine_law(
        "D2",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 2000,
            title: "비율".into(),
            text: Some(
                "제2조(비율) 법 제3조에서 “대통령령으로 정하는 비율”이란 100분의 40을 말한다."
                    .into(),
            ),
            ..Default::default()
        }],
    );
    let (pairs, why) = kcap::scan(&[parent, dec], 1).unwrap();
    assert_eq!(
        pairs.len(),
        1,
        "조·항에 겹친 같은 한도가 ambiguousCap 으로 접힘: why={why:?}"
    );
    assert!(!pairs[0].ok, "40% > 30% 는 위반이어야 함");
    assert!(!why.iter().any(|(k, _)| k == "ambiguousCap"), "{why:?}");
}

/// 6.4 별표 행이 인용한 상한이 비면 별표 전체 상한으로 떨어지되 `para_fallback` 을 남긴다.
#[test]
fn issue817_annex_row_missing_cited_cap_is_para_fallback() {
    let parent = fine_law(
        "P",
        "시험법",
        "법률",
        false,
        vec![Article {
            code: 10000,
            title: "과태료".into(),
            text: Some("제10조(과태료) 100만원 이하의 과태료를 부과한다.".into()),
            ..Default::default()
        }],
    );
    let mut dec = fine_law(
        "D",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 3000,
            title: "부과기준".into(),
            text: Some(
                "제3조(부과기준) 법 제10조에 따른 과태료의 부과기준은 별표 1과 같다.".into(),
            ),
            ..Default::default()
        }],
    );
    dec.annexes = vec![Annex {
        kind: 1,
        code: 1000,
        title: "과태료의 부과기준".into(),
        text: "(단위: 만원)\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 법 제99조 위반 │ 300 │\n".into(),
    }];
    let laws = [parent, dec];
    let ctx = kfine::Ctx::new(&laws);
    let mut memo = kfine::Memo::default();
    let recs: Vec<serde_json::Value> = kfine::law_fines(&ctx, &mut memo, 1)
        .iter()
        .map(|j| serde_json::from_str(&j.dump()).unwrap())
        .collect();
    assert_eq!(recs.len(), 1, "{recs:?}");
    assert_eq!(recs[0]["cap"], json!(1_000_000));
    assert_eq!(
        recs[0]["para_fallback"],
        json!(true),
        "인용 상한이 비었는데 para_fallback 이 false: {recs:?}"
    );
    let reasons: Vec<String> = recs[0]["amb_reason"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().to_string())
        .collect();
    assert!(
        reasons.iter().any(|x| x == "row-caps-missing"),
        "{reasons:?}"
    );
}

/// 6.5 `label(0)` 은 `0원` 이고 억 단위에도 세 자리 쉼표가 붙는다.
#[test]
fn issue817_label_zero_and_eok_commas() {
    assert_eq!(kfine::label(&bi(0)), "0원");
    assert_eq!(kfine::label(&bi(100_000_000)), "1억원");
    assert_eq!(kfine::label(&bi(1_234_500_000_000)), "12,345억원");
    assert_eq!(kfine::label(&bi(10_000)), "1만원");
    assert_eq!(kfine::label(&bi(1_234)), "1,234원");
}

/// 6.6 `E::from_j` 는 음수 분모·약분되지 않은 분수·빈 변수 이름을 받지 않는다.
#[test]
fn issue817_expr_from_j_rejects_invalid_fractions_and_empty_var() {
    for c in [
        J::Arr(vec![J::s("num"), J::i(1), J::i(-1), J::s("won")]),
        J::Arr(vec![J::s("num"), J::i(2), J::i(4), J::s("won")]),
        J::Arr(vec![J::s("num"), J::i(-2), J::i(4), J::s("rate")]),
        J::Arr(vec![J::s("var"), J::s("")]),
        J::Arr(vec![J::s("var"), J::s("   ")]),
    ] {
        assert_eq!(E::from_j(&c), None, "잘못된 식 트리를 받아들임: {c:?}");
    }
    assert_eq!(
        E::from_j(&J::Arr(vec![J::s("num"), J::i(-1), J::i(2), J::s("won")])),
        Some(E::Num(bi(-1), bi(2), "won"))
    );
    assert_eq!(
        E::from_j(&J::Arr(vec![J::s("num"), J::i(0), J::i(1), J::s("")])),
        Some(E::Num(bi(0), bi(1), ""))
    );
}

/// 6.7 `Frac::parse` 는 소수부·정수부 자릿수가 거대한 입력을 거절한다.
#[test]
fn issue817_frac_parse_bounds_digits() {
    let huge = "9".repeat(100_001);
    assert!(Frac::parse(&huge).is_none(), "거대한 정수부를 받음");
    assert!(
        Frac::parse(&format!("0.{}", huge[1..].to_string() + "9")).is_none(),
        "거대한 소수부를 받음"
    );
    // #897: 앞자리 0 은 지수의 값이 아니다. 값이 상한(100000)을 넘을 때만 거절한다.
    assert_eq!(
        Frac::parse("1e00000000000000001"),
        Some(Frac::from_i64(10)),
        "앞자리 0만 많은 지수를 거부함"
    );
    assert!(
        Frac::parse("1e00000100001").is_none(),
        "상한을 넘는 지수를 받음"
    );
    assert!(Frac::parse(&format!("1.{}", "1".repeat(1000))).is_some());
}

/// 6.8 `definitions` 의 `prev` 는 실패한 정의 뒤에 옛 참조를 유지하지 않는다.
#[test]
fn issue817_definitions_drops_prev_after_failed_definition() {
    let defs = kcap::definitions(
        "법 제2조제1항제1호에서 “대통령령으로 정하는 기준”이란 100분의 10을 말한다. \
         “대통령령으로 정하는 비율”이란 100분의 5를 말한다. \
         같은 호에서 “대통령령으로 정하는 금액”이란 100원을 말한다.",
    );
    assert_eq!(defs.len(), 3, "{defs:?}");
    assert_eq!(defs[0].1, Some((2000, 1, 1000)));
    assert_eq!(defs[1].1, None);
    assert_eq!(defs[1].3, Some("noLawRef"));
    assert_eq!(
        defs[2].1, None,
        "실패한 정의 뒤에 옛 참조가 이어짐: {:?}",
        defs[2].1
    );
    assert_eq!(defs[2].3, Some("noLawRef"));
}

/// 6.9 `Re::count` 는 역추적 상한 오류 항목을 세지 않는다.
#[test]
fn issue817_backtrack_limit_and_count() {
    // 상한이 사실상 무한이면 이 입력에서 끝나지 않는다; 이제 오류로 멈추고 count 는 세지 않는다.
    let r = pyre::Re::new(r"(?=(a+)+$)");
    let s = format!("{}b", "a".repeat(40));
    let n = r.count(&s);
    assert_eq!(n, 0, "역추적 상한 오류 항목을 일치로 셈");
}

/// #828 재리뷰 비차단 1: `definitions` 의 호 갈래 번호가 i64 밖이면 기본 갈래로 접지 않는다.
#[test]
fn issue828_definitions_huge_item_branch_is_invalid() {
    let defs = kcap::definitions(
        "법 제2조제1항제1호에서 “대통령령으로 정하는 기준”이란 100분의 10을 말한다. \
         같은 조 제1항제1호의99999999999999999999에서 “대통령령으로 정하는 비율”이란 100분의 5를 말한다.",
    );
    assert_eq!(defs.len(), 2, "{defs:?}");
    assert_eq!(defs[0].1, Some((2000, 1, 1000)));
    assert_eq!(
        defs[1].1,
        Some((2000, 1, laws::INVALID_CODE)),
        "i64 밖 갈래가 기본 갈래로 접힘: {:?}",
        defs[1].1
    );
}

/// #828 재리뷰 비차단 4: 삭제 사본+현행 사본 공존은 중복이 아니고, 적재 생략 조도 중복으로 세지 않는다.
#[test]
fn issue828_deleted_copy_is_not_duplicate() {
    let l = Law::from_value(&json!({
        "id": "P_DL2", "name": "삭제공존법", "kind": "법률", "context": false,
        "articles": [
            {"code": 8000, "title": "과태료", "deleted": true, "text": "제8조(과태료) 삭제", "paras": [
                {"no": 1, "text": "① 삭제", "deleted": true, "items": []},
                {"no": 1, "text": "① 삭제", "deleted": false, "items": []}
            ]},
            {"code": 8000, "title": "과태료", "deleted": false, "text": "제8조(과태료)", "paras": [
                {"no": 1, "text": "① 삭제", "deleted": true, "items": []},
                {"no": 1, "text": "① 300만원 이하의 과태료를 부과한다.", "deleted": false, "items": []}
            ]}
        ],
        "annexes": []
    }));
    assert!(
        l.dup_articles.is_empty(),
        "삭제+현행 조 공존이 중복으로 기록됨: {:?}",
        l.dup_articles
    );
    assert!(
        l.dup_paras.is_empty(),
        "삭제+현행 항 공존이 중복으로 기록됨: {:?}",
        l.dup_paras
    );

    // 문맥 골격에서 적재가 생략되는 조(본문·fine_text 없음)는 현행 조와 코드가 같아도 중복이 아니다.
    let ctx = Law::from_value(&json!({
        "id": "P_SK", "name": "골격법", "kind": "법률", "context": true,
        "articles": [
            {"code": 8000, "title": "", "deleted": false, "text": "", "paras": [
                {"no": 1, "text": "", "deleted": false, "items": []},
                {"no": 1, "text": "", "deleted": false, "items": []}
            ]},
            {"code": 8000, "title": "과태료", "deleted": false, "text": "제8조(과태료) 300만원 이하의 과태료를 부과한다.", "paras": []}
        ],
        "annexes": []
    }));
    assert_eq!(ctx.articles.len(), 1, "골격 조가 적재됨");
    assert!(
        ctx.dup_articles.is_empty(),
        "적재 생략 조가 중복으로 기록됨: {:?}",
        ctx.dup_articles
    );
    assert!(
        ctx.dup_paras.is_empty(),
        "적재 생략 조의 항이 중복으로 기록됨: {:?}",
        ctx.dup_paras
    );
}

/// #828 재리뷰 비차단 2: 심볼릭 링크를 거친 `--out` 이 입력과 같은 자리면 거절한다.
#[cfg(unix)]
#[test]
fn issue828_caps_rejects_out_through_symlink() {
    let d = tmpdir("overlap-link");
    let real = d.join("real");
    std::fs::create_dir_all(&real).unwrap();
    let laws_p = real.join("caps.jsonl");
    write(&laws_p, &sample_laws());
    // link -> real/sub 이므로 link/../caps.jsonl 은 입력 파일 자체다.
    // 어휘로 접으면 d/caps.jsonl 로 보여 겹침 검사를 통과한다.
    let sub = real.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let link = d.join("link");
    std::os::unix::fs::symlink(&sub, &link).unwrap();
    let out = link.join("..");
    let o = run(
        &[
            "caps",
            "--laws",
            laws_p.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--no-lean",
        ],
        "",
    );
    assert_eq!(
        o.code,
        Some(2),
        "링크 경유 겹침을 받아들임: stdout={} stderr={:?}",
        o.stdout,
        o.stderr
    );
    assert_eq!(
        std::fs::read_to_string(&laws_p).unwrap(),
        sample_laws(),
        "입력 법령 파일이 덮어써짐"
    );

    // 링크 자체가 산출 디렉터리인 경우도 거절한다.
    let link2 = d.join("link2");
    std::os::unix::fs::symlink(&real, &link2).unwrap();
    let o = run(
        &[
            "caps",
            "--laws",
            laws_p.to_str().unwrap(),
            "--out",
            link2.to_str().unwrap(),
            "--no-lean",
        ],
        "",
    );
    assert_eq!(
        o.code,
        Some(2),
        "링크 디렉터리 겹침을 받아들임: {:?}",
        o.stderr
    );
    assert_eq!(std::fs::read_to_string(&laws_p).unwrap(), sample_laws());
}
