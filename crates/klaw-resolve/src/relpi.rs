//! `REL_PI` 를 손으로 옮긴 것.
//!
//! 원래 정규식의 `[가-하]` 목 글자 갈래는 유니코드 범위 전체가 아니라 목 글자 28자
//! `가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허`(GANADA)이다 (#861). `각목`은 목이 아니고 `허목`은 목이다.
//! ```text
//! (?P<same>(?:같은|이|동)\s?(?:조|항)\s*)?
//! (?:제(?P<p>\d+)항(?:\s*제(?P<i>\d+)호(?:의(?P<ib>\d+))?(?:\s*(?P<m1>GANADA)목)?)?
//!   |(?<![\d항])제(?P<i2>\d+)호(?:의(?P<ib2>\d+))?(?:\s*(?P<m2>GANADA)목)?)
//! (?!\s*(?:의\s*\d+\s*)?(?:서식|증|표))
//! ```
//!
//! 뒤보기와 끝의 부정 앞보기가 있어 Rust regex 로 옮길 수 없다. 앞보기가 실패하면 파이썬은 되돌아가
//! 더 짧은 후보를 고르므로(예: `제1항제2호서식` 은 `제1항` 으로, `제3호의12표` 는 `제3호의1` 로 맞는다),
//! 시작 자리마다 파이썬 역추적과 같은 우선순위로 후보를 차례로 만들고 앞보기를 통과한 첫 후보를 고른다.
//! 위치는 모두 글자(코드포인트) 단위다.

use klaw_xml::py::{is_decimal, is_space};

pub const GANADA: &str = "가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허";

#[derive(Clone, Copy, Debug, Default)]
pub struct Span(pub usize, pub usize);

#[derive(Debug, Default)]
pub struct RelPi {
    pub start: usize,
    pub end: usize,
    pub same: Option<Span>,
    pub p: Option<Span>,
    pub i: Option<Span>,
    pub ib: Option<Span>,
    pub m1: Option<usize>,
    pub i2: Option<Span>,
    pub ib2: Option<Span>,
    pub m2: Option<usize>,
}

fn at(t: &[char], k: usize) -> Option<char> {
    t.get(k).copied()
}

fn skip_ws(t: &[char], mut k: usize) -> usize {
    while k < t.len() && is_space(t[k]) {
        k += 1;
    }
    k
}

fn digits(t: &[char], mut k: usize) -> usize {
    while k < t.len() && is_decimal(t[k]) {
        k += 1;
    }
    k
}

fn is_ganada(c: char) -> bool {
    GANADA.contains(c)
}

fn is_hangul_ch(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

fn starts_with_chars(t: &[char], k: usize, pat: &str) -> Option<usize> {
    let mut i = k;
    for pc in pat.chars() {
        if at(t, i) != Some(pc) {
            return None;
        }
        i += 1;
    }
    Some(i)
}

/// 목 뒤 글자가 목록 조사 연쇄이거나 글자 경계인지 확인한다 (#632, #861).
/// `가목적`·`가목록`·`가목표` 같은 복합명사는 거부하고, `가목인`·`가목에게`·`가목보다`·
/// `가목으로의` 처럼 조사가 이어지면 받는다. 조사 하나 뒤에 한글이 남아도 그 낱말이 다시 조사이면 계속 본다.
pub(crate) fn is_mok_boundary(t: &[char], after_mok: usize) -> bool {
    let Some(next) = at(t, after_mok) else {
        return true;
    };
    if !is_hangul_ch(next) {
        return true;
    }
    // 긴 조사부터 본다. `으로의`·`에서는`·`으로부터`·`에게서` 같은 연쇄도 조사 하나씩 걷어낸다.
    const PARTICLES: &[&str] = &[
        // #874: 서술격 조사 연쇄(`가 목이다`·`가 목이거나`·`3년이다`)도 경계다. 한 글자 `이`보다 먼저 본다.
        "이거나",
        "이다",
        "이며",
        "이고",
        "이라",
        "으로부터",
        "으로서",
        "으로써",
        "에서는",
        "에서도",
        "에서만",
        "에서의",
        "까지의",
        "까지는",
        "까지를",
        "까지에",
        "까지와",
        "까지과",
        "까지도",
        "까지만",
        "에게서",
        "으로",
        "에서",
        "부터",
        "까지",
        "이나",
        "또는",
        "에는",
        "에도",
        "에만",
        "과의",
        "와의",
        "보다",
        "에게",
        "로서",
        "로써",
        "의",
        "에",
        "을",
        "를",
        "은",
        "는",
        "이",
        "가",
        "와",
        "과",
        "도",
        "만",
        "로",
        "나",
        "및",
        "인",
    ];
    let mut k = after_mok;
    loop {
        let mut stepped = false;
        for p in PARTICLES {
            if let Some(end) = starts_with_chars(t, k, p) {
                k = end;
                stepped = true;
                break;
            }
        }
        if !stepped {
            return false;
        }
        match at(t, k) {
            None => return true,
            Some(c) if !is_hangul_ch(c) => return true,
            Some(_) => continue,
        }
    }
}

/// `의 N` 뒤가 수량·단위(`2분의 1`, `3년`, `2미터`, `300만원` 등)인지 확인한다 (#632, #861).
/// 단위는 접두사가 아니라 낱말 경계까지 맞아야 한다(`원칙` 을 `원` 으로 보지 않는다).
pub(crate) fn is_branch_unit(t: &[char], after_digits: usize) -> bool {
    let k = skip_ws(t, after_digits);
    const UNITS: &[&str] = &[
        "킬로미터",
        "밀리미터",
        "센티미터",
        "킬로그램",
        "분의",
        "개월",
        "시간",
        "퍼센트",
        "호실",
        "세대",
        "가구",
        "리터",
        "배수",
        "이상",
        "이하",
        "초과",
        "미만",
        "이내",
        "미터",
        "그램",
        "년",
        "월",
        "일",
        "분",
        "초",
        "주",
        "명",
        "인",
        "원",
        "회",
        "차",
        "배",
        "개",
        "%",
        "층",
        "평",
        "㎡",
        "톤",
    ];
    // 단위 뒤에 조사가 붙을 수 있다(`300만원에`, `3년은`). 글자 경계이거나 조사 연쇄이면 단위로 본다.
    let word_end = |j: usize| is_mok_boundary(t, j);
    for u in UNITS {
        if let Some(end) = starts_with_chars(t, k, u) {
            if word_end(end) {
                return true;
            }
        }
    }
    // `만원`·`억원`·`천만원` 및 아라비아 숫자·한글 수사가 섞인 금액 단위(`3천5백만원`·`1억 5,000만원`·`1만5000원`·`1억오천만원`).
    // 앞자리가 이미 `의 N` 의 숫자이므로 첫 글자는 자릿수 단위(`십`~`조`)로 시작해야 하며,
    // 한글 숫자(`일`~`구`)는 뒤에 자릿수 단위가 바로 따라올 때만 먹어 `사원`·`일원`·`조사원` 오인을 막는다 (#874).
    let is_mag = |c: char| matches!(c, '십' | '백' | '천' | '만' | '억' | '조');
    let is_kor_digit = |c: char| {
        matches!(
            c,
            '일' | '이' | '삼' | '사' | '오' | '육' | '칠' | '팔' | '구'
        )
    };
    let mut j = k;
    while at(t, j).is_some_and(is_mag) {
        j += 1;
    }
    if j > k {
        loop {
            let ws = skip_ws(t, j);
            if at(t, ws).is_some_and(is_decimal) {
                let mut d = ws + 1;
                while d < t.len() {
                    if is_decimal(t[d]) {
                        d += 1;
                    } else if t[d] == ',' && at(t, d + 1).is_some_and(is_decimal) {
                        d += 2;
                    } else {
                        break;
                    }
                }
                while at(t, d).is_some_and(is_mag) {
                    d += 1;
                }
                j = d;
                continue;
            }
            if at(t, ws).is_some_and(is_kor_digit) && at(t, ws + 1).is_some_and(is_mag) {
                let mut d = ws + 2;
                while at(t, d).is_some_and(is_mag) {
                    d += 1;
                }
                j = d;
                continue;
            }
            if ws > j && at(t, ws) == Some('원') {
                j = ws;
            }
            break;
        }
        if at(t, j) == Some('원') && word_end(j + 1) {
            return true;
        }
    }
    false
}

/// `(?:\s*X\s*목)?` 를 시도: 맞으면 (끝, X 자리). 공백 여부와 무관하게 목 뒤 경계를 본다 (#632, #861).
fn mok_at(t: &[char], k: usize) -> Option<(usize, usize)> {
    let j = skip_ws(t, k);
    if !at(t, j).map_or(false, is_ganada) {
        return None;
    }
    let m = skip_ws(t, j + 1);
    if at(t, m) != Some('목') {
        return None;
    }
    if !is_mok_boundary(t, m + 1) {
        return None;
    }
    Some((m + 1, j))
}

/// 끝의 부정 앞보기 `\s*(?:의\s*\d+\s*)?(?:서식|증|표)` 가 e 에서 맞는가.
fn la(t: &[char], e: usize) -> bool {
    let k = skip_ws(t, e);
    let tail = |j: usize| -> bool {
        match at(t, j) {
            Some('증') | Some('표') => true,
            Some('서') => at(t, j + 1) == Some('식'),
            _ => false,
        }
    };
    if at(t, k) == Some('의') {
        let j = skip_ws(t, k + 1);
        let d = digits(t, j);
        if d > j && tail(skip_ws(t, d)) {
            return true;
        }
    }
    tail(k)
}

/// `제\s*N\s*호(?:\s*의\s*M)?(?:\s*X\s*목)?` 꼴의 후보(역추적 순서). q 는 `제` 의 자리, 앞부분은 이미 맞았다.
/// 돌려주는 것: (끝, 호 숫자, 의 숫자, 목 자리).
fn ho_cands(t: &[char], q: usize) -> Vec<(usize, Span, Option<Span>, Option<usize>)> {
    let mut out = Vec::new();
    if at(t, q) != Some('제') {
        return out;
    }
    let d0 = skip_ws(t, q + 1);
    let d = digits(t, d0);
    if d == d0 {
        return out;
    }
    let h = skip_ws(t, d);
    if at(t, h) != Some('호') {
        return out;
    }
    let num = Span(d0, d);
    let e1 = h + 1;
    let ui = skip_ws(t, e1);
    if at(t, ui) == Some('의') {
        let dd0 = skip_ws(t, ui + 1);
        let dd = digits(t, dd0);
        let spaced = ui > e1 || dd0 > ui + 1;
        if dd > dd0 && !(spaced && is_branch_unit(t, dd)) {
            // \d+ 는 긴 것부터
            let mut l = dd;
            while l > dd0 {
                let ib = Some(Span(dd0, l));
                if let Some((e3, mk)) = mok_at(t, l) {
                    out.push((e3, num, ib, Some(mk)));
                }
                out.push((l, num, ib, None));
                l -= 1;
            }
        }
    }
    if let Some((e3, mk)) = mok_at(t, e1) {
        out.push((e3, num, None, Some(mk)));
    }
    out.push((e1, num, None, None));
    out
}

/// 자리 s 에서 시작하는 맞춤(파이썬 re 가 그 자리에서 고르는 것).
pub fn match_at(t: &[char], s: usize) -> Option<RelPi> {
    let c0 = at(t, s)?;
    let (same, q) = match c0 {
        '같' | '이' | '동' => {
            // #874: 앞이 한글이면 복합어 일부(`똑같은 조`)이므로 상대 표지가 아니다.
            if s > 0 && is_hangul_ch(t[s - 1]) {
                return None;
            }
            let mut k = s;
            if c0 == '같' {
                if at(t, s + 1) != Some('은') {
                    return None;
                }
                k += 2;
            } else {
                k += 1;
            }
            let jo = |c: Option<char>| matches!(c, Some('조') | Some('항'));
            let k_sp = skip_ws(t, k);
            if jo(at(t, k_sp)) {
                k = k_sp + 1;
            } else {
                return None;
            }
            let k = skip_ws(t, k);
            (Some(Span(s, k)), k)
        }
        '제' => (None, s),
        _ => return None,
    };
    if at(t, q) != Some('제') {
        // same 을 빼고 다시 해도 s 에 '제' 가 없으므로 실패
        return None;
    }
    // 갈래 1: 제\s*P\s*항(...)?
    let p0 = skip_ws(t, q + 1);
    let d = digits(t, p0);
    let h = skip_ws(t, d);
    if d > p0 && at(t, h) == Some('항') {
        let p = Some(Span(p0, d));
        let e0 = h + 1;
        let g = skip_ws(t, e0);
        for (e, num, ib, mk) in ho_cands(t, g) {
            if !la(t, e) {
                return Some(RelPi {
                    start: s,
                    end: e,
                    same,
                    p,
                    i: Some(num),
                    ib,
                    m1: mk,
                    ..Default::default()
                });
            }
        }
        if !la(t, e0) {
            return Some(RelPi {
                start: s,
                end: e0,
                same,
                p,
                ..Default::default()
            });
        }
    }
    // 갈래 2: (?<![\d항])제\s*I\s*호...
    let lb_ok = q == 0 || !(is_decimal(t[q - 1]) || t[q - 1] == '항');
    if lb_ok {
        for (e, num, ib, mk) in ho_cands(t, q) {
            if !la(t, e) {
                return Some(RelPi {
                    start: s,
                    end: e,
                    same,
                    i2: Some(num),
                    ib2: ib,
                    m2: mk,
                    ..Default::default()
                });
            }
        }
    }
    None
}

/// `REL_PI.finditer(text)`.
pub fn find_iter(t: &[char]) -> Vec<RelPi> {
    let mut out = Vec::new();
    let mut s = 0;
    while s < t.len() {
        // 시작 글자는 같·이·동·제 뿐이다
        if matches!(t[s], '같' | '이' | '동' | '제') {
            if let Some(m) = match_at(t, s) {
                s = m.end;
                out.push(m);
                continue;
            }
        }
        s += 1;
    }
    out
}

// ------------------------------------------------------------ 목 단독 (#628)

/// `같은 호 가목`·`나목` 처럼 호 번호 없이 목만 가리키는 참조.
/// REL_PI 는 `제N호` 가 있어야 목을 붙이므로, `제1호 가목·나목 및 다목` 의 뒤 목들과
/// `같은 호 나목` 은 여기서 맞춘다. 붙일 대상(앞 인용)이 있는지는 부르는 쪽이 본다.
#[derive(Clone, Copy, Debug)]
pub struct MokPi {
    pub start: usize,
    pub end: usize,
    /// `같은 조`·`같은 항`·`같은 호`·`같은 목`(또는 이·동) 자리
    pub same: Option<Span>,
    /// 목 글자 자리
    pub m: usize,
}

/// 자리 s 에서 목 단독 참조가 시작하는가. `same` 이 있으면 `같은 호 ` 같은 머리를 함께 본다.
pub fn mok_match_at(t: &[char], s: usize) -> Option<MokPi> {
    let mut k = s;
    let mut same = None;
    if matches!(t[s], '같' | '이' | '동') {
        // 앞이 한글이면 복합어 일부(`공동호`, `이동항`, `간이조`, `똑같은호`)이므로 상대 표지가 아니다 (#861, #874).
        if s > 0 && is_hangul_ch(t[s - 1]) {
            return None;
        }
        let mut j = s;
        if t[j] == '같' {
            if at(t, j + 1) != Some('은') {
                return None;
            }
            j += 2;
        } else {
            j += 1;
        }
        // `같은 호`·`같은  호` 처럼 공백이 여러 개여도 받는다 (#861).
        let ok = |c: Option<char>| matches!(c, Some('조') | Some('항') | Some('호') | Some('목'));
        j = skip_ws(t, j);
        if ok(at(t, j)) {
            j += 1;
        } else {
            return None;
        }
        k = skip_ws(t, j);
        same = Some(Span(s, k));
    }
    // 목 글자 + `목`. 목 글자와 `목` 사이에 공백이 있어도(`가 목`) 받는다 (#861).
    let m = skip_ws(t, k);
    if !at(t, m).map_or(false, is_ganada) {
        return None;
    }
    let mok_ch = skip_ws(t, m + 1);
    if at(t, mok_ch) != Some('목') {
        return None;
    }
    // 앞이 한글이면 낱말의 일부(`제1호가목`, `나무과목`)로 보고 맞추지 않는다.
    if same.is_none() && m > 0 && is_hangul_ch(t[m - 1]) {
        return None;
    }
    // 목 뒤가 복합명사(`가목적`, `가목록`, `다목표`)이면 목이 아니다 (#861).
    if !is_mok_boundary(t, mok_ch + 1) {
        return None;
    }
    Some(MokPi {
        start: s,
        end: mok_ch + 1,
        same,
        m,
    })
}

/// 목 단독 참조 전체(글자 순서).
pub fn find_mok_iter(t: &[char]) -> Vec<MokPi> {
    let mut out = Vec::new();
    let mut s = 0;
    while s < t.len() {
        if matches!(t[s], '같' | '이' | '동') || is_ganada(t[s]) {
            if let Some(m) = mok_match_at(t, s) {
                s = m.end;
                out.push(m);
                continue;
            }
        }
        s += 1;
    }
    out
}
