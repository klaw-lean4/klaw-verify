//! 이슈 #897 재현 시험: kcap 비율·호별 한도·주어 경계, kfine 과태료 상한 표기·범위 끝 항,
//! karith 두 단어 피연산자·역순 최대/최소, laws 별표·삭제 항 호 중복·빈 articles·fine_text,
//! read_laws 래퍼 경계·Frac 비정규 반올림·지수 앞자리 0·call 스트리밍, #754 잔여 항목.
//! 고치기 전에는 실패해야 한다.

use klaw_num::frac::Frac;
use klaw_num::karith::{self, E};
use klaw_num::kcap::{self, CapsCache};
use klaw_num::kfine::{self, Lines};
use klaw_num::laws::{self, Article, Item, Law, Para};
use num_bigint::BigInt;
use num_traits::One;
use serde_json::json;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process::{Command, Stdio};

fn bi(v: i64) -> BigInt {
    BigInt::from(v)
}

fn tmpdir(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("klaw-num-897-{}-{}", std::process::id(), tag));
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

fn pct(n: &str) -> Frac {
    Frac::parse(n).unwrap().div(&Frac::from_i64(100))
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

// ---------------------------------------------------------------- 1. kcap 비율 표기

/// 1. `천분의·백분의·십분의·만분의` 단독 분모 비율을 value·caps_for 가 읽는다.
#[test]
fn issue897_1_kcap_reads_word_denominator_rates() {
    assert_eq!(
        kcap::value("천분의 5"),
        Some(("rate", Frac::new(bi(1), bi(200))))
    );
    assert_eq!(
        kcap::value("백분의 20"),
        Some(("rate", Frac::new(bi(1), bi(5))))
    );
    assert_eq!(
        kcap::value("십분의 1"),
        Some(("rate", Frac::new(bi(1), bi(10))))
    );
    assert_eq!(
        kcap::value("만분의 1"),
        Some(("rate", Frac::new(bi(1), bi(10_000))))
    );
    assert_eq!(
        kcap::value("1000분의 5"),
        Some(("rate", Frac::new(bi(1), bi(200))))
    );

    let text = "요율은 천분의 5 이하의 범위에서 대통령령으로 정하는 요율로 한다.";
    let caps = kcap::caps_for(text, "요율", &mut CapsCache);
    assert_eq!(caps.len(), 1, "천분의 비율 한도가 사라짐: {caps:?}");
    assert_eq!(caps[0].kind, "rate");
    assert_eq!(
        caps[0].bounds,
        vec![(true, false, Frac::new(bi(1), bi(200)))]
    );

    let named = "기준은 백분의 20 이하의 범위에서 대통령령으로 정한다.";
    assert_eq!(
        kcap::caps_named(named, "기준", &mut CapsCache).len(),
        1,
        "백분의 비율 한도가 사라짐"
    );
}

// ---------------------------------------------------------------- 2. kcap 호별 한도

fn item_parent(head_text: &str, items: Vec<&str>) -> Law {
    fine_law(
        "P",
        "시험법",
        "법률",
        false,
        vec![Article {
            code: 3000,
            title: "한도".into(),
            text: Some(format!("제3조(한도) {head_text}")),
            paras: vec![Para {
                no: 0,
                text: String::new(),
                items: items
                    .into_iter()
                    .enumerate()
                    .map(|(i, t)| Item {
                        no: (i as i64 + 1) * 1000,
                        text: t.into(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    )
}

fn item_dec(items: Vec<&str>) -> Law {
    fine_law(
        "D",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 2000,
            title: "한도".into(),
            text: Some(
                "제2조(한도) 법 제3조에서 “대통령령으로 정하는 한도”란 다음 각 호의 구분에 따른 한도를 말한다."
                    .into(),
            ),
            paras: vec![Para {
                no: 0,
                text: String::new(),
                items: items
                    .into_iter()
                    .enumerate()
                    .map(|(i, t)| Item { no: (i as i64 + 1) * 1000, text: t.into(), ..Default::default() })
                    .collect(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    )
}

/// 2. `이하`·`이상~이하` 호별 한도가 전체 거부되지 않고 짝지어진다.
#[test]
fn issue897_2_item_caps_accept_non_range_forms() {
    let head = "다음 각 호의 어느 하나에서 정한 범위에서 대통령령으로 정하는 한도";
    let parent = item_parent(
        head,
        vec![
            "1. 소형: 500만원 이하",
            "2. 중형: 100만원 이상 500만원 이하",
        ],
    );
    let dec = item_dec(vec!["1. 소형: 300만원", "2. 중형: 300만원"]);
    let (pairs, why) = kcap::scan(&[parent, dec], 1).unwrap();
    assert!(
        !why.iter().any(|(k, _)| k == "itemCapShape"),
        "호별 한도 형태를 읽지 못함: why={why:?}"
    );
    // 1호: 상한만(짝 1건), 2호: 하한·상한(짝 2건)
    assert_eq!(
        pairs.len(),
        3,
        "pairs={:?} why={why:?}",
        pairs.iter().map(|p| (&p.law_loc, p.ok)).collect::<Vec<_>>()
    );
    let p1: Vec<_> = pairs.iter().filter(|p| p.law_loc == "제3조제1호").collect();
    assert_eq!(
        p1.len(),
        1,
        "제1호 상한 짝: {:?}",
        pairs.iter().map(|p| &p.law_loc).collect::<Vec<_>>()
    );
    assert!(p1[0].upper && p1[0].ok && p1[0].cap == Frac::from_i64(5_000_000));
    let p2: Vec<_> = pairs.iter().filter(|p| p.law_loc == "제3조제2호").collect();
    assert_eq!(
        p2.len(),
        2,
        "제2호 구간 짝: {:?}",
        p2.iter()
            .map(|p| (p.upper, p.cap.to_str()))
            .collect::<Vec<_>>()
    );
    assert!(p2
        .iter()
        .any(|p| !p.upper && p.cap == Frac::from_i64(1_000_000)));
    assert!(p2
        .iter()
        .any(|p| p.upper && p.cap == Frac::from_i64(5_000_000)));
}

/// 2. 호별 한도 단서(`다만`)가 사유에 남는다(시행령 쪽 proviso 표시와 대칭).
#[test]
fn issue897_2_item_caps_records_proviso() {
    let head = "다음 각 호의 어느 하나에서 정한 범위에서 대통령령으로 정하는 한도";
    let parent = item_parent(
        head,
        vec!["1. 소형: 100만원부터 500만원까지. 다만, 영세사업자는 200만원까지로 한다."],
    );
    let dec = item_dec(vec!["1. 소형: 450만원"]);
    let (pairs, why) = kcap::scan(&[parent, dec], 1).unwrap();
    assert_eq!(
        pairs.len(),
        2,
        "pairs={:?} why={why:?}",
        pairs.iter().map(|p| (&p.law_loc, p.ok)).collect::<Vec<_>>()
    );
    assert!(
        why.iter().any(|(k, _)| k == "proviso"),
        "호별 한도 단서가 사유에 남지 않음: {why:?}"
    );
}

// ---------------------------------------------------------------- 3. kcap 주어 둘

/// 3. 한 문장에 주어가 둘이면 뒤쪽 한도도 그 주어로 찾는다.
#[test]
fn issue897_3_caps_named_second_subject_in_sentence() {
    let text = "기준은 별도로 정하고, 비율은 100분의 20 이하의 범위에서 대통령령으로 정한다.";
    let rate = kcap::caps_named(text, "비율", &mut CapsCache);
    assert_eq!(rate.len(), 1, "뒤쪽 주어 비율의 한도가 사라짐: {rate:?}");
    assert_eq!(rate[0].bounds, vec![(true, false, pct("20"))]);
    let base = kcap::caps_named(text, "기준", &mut CapsCache);
    assert!(
        base.is_empty(),
        "앞쪽 주어 기준이 뒤쪽 한도를 가져감: {base:?}"
    );
}

// ---------------------------------------------------------------- 4. kfine 과태료 상한

/// 4. `미만`·`초과하지 아니하는` 과태료 상한을 모은다.
#[test]
fn issue897_4_fine_caps_strict_and_not_exceeding_forms() {
    for s in [
        "1천만원 미만의 과태료를 부과한다.",
        "1천만원을 초과하지 아니하는 과태료를 부과한다.",
        "1천만원을 넘지 아니하는 과태료를 부과한다.",
    ] {
        assert_eq!(kfine::law_caps(s), vec![bi(10_000_000)], "law_caps: {s}");
        assert_eq!(kfine::fine_caps(s), vec![bi(10_000_000)], "fine_caps: {s}");
    }
    // 기준 금액의 `미만` 은 상한이 아니다.
    assert_eq!(
        kfine::fine_caps("매출액 1천만원 미만의 사업자에게는 500만원 이하의 과태료를 부과한다."),
        vec![bi(5_000_000)],
        "기준 금액 미만이 상한으로 수집됨"
    );
    assert_eq!(
        kfine::fine_caps(
            "매출액 1천만원을 초과하지 아니하는 사업자는 500만원 이하의 과태료를 부과한다."
        ),
        vec![bi(5_000_000)],
        "기준 금액 초과하지 아니하는이 상한으로 수집됨"
    );
}

/// 4. 조 범위의 끝 조에 항이 붙으면 그 항만 수집한다.
#[test]
fn issue897_4_article_range_end_paragraph_is_kept() {
    let codes = vec![10_000, 11_000, 12_000];
    let cites = kfine::parent_cites_ex("법 제10조제1항부터 제12조제2항까지에 따른 과태료", &codes);
    assert!(
        cites
            .iter()
            .any(|(c, p, bad)| *c == 12_000 && *p == Some(vec![2]) && !*bad),
        "범위 끝 조의 항 번호가 사라짐: {cites:?}"
    );
    assert!(
        cites.iter().any(|(c, p, _)| *c == 11_000 && *p == None),
        "중간 조가 빠짐: {cites:?}"
    );

    // 실제 상한 대조: 제12조제2항 상한(2천만원)을 쓰지 않고 제12조 전체 상한(1천만원)으로 접지 않는다.
    let parent = Law::from_value(&json!({
        "id": "P", "name": "시험법", "kind": "법률", "context": false,
        "articles": [
            {"code": 10000, "title": "과태료", "deleted": false, "text": "제10조(과태료)",
             "paras": [{"no": 1, "text": "① 500만원 이하의 과태료를 부과한다.", "deleted": false, "items": []}]},
            {"code": 12000, "title": "과태료", "deleted": false, "text": "제12조(과태료)",
             "paras": [
                {"no": 1, "text": "① 1천만원 이하의 과태료를 부과한다.", "deleted": false, "items": []},
                {"no": 2, "text": "② 2천만원 이하의 과태료를 부과한다.", "deleted": false, "items": []}
             ]}
        ],
        "annexes": []
    }));
    let dec = Law::from_value(&json!({
        "id": "D", "name": "시험법 시행령", "kind": "대통령령", "context": false,
        "articles": [{
            "code": 1000, "title": "과태료", "deleted": false,
            "text": "제1조(과태료) 「시험법」 제10조제1항부터 제12조제2항까지에 따른 과태료는 1,500만원으로 한다.",
            "paras": []
        }],
        "annexes": []
    }));
    let laws = [parent, dec];
    let ctx = kfine::Ctx::new(&laws);
    let recs: Vec<serde_json::Value> = kfine::law_fines(&ctx, &mut kfine::Memo::default(), 1)
        .iter()
        .map(|j| serde_json::from_str(&j.dump()).unwrap())
        .collect();
    assert!(!recs.is_empty(), "과태료 레코드가 없음");
    let r = &recs[0];
    assert_eq!(
        r["cap"],
        json!(20_000_000),
        "범위 끝 조의 항 상한이 아니라 조 전체 상한을 씀: {r:?}"
    );
    // 해석할 수 없는 끝 항(`제0항`)은 조용히 조 전체로 접지 않고 표시한다.
    let bad = kfine::parent_cites_ex("법 제10조부터 제12조제0항까지", &codes);
    assert!(
        bad.iter().any(|(c, _, b)| *c == 12_000 && *b),
        "해석 실패한 끝 항이 표시 없이 접힘: {bad:?}"
    );
}

// ---------------------------------------------------------------- 5. karith

/// 5. 두 단어 왼쪽 피연산자의 앞부분이 사라지지 않는다.
#[test]
fn issue897_5_two_word_operand_kept() {
    let ps = karith::phrases("기준 금액에 100분의 20을 곱한 금액", &[]);
    assert_eq!(
        ps.len(),
        1,
        "{}",
        ps.iter()
            .map(|c| c.text.clone())
            .collect::<Vec<_>>()
            .join("|")
    );
    assert_eq!(
        ps[0].expr,
        E::Bin(
            "mul",
            Box::new(E::Var("기준 금액".into())),
            Box::new(E::Num(bi(1), bi(5), "rate"))
        ),
        "기준이 사라짐"
    );

    let ps = karith::phrases("기준 금액에서 100만원을 뺀 금액", &[]);
    assert_eq!(
        ps.len(),
        1,
        "{}",
        ps.iter()
            .map(|c| c.text.clone())
            .collect::<Vec<_>>()
            .join("|")
    );
    assert_eq!(
        ps[0].expr,
        E::Bin(
            "sub",
            Box::new(E::Var("기준 금액".into())),
            Box::new(E::Num(bi(1_000_000), bi(1), "won"))
        ),
        "뺀 금액의 기준이 사라짐"
    );

    let ps = karith::phrases("기준 금액을 100만원으로 나눈 금액", &[]);
    assert_eq!(
        ps.len(),
        1,
        "{}",
        ps.iter()
            .map(|c| c.text.clone())
            .collect::<Vec<_>>()
            .join("|")
    );
    assert_eq!(
        ps[0].expr,
        E::Bin(
            "div",
            Box::new(E::Var("기준 금액".into())),
            Box::new(E::Num(bi(1_000_000), bi(1), "won"))
        ),
        "나눈 금액의 기준이 사라짐"
    );
}

/// 5. 숫자가 먼저 오는 `최대·최소` 표현도 읽는다.
#[test]
fn issue897_5_number_first_minmax_phrases() {
    let num = E::Num(bi(1_000_000), bi(1), "won");
    let ps = karith::phrases("100만원과 산출금액 중 적은 금액", &[]);
    assert_eq!(ps.len(), 1, "숫자 먼저 최소가 사라짐");
    assert_eq!(
        ps[0].expr,
        E::Bin(
            "min",
            Box::new(num.clone()),
            Box::new(E::Var("산출금액".into()))
        )
    );

    let ps = karith::phrases("100만원과 산출금액 중 큰 금액", &[]);
    assert_eq!(ps.len(), 1, "숫자 먼저 최대가 사라짐");
    assert_eq!(
        ps[0].expr,
        E::Bin("max", Box::new(num), Box::new(E::Var("산출금액".into())))
    );
}

// ---------------------------------------------------------------- 6. laws

/// 6. 별표 구분·번호의 범위를 검사한다.
#[test]
fn issue897_6_annex_kind_and_code_range_checked() {
    let law = |kind: i64, code: i64| {
        json!({
            "id": "A", "name": "시험법", "kind": "법률", "context": false,
            "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적) 목적을 정한다.", "paras": []}],
            "annexes": [{"kind": kind, "code": code, "title": "별표", "text": "내용"}]
        })
    };
    for (kind, code) in [(1, -1), (1, 0), (1, 999), (0, 1000), (3, 1000), (-1, 1000)] {
        let j = law(kind, code);
        let l = Law::from_value(&j);
        assert!(
            l.annexes.is_empty(),
            "별표 kind {kind} code {code} 가 스킵되지 않고 적재됨"
        );
    }
    for (kind, code) in [(1, 1000), (2, 1002)] {
        let j = law(kind, code);
        assert!(
            catch_unwind(AssertUnwindSafe(|| Law::from_value(&j))).is_ok(),
            "정상 별표 거부: {kind} {code}"
        );
    }
}

/// 6. 삭제된 항 사본 안의 호 중복은 dup_items 로 기록하지 않는다.
#[test]
fn issue897_6_deleted_para_items_not_counted_as_dup() {
    let j = json!({
        "id": "P", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 2000, "title": "기준", "deleted": false, "text": "제2조(기준)",
            "paras": [
                {"no": 1, "text": "", "deleted": true, "items": [
                    {"no": 1000, "text": "1. 삭제 사본 가", "subs": []},
                    {"no": 1000, "text": "1. 삭제 사본 나", "subs": []}
                ]},
                {"no": 1, "text": "① 100분의 30 이하의 범위에서 대통령령으로 정하는 기준을 말한다.", "deleted": false, "items": []}
            ]}],
        "annexes": []
    });
    let l = Law::from_value(&j);
    assert!(
        l.dup_paras.is_empty(),
        "삭제 항 사본이 항 중복으로 기록됨: {:?}",
        l.dup_paras
    );
    assert!(
        l.dup_items.is_empty(),
        "삭제 항 사본 안 호 중복이 기록됨: {:?}",
        l.dup_items
    );
}

/// 6. 비문맥 법령의 `articles` 가 비면 caps 가 빈 성공으로 끝나지 않고 기존 Caps.lean 도 지우지 않는다.
#[test]
fn issue897_6_empty_articles_non_context_is_error() {
    let d = tmpdir("empty-art");
    let p = d.join("laws.jsonl");
    write(
        &p,
        &format!(
            "{}\n",
            json!({
                "id": "E", "name": "빈법", "kind": "법률", "context": false,
                "articles": [], "annexes": []
            })
        ),
    );
    let out = d.join("out");
    let lean = out.join("lean").join("KLawC");
    std::fs::create_dir_all(&lean).unwrap();
    write(&lean.join("Caps.lean"), "옛 한도\n");
    let o = run(
        &[
            "caps",
            "--laws",
            p.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
        "",
    );
    assert_ne!(
        o.code,
        Some(0),
        "조문이 빈 비문맥 법령이 caps 에서 성공함: {} {:?}",
        o.stdout,
        o.stderr
    );
    assert_eq!(
        std::fs::read_to_string(lean.join("Caps.lean")).unwrap(),
        "옛 한도\n",
        "빈 articles 입력에서 기존 Caps.lean 을 지움"
    );
}

/// 6. `fine_text` 의 `all` 누락·`paras` 여분 원소·잘못된 항 번호를 거부한다.
#[test]
fn issue897_6_fine_text_shape_validated() {
    let law = |ft: serde_json::Value, paras: serde_json::Value| {
        json!({
            "id": "C", "name": "골격법", "kind": "법률", "context": true,
            "articles": [{"code": 20000, "title": "과태료", "text": "", "deleted": false,
                "paras": paras,
                "fine_text": ft}],
            "annexes": []
        })
    };
    let normal_paras = json!([{"no": 1, "text": "", "deleted": false, "items": []}]);
    for (what, ft) in [
        (
            "all 누락",
            json!({"paras": [[1, "100만원 이하의 과태료를 부과한다."]]}),
        ),
        (
            "paras 여분 원소",
            json!({"all": "100만원 이하의 과태료를 부과한다.", "paras": [[1, "본문", "여분"]]}),
        ),
    ] {
        let j = law(ft, normal_paras.clone());
        assert!(
            catch_unwind(AssertUnwindSafe(|| Law::from_value(&j))).is_err(),
            "fine_text {what} 를 검사 없이 받아들임"
        );
    }
    for (what, ft) in [
        (
            "항 번호 음수",
            json!({"all": "100만원 이하의 과태료를 부과한다.", "paras": [[-1, "본문"]]}),
        ),
        (
            "의사 항 없는 0",
            json!({"all": "100만원 이하의 과태료를 부과한다.", "paras": [[0, "본문"]]}),
        ),
    ] {
        let j = law(ft, normal_paras.clone());
        let l = Law::from_value(&j);
        assert!(
            l.articles[0].fine_text.as_ref().unwrap().1.is_empty(),
            "fine_text {what} 가 스킵되지 않고 적재됨"
        );
    }
    // 의사 항(no 0, 빈 본문, 호 있음)이 있는 조의 [0, 본문] 은 허용한다.
    let pseudo_paras = json!([{"no": 0, "text": "", "deleted": false,
        "items": [{"no": 1000, "text": "1. 100만원 이하의 과태료를 부과한다.", "subs": []}]}]);
    let j = law(
        json!({"all": "1. 100만원 이하의 과태료를 부과한다.", "paras": [[0, "1. 100만원 이하의 과태료를 부과한다."]]}),
        pseudo_paras,
    );
    assert!(
        catch_unwind(AssertUnwindSafe(|| Law::from_value(&j))).is_ok(),
        "정상 의사 항 fine_text 거부"
    );
}

// ---------------------------------------------------------------- 7. read_laws·Frac·call

/// 7. `id` 없고 `err: null` 인 법령 dict 가 래퍼로 오인돼 조용히 건너뛰어지지 않는다.
#[test]
fn issue897_7_law_without_id_and_null_err_is_not_wrapper() {
    let d = tmpdir("noid");
    let p = d.join("laws.jsonl");
    let good = json!({
        "id": "G", "name": "정상법", "kind": "법률", "context": false,
        "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적) 목적을 정한다.", "paras": []}],
        "annexes": []
    });
    let bad = json!({
        "name": "아이디없는법", "kind": "법률", "context": false, "err": null,
        "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적) 목적을 정한다.", "paras": []}],
        "annexes": []
    });
    write(&p, &format!("{good}\n{bad}\n"));
    let o = run(&["fines", "--laws", p.to_str().unwrap()], "");
    assert_ne!(
        o.code,
        Some(0),
        "id 없는 법령 dict 가 조용히 건너뛰어져 성공함: {} {:?}",
        o.stdout,
        o.stderr
    );
}

/// 7. 비정규 구간 이중 반올림: 최소 비정규수의 절반보다 조금 큰 값이 0 이 되지 않는다.
#[test]
fn issue897_7_subnormal_to_f64_single_rounding() {
    let n = (BigInt::one() << 55usize) + 1;
    let d = BigInt::one() << 1130usize;
    let f = Frac::new(n, d);
    let v = f.to_f64();
    assert_eq!(v.to_bits(), 1, "2^-1075 + 2^-1130 이 0.0 이 됨: {v}");
    // 정확한 반올림(짝수 쪽): 1.5 * 2^-1074 → 2 ulp, 0.5 * 2^-1074 → 0.
    let tie_up = Frac::new(bi(3), BigInt::one() << 1075usize).to_f64();
    assert_eq!(tie_up.to_bits(), 2, "1.5 ulp 짝수 반올림: {tie_up}");
    let tie_zero = Frac::new(BigInt::one(), BigInt::one() << 1075usize).to_f64();
    assert_eq!(tie_zero.to_bits(), 0, "0.5 ulp 짝수 반올림: {tie_zero}");
}

/// 7. 지수 앞자리 0 이 값 상한 판정을 막지 않는다.
#[test]
fn issue897_7_frac_parse_exponent_leading_zeros() {
    assert_eq!(
        Frac::parse("1e00000001"),
        Some(Frac::from_i64(10)),
        "1e00000001 이 거부됨"
    );
    let p100000 = Frac::int(num_traits::pow(BigInt::from(10), 100_000usize));
    assert_eq!(
        Frac::parse("1e00000100000"),
        Some(p100000),
        "상한과 같은 지수가 거부됨"
    );
    assert!(
        Frac::parse("1e000100001").is_none(),
        "상한을 넘는 지수가 통과함"
    );
}

/// 7. `call` 은 입력이 열려 있어도 줄마다 응답을 내보낸다(스트리밍 교착 없음).
#[test]
fn issue897_7_call_streams_before_eof() {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::mpsc;
    use std::time::Duration;
    let mut c = Command::new(bin())
        .args(["call", "--jobs", "1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = c.stdin.take().unwrap();
    let stdout = c.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let t = std::thread::spawn(move || {
        let mut rd = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            match rd.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            }
        }
    });
    stdin
        .write_all("{\"fn\":\"karith.krw\",\"args\":[\"1만\"]}\n".as_bytes())
        .unwrap();
    stdin.flush().unwrap();
    let first = match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(l) => l,
        Err(_) => {
            let _ = c.kill();
            let _ = c.wait();
            let _ = t.join();
            panic!("입력을 닫기 전에는 첫 응답이 나오지 않음(스트리밍 교착)");
        }
    };
    assert!(first.starts_with("{\"ok\""), "첫 응답: {first:?}");
    stdin
        .write_all("{\"fn\":\"karith.krw\",\"args\":[\"2만\"]}\n".as_bytes())
        .unwrap();
    stdin.flush().unwrap();
    let second = match rx.recv_timeout(Duration::from_secs(5)) {
        Ok(l) => l,
        Err(_) => {
            let _ = c.kill();
            let _ = c.wait();
            let _ = t.join();
            panic!("둘째 줄도 입력을 닫기 전에는 응답이 나오지 않음");
        }
    };
    assert!(second.starts_with("{\"ok\""), "둘째 응답: {second:?}");
    drop(stdin);
    let st = c.wait().unwrap();
    let _ = t.join();
    assert!(st.success(), "종료 코드: {st:?}");
}

// ---------------------------------------------------------------- 8. #754 잔여

/// 8. `level_of` 의 종류 코드(유니코드 10진 숫자)·이름 접미사 앞뒤 공백 경계.
#[test]
fn issue897_8_level_of_code_and_name_suffix_boundaries() {
    assert_eq!(
        laws::level_of(Some("C０００１"), "서울특별시 조례"),
        6,
        "전각 숫자 코드는 원문 C0001 이 아니라 조례(5)가 아님 (#20 생산자 계산)"
    );
    assert_eq!(laws::level_of(Some("C０００２"), "서울특별시 규칙"), 6);
    assert_eq!(
        laws::level_of(None, "시험법 시행령 "),
        2,
        "끝 공백 때문에 시행령이 아님"
    );
    assert_eq!(laws::level_of(Some(""), "시험법 시행규칙\n"), 3);
    assert_eq!(laws::level_of(Some(" 법률 "), "민법"), 1);
}

/// 8. `row_text` 가 여러 줄에 걸친 칸을 공백으로 이어 붙인다.
#[test]
fn issue897_8_row_text_joins_multiline_cell_with_space() {
    let t = "│ 1 │ 신고를 │ 100 │\n│   │ 하지 않은 자 │     │\n";
    let tl = Lines::new(t);
    let pos = t.find("신고를").unwrap();
    let row = kfine::row_text(&tl, pos);
    assert!(
        row.contains("신고를 하지 않은 자"),
        "여러 줄 칸이 공백 없이 붙음: {row:?}"
    );
}

/// 8. `values` 기준 이름 대조가 한 글자 기준명을 긴 이름 끝에서 오인하지 않는다.
#[test]
fn issue897_8_values_short_base_not_misread() {
    let r = kcap::values("율의 100분의 20", "비율", &[], None).unwrap();
    assert_eq!(
        r,
        Err("baseMismatch"),
        "한 글자 기준명 율이 비율 끝에서 통과함"
    );
    let r = kcap::values("금액의 100분의 20", "기준금액", &[], None).unwrap();
    assert!(r.is_ok(), "기존 두 글자 접미사 일치를 깨뜨림: {r:?}");
}
