//! 이슈 #910: klaw-rec 입력 상한·자원 고갈 회귀 시험.

use klaw_rec::pyre::PyRe;
use std::time::{Duration, Instant};

/// 메모에 빈 목록을 넣고 `](h{i}h{i}e` + MEMOIZE 를 반복하면 예전에는 단계마다 목록이 두 배로
/// 복제되어 수백 바이트 피클이 2^40 잎을 할당하려다 OOM 으로 죽었다. 이제는 상한 오류로 멈춘다.
#[test]
fn memo_duplication_amplification_is_rejected_bounded() {
    let mut payload = vec![0x80, 4, b']', b'q', 0];
    for i in 0..40u8 {
        payload.extend_from_slice(&[b']', b'(', b'h', i, b'h', i, b'e', 0x94]);
    }
    payload.push(b'.');
    assert!(payload.len() < 400, "payload len {}", payload.len());
    let t = Instant::now();
    let r = klaw_rec::recpkl::loads(&payload);
    assert!(r.is_err(), "memo 폭주 피클이 오류 없이 읽힘: {r:?}");
    assert!(t.elapsed() < Duration::from_secs(5));
}

/// 깊이만 쌓는 피클(빈 목록을 메모에 두고 `]h0a q0` 반복)은 중첩 상한에서 오류를 내고,
/// 그 깊은 공유 사슬의 해제도 스택을 넘기지 않는다.
#[test]
fn deep_nesting_chain_is_rejected_without_stack_overflow() {
    let mut payload = vec![0x80, 4, b']', b'q', 0];
    for _ in 0..5000 {
        payload.extend_from_slice(&[b']', b'h', 0, b'a', b'q', 0]);
    }
    payload.push(b'.');
    let r = klaw_rec::recpkl::loads(&payload);
    assert!(r.is_err(), "깊이 5000 피클이 오류 없이 읽힘");
}

/// 정상 피클(메모 공유가 조금 있는 것)은 그대로 읽힌다.
#[test]
fn normal_memo_roundtrip_still_works() {
    // 메모 0 에 문자열 "a" 를 넣고 같은 참조를 셋으로 묶어 루트 튜플 하나만 남긴다.
    // (#22 부터 종료 표지 앞 스택에 여분 값이 남은 피클은 거부하므로 루트 하나만 남기는 꼴을 쓴다.)
    let payload = vec![
        0x80, 4, b'(', 0x8c, 1, b'a', b'q', 0, b'h', 0, b'h', 0, b't', b'.',
    ];
    let v = klaw_rec::recpkl::loads(&payload).unwrap();
    assert_eq!(
        v,
        klaw_rec::recpkl::P::Tuple(vec![
            klaw_rec::recpkl::P::Str("a".into()),
            klaw_rec::recpkl::P::Str("a".into()),
            klaw_rec::recpkl::P::Str("a".into())
        ])
    );
    // 스택에 여분 값이 남는 옛 꼴은 오류다
    let leftover = vec![
        0x80, 4, b']', b'q', 0, b']', b'(', b'h', 0, b'h', 0, b'e', b'.',
    ];
    assert!(klaw_rec::recpkl::loads(&leftover)
        .unwrap_err()
        .contains("여분"));
}

/// defin_qty 는 줄바꿈으로 끝날 때도 선형으로 판정한다(예전에는 4000자에서 3초대).
#[test]
fn defin_qty_with_trailing_newline_is_fast_and_same() {
    assert!(klaw_rec::text::is_defin_qty("기간은 30일 이내로 한다"));
    assert!(klaw_rec::text::is_defin_qty("기간은 30일 이내로 한다\n"));
    assert!(klaw_rec::text::is_defin_qty(
        "다른 줄\n기간은 30일 이내로 한다\n"
    ));
    assert!(!klaw_rec::text::is_defin_qty("기간은 30일 이내로 한다\n\n"));
    let deep = format!("기준은 {}\n", "1".repeat(4000));
    let t = Instant::now();
    assert!(!klaw_rec::text::is_defin_qty(&deep));
    assert!(
        t.elapsed() < Duration::from_secs(1),
        "defin_qty too slow: {:?}",
        t.elapsed()
    );
}

/// `klaw-rec` 의 정규식 역추적 상한이 유한해 병적 식이 끝나지 않고 오류로 멈춘다.
#[test]
fn pyre_has_finite_backtrack_limit() {
    // fancy-regex 0.22 는 (a+)+ 를 최적화해 상한에 닿지 않으므로, 여전히 역추적하는 (a|aa)+ 로 본다.
    let r = PyRe::new(r"(?=(a|aa)+$)");
    // 끝 줄바꿈이 있어 `(?=\n?\z)` 판(역추적 엔진)으로 돈다.
    let s = format!("{}b\n", "a".repeat(40));
    let t = Instant::now();
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| r.is_match(&s)));
    assert!(res.is_err(), "역추적 상한 초과가 오류로 드러나지 않음");
    assert!(t.elapsed() < Duration::from_secs(5));
}

/// 중첩 괄호가 깊어도 mask_nonbounds 가 선형으로 돈다.
#[test]
fn deeply_nested_parentheses_are_masked_linearly() {
    let deep = format!(
        "{}가{} 10일 이내로 한다",
        "(".repeat(40_000),
        ")".repeat(40_000)
    );
    let t = Instant::now();
    let (qs, _) = klaw_rec::qty::quantities_ex(&deep).unwrap();
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].0, "day");
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "mask_nonbounds too slow: {:?}",
        t.elapsed()
    );
}

/// 자기 자신을 담은 목록(순환 참조)은 고리를 빈 컨테이너로 끊어 읽히고,
/// 내부 간선은 `loads` 종료 시 끊겨 고립 고리가 누수되지 않는다.
#[test]
fn self_referential_list_loads_and_breaks_cycle() {
    let payload = vec![0x80, 4, b']', b'q', 0, b'h', 0, b'a', b'.'];
    let v = klaw_rec::recpkl::loads(&payload).unwrap();
    assert_eq!(
        v,
        klaw_rec::recpkl::P::List(vec![klaw_rec::recpkl::P::List(vec![])])
    );
}

/// BINUNICODE8 의 64비트 길이가 `usize::MAX` 근처여도 덧셈 오버플로 패닉이 아니라 오류다.
#[test]
fn huge_binunicode8_length_is_error_not_panic() {
    let mut payload = vec![0x80, 4, 0x8d];
    payload.extend_from_slice(&(u64::MAX - 9).to_le_bytes());
    let r = klaw_rec::recpkl::loads(&payload);
    assert!(r.is_err(), "거대 길이 피클이 오류 없이 읽힘: {r:?}");
}
