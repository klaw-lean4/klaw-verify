//! PR #871 판정 리뷰 비차단 5건 회귀 시험.
//! 고치기 전에는 실패해야 한다.

use klaw_num::karith;
use klaw_num::kcap::{self, CapsCache};
use klaw_num::kfine;
use num_bigint::BigInt;

fn bi(v: i64) -> BigInt {
    BigInt::from(v)
}

/// 비차단 1: 한도 채움 구간에 조 번호 숫자가 끼어도 한도를 놓치지 않고,
/// 다른 금액 문구는 여전히 삼키지 않는다.
#[test]
fn issue871_1_cap_gap_allows_article_number_but_not_another_amount() {
    let caps = kcap::caps_for(
        "기준은 100만원 이하의 범위에서 법 제5조에 따라 대통령령으로 정하는 기준",
        "기준",
        &mut CapsCache,
    );
    assert_eq!(caps.len(), 1, "조 번호가 낀 한도 문구를 놓침: {:?}", caps);

    // 앞 금액 문구가 뒤 금액 문구를 삼켜 한도로 잡으면 안 된다.
    let caps = kcap::caps_for(
        "기준은 100만원 이하의 범위에서 200만원 이하의 범위에서 대통령령으로 정하는 기준",
        "기준",
        &mut CapsCache,
    );
    assert!(
        caps.iter().all(|c| c
            .bounds
            .iter()
            .all(|b| b.2 != klaw_num::frac::Frac::from_i64(1_000_000))),
        "앞 금액 100만원이 뒤 문구를 삼켜 한도가 됨: {:?}",
        caps
    );
}

/// 비차단 2: 이름 뒤 `인`·`만`·`부터` 경계가 낱말 중간에서 통과하지 않는다.
#[test]
fn issue871_2_name_boundary_not_inside_word() {
    for text in [
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준인원",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준부분",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준만료",
    ] {
        let caps = kcap::caps_for(text, "기준", &mut CapsCache);
        assert!(
            caps.is_empty(),
            "낱말 중간 경계로 한도를 잡음: {text} -> {:?}",
            caps
        );
    }
    for text in [
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준인 경우에는 적용한다.",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준만 적용한다.",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준부터 적용한다.",
        "기준은 100분의 20 이하의 범위에서 대통령령으로 정하는 기준인으로 본다.",
    ] {
        let caps = kcap::caps_for(text, "기준", &mut CapsCache);
        assert_eq!(
            caps.len(),
            1,
            "정상 경계에서 한도를 놓침: {text} -> {:?}",
            caps
        );
    }
}

/// 비차단 3: `뿐`·`밖에`·`만큼` 꼬리 금액을 읽고, 글머리표 뒤 다른 절의
/// `삭제`를 음수 부호로 오인하지 않는다.
#[test]
fn issue871_3_won_tail_and_bullet_delete() {
    for t in [
        "100만원뿐인 과태료",
        "100만원밖에 부과하지 않는다",
        "100만원만큼 부과한다",
    ] {
        let a: Vec<BigInt> = kfine::amounts(t).into_iter().map(|x| x.0).collect();
        assert_eq!(a, vec![bi(1_000_000)], "정상 금액 꼬리를 놓침: {t}");
    }
    assert!(kfine::amounts("100만원금을 기준으로 한다.").is_empty());

    let a: Vec<BigInt> = kfine::amounts("- 100만원 이하: 제1호 규정을 삭제한 경우")
        .into_iter()
        .map(|x| x.0)
        .collect();
    assert_eq!(
        a,
        vec![bi(1_000_000)],
        "글머리표 뒤 삭제 절을 음수로 오인함"
    );
    // 감액 문맥의 음수는 계속 제외한다.
    assert!(kfine::amounts("- 100원을 감액한다").is_empty());
}

/// 비차단 4: 공백 섞인 구분선과 굵은 선 `┃` 상자를 표로 탈락시키지 않는다.
#[test]
fn issue871_4_box_spaced_rule_and_heavy_bar() {
    let bx = "┌───────────┐\n│ A = B + C │\n│ ─ ─ ─ ─ ─ │\n│ D = A + 1 │\n└───────────┘";
    let lines = karith::box_lines(bx).expect("공백 섞인 구분선 상자가 table 로 탈락함");
    assert!(lines.iter().any(|l| l.contains("A = B")), "{lines:?}");

    let bx = "┌───────────┐\n┃ A = B + C ┃\n┃ D = A + 1 ┃\n└───────────┘";
    let lines = karith::box_lines(bx).expect("┃ 상자가 table 로 탈락함");
    assert!(lines.iter().any(|l| l.contains("A = B")), "{lines:?}");

    let bx = "┌───────────┐\n│ A = B + C │\n┃━━━━━━━━━━━┃\n│ D = A + 1 │\n└───────────┘";
    assert!(
        karith::box_lines(bx).is_some(),
        "┃ 구분선 상자가 table 로 탈락함"
    );

    let bx = "┌───────────┐\n│ A = B + C │\n─ ─ ─ ─ ─ ─\n│ D = A + 1 │\n└───────────┘";
    assert!(
        karith::box_lines(bx).is_some(),
        "공백 섞인 구분선 상자가 table 로 탈락함"
    );

    // 칸이 갈린 상자는 여전히 표다.
    let bx = "┌───────────┐\n│ A │ B │\n└───────────┘";
    assert!(
        karith::box_lines(bx).is_none(),
        "칸 갈린 상자를 표로 보지 않음"
    );
}
