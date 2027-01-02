//! 이슈 #910: klaw-num LbRe 재스캔·karith 재귀 상한 회귀 시험.

use klaw_num::karith;
use klaw_num::kfine;
use klaw_num::pyre::LbRe;
use std::time::{Duration, Instant};

#[test]
fn amounts_do_not_rescan_suffix_for_every_digit_position() {
    let long = "1 ".repeat(40_000);
    let t = Instant::now();
    assert!(kfine::amounts(&long).is_empty());
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "amounts too slow: {:?}",
        t.elapsed()
    );

    // 뒤보기가 연속으로 실패하는 긴 숫자열 + `원`: 자리마다 접미사를 다시 훑으면 이차 시간이 된다.
    // 앞 글자가 `.`·숫자인 자리는 금액 시작이 될 수 없으므로 결과는 비어 있다.
    let long_won = format!(".{}원", "1".repeat(40_000));
    let t = Instant::now();
    assert!(kfine::amounts(&long_won).is_empty());
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "amounts with 원 too slow: {:?}",
        t.elapsed()
    );

    // LbRe 직접: 뒤보기 연속 실패 자리마다 접미사를 다시 훑지 않는다.
    let lb = LbRe::new(r"[.\d]", true, r"\d+원");
    let long_lb = format!("0.{}원", "1".repeat(40_000));
    let t = Instant::now();
    assert!(lb.finditer(&long_lb).is_empty());
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "LbRe rescan too slow: {:?}",
        t.elapsed()
    );

    // `원` 이 있는 정상 입력은 그대로 읽는다.
    let got = kfine::amounts("과태료는 100원 입니다");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, 100.into());
    assert_eq!((got[0].1, got[0].2), (5, 9));
}

#[test]
fn karith_parser_rejects_deep_nesting_without_stack_overflow() {
    let deep = format!("{}1+1{}", "[".repeat(20_000), "]".repeat(20_000));
    let (e, why) = karith::parse_expr(&deep, &[], false);
    assert!(e.is_none());
    assert_eq!(why.as_deref(), Some("depth"));

    let neg = format!("{}1", "- ".repeat(1000));
    let (e, why) = karith::parse_expr(&neg, &[], false);
    assert!(e.is_none());
    assert_eq!(why.as_deref(), Some("depth"));

    let flat = format!("{}1", "1+".repeat(1000));
    let (e, why) = karith::parse_expr(&flat, &[], false);
    assert!(e.is_none());
    assert_eq!(why.as_deref(), Some("depth"));

    let (e, why) = karith::parse_expr("1+2*3", &[], false);
    assert!(e.is_some(), "why={why:?}");
}

#[test]
fn phrases_skip_without_required_literals_and_handle_long_tokens() {
    let long_no_literals = "가".repeat(50_000);
    let t = Instant::now();
    assert!(karith::phrases(&long_no_literals, &[]).is_empty());
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "phrases gate missing: {:?}",
        t.elapsed()
    );

    let ok = format!("{}에 5원을 곱한 금액", "가".repeat(20_000));
    let ps = karith::phrases(&ok, &[]);
    assert_eq!(ps.len(), 1);
}

/// 길이 0 일치는 한 번만 나온다: 검색이 건너뛴 자리 뒤의 빈 일치도 중복되지 않는다.
#[test]
fn lbre_empty_match_is_not_duplicated() {
    // 빈 본문은 모든 자리에서 길이 0 으로 맞는다. 뒤보기(a 뒤) 통과 자리는 끝뿐이다.
    let r = LbRe::new("a", false, "");
    let spans: Vec<(usize, usize)> = r
        .finditer(" a")
        .iter()
        .map(|c| (c.start(), c.end()))
        .collect();
    assert_eq!(spans, vec![(2, 2)]);
}

/// 참조 복제 지수 폭주: 깊이는 얕아도 노드 수 상한에서 거부된다.
#[test]
fn karith_ref_duplication_is_node_bounded() {
    let mut exprs: Vec<karith::Parsed> = Vec::new();
    exprs.push(karith::parse_expr("1+1", &exprs, false));
    assert!(exprs[0].0.is_some());
    let t = Instant::now();
    let mut rejected = None;
    for k in 1..32usize {
        let src = format!("⟦E{}⟧+⟦E{}⟧", k - 1, k - 1);
        let p = karith::parse_expr(&src, &exprs, false);
        if p.0.is_none() {
            rejected = Some(p.1.clone());
            break;
        }
        exprs.push(p);
    }
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "ref duplication too slow: {:?}",
        t.elapsed()
    );
    // 상한을 넘는 단계에서 거부되고, 그 앞 단계는 정상이다.
    assert!(exprs.len() > 5 && exprs.len() < 32, "exprs {}", exprs.len());
    assert_eq!(rejected, Some(Some("depth".to_string())));
}
