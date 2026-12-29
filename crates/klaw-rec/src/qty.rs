//! `quantities_ex` 와 `mask_nonbounds` (분수는 파이썬 Fraction 처럼 늘 기약분수, 크기 제한 없음).

use crate::text::rx;
use crate::util::*;
use indexmap::IndexMap;
use num_bigint::BigInt;
type BigRational = num_rational::Ratio<BigInt>;
use num_traits::{One, Zero};

pub type Q = BigRational;

#[derive(Clone, Debug)]
pub struct Iv {
    pub lo: Q,
    pub hi: Option<Q>,
    pub lo_o: bool,
    pub hi_o: bool,
}

/// `\([^()]*\)` 를 변화 없을 때까지 " " 로 바꾸는 것과 같은 결과를 한 번의 선형 훑기로 낸다 (#910).
/// 가장 바깥의 짝지어진 괄호 덩어리(안에 든 것은 통째로)가 바뀌고, 짝이 없는 괄호는 남는다.
fn strip_nested_parens(text: &str) -> String {
    use std::collections::HashSet;
    let mut stack: Vec<usize> = Vec::new();
    let mut pairs: Vec<(usize, usize, Option<usize>)> = Vec::new();
    let mut matched: HashSet<usize> = HashSet::new();
    for (i, b) in text.bytes().enumerate() {
        if b == b'(' {
            stack.push(i);
        } else if b == b')' {
            if let Some(open) = stack.pop() {
                pairs.push((open, i + 1, stack.last().copied()));
                matched.insert(open);
            }
        }
    }
    let mut spans: Vec<(usize, usize)> = pairs
        .into_iter()
        .filter(|(_, _, parent)| parent.map_or(true, |p| !matched.contains(&p)))
        .map(|(a, b, _)| (a, b))
        .collect();
    if spans.is_empty() {
        return text.to_string();
    }
    spans.sort_unstable();
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    for (a, e) in spans {
        out.push_str(&text[last..a]);
        out.push(' ');
        last = e;
    }
    out.push_str(&text[last..]);
    out
}

fn mask_nonbounds(text: &str) -> String {
    let r = rx();
    let mut t = r.date.sub(text, " ");
    t = r.rate.sub(&t, " ");
    strip_nested_parens(&t)
}

/// `Fraction("123.45")` (쉼표를 뺀 `\d+(?:\.\d+)?`)
fn frac_of(s_: &str) -> Q {
    match s_.split_once('.') {
        None => Q::from_integer(py_int(s_)),
        Some((a, b)) => {
            let num = py_int(&format!("{a}{b}"));
            let den = num_traits::pow(BigInt::from(10), b.chars().count());
            Q::new(num, den)
        }
    }
}

/// `PERIOD_AFTER.match(text, pos)`: `\s*(?:이내|이상|이하)?\s*마다`
fn period_after(text: &str, pos: usize) -> bool {
    let mut t = text[pos..].trim_start_matches(klaw_xml::py::is_space);
    for w in ["이내", "이상", "이하"] {
        if let Some(x) = t.strip_prefix(w) {
            t = x;
            break;
        }
    }
    t.trim_start_matches(klaw_xml::py::is_space).starts_with("마다")
}

/// `PERIOD_BEFORE.search(text, 0, end)`: `매\s*$` (endpos 가 끝)
/// `매` 가 다른 낱말의 끝 글자일 때(`판매 100만원`, `구매 3일`)는 주기 표현이 아니다 (#821).
fn period_before(text: &str, end: usize) -> bool {
    let t = text[..end].trim_end_matches(klaw_xml::py::is_space);
    match t.strip_suffix('매') {
        Some(rest) => rest
            .chars()
            .next_back()
            .is_none_or(|c| !(('\u{ac00}'..='\u{d7a3}').contains(&c) || c.is_alphanumeric())),
        None => false,
    }
}

/// 단위 바로 뒤에 붙은 한글이 조사·꾸밈말이 아니면 다른 낱말의 일부로 본다(`3원칙`·`3주식회사`·`3시간표`·`3명칭`) (#821).
/// 접미 접두 일치만 보면 `3일전망`(`전`)·`3명만세`(`만`)·`3년간격`(`간`)이 통과하고, 반대로
/// `3일내에`·`3일째에`·`3년차에`·`3개월분`·`3일사이에` 같은 진짜 수량이 사라진다 (#22 리뷰).
/// 가장 긴 접미를 고른 뒤 그 뒤가 조사·어미로 이어지는지까지 본다.
const UNIT_SUFFIXES: &[&str] = &[
    "에서", "에게", "에도", "으로", "까지", "부터", "마다", "동안", "이내", "이상", "이하", "미만", "초과", "전까지",
    "이나", "짜리", "가량", "정도", "대로", "안에", "사이", "이", "가", "은", "는", "을", "를", "의", "에", "로", "도",
    "만", "전", "후", "간", "씩", "반", "당", "쯤", "내", "째", "차", "분", "인",
];
/// 접미 뒤에 이어질 수 있는 조사·어미 (`3일전까지`·`3개월분을`·`3년간의`·`3일이고`).
const UNIT_SUFFIX_TAILS: &[&str] = &[
    "에서", "에게", "에도", "으로", "까지", "부터", "마다", "이나", "라도", "조차", "마저", "밖에", "처럼", "보다",
    "든지", "지만", "이", "가", "은", "는", "을", "를", "의", "에", "로", "도", "만", "면", "나", "든", "와", "과",
    "뿐", "인", "고", "다", "며",
];

fn unit_boundary_ok(t: &str, unit_end: usize, u: &str) -> bool {
    // 맨 `월` 은 달력의 달(`3월에 시행`)로 읽힐 수 있어 구간 수량으로 보지 않는다. 기간은 `개월` 로 쓴다.
    if u == "월" {
        return false;
    }
    let rest = &t[unit_end..];
    let Some(c) = rest.chars().next() else { return true };
    if !('\u{ac00}'..='\u{d7a3}').contains(&c) {
        return true;
    }
    let Some(suf) = UNIT_SUFFIXES.iter().filter(|s| rest.starts_with(**s)).max_by_key(|s| s.len()) else {
        return false;
    };
    // `분` 은 기간·금액의 몫(`3개월분`·`3일분`)만 살리고 인원(`3인분`)·분 단위 자체(`3분분`)는 살리지 않는다.
    if *suf == "분" && matches!(u, "명" | "인" | "분") {
        return false;
    }
    let tail = &rest[suf.len()..];
    match tail.chars().next() {
        None => true,
        Some(c) if !('\u{ac00}'..='\u{d7a3}').contains(&c) => true,
        Some(_) => UNIT_SUFFIX_TAILS.iter().any(|s| tail.starts_with(s)),
    }
}

fn unit(u: &str) -> Option<(&'static str, Option<i64>)> {
    Some(match u {
        "년" => ("month", Some(12)),
        "개월" | "월" => ("month", Some(1)),
        "주" => ("day", Some(7)),
        "일" => ("day", Some(1)),
        "시간" => ("minute", Some(60)),
        "분" => ("minute", Some(1)),
        "억원" => ("won", Some(100_000_000)),
        "천만원" => ("won", Some(10_000_000)),
        "백만원" => ("won", Some(1_000_000)),
        "만원" => ("won", Some(10_000)),
        "천원" => ("won", Some(1000)),
        "원" => ("won", Some(1)),
        "명" | "인" => ("person", Some(1)),
        "퍼센트" | "%" => ("ratio", None),
        _ => return None,
    })
}

fn put(out: &mut IndexMap<&'static str, Iv>, kind: &'static str, mut iv: Iv) {
    if let Some(p) = out.get(kind) {
        if iv.lo > p.lo {
        } else if p.lo > iv.lo {
            iv.lo = p.lo.clone();
            iv.lo_o = p.lo_o;
        } else {
            iv.lo_o = iv.lo_o || p.lo_o;
        }
        match (&p.hi, &iv.hi) {
            (None, _) => {}
            (Some(ph), None) => {
                iv.hi = Some(ph.clone());
                iv.hi_o = p.hi_o;
            }
            (Some(ph), Some(h)) => {
                if h < ph {
                } else if ph < h {
                    iv.hi = Some(ph.clone());
                    iv.hi_o = p.hi_o;
                } else {
                    iv.hi_o = iv.hi_o || p.hi_o;
                }
            }
        }
    }
    out.insert(kind, iv);
}

fn parse_small_krw(t: &str) -> Option<Q> {
    let mut v = Q::zero();
    let mut num = String::new();
    let mut last_u: Option<i64> = None;
    for ch in t.chars() {
        if klaw_xml::py::is_decimal(ch) || ch == '.' {
            num.push(ch);
        } else {
            let u = match ch {
                '천' => 1000i64,
                '백' => 100,
                '십' => 10,
                _ => return None,
            };
            if last_u.is_some_and(|prev| u >= prev) {
                return None;
            }
            let f = if num.is_empty() {
                Q::one()
            } else {
                if num.matches('.').count() > 1 {
                    return None;
                }
                frac_of(&num)
            };
            v += f * Q::from_integer(BigInt::from(u));
            num.clear();
            last_u = Some(u);
        }
    }
    if !num.is_empty() {
        if num.matches('.').count() > 1 {
            return None;
        }
        let f = frac_of(&num);
        if let Some(prev) = last_u {
            if f >= Q::from_integer(BigInt::from(prev)) {
                return None;
            }
        }
        v += f;
    }
    Some(v)
}

/// 쉼표가 든 숫자 덩어리의 자리 묶음이 바른지 본다 (`1,234`는 바르고 `1,23`·`12,3456`은 아니다).
/// 복합 금액 정규화가 쉼표를 지우기 전에 검사해야 `1,23만원`이 123만원으로 접히지 않는다 (#23).
fn comma_grouping_ok(raw: &str) -> bool {
    let mut run = String::new();
    let check = |run: &str| -> bool {
        if !run.contains(',') {
            return true;
        }
        let int_part = run.split('.').next().unwrap_or(run);
        if run.matches('.').count() > 1 || int_part.len() != run.len() && run[int_part.len() + 1..].contains(',') {
            return false;
        }
        let mut groups = int_part.split(',');
        let first = groups.next().unwrap_or("");
        if first.is_empty() || first.len() > 3 || !first.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        groups.all(|g| g.len() == 3 && g.bytes().all(|b| b.is_ascii_digit()))
    };
    for c in raw.chars() {
        if c.is_ascii_digit() || c == ',' || c == '.' {
            run.push(c);
        } else {
            if !check(&run) {
                return false;
            }
            run.clear();
        }
    }
    check(&run)
}

fn parse_krw_amount(raw: &str) -> Option<BigInt> {
    if !comma_grouping_ok(raw) {
        return None;
    }
    let mut s: String = raw.chars().filter(|&c| !(klaw_xml::py::is_space(c) || c == ',')).collect();
    if s.is_empty() {
        return None;
    }
    let mut total = Q::zero();
    let mut had_higher = false;
    for (u, pow10) in [("조", 12usize), ("억", 8), ("만", 4)] {
        if let Some(pos) = s.find(u) {
            let head = &s[..pos];
            let rest = &s[pos + u.len()..];
            if rest.contains(u) {
                return None;
            }
            let h = if head.is_empty() { Q::one() } else { parse_small_krw(head)? };
            if had_higher && h >= Q::from_integer(BigInt::from(10_000)) {
                return None;
            }
            let scale = Q::from_integer(num_traits::pow(BigInt::from(10), pow10));
            total += h * scale;
            s = rest.to_string();
            had_higher = true;
        }
    }
    if !s.is_empty() {
        let rem = parse_small_krw(&s)?;
        if had_higher && rem >= Q::from_integer(BigInt::from(10_000)) {
            return None;
        }
        total += rem;
    }
    if total.denom().is_one() {
        Some(total.to_integer())
    } else {
        None
    }
}

pub fn normalize_compound_units(text: &str) -> String {
    let r = rx();
    // 잘못된 숫자 꼬리 뒤의 복합 수량은 접지 않는다. 접으면 `1,2시간 30분`이
    // `1,150분`이라는 바른 쉼표 묶음으로 합성된다 (#23). klaw-norm과 같은 경계다.
    let t = r.comp_ym.sub_with(text, |m| {
        if malformed_number_tail(text, m.get(0).unwrap().start()) {
            m.get(0).unwrap().as_str().to_string()
        } else {
            format!("{}개월", py_int(m.get(1).unwrap().as_str()) * 12 + py_int(m.get(2).unwrap().as_str()))
        }
    });
    let t = r.comp_hm.sub_with(&t, |m| {
        if malformed_number_tail(&t, m.get(0).unwrap().start()) {
            m.get(0).unwrap().as_str().to_string()
        } else {
            format!("{}분", py_int(m.get(1).unwrap().as_str()) * 60 + py_int(m.get(2).unwrap().as_str()))
        }
    });
    // `제1조 1억 5,000만원`처럼 앞에 `제`가 붙은 조 번호의 `조`는 화폐 단위로 합산하지 않는다.
    let mut out = String::with_capacity(t.len());
    let mut last = 0usize;
    for m in r.comp_krw.captures_all(&t) {
        let m0 = m.get(0).unwrap();
        out.push_str(&t[last..m0.start()]);
        let amt = m.get(1).unwrap().as_str();
        let preceded_by_je = t[..m0.start()].trim_end_matches(klaw_xml::py::is_space).ends_with('제');
        let replaced = if preceded_by_je && amt.contains('조') {
            if let Some(jpos) = amt.find('조') {
                let after_jo = &amt[jpos + '조'.len_utf8()..];
                let ws_len = after_jo.len() - after_jo.trim_start_matches(klaw_xml::py::is_space).len();
                let keep_prefix = &amt[..jpos + '조'.len_utf8() + ws_len];
                let rem = &after_jo[ws_len..];
                if rem.chars().any(|c| c.is_ascii_digit()) {
                    parse_krw_amount(rem).map(|w| format!("{keep_prefix}{w}원"))
                } else {
                    // `제1조 원인으로`처럼 금액이 없는 조문 인용은 원문 그대로 둔다.
                    // 센티널을 내면 뒤의 유효 금액까지 poison된다 (#23).
                    Some(format!("{keep_prefix}{rem}원"))
                }
            } else {
                None
            }
        } else {
            parse_krw_amount(amt).map(|w| format!("{w}원"))
        };
        match replaced {
            Some(rep) => out.push_str(&rep),
            // 파싱 실패한 복합 금액을 원문으로 남기면 하위 구간만 부분 매칭돼
            // 잘못된 정확값이 된다 (`1,23억 5,000만원` -> 5,000만원). 쉼표 꼬리
            // 표지를 내어 won 구간 전체를 버리게 한다 (#23).
            None => out.push_str(",0원"),
        }
        last = m0.end();
    }
    out.push_str(&t[last..]);
    out
}

fn norm_rel(rel: Option<&str>) -> Option<&'static str> {
    match rel {
        None => None,
        Some("이내") => Some("이내"),
        Some("이상") => Some("이상"),
        Some("이하") => Some("이하"),
        Some("미만") => Some("미만"),
        Some("부터") => Some("부터"),
        Some("까지") => Some("까지"),
        Some("전까지") => Some("전까지"),
        Some(s) if s.ends_with("초과") => Some("초과"),
        Some(_) => None,
    }
}

/// 수량 숫자 바로 앞 글자가 숫자·쉼표·소수점·부호이면 온전한 수량이 아니라
/// 잘못된 숫자 표기의 꼬리다 (`-5일`의 `5일`, `1,23원`의 `23원`, `1.2.3원`의 `2.3원`).
/// 꼬리만 읽으면 부호가 사라지고 금액이 바뀌어 침묵으로 접힌다 (#23).
fn malformed_number_tail(text: &str, start: usize) -> bool {
    text[..start].chars().next_back().is_some_and(|c| {
        (c.is_ascii_digit() || ('\u{ff10}'..='\u{ff19}').contains(&c))
            || matches!(
                c,
                ',' | '.' | '-' | '_' | '~' | '\u{2212}' | '\u{ff0d}' | '\u{2013}' | '\u{2014}'
                    | '\u{223c}' | '\u{ff5e}' | '\u{ff0c}' | '\u{ff0e}' | '\u{00b1}'
            )
    })
}

/// `quantities_ex(text)` → (남긴 구간, 버린 구간 수)
/// 관계어 바로 뒤에 붙은 한글이 조사·어미이면 수량 문맥이 이어지고, 명사 어간이
/// 붙으면 (`1-2일이내신고`) 수량이 아니라 복합 낱말의 일부다 (#23).
fn rel_boundary_ok(text: &str, end: usize) -> bool {
    let rest = &text[end..];
    let Some(c) = rest.chars().next() else { return true };
    if !('\u{ac00}'..='\u{d7a3}').contains(&c) {
        return true;
    }
    const TAILS: &[&str] = &[
        "하여", "하고", "하면", "해서", "해야", "으로", "든지", "라도", "조차", "마저", "밖에",
        "처럼", "보다", "지만", "하", "해", "되", "된", "인", "에", "로", "시", "의", "를", "을",
        "은", "는", "이", "가", "도", "만", "와", "과", "나", "며", "고", "다", "면", "부터",
        "까지", "일", "임", "라고", "라면", "라서", "니까", "므로", "는데", "면서", "도록", "거나",
        "자", "든", "게", "듯", "바", "수", "여", "였", "라", "란", "입", "죠", "네",
    ];
    TAILS.iter().any(|s| rest.starts_with(s))
}

pub fn quantities_ex(text: &str) -> R<(Vec<(&'static str, Iv)>, i64)> {
    let r = rx();
    let mut out: IndexMap<&'static str, Iv> = IndexMap::new();
    let t = r.ratio.sub_with(text, |m| m.get(0).unwrap().as_str().replace("분의", "⁄"));
    let t = mask_nonbounds(&t);
    let t = normalize_compound_units(&t);
    let mut exact: IndexMap<&'static str, Vec<Q>> = IndexMap::new();
    let zero = Q::zero();
    for m in r.qty.captures_all(&t) {
        let m0 = m.get(0).unwrap();
        let u_match = m.get(2).unwrap();
        let u = norm(u_match.as_str());
        // 맨 `월`은 관계어가 붙어도 달력의 달이다 (`3월부터`를 기간으로 읽지 않는다).
        if u == "월" {
            continue;
        }
        match m.get(3) {
            // 관계어 없이 붙은 낱말은 단위 경계로 거른다 (`3원칙`·`2일전망`).
            None => {
                if !unit_boundary_ok(&t, u_match.end(), &u) {
                    continue;
                }
            }
            // 관계어가 단위에 붙어 있으면 관계어 뒤 경계를 본다 (`30일을초과하여`는
            // 살리고 `1-2일이내신고`는 복합 낱말로 거른다). 띄어 쓴 관계어는 확정이다.
            // klaw-norm과 같은 경계다.
            Some(rel) if rel.start() == u_match.end() || malformed_number_tail(&t, m0.start()) => {
                if !rel_boundary_ok(&t, m0.end()) {
                    continue;
                }
            }
            Some(_) => {}
        }
        if malformed_number_tail(&t, m0.start()) {
            // 잘못된 표기의 참값을 모르므로 같은 종류의 다른 구간까지 버린다.
            // 꼬리만 건너뛰면 `5일-10일`에서 앞의 `5일` 정확값만 남아 구간이 좁아진다.
            if let Some((kind, _)) = unit(&u) {
                exact.insert(kind, vec![Q::zero(), Q::one()]);
            }
            continue;
        }
        // `인당`·`명당`은 인원 정확값이 아니라 비율 분모다. `당첨`의 `당`은 제외한다 (#23).
        // klaw-norm qty 와 같은 경계여야 생산자·소비자 판정이 갈리지 않는다.
        if matches!(u.as_str(), "인" | "명") {
            let rest = t[u_match.end()..].trim_start_matches(klaw_xml::py::is_space);
            if rest.starts_with('당') && !rest.starts_with("당첨") {
                continue;
            }
        }
        if period_after(&t, m0.end()) || period_before(&t, m0.start()) {
            continue;
        }
        let mut v = frac_of(&m.get(1).unwrap().as_str().replace(',', ""));
        let (kind, mul) = unit(&u).ok_or_else(|| format!("KeyError: '{u}'"))?;
        v = match mul {
            None => v / Q::from_integer(BigInt::from(100)),
            Some(k) => v * Q::from_integer(BigInt::from(k)),
        };
        let rel = norm_rel(m.get(3).map(|x| x.as_str()));
        let (mut lo, mut hi) = match rel {
            None => (v.clone(), Some(v.clone())),
            Some("이상") | Some("초과") | Some("부터") => (v.clone(), None),
            Some(_) => (zero.clone(), Some(v.clone())),
        };
        let (mut lo_o, mut hi_o) = (rel == Some("초과"), rel == Some("미만"));
        if matches!(rel, Some("미만") | Some("초과")) && kind == "person" && v.denom().is_one() {
            if rel == Some("미만") {
                if v > zero {
                    hi = hi.map(|h| h - Q::one());
                    hi_o = false;
                }
            } else {
                lo = lo + Q::one();
                lo_o = false;
            }
        }
        if rel.is_none() {
            let ex = exact.entry(kind).or_default();
            if !ex.contains(&v) {
                ex.push(v.clone());
            }
        }
        put(&mut out, kind, Iv { lo, hi, lo_o, hi_o });
    }
    for m in r.ratio2.captures_all(&t) {
        if malformed_number_tail(&t, m.get(0).unwrap().start()) {
            exact.insert("ratio", vec![Q::zero(), Q::one()]);
            continue;
        }
        // 분자 뒤에 쉼표·소수점 꼬리가 붙으면 (`100분의 1,23`) 잘린 값으로 접지 않는다.
        let tail = &t[m.get(2).unwrap().end()..];
        let mut tail_chars = tail.chars();
        let malformed_tail = match tail_chars.next() {
            Some(',' | '.') => tail_chars.next().is_some_and(|c| c.is_ascii_digit()),
            Some(c) => c.is_ascii_digit(),
            None => false,
        };
        if malformed_tail {
            exact.insert("ratio", vec![Q::zero(), Q::one()]);
            continue;
        }
        let den = py_int(&m.get(1).unwrap().as_str().replace(',', ""));
        let num = py_int(&m.get(2).unwrap().as_str().replace(',', ""));
        let rel = norm_rel(m.get(3).map(|x| x.as_str()));
        if den.is_zero() {
            continue;
        }
        let v = Q::new(num, den);
        let (lo, hi) = match rel {
            None => (v.clone(), Some(v.clone())),
            Some("이상") | Some("초과") | Some("부터") => (v.clone(), None),
            Some(_) => (zero.clone(), Some(v.clone())),
        };
        put(&mut out, "ratio", Iv { lo, hi, lo_o: rel == Some("초과"), hi_o: rel == Some("미만") });
    }
    let n_all = out.len() as i64;
    let kept: Vec<(&'static str, Iv)> = out
        .into_iter()
        .filter(|(k, v)| {
            // 같은 종류의 정확한 값이 서로 다를 때만 충돌로 버린다. 같은 값이 두 번 나오면 살린다 (#821).
            exact.get(k).map(|vs| vs.len() < 2).unwrap_or(true)
                && match &v.hi {
                    None => true,
                    Some(h) => v.lo < *h || (v.lo == *h && !v.lo_o && !v.hi_o),
                }
        })
        .collect();
    let dropped = n_all - kept.len() as i64;
    Ok((kept, dropped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_frac_of_and_quantities_preserve_exact_power_of_ten_scale() {
        // frac_of("12.34") = 1234/100 = 617/50; scaling by 10^(digits +/- 1) must fail.
        assert_eq!(
            frac_of("12.34"),
            Q::new(BigInt::from(617), BigInt::from(50))
        );
        assert_eq!(frac_of("0.125"), Q::new(BigInt::from(1), BigInt::from(8)));

        // "연 2.5퍼센트 이상" -> ratio 2.5/100 = 1/40 exactly, 이상 so lower bound only.
        let (pct, dropped) = quantities_ex("연 2.5퍼센트 이상").expect("quantities_ex");
        assert_eq!(dropped, 0);
        assert_eq!(pct.len(), 1);
        assert_eq!(pct[0].0, "ratio");
        assert_eq!(pct[0].1.lo, Q::new(BigInt::from(1), BigInt::from(40)));
        assert_eq!(pct[0].1.hi, None);
        assert!(!pct[0].1.lo_o);
        assert!(!pct[0].1.hi_o);

        // "1.5억원 이하" -> won interval [0, 150,000,000].
        let (won, dropped) = quantities_ex("1.5억원 이하").expect("quantities_ex");
        assert_eq!(dropped, 0);
        assert_eq!(won.len(), 1);
        assert_eq!(won[0].0, "won");
        assert_eq!(won[0].1.lo, Q::zero());
        assert_eq!(
            won[0].1.hi,
            Some(Q::from_integer(BigInt::from(150_000_000)))
        );
        assert!(!won[0].1.lo_o);
        assert!(!won[0].1.hi_o);
    }

    #[test]
    fn malformed_number_boundaries_do_not_fold_into_valid_quantities_23() {
        // 음성: 부호·잘못된 쉼표/소수점 표기의 꼬리만 읽어 유효 수량으로 접지 않는다 (#23).
        // klaw-norm qty 와 같은 경계여야 생산자·소비자 판정이 갈리지 않는다.
        for txt in ["-5일", "−5일", "1,23원", "12,3456원", "1.2.3원", ".5일", "3-5일", "5일-10일", "5일~10일", "-3분의 2"] {
            let (qs, _) = quantities_ex(txt).expect("quantities_ex");
            assert!(qs.is_empty(), "{txt}: {qs:?}");
        }
        // `명당`·`인당`은 인원 정확값이 아니라 비율 분모다. 금액 수량은 남는다.
        for txt in ["5명당 10만원", "1인당 10만원"] {
            let (qs, _) = quantities_ex(txt).expect("quantities_ex");
            assert_eq!(qs.len(), 1, "{txt}: {qs:?}");
            assert_eq!(qs[0].0, "won", "{txt}");
        }
        // 양성: 바른 표기와 `당첨`의 `당`은 수량으로 남는다.
        for (txt, kind) in [("5일", "day"), ("1,234원", "won"), ("5명", "person"), ("5명 당첨된다", "person")] {
            let (qs, _) = quantities_ex(txt).expect("quantities_ex");
            assert_eq!(qs.len(), 1, "{txt}");
            assert_eq!(qs[0].0, kind, "{txt}");
        }
    }

    #[test]
    fn adversarial_review_blk_cases_23() {
        // BLK-1: 비수량 낱말·달력 월은 유효 구간을 poison하지 않는다 (klaw-norm 패리티).
        for (txt, kind) in [
            ("3개월 이내, 1-2월에 시행", "month"),
            ("10만원 이하, 제1-3원칙", "won"),
            ("5일 이내, 1-2일전망", "day"),
            ("5명 이상, 제1-2명칭", "person"),
        ] {
            let (qs, _) = quantities_ex(txt).expect("quantities_ex");
            assert_eq!(qs.len(), 1, "{txt}: {qs:?}");
            assert_eq!(qs[0].0, kind, "{txt}");
        }
        // BLK-2a: 원문자 항·호 표지는 숫자 표기의 일부가 아니다.
        for txt in ["①5일 이내에 신고하여야 한다", "①100만원 이하의 과태료", "⑴5일 이내"] {
            let (qs, _) = quantities_ex(txt).expect("quantities_ex");
            assert_eq!(qs.len(), 1, "{txt}: {qs:?}");
        }
        // BLK-2b: 쉼표 자리 묶음 분모는 유효한 비율이다.
        let (qs, _) = quantities_ex("1,000분의 25").expect("quantities_ex");
        assert_eq!(qs.len(), 1, "{qs:?}");
        assert_eq!(qs[0].1.lo, Q::new(BigInt::from(25), BigInt::from(1000)));
        let (qs, _) = quantities_ex("10,000분의 5 이상").expect("quantities_ex");
        assert_eq!(qs.len(), 1, "{qs:?}");
        // BLK-3: 복합 금액 쉼표 묶음·분자 꼬리·±는 침묵 접히지 않는다.
        for txt in ["1,23만원", "12,3456만원", "1억 1,23만원", "100분의 1,23", "100분의 1.2.3", "±5퍼센트"] {
            let (qs, _) = quantities_ex(txt).expect("quantities_ex");
            assert!(qs.is_empty(), "{txt}: {qs:?}");
        }
        // 양성 대조: 바른 쉼표 묶음 복합 금액은 남는다.
        let (qs, _) = quantities_ex("1억 5,000만원").expect("quantities_ex");
        assert_eq!(qs.len(), 1);
    }

    #[test]
    fn adversarial_review_round2_blk_cases_23() {
        // R2 BLK-1: 맨 월은 관계어가 붙어도 달력의 달이라 기간이 되지 않는다.
        for txt in ["3월부터 시행한다", "3월부터 6월까지", "5월까지 제출하여야 한다", "6월 전까지"] {
            let (qs, _) = quantities_ex(txt).expect("quantities_ex");
            assert!(qs.is_empty(), "{txt}: {qs:?}");
        }
        let (qs, _) = quantities_ex("3개월 이내, 1-2월부터 시행").expect("quantities_ex");
        assert_eq!(qs.len(), 1, "{qs:?}");
        assert_eq!(qs[0].1.hi, Some(Q::from_integer(BigInt::from(3))));
        let (qs, _) = quantities_ex("3개월 이내, 3월부터 6월까지").expect("quantities_ex");
        assert_eq!(qs.len(), 1, "{qs:?}");
        assert_eq!(qs[0].1.lo, Q::zero());
        let (qs, _) = quantities_ex("5일 이내, 1-2일이내신고").expect("quantities_ex");
        assert_eq!(qs.len(), 1, "{qs:?}");
        // 양성: 붙여 쓴 관계어·범위는 남는다 (NB-1 대조 고정).
        let (qs, _) = quantities_ex("30일을초과하여").expect("quantities_ex");
        assert_eq!(qs.len(), 1, "{qs:?}");
        assert_eq!(qs[0].1.lo, Q::from_integer(BigInt::from(30)));
        let (qs, _) = quantities_ex("15일부터25일까지").expect("quantities_ex");
        assert_eq!(qs.len(), 1, "{qs:?}");
        // R2 BLK-2: 다중 구간 복합 수량의 잘못된 앞 구간이 하위 구간만 남기지 않는다.
        for txt in ["1,23억 5,000만원", "1,23조 5,000억원", "1,2시간 30분", "1,10년 6개월", "100분의 12,3456"] {
            let (qs, _) = quantities_ex(txt).expect("quantities_ex");
            assert!(qs.is_empty(), "{txt}: {qs:?}");
        }
        let (qs, _) = quantities_ex("1시간 30분").expect("quantities_ex");
        assert_eq!(qs.len(), 1);
        let (qs, _) = quantities_ex("1년 6개월").expect("quantities_ex");
        assert_eq!(qs.len(), 1);
    }

    #[test]
    fn adversarial_review_round3_blk_cases_23() {
        for txt in ["제1조 원인으로 인하여 10만원 이하", "제2조 원인이 된 경우 100만원 이하", "제5조 원에 한하여 100만원 이하"] {
            let (qs, _) = quantities_ex(txt).expect("quantities_ex");
            assert_eq!(qs.len(), 1, "{txt}: {qs:?}");
        }
        for txt in ["10만원이상부터 100만원이하까지", "3개월이내일 것", "1년이상일 경우", "30일이내라고", "3개월이내임을", "3년이상자"] {
            let (qs, _) = quantities_ex(txt).expect("quantities_ex");
            assert!(!qs.is_empty(), "{txt}: {qs:?}");
        }
        let (qs, _) = quantities_ex("5일 이내, 1-2일 이내신고").expect("quantities_ex");
        assert_eq!(qs.len(), 1, "{qs:?}");
    }

    #[test]
    fn adversarial_review_round4_blk_cases_23() {
        for txt in ["3개월이내여야 한다", "30일이내라는 조건", "30일이내라야 유효하다", "3개월이내란 뜻", "3개월이내였다", "30일이내였고", "3개월이내입니다", "10만원이상여야"] {
            let (qs, _) = quantities_ex(txt).expect("quantities_ex");
            assert!(!qs.is_empty(), "{txt}: {qs:?}");
        }
        let (qs, _) = quantities_ex("5일 이내, 1-2일이내신고").expect("quantities_ex");
        assert_eq!(qs.len(), 1, "{qs:?}");
    }
}
