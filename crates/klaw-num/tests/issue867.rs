//! 이슈 #867 재현 시험: `rust/klaw-num` 후속 경계(한도 하한·같은 호칭·호의N·단서·기준금액 상한·
//! 금액 표기·인용 해소·표 단위·배수·깨진 토큰·입력 위치·문맥 전용 입력·call UTF-8·비정규수).
//! 고치기 전에는 실패해야 한다.
//!
//! 각 시험 이름의 번호는 이슈 본문의 절을 가리킨다.

use klaw_num::frac::Frac;
use klaw_num::karith::{self, E};
use klaw_num::kcap::{self, CapsCache};
use klaw_num::kfine::{self, Kind};
use klaw_num::laws::{self, Annex, Article, Item, Law, Para, INVALID_CODE};
use num_bigint::BigInt;
use num_traits::One;
use serde_json::json;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process::{Command, Stdio};

fn bi(v: i64) -> BigInt {
    BigInt::from(v)
}

fn tmpdir(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("klaw-num-867-{}-{}", std::process::id(), tag));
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

fn run_bytes(args: &[&str], stdin: &[u8]) -> Out {
    use std::io::Write;
    let mut c = Command::new(bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.as_mut().unwrap().write_all(stdin).unwrap();
    let o = c.wait_with_output().unwrap();
    Out {
        code: o.status.code(),
        stdout: String::from_utf8_lossy(&o.stdout).to_string(),
        stderr: String::from_utf8_lossy(&o.stderr).to_string(),
    }
}

fn run(args: &[&str], stdin: &str) -> Out {
    run_bytes(args, stdin.as_bytes())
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

fn pct(n: &str) -> Frac {
    Frac::parse(n).unwrap().div(&Frac::from_i64(100))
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

// ---------------------------------------------------------------- 1. 한도 하한·빈 구간

/// 1.1 `obj_rx` 경로가 하한을 버리지 않고, 하한 미달 값을 위반으로 본다.
#[test]
fn issue867_1_obj_rx_keeps_lower_bound() {
    let obj = "요율은 100분의 10 이상 100분의 20 이하의 범위에서 대통령령으로 정하는 바에 따라 요율을 부과한다";
    let caps = kcap::caps_named(obj, "요율", &mut CapsCache);
    assert_eq!(caps.len(), 1, "{:?}", caps);
    assert_eq!(
        caps[0].bounds.len(),
        2,
        "하한이 사라짐: {:?}",
        caps[0].bounds
    );
    assert_eq!(caps[0].bounds[0], (false, false, pct("10")));
    assert_eq!(caps[0].bounds[1], (true, false, pct("20")));

    let parent = fine_law(
        "P",
        "시험법",
        "법률",
        false,
        vec![Article {
            code: 3000,
            title: "요율".into(),
            text: Some(format!("제3조(요율) {obj}")),
            ..Default::default()
        }],
    );
    let dec = fine_law(
        "D",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 2000,
            title: "요율".into(),
            text: Some("제2조(요율) 법 제3조에 따른 요율은 100분의 5로 한다.".into()),
            ..Default::default()
        }],
    );
    let (pairs, why) = kcap::scan(&[parent, dec], 1).unwrap();
    assert!(
        pairs.iter().any(|p| !p.upper && !p.ok),
        "하한 미달 값이 통과함: pairs={:?} why={:?}",
        pairs
            .iter()
            .map(|p| (p.upper, p.ok, p.cap.to_str()))
            .collect::<Vec<_>>(),
        why
    );
    assert!(pairs.iter().any(|p| p.upper && p.ok), "{:?}", why);
}

/// 1.2 `lo_rx` 꼬리의 `으로서`·`하는` 을 하한으로 잡고, 등호+엄격 경계의 빈 구간은 한도가 아니다.
#[test]
fn issue867_1_lo_tails_and_empty_strict_range() {
    let a = kcap::caps_for(
        "기준은 100분의 10 이상으로서 100분의 20 이하의 범위에서 대통령령으로 정하는 기준",
        "기준",
        &mut CapsCache,
    );
    assert_eq!(a.len(), 1, "{:?}", a);
    assert_eq!(
        a[0].bounds.len(),
        2,
        "이상으로서 하한이 사라짐: {:?}",
        a[0].bounds
    );
    assert_eq!(a[0].bounds[0], (false, false, pct("10")));
    assert_eq!(a[0].bounds[1], (true, false, pct("20")));

    let b = kcap::caps_for(
        "기준은 100분의 10을 초과하는 100분의 20 이하의 범위에서 대통령령으로 정하는 기준",
        "기준",
        &mut CapsCache,
    );
    assert_eq!(b.len(), 1, "{:?}", b);
    assert_eq!(
        b[0].bounds.len(),
        2,
        "초과하는 하한이 사라짐: {:?}",
        b[0].bounds
    );
    assert_eq!(b[0].bounds[0], (false, true, pct("10")));
    assert_eq!(b[0].bounds[1], (true, false, pct("20")));

    let empty = kcap::caps_for(
        "기준은 100분의 10을 초과하고 100분의 10 미만의 범위에서 대통령령으로 정하는 기준",
        "기준",
        &mut CapsCache,
    );
    assert!(empty.is_empty(), "빈 구간이 한도로 통과함: {:?}", empty);
    let empty_named = kcap::caps_named(
        "기준은 100분의 10을 초과하고 100분의 10 미만의 범위에서 대통령령으로 정한다.",
        "기준",
        &mut CapsCache,
    );
    assert!(
        empty_named.is_empty(),
        "빈 구간이 한도로 통과함: {:?}",
        empty_named
    );
}

// ---------------------------------------------------------------- 2. 같은 호칭·복수 조

/// 2.1 `같은 호칭`·`같은 조항`·`같은 항목` 을 위치 참조로 오인하지 않는다.
#[test]
fn issue867_2_same_rx_word_boundary() {
    for word in ["같은 호칭으로", "같은 조항에서", "같은 항목에서"] {
        let text = format!(
            "법 제2조에서 “대통령령으로 정하는 기준”이란 100분의 10을 말한다. \
             {word} “대통령령으로 정하는 비율”이란 100분의 5를 말한다."
        );
        let defs = kcap::definitions(&text);
        assert_eq!(defs.len(), 2, "{word}: {:?}", defs);
        assert_eq!(
            defs[1].1, None,
            "{word}: 앞 참조 위치를 이어받음: {:?}",
            defs[1]
        );
        assert_eq!(defs[1].3, Some("noLawRef"), "{word}: {:?}", defs[1]);
    }
}

/// 2.2 `법 제5조 및 제6조` 를 두 위치로 모두 해소하고, assign형도 잡는다.
#[test]
fn issue867_2_multiple_articles_in_citation() {
    let defs = kcap::definitions(
        "법 제5조 및 제6조에서 “대통령령으로 정하는 기준”이란 100분의 10을 말한다.",
    );
    assert_eq!(defs.len(), 2, "{:?}", defs);
    assert_eq!(defs[0].1, Some((5000, 0, 0)), "{:?}", defs);
    assert_eq!(defs[1].1, Some((6000, 0, 0)), "{:?}", defs);
    assert!(defs.iter().all(|d| d.3.is_none()), "{:?}", defs);

    let xs = kcap::assignments("법 제5조 및 제6조에 따른 기준은 100분의 10으로 한다.");
    assert_eq!(xs.len(), 2, "{:?}", xs);
    assert_eq!(xs[0].1, (5000, 0, 0), "{:?}", xs);
    assert_eq!(xs[1].1, (6000, 0, 0), "{:?}", xs);
    assert_eq!(xs[0].0, "기준");
    assert_eq!(xs[1].0, "기준");

    // 한도가 제6조에만 있어도 정의형·assign형 모두 짝을 만든다.
    let parent = fine_law(
        "P",
        "시험법",
        "법률",
        false,
        vec![
            Article {
                code: 5000,
                title: "기준".into(),
                text: Some("제5조(기준) 다른 사항을 정한다.".into()),
                ..Default::default()
            },
            Article {
                code: 6000,
                title: "기준".into(),
                text: Some(
                    "제6조(기준) 기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준으로 한다.".into(),
                ),
                ..Default::default()
            },
        ],
    );
    let dec = fine_law(
        "D",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 2000,
            title: "기준".into(),
            text: Some(
                "제2조(기준) 법 제5조 및 제6조에서 “대통령령으로 정하는 기준”이란 100분의 30을 말한다.".into(),
            ),
            ..Default::default()
        }],
    );
    let (pairs, why) = kcap::scan(&[parent, dec], 1).unwrap();
    assert!(
        pairs.iter().any(|p| p.law_loc == "제6조" && !p.ok),
        "제6조 한도가 검사되지 않음: pairs={:?} why={:?}",
        pairs.iter().map(|p| (&p.law_loc, p.ok)).collect::<Vec<_>>(),
        why
    );

    let parent2 = fine_law(
        "P2",
        "시험법",
        "법률",
        false,
        vec![
            Article {
                code: 5000,
                title: "기준".into(),
                text: Some("제5조(기준) 다른 사항을 정한다.".into()),
                ..Default::default()
            },
            Article {
                code: 6000,
                title: "기준".into(),
                text: Some(
                    "제6조(기준) 기준은 100분의 20 이하의 범위에서 대통령령으로 정한다.".into(),
                ),
                ..Default::default()
            },
        ],
    );
    let dec2 = fine_law(
        "D2",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 2000,
            title: "기준".into(),
            text: Some("제2조(기준) 법 제5조 및 제6조에 따른 기준은 100분의 30으로 한다.".into()),
            ..Default::default()
        }],
    );
    let (pairs2, why2) = kcap::scan(&[parent2, dec2], 1).unwrap();
    assert!(
        pairs2.iter().any(|p| p.law_loc == "제6조" && !p.ok),
        "assign형 복수 조가 잡히지 않음: pairs={:?} why={:?}",
        pairs2
            .iter()
            .map(|p| (&p.law_loc, p.ok))
            .collect::<Vec<_>>(),
        why2
    );
}

// ---------------------------------------------------------------- 3. assign·호의N·단서·기준 이름·경계

/// 3.1 assign 값에 소수점이 있어도 잡힌다.
#[test]
fn issue867_3_assign_decimal_value() {
    let xs = kcap::assignments("법 제5조에 따른 기준은 100분의 10.5로 한다.");
    assert_eq!(xs.len(), 1, "{:?}", xs);
    assert!(xs[0].2.contains("10.5"), "{:?}", xs[0]);
    let v = kcap::values(&xs[0].2, "", &[], None).unwrap();
    assert!(v.is_ok(), "{:?}", v);
}

/// 3.2 호의N(제2호의2)이 kids 에서 빠지거나 kids 전체를 비우지 않는다.
#[test]
fn issue867_3_item_sub_branch_in_kids_and_pair_items() {
    // (a) 정의형 자식 호 목록: 호의2 가 있으면 예전에는 kids 자체가 비었다(noItems).
    let parent = fine_law(
        "P",
        "시험법",
        "법률",
        false,
        vec![Article {
            code: 3000,
            title: "기준".into(),
            text: Some(
                "제3조(기준) 기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준으로 한다."
                    .into(),
            ),
            paras: vec![Para {
                no: 0,
                text: String::new(),
                items: vec![
                    Item {
                        no: 1000,
                        text: "1. 소형: 100분의 5".into(),
                        ..Default::default()
                    },
                    Item {
                        no: 2002,
                        text: "2의2. 중형: 100분의 30".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }],
    );
    let dec = fine_law(
        "D",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 2000,
            title: "기준".into(),
            text: Some(
                "제2조(기준) 법 제3조에서 “대통령령으로 정하는 기준”이란 다음 각 호의 구분에 따른 기준을 말한다."
                    .into(),
            ),
            paras: vec![Para {
                no: 0,
                text: String::new(),
                items: vec![
                    Item { no: 1000, text: "1. 소형: 100분의 5".into(), ..Default::default() },
                    Item { no: 2002, text: "2의2. 중형: 100분의 30".into(), ..Default::default() },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }],
    );
    let (pairs, why) = kcap::scan(&[parent, dec], 1).unwrap();
    assert_eq!(
        pairs.len(),
        2,
        "호의2 가 kids 에서 빠짐: pairs={:?} why={:?}",
        pairs
            .iter()
            .map(|p| (p.val.to_str(), p.ok))
            .collect::<Vec<_>>(),
        why
    );
    assert!(
        pairs.iter().any(|p| !p.ok && p.val == pct("30")),
        "제2호의2 상한 초과가 검사되지 않음: {:?}",
        pairs
            .iter()
            .map(|p| (p.val.to_str(), p.ok))
            .collect::<Vec<_>>()
    );

    // (b) item_caps→pair_items 경로: 제2호의2 가 pitems/kids 필터에서 빠지지 않는다.
    let parent2 = fine_law(
        "P2",
        "시험법",
        "법률",
        false,
        vec![Article {
            code: 3000,
            title: "기준".into(),
            text: Some(
                "제3조(기준) 다음 각 호의 어느 하나에서 정한 범위에서 대통령령으로 정하는 기준"
                    .into(),
            ),
            paras: vec![Para {
                no: 0,
                text: String::new(),
                items: vec![
                    Item {
                        no: 1000,
                        text: "1. 소형: 1억원부터 5억원까지".into(),
                        ..Default::default()
                    },
                    Item {
                        no: 2002,
                        text: "2의2. 중형: 1억원부터 6억원까지".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }],
    );
    let dec2 = fine_law(
        "D2",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 2000,
            title: "기준".into(),
            text: Some(
                "제2조(기준) 법 제3조에서 “대통령령으로 정하는 기준”이란 다음 각 호의 구분에 따른 기준을 말한다."
                    .into(),
            ),
            paras: vec![Para {
                no: 0,
                text: String::new(),
                items: vec![
                    Item { no: 1000, text: "1. 소형: 3억원".into(), ..Default::default() },
                    Item { no: 2002, text: "2의2. 중형: 10억원".into(), ..Default::default() },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }],
    );
    let (pairs2, why2) = kcap::scan(&[parent2, dec2], 1).unwrap();
    assert_eq!(
        pairs2.len(),
        4,
        "pair_items 가 호의2 를 제외함(경계 두 개 × 호 두 개): pairs={:?} why={:?}",
        pairs2
            .iter()
            .map(|p| (&p.law_loc, p.ok, p.val.to_str()))
            .collect::<Vec<_>>(),
        why2
    );
    assert!(
        pairs2.iter().any(|p| p.law_loc.contains("2호의2") && !p.ok),
        "제2호의2 상한 초과가 검사되지 않음: {:?}",
        pairs2
            .iter()
            .map(|p| (&p.law_loc, p.ok))
            .collect::<Vec<_>>()
    );
}

/// 3.3 assign 경로도 단서(`다만`) 예외 사유를 남긴다.
#[test]
fn issue867_3_assign_keeps_proviso_note() {
    let parent = fine_law(
        "P",
        "시험법",
        "법률",
        false,
        vec![Article {
            code: 3000,
            title: "기준".into(),
            text: Some(
                "제3조(기준) 기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준으로 한다."
                    .into(),
            ),
            ..Default::default()
        }],
    );
    let dec = fine_law(
        "D",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 2000,
            title: "기준".into(),
            text: Some(
                "제2조(기준) 법 제3조에 따른 기준은 다음 각 호의 구분에 따른 기준으로 한다.".into(),
            ),
            paras: vec![Para {
                no: 0,
                text: String::new(),
                items: vec![Item {
                    no: 1000,
                    text: "1. 소형: 100분의 5 다만, 예외적인 경우에는 그러하지 아니하다.".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }],
    );
    let (pairs, why) = kcap::scan(&[parent, dec], 1).unwrap();
    assert_eq!(pairs.len(), 1, "pairs={} why={:?}", pairs.len(), why);
    assert!(
        why.iter().any(|(k, _)| k == "proviso"),
        "assign 경로가 단서 사유를 버림: {why:?}"
    );
}

/// 3.4 기준 이름 검사가 낱말 경계를 본다.
#[test]
fn issue867_3_values_base_word_boundary() {
    let r = kcap::values("기준의 100분의 10", "상한기준의", &[], None).unwrap();
    assert_eq!(
        r,
        Err("baseMismatch"),
        "접미사 일치가 상한기준의를 기준으로 받아들임"
    );
    let ok = kcap::values("기준의 100분의 10", "상한 기준의", &[], None).unwrap();
    assert!(ok.is_ok(), "낱말 경계인 진짜 기준이 거절됨: {:?}", ok);
    assert!(kcap::values("금액의 100분의 20", "기준금액", &[], None)
        .unwrap()
        .is_ok());
}

/// 3.5 caps_for 이름 뒤 경계에 `인`·닫는따옴표·`만`·`부터` 가 있다.
#[test]
fn issue867_3_caps_for_name_boundary_chars() {
    for text in [
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준인 경우에는 적용한다.",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준만 적용한다.",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준부터 적용한다.",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준”을 말한다.",
    ] {
        let caps = kcap::caps_for(text, "기준", &mut CapsCache);
        assert_eq!(
            caps.len(),
            1,
            "이름 경계에서 한도를 놓침: {text} -> {:?}",
            caps
        );
    }
}

// ---------------------------------------------------------------- 4. fine_caps 기준금액·이내·까지

/// 4.1 기준금액 이하를 상한으로 모으지 않고, `이내의 과태료`·`까지의 과태료` 를 잡는다.
#[test]
fn issue867_4_fine_caps_threshold_inaee_and_kkaji() {
    assert_eq!(
        kfine::fine_caps("매출액 100억원 이하인 사업자에게는 500만원 이하의 과태료를 부과한다."),
        vec![bi(5_000_000)],
        "기준금액 100억원이 상한으로 수집됨"
    );
    assert_eq!(
        kfine::fine_caps("매출액 100억원 이내인 사업자에게는 500만원 이하의 과태료를 부과한다."),
        vec![bi(5_000_000)],
        "기준금액 100억원이 상한으로 수집됨"
    );
    assert_eq!(
        kfine::fine_caps("100만원 이내의 과태료를 부과한다."),
        vec![bi(1_000_000)],
        "이내의 과태료 상한이 사라짐"
    );
    assert_eq!(
        kfine::law_caps("100만원 이내의 과태료를 부과한다."),
        vec![bi(1_000_000)],
        "이내의 과태료 상한이 사라짐"
    );
    assert_eq!(
        kfine::fine_caps("100만원까지의 과태료를 부과할 수 있다."),
        vec![bi(1_000_000)],
        "까지의 과태료 상한이 사라짐"
    );
    assert_eq!(
        kfine::sentence_fines("100만원까지의 과태료를 부과할 수 있다."),
        vec![bi(1_000_000)],
        "까지가 부과액을 삼킴"
    );
    let lf = kfine::local_fines("100만원까지의 과태료를 부과할 수 있다.", "과태료");
    assert!(
        lf.iter().any(|(v, _)| *v == bi(1_000_000)),
        "조례 경로에서 까지 부과액 소실: {:?}",
        lf
    );
}

// ---------------------------------------------------------------- 5. 금액 표기

/// 5.1 `천억원`·`백억원`·`십억원` 을 읽는다.
#[test]
fn issue867_5_amount_hundred_billion_units() {
    for (s, want) in [
        ("1천억원 이하의 과태료를 부과한다.", 100_000_000_000i64),
        ("1백억원 이하의 과태료를 부과한다.", 10_000_000_000i64),
        ("1십억원 이하의 과태료를 부과한다.", 1_000_000_000i64),
    ] {
        assert_eq!(kfine::amounts(s)[0].0, bi(want), "amounts: {s}");
        assert_eq!(kfine::fine_caps(s), vec![bi(want)], "fine_caps: {s}");
        assert_eq!(kfine::law_caps(s), vec![bi(want)], "law_caps: {s}");
    }
    assert_eq!(kfine::amounts("1천만원 이하의 과태료")[0].0, bi(10_000_000));
}

/// 5.2 글머리·범위 하이픈은 음수 부호가 아니고, 감액·음수는 계속 제외한다.
#[test]
fn issue867_5_hyphen_bullet_and_range() {
    let a: Vec<BigInt> = kfine::amounts("- 100만원 이하의 과태료를 부과한다.")
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert_eq!(a, vec![bi(1_000_000)], "글머리 하이픈이 음수로 오인됨");
    let a: Vec<BigInt> = kfine::amounts("50만원-100만원 이하의 과태료를 부과한다.")
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert_eq!(
        a,
        vec![bi(500_000), bi(1_000_000)],
        "범위 하이픈 뒤 상한이 음수로 오인됨"
    );
    let a: Vec<BigInt> = kfine::amounts("50만원 - 100만원 이하의 과태료를 부과한다.")
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert_eq!(
        a,
        vec![bi(500_000), bi(1_000_000)],
        "공백 있는 범위 하이픈 뒤 상한이 음수로 오인됨"
    );

    for t in [
        "-100원을 감액한다",
        "−100원을 감액한다",
        "－100원을 감액한다",
        "- 100원을 감액한다",
        "△ 100원",
        "−  100원",
        "－\t100원",
        "-100원",
    ] {
        assert!(
            kfine::amounts(t).is_empty(),
            "{t} -> {:?}",
            kfine::amounts(t)
        );
    }
}

/// 5.3 `원` 뒤에 다른 글자가 붙은 `100만원금` 을 금액으로 세지 않는다.
#[test]
fn issue867_5_won_followed_by_hangul_is_not_amount() {
    assert!(kfine::amounts("100만원금을 기준으로 과태료를 산정한다.").is_empty());
    assert!(kfine::sentence_fines("100만원금을 기준으로 과태료를 산정한다.").is_empty());
}

// ---------------------------------------------------------------- 6. 인용 해소

/// 6.1 `동법 제10조제1항` 을 모법 인용으로 잡고, 별표 행이 떨어지지 않는다.
#[test]
fn issue867_6_dongbeop_parent_citation_and_annex_row() {
    let xs = kfine::parent_cites_ex("동법 제10조제1항에 따른 과태료", &[10000]);
    assert_eq!(xs.len(), 1, "{:?}", xs);
    assert_eq!(xs[0].0, 10000);
    assert_eq!(xs[0].1, Some(vec![1]));
    assert!(!xs[0].2);
    assert_eq!(kfine::parent_codes("동법 제10조", &[10000]), vec![10000]);

    let parent = fine_law(
        "P",
        "시험법",
        "법률",
        false,
        vec![Article {
            code: 10000,
            title: "과태료".into(),
            text: Some("제10조(과태료)".into()),
            paras: vec![Para {
                no: 1,
                text: "① 100만원 이하의 과태료를 부과한다.".into(),
                ..Default::default()
            }],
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
                "제3조(부과기준) 동법 제10조제1항에 따른 과태료의 부과기준은 별표 1과 같다.".into(),
            ),
            ..Default::default()
        }],
    );
    dec.annexes = vec![Annex {
        kind: 1,
        code: 1000,
        title: "과태료의 부과기준".into(),
        text: "(단위: 만원)\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 동법 제10조제1항 위반 │ 300 │\n"
            .into(),
    }];
    let laws = [parent, dec];
    let ctx = kfine::Ctx::new(&laws);
    let mut memo = kfine::Memo::default();
    let recs: Vec<serde_json::Value> = kfine::law_fines(&ctx, &mut memo, 1)
        .iter()
        .map(|j| serde_json::from_str(&j.dump()).unwrap())
        .collect();
    assert_eq!(recs.len(), 1, "{:?}", recs);
    assert_eq!(recs[0]["cap"], json!(1_000_000));
    assert_eq!(recs[0]["src"], json!("annex-row"));
    assert_eq!(recs[0]["row_caps"], json!([1_000_000]));
    assert_eq!(recs[0]["para_fallback"], json!(false));
}

/// 6.2 약칭 정의가 붙은 첫 인용을 해소하고, 뒤의 `법 제N조` 를 모법이 아닌 약칭 법으로 읽는다.
#[test]
fn issue867_6_alias_definition_citation() {
    let other = fine_law(
        "O",
        "다른법",
        "법률",
        false,
        vec![Article {
            code: 10000,
            title: "과태료".into(),
            text: Some("제10조(과태료)".into()),
            paras: vec![Para {
                no: 1,
                text: "① 100만원 이하의 과태료를 부과한다.".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
    );
    let parent = fine_law(
        "P",
        "시험법",
        "법률",
        false,
        vec![Article {
            code: 10000,
            title: "과태료".into(),
            text: Some("제10조(과태료) 5000만원 이하의 과태료를 부과한다.".into()),
            ..Default::default()
        }],
    );
    let dec = fine_law(
        "D",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 2000,
            title: "과태료".into(),
            text: Some(
                "제2조(과태료) 「다른법」(이하 “법”이라 한다) 제10조제1항에 따른 과태료는 300만원으로 한다. \
                 법 제10조에 따른 과태료는 400만원으로 한다."
                    .into(),
            ),
            ..Default::default()
        }],
    );
    let laws = [other, parent, dec];
    let ctx = kfine::Ctx::new(&laws);
    let mut memo = kfine::Memo::default();
    let recs: Vec<serde_json::Value> = kfine::law_fines(&ctx, &mut memo, 2)
        .iter()
        .map(|j| serde_json::from_str(&j.dump()).unwrap())
        .collect();
    assert_eq!(recs.len(), 2, "{:?}", recs);
    for r in &recs {
        assert_eq!(
            r["cap"],
            json!(1_000_000),
            "약칭 인용이 모법 상한으로 풀림: {r:?}"
        );
    }
}

/// 6.3 `과태료 및 수수료는 각각 …` 의 절을 자르지 않아 금액을 잃지 않는다.
#[test]
fn issue867_6_fine_clause_and_fee_not_lost() {
    let got = kfine::local_fines(
        "과태료 및 수수료는 각각 100만원과 200만원으로 한다.",
        "과태료",
    );
    let vals: Vec<BigInt> = got.iter().map(|(v, _)| v.clone()).collect();
    assert!(vals.contains(&bi(1_000_000)), "과태료 금액 소실: {:?}", got);
    assert!(vals.contains(&bi(2_000_000)), "{:?}", got);
}

/// 6.4 조례 폴백에서 근거법 상한이 갈리면 ambiguous 로 표시한다.
#[test]
fn issue867_6_ordinance_basis_caps_differ_is_ambiguous() {
    let basis = fine_law(
        "B",
        "상한법",
        "법률",
        false,
        vec![
            Article {
                code: 10000,
                title: "과태료".into(),
                text: Some("제10조(과태료) 2,000만원 이하의 과태료를 부과한다.".into()),
                ..Default::default()
            },
            Article {
                code: 11000,
                title: "과태료".into(),
                text: Some(
                    "제11조(과태료) 제10조의 위반에 대하여 3,000만원 이하의 과태료를 부과한다."
                        .into(),
                ),
                ..Default::default()
            },
        ],
    );
    let ord = fine_law(
        "O",
        "시험 조례",
        "조례",
        false,
        vec![
            Article {
                code: 2000,
                title: "정의".into(),
                text: Some("제2조(정의) 「상한법」(이하 “법”이라 한다)에 따른다.".into()),
                ..Default::default()
            },
            Article {
                code: 3000,
                title: "과태료".into(),
                text: Some("제3조(과태료) 법 제10조에 따른 과태료는 500만원으로 한다.".into()),
                ..Default::default()
            },
        ],
    );
    let laws = [basis, ord];
    let ctx = kfine::Ctx::new(&laws);
    let mut memo = kfine::Memo::default();
    let recs: Vec<serde_json::Value> = kfine::law_fines(&ctx, &mut memo, 1)
        .iter()
        .map(|j| serde_json::from_str(&j.dump()).unwrap())
        .collect();
    assert_eq!(recs.len(), 1, "{:?}", recs);
    assert_eq!(recs[0]["cap"], json!(30_000_000), "{:?}", recs[0]);
    assert_eq!(
        recs[0]["ambiguous"],
        json!(true),
        "근거법 상한이 갈렸는데 ambiguous 가 아님: {:?}",
        recs[0]
    );
}

// ---------------------------------------------------------------- 7. 표 단위·배수

/// 7.1 `(단위: 억원)`·`십억원`·`백억원` 과 단위 선언 뒤 빈 줄을 처리한다.
#[test]
fn issue867_7_table_unit_eok_and_blank_line() {
    for (unit, want) in [
        ("억원", 500_000_000i64),
        ("십억원", 5_000_000_000i64),
        ("백억원", 50_000_000_000i64),
    ] {
        let t = format!("(단위: {unit})\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 위반 │ 5 │\n");
        assert_eq!(kfine::table_fines(&t), vec![bi(want)], "(단위: {unit})");
    }
    let blank = "(단위: 억원)\n\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 위반 │ 5 │\n";
    assert_eq!(
        kfine::table_fines(blank),
        vec![bi(500_000_000)],
        "단위 선언과 표 사이 빈 줄"
    );

    // 빈 줄은 표가 시작된 뒤에는 블록을 끝내므로 다음 표로 단위가 새지 않는다.
    let two = "(단위: 만원)\n│ 순번 │ 위반행위 │ 과태료 │\n│ 1 │ 위반 │ 5 │\n\n│ 순번 │ 위반행위 │ 과태료 │\n│ 2 │ 기타 │ 7 │\n";
    assert_eq!(kfine::table_fines(two), vec![bi(50_000)]);
}

/// 7.2 `5배의 과태료`·`5배를 초과하지 아니하는` 도 회피 과태료로 잡는다.
#[test]
fn issue867_7_evasion_times_forms() {
    let a = kfine::local_fines("징수를 면한 금액의 5배의 과태료를 부과한다.", "과태료");
    assert!(
        a.iter().any(|(v, k)| *v == bi(5) && *k == Kind::Evasion),
        "5배의 과태료 레코드 소실: {:?}",
        a
    );
    let b = kfine::local_fines(
        "징수를 면한 금액의 5배를 초과하지 아니하는 과태료를 부과한다.",
        "과태료",
    );
    assert!(
        b.iter().any(|(v, k)| *v == bi(5) && *k == Kind::Evasion),
        "5배를 초과하지 아니하는 레코드 소실: {:?}",
        b
    );
}

// ---------------------------------------------------------------- 8. karith 깨진 토큰

/// 8.1 깨진 숫자 토큰·절단된 식 참조는 변수로 승격되지 않는다.
#[test]
fn issue867_8_broken_tokens_are_not_variables() {
    for s in ["1.2.3+4", "1,2,3+4", "금액⟦E+1", "금액⟧+1"] {
        let (e, why) = karith::parse_expr(s, &[], false);
        assert!(e.is_none(), "{s} 가 변수로 성공함: {:?}", e);
        assert!(why.is_some(), "{s} 이유 없음");
    }
}

/// 8.2 `만원+1` 은 숫자 10000원 + 1 이다.
#[test]
fn issue867_8_unit_only_amount_is_number() {
    let (e, why) = karith::parse_expr("만원+1", &[], false);
    assert_eq!(why, None, "{:?}", why);
    assert_eq!(
        e,
        Some(E::Bin(
            "add",
            Box::new(E::Num(bi(10000), bi(1), "won")),
            Box::new(E::Num(bi(1), bi(1), ""))
        ))
    );
}

/// 8.3 `기준 금액의 백분의 20` 변수에 공백이 남고, `100원에 2를 곱한 금액` 의 100원은 숫자다.
#[test]
fn issue867_8_spaced_variable_and_numeric_left_operand() {
    let ps = karith::phrases("기준 금액의 백분의 20", &[]);
    assert_eq!(ps.len(), 1, "{:?}", ps.len());
    assert_eq!(
        ps[0].expr,
        E::Bin(
            "mul",
            Box::new(E::Var("기준 금액".into())),
            Box::new(E::Num(bi(1), bi(5), "rate"))
        ),
        "기준 이 사라짐"
    );
    let ps = karith::phrases("100원에 2를 곱한 금액", &[]);
    assert_eq!(ps.len(), 1, "{:?}", ps.len());
    assert_eq!(
        ps[0].expr,
        E::Bin(
            "mul",
            Box::new(E::Num(bi(100), bi(1), "won")),
            Box::new(E::Num(bi(2), bi(1), ""))
        ),
        "100원이 변수로 승격됨"
    );
}

/// 8.4 상자 안의 비`│` 내용 줄은 조용히 건너뛰지 않고 이유를 남긴다.
#[test]
fn issue867_8_box_non_bar_line_is_not_dropped_silently() {
    let bx = "┌───────────┐\n│ A = B + C │\n- D\n└───────────┘";
    let fs = karith::formulas(bx);
    assert_eq!(
        fs.len(),
        1,
        "{:?}",
        fs.iter().map(|f| &f.reason).collect::<Vec<_>>()
    );
    assert_eq!(
        fs[0].reason.as_deref(),
        Some("table"),
        "비│ 내용 줄을 버리고 식을 완전하게 냄: reason={:?}",
        fs.iter().map(|f| &f.reason).collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------- 9. 입력 위치·중복 호·문맥

/// 9.1 입력 위치 코드·번호의 범위를 검사하고, 해소 위치 인코딩도 0·음수를 접지 않는다.
#[test]
fn issue867_9_input_location_range_validation() {
    for bad in [-1i64, 0, 500] {
        let j = json!({
            "id": "X", "name": "시험법", "kind": "법률", "context": false,
            "articles": [{"code": bad, "title": "", "deleted": false, "text": "", "paras": []}],
            "annexes": []
        });
        let law = Law::from_value(&j);
        assert!(
            law.articles.is_empty(),
            "조 code {bad} 가 스킵되지 않고 적재됨"
        );
    }
    let para0_text = json!({
        "id": "X", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적)",
            "paras": [{"no": 0, "text": "본문", "deleted": false, "items": []}]}],
        "annexes": []
    });
    let law_p0 = Law::from_value(&para0_text);
    assert!(
        law_p0.articles[0].paras.is_empty(),
        "항 no 0(본문 있음)이 스킵되지 않고 적재됨"
    );
    let item0 = json!({
        "id": "X", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적)",
            "paras": [{"no": 1, "text": "", "deleted": false,
                "items": [{"no": 0, "text": "1. 내용", "subs": []}]}]}],
        "annexes": []
    });
    let law_i0 = Law::from_value(&item0);
    assert!(
        law_i0.articles[0].paras[0].items.is_empty(),
        "호 no 0 이 스킵되지 않고 적재됨"
    );
    // klaw-xml 의 의사 항(본문 없는 항 없이 바로 호): no 0 + 빈 text + items 는 허용한다.
    let pseudo = json!({
        "id": "X", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적)",
            "paras": [{"no": 0, "text": "", "deleted": false,
                "items": [{"no": 1000, "text": "1. 내용", "subs": []}]}]}],
        "annexes": []
    });
    let law = Law::from_value(&pseudo);
    assert_eq!(law.articles[0].paras.len(), 1);

    assert_eq!(laws::encode_branch(0, 0), INVALID_CODE);
    assert_eq!(kcap::loc("제0조").0, INVALID_CODE);
    assert_eq!(kcap::loc("제1조제0항").1, INVALID_CODE);
    assert_eq!(kcap::loc("제0조의1").0, INVALID_CODE);
}

/// 9.2 같은 항 안의 호 번호 중복을 기록하고, 그 호를 인용하면 ambiguous 로 표시한다.
#[test]
fn issue867_9_duplicate_item_number_marks_ambiguity() {
    let j = json!({
        "id": "P", "name": "시험법", "kind": "법률", "context": false,
        "articles": [{"code": 2000, "title": "기준", "deleted": false, "text": "제2조(기준)",
            "paras": [{"no": 1, "text": "", "deleted": false, "items": [
                {"no": 1000, "text": "1. 100분의 30 이하의 범위에서 대통령령으로 정하는 기준을 말한다.", "subs": []},
                {"no": 1000, "text": "1. 100분의 30 이하의 범위에서 대통령령으로 정하는 기준을 말한다.", "subs": []}
            ]}]}],
        "annexes": []
    });
    let parent = Law::from_value(&j);
    let dec = fine_law(
        "D",
        "시험법 시행령",
        "대통령령",
        false,
        vec![Article {
            code: 3000,
            title: "기준".into(),
            text: Some(
                "제3조(기준) 법 제2조제1항제1호에서 “대통령령으로 정하는 기준”이란 100분의 40을 말한다.".into(),
            ),
            ..Default::default()
        }],
    );
    let (pairs, why) = kcap::scan(&[parent, dec], 1).unwrap();
    assert!(
        pairs.is_empty(),
        "중복 호가 모호 표시 없이 짝으로 나감: pairs={:?}",
        pairs.iter().map(|p| (&p.law_loc, p.ok)).collect::<Vec<_>>()
    );
    assert!(
        why.iter().any(|(k, n)| k == "ambiguousCap" && *n >= 1),
        "중복 호 인용이 ambiguousCap 으로 표시되지 않음: {why:?}"
    );
}

/// 9.3 문맥 골격에서 본문 형이 틀리면(문자열이 아니면) 조용히 빠지지 않고 멈춘다.
#[test]
fn issue867_9_context_skeleton_validates_text_types_before_skip() {
    let para_bad = json!({
        "id": "C", "name": "골격법", "kind": "법률", "context": true,
        "articles": [{"code": 1000, "title": "", "deleted": false, "text": "",
            "paras": [{"no": 1, "text": 123, "deleted": false, "items": []}]}],
        "annexes": []
    });
    assert!(
        catch_unwind(AssertUnwindSafe(|| Law::from_value(&para_bad))).is_err(),
        "문맥 골격의 잘못된 항 text 형이 형 검사 전에 조를 통째로 빠뜨림"
    );
    let item_bad = json!({
        "id": "C", "name": "골격법", "kind": "법률", "context": true,
        "articles": [{"code": 1000, "title": "", "deleted": false, "text": "",
            "paras": [{"no": 1, "text": "", "deleted": false,
                "items": [{"no": 1000, "text": 123, "subs": []}]}]}],
        "annexes": []
    });
    assert!(
        catch_unwind(AssertUnwindSafe(|| Law::from_value(&item_bad))).is_err(),
        "문맥 골격의 잘못된 호 text 형이 조용히 빠짐"
    );
}

/// 9.4 모든 법령이 `context:true` 인 입력은 fines·caps 모두 오류로 멈춘다.
#[test]
fn issue867_9_context_only_input_is_error_and_keeps_caps_lean() {
    let d = tmpdir("ctxonly");
    let ctx = json!({
        "id": "C1", "name": "골격법", "kind": "법률", "context": true,
        "articles": [{"code": 1000, "title": "", "deleted": false, "text": "",
            "paras": [{"no": 1, "text": "", "deleted": false, "items": []}]}],
        "annexes": []
    });
    let f = d.join("laws.jsonl");
    write(&f, &format!("{ctx}\n"));
    let o = run(&["fines", "--laws", f.to_str().unwrap()], "");
    assert_eq!(
        o.code,
        Some(1),
        "context-only fines 가 성공으로 끝남: stdout={} stderr={:?}",
        o.stdout,
        o.stderr
    );
    assert!(o.stderr.contains("하나도"), "{:?}", o.stderr);

    let out = d.join("out");
    let lean = out.join("lean").join("KLawC");
    std::fs::create_dir_all(&lean).unwrap();
    write(&lean.join("Caps.lean"), "낡은 한도\n");
    let o = run(
        &[
            "caps",
            "--laws",
            f.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
        "",
    );
    assert_eq!(
        o.code,
        Some(1),
        "context-only caps 가 성공으로 끝남: stdout={} stderr={:?}",
        o.stdout,
        o.stderr
    );
    assert_eq!(
        std::fs::read_to_string(lean.join("Caps.lean")).unwrap(),
        "낡은 한도\n",
        "대상 법령이 없는데 기존 Caps.lean 을 삭제함"
    );
    assert!(
        !out.join("caps.jsonl").exists(),
        "대상 법령이 없는데 빈 caps.jsonl 을 씀"
    );
}

// ---------------------------------------------------------------- 10. call UTF-8·비정규수

/// 10.1 UTF-8 이 아닌 한 줄이 배치 전체를 무너뜨리지 않고 줄마다 오류로 답한다.
#[test]
fn issue867_10_call_invalid_utf8_line_is_isolated() {
    let ok1 = "{\"fn\":\"karith.sane\",\"args\":[\"가\"]}\n";
    let bad = b"{\"fn\":\"karith.sane\",\"args\":[\"\xff\"]}\n";
    let ok2 = "{\"fn\":\"karith.sane\",\"args\":[\"나\"]}\n";
    let mut input = Vec::new();
    input.extend_from_slice(ok1.as_bytes());
    input.extend_from_slice(bad);
    input.extend_from_slice(ok2.as_bytes());
    let o = run_bytes(&["call", "--jobs", "1"], &input);
    assert_eq!(
        o.code,
        Some(0),
        "잘못된 UTF-8 한 줄에 전체 배치가 붕괴함: stderr={:?}",
        o.stderr
    );
    let lines: Vec<&str> = o.stdout.lines().collect();
    assert_eq!(lines.len(), 3, "줄 대응이 깨짐: {}", o.stdout);
    let v0: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    let v1: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    let v2: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
    assert!(
        v0.get("ok").is_some() && v0.get("err").is_none(),
        "{}",
        lines[0]
    );
    assert!(v1.get("err").is_some(), "{}", lines[1]);
    assert!(
        v2.get("ok").is_some() && v2.get("err").is_none(),
        "{}",
        lines[2]
    );
}

/// 10.2 최소 비정규수 구간이 0 으로 떨어지지 않는다.
#[test]
fn issue867_10_frac_to_f64_subnormal() {
    let two1074 = BigInt::one() << 1074usize;
    let f = Frac::new(bi(1), two1074.clone());
    assert_eq!(
        f.to_f64(),
        f64::from_bits(1),
        "최소 비정규수가 0 으로 떨어짐"
    );
    assert_eq!(
        Frac::new(bi(3), two1074.clone()).to_f64(),
        f64::from_bits(3)
    );
    assert_eq!(
        Frac::new(bi(-1), two1074.clone()).to_f64(),
        -f64::from_bits(1)
    );

    let two1075 = BigInt::one() << 1075usize;
    assert_eq!(
        Frac::new(bi(1), two1075.clone()).to_f64(),
        0.0,
        "반올림 짝수 0"
    );
    assert_eq!(
        Frac::new(bi(3), two1075).to_f64(),
        f64::from_bits(2),
        "1.5 ulp 는 짝수 2 ulp"
    );

    assert_ne!(kcap::fmt("rate", &f), "0%", "극소 비율이 0% 로 나감");
}

// ---------------------------------------------------------------- 함께 확인

/// 11 `caps --out` 겹침 검사가 하드링크(같은 inode)를 잡는다.
#[cfg(unix)]
#[test]
fn issue867_caps_rejects_hardlink_overlap() {
    let d = tmpdir("hardlink");
    let laws_p = d.join("laws.jsonl");
    write(&laws_p, &sample_laws());
    let out = d.join("out");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::hard_link(&laws_p, out.join("caps.jsonl")).unwrap();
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
        "하드링크 겹침을 받아들임: stdout={} stderr={:?}",
        o.stdout,
        o.stderr
    );
    assert_eq!(
        std::fs::read_to_string(&laws_p).unwrap(),
        sample_laws(),
        "입력 법령 파일이 바뀜"
    );
}

/// 12 caps 두 산출물은 함께 바뀐다. 뒤 쓰기가 실패하면 새 Lean 만 남지 않는다.
#[cfg(unix)]
#[test]
fn issue867_caps_outputs_change_together() {
    use std::os::unix::fs::PermissionsExt;
    let d = tmpdir("capsatomic");
    let laws_p = d.join("laws.jsonl");
    write(&laws_p, &sample_laws());
    let out = d.join("out");
    let leandir = out.join("lean").join("KLawC");
    std::fs::create_dir_all(&leandir).unwrap();
    write(&leandir.join("Caps.lean"), "옛 lean\n");
    write(&out.join("caps.jsonl"), "옛 caps\n");
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o555)).unwrap();
    let o = run(
        &[
            "caps",
            "--laws",
            laws_p.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
        "",
    );
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        o.code,
        Some(1),
        "쓰기 실패인데 성공함: stdout={} stderr={:?}",
        o.stdout,
        o.stderr
    );
    assert_eq!(
        std::fs::read_to_string(leandir.join("Caps.lean")).unwrap(),
        "옛 lean\n",
        "caps.jsonl 쓰기 실패인데 Lean 만 새것으로 바뀜"
    );
    assert_eq!(
        std::fs::read_to_string(out.join("caps.jsonl")).unwrap(),
        "옛 caps\n"
    );
}

/// 13 법령 dict 의 `err` 부가 키는 래퍼의 오류가 아니라 메타데이터다.
#[test]
fn issue867_law_dict_err_key_is_metadata() {
    let d = tmpdir("errmeta");
    let p = d.join("laws.jsonl");
    let law = json!({
        "id": "L_ERR", "name": "시험법", "kind": "법률", "context": false, "err": "메타데이터",
        "articles": [{"code": 1000, "title": "목적", "deleted": false, "text": "제1조(목적) 목적을 정한다.", "paras": []}],
        "annexes": []
    });
    let wrapper = json!({"file": "bad.xml", "law": null, "err": "파싱 실패"});
    write(&p, &format!("{law}\n{wrapper}\n"));
    let ls = klaw_num::read_laws(p.to_str().unwrap());
    assert_eq!(
        ls.len(),
        1,
        "법령 dict 의 err 메타데이터 때문에 법령이 버려짐: len={}",
        ls.len()
    );
    assert_eq!(ls[0].id, "L_ERR");
}
