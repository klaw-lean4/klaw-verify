//! ksemcheck.quantities_ex / quantities / mask_nonbounds / qual_template / qual_window 포팅.
use crate::py::{py_int, pyre, strip_all_ws};
use num_bigint::BigInt;
type BigRational = num_rational::Ratio<BigInt>;
use num_traits::{One, Signed, Zero};
use regex::Regex;
use std::sync::OnceLock;

pub struct Rx {
    pub qty: Regex,
    ratio: Regex,
    date: Regex,
    rate: Regex,
    period_after: Regex,
    period_before: Regex,
    ym: Regex,
    hm: Regex,
    comp_krw: Regex,
    frac: Regex,
}

const NUM: &str = r"(\d+(?:,\d{3})*(?:\.\d+)?)";

pub fn rx() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| Rx {
        qty: pyre(&format!(
            r"{NUM}\s*(년|개월|월|주|일|시간|분|억\s*원|천만\s*원|백만\s*원|만\s*원|천\s*원|원|명|인|퍼센트|%)\s*(이내|이상|이하|미만|(?:[을를]\s*)?초과|부터|까지|전까지)?"
        )),
        ratio: pyre(r"(\d+(?:,\d{3})*)\s*분의\s*(\d+(?:,\d{3})*)\s*(이상|이하|미만|(?:[을를]\s*)?초과)?"),
        date: pyre(concat!(
            r"\d{4}\s*년(?:\s*\d{1,2}\s*월)?(?:\s*\d{1,2}\s*일)?|\d{1,2}\s*월\s*\d{1,2}\s*일|",
            r"\d{1,2}\s*월\s*(?:말일?|초|중|분)|(?:매년|매월|매분기)\s*\d{1,2}\s*(?:월|일)"
        )),
        rate: pyre(concat!(
            r"\d+\s*(?:(?:주일|주|일|개월|월|년)\s*(?:에|당|마다)?|시간\s*(?:에|당|마다))\s*[\d,.]+\s*(?:시간|분|일|회|명|원|만원)|",
            r"\d+\s*시간\s*[\d,.]+\s*(?:회|명|원|만원)"
        )),
        // PERIOD_AFTER.match(text, pos): 자리에 붙여 맞춘다
        period_after: pyre(r"^\s*(?:이내|이상|이하)?\s*마다"),
        // PERIOD_BEFORE.search(text, 0, end): '매\s*$' 는 끝(또는 끝 줄바꿈 앞)에서 맞는다. \s 가 줄바꿈을 먹으므로 \z 와 같다
        period_before: pyre(r"매\s*\z"),
        ym: pyre(r"(\d+)\s*년\s*(\d+)\s*개월"),
        hm: pyre(r"(\d+)\s*시간\s*(\d+)\s*분"),
        comp_krw: pyre(r"(\d[\d,.]*(?:\s*(?:조|억|천만|백만|십만|만|천|백)\s*(?:\d[\d,.]*)?)+)\s*원"),
        frac: pyre(r"(\d+(?:,\d{3})*)\s*⁄\s*(\d+(?:,\d{3})*)\s*(이상|이하|미만|(?:[을를]\s*)?초과)?"),
    })
}

/// `\([^()]*\)` 를 변화 없을 때까지 " " 로 바꾸는 것과 같은 결과를 한 번의 선형 훑기로 낸다 (#910).
/// 가장 바깥의 짝지어진 괄호 덩어리(안에 든 것은 통째로)가 바뀌고, 짝이 없는 괄호는 남는다.
fn strip_nested_parens(text: &str) -> String {
    let mut stack: Vec<usize> = Vec::new();
    let mut pairs: Vec<(usize, usize, Option<usize>)> = Vec::new();
    // 짝지어진 열림 위치 표시. 해시 집합 대신 위치 배열을 써서 괄호가
    // 몰린 입력에서도 해싱 비용과 항목당 메모리 없이 선형으로 끝난다 (#910).
    let mut matched = vec![false; text.len()];
    for (i, b) in text.bytes().enumerate() {
        if b == b'(' {
            stack.push(i);
        } else if b == b')' {
            if let Some(open) = stack.pop() {
                pairs.push((open, i + 1, stack.last().copied()));
                matched[open] = true;
            }
        }
    }
    let mut spans: Vec<(usize, usize)> = pairs
        .into_iter()
        .filter(|(_, _, parent)| parent.map_or(true, |p| !matched[p]))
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

pub fn mask_nonbounds(text: &str) -> String {
    let r = rx();
    let mut text = r.date.replace_all(text, " ").into_owned();
    text = r.rate.replace_all(&text, " ").into_owned();
    strip_nested_parens(&text)
}

/// (lo, hi, lo_open, hi_open), hi None = 열림
pub type Iv = (BigRational, Option<BigRational>, bool, bool);

/// 단위 바로 뒤에 붙은 한글이 조사·꾸밈말이 아니면 다른 낱말의 일부로 본다(`3원칙`·`3주식회사`·`3시간표`·`3명칭`) (#821).
/// 접미 접두 일치만 보면 `3일전망`(`전`)·`3명만세`(`만`)·`3년간격`(`간`)이 통과하고, 반대로
/// `3일내에`·`3일째에`·`3년차에`·`3개월분`·`3일사이에` 같은 진짜 수량이 사라진다 (#22 리뷰).
/// 가장 긴 접미를 고른 뒤 그 뒤가 조사·어미로 이어지는지까지 본다.
const UNIT_SUFFIXES: &[&str] = &[
    "에서",
    "에게",
    "에도",
    "으로",
    "까지",
    "부터",
    "마다",
    "동안",
    "이내",
    "이상",
    "이하",
    "미만",
    "초과",
    "전까지",
    "이나",
    "짜리",
    "가량",
    "정도",
    "대로",
    "안에",
    "사이",
    "상당",
    "어치",
    "이",
    "가",
    "은",
    "는",
    "을",
    "를",
    "의",
    "에",
    "로",
    "도",
    "만",
    "전",
    "후",
    "간",
    "씩",
    "반",
    "당",
    "쯤",
    "내",
    "째",
    "차",
    "분",
    "인",
    "권",
];
/// 접미 뒤에 이어질 수 있는 조사·어미 (`3일전까지`·`3개월분을`·`3년간의`·`3일이고`).
const UNIT_SUFFIX_TAILS: &[&str] = &[
    "에서", "에게", "에도", "으로", "까지", "부터", "마다", "이나", "라도", "조차", "마저", "밖에",
    "처럼", "보다", "든지", "지만", "이", "가", "은", "는", "을", "를", "의", "에", "로", "도",
    "만", "면", "나", "든", "와", "과", "뿐", "인", "고", "다", "며",
];

fn unit_boundary_ok(t: &str, unit_end: usize, u: &str) -> bool {
    // 맨 `월` 은 달력의 달(`3월에 시행`)로 읽힐 수 있어 구간 수량으로 보지 않는다. 기간은 `개월` 로 쓴다.
    if u == "월" {
        return false;
    }
    let rest = &t[unit_end..];
    let Some(c) = rest.chars().next() else {
        return true;
    };
    if !('\u{ac00}'..='\u{d7a3}').contains(&c) {
        return true;
    }
    let Some(suf) = UNIT_SUFFIXES
        .iter()
        .filter(|s| rest.starts_with(**s))
        .max_by_key(|s| s.len())
    else {
        return false;
    };
    // `분` 은 기간·금액의 몫(`3개월분`·`3일분`)만 살리고 인원(`3인분`)·분 단위 자체(`3분분`)는 살리지 않는다.
    if *suf == "분" && matches!(u, "명" | "인" | "분") {
        return false;
    }
    // `권` 은 화폐 액면(`1만원권`·`5천원권`)만 살리고 기간·인원 복합어(`3일권`·`5인권`)는 살리지 않는다 (#23).
    if *suf == "권" && !u.ends_with('원') {
        return false;
    }
    let tail = &rest[suf.len()..];
    match tail.chars().next() {
        None => true,
        Some(c) if !('\u{ac00}'..='\u{d7a3}').contains(&c) => true,
        // 서술격 관형사형 `-인`(`10만원인 경우`) 뒤에는 격조사가 붙지 않는다. `원인으로`·`원인이`는 명사 `원인`이다 (#23).
        Some(_) => *suf != "인" && UNIT_SUFFIX_TAILS.iter().any(|s| tail.starts_with(s)),
    }
}

fn unit(u: &str) -> Option<(&'static str, Option<u64>)> {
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

/// Fraction("123.45") (쉼표는 지운 뒤)
fn frac_of(s: &str) -> BigRational {
    match s.split_once('.') {
        None => BigRational::from_integer(py_int(s)),
        Some((a, b)) => {
            let num = py_int(&format!("{a}{b}"));
            let den = num_traits::pow(BigInt::from(10), b.chars().count());
            BigRational::new(num, den)
        }
    }
}

fn put(
    out: &mut Vec<(&'static str, Iv)>,
    kind: &'static str,
    lo: BigRational,
    hi: Option<BigRational>,
    lo_o: bool,
    hi_o: bool,
) {
    let (mut lo, mut hi, mut lo_o, mut hi_o) = (lo, hi, lo_o, hi_o);
    if let Some(pos) = out.iter().position(|(k, _)| *k == kind) {
        let (plo, phi, plo_o, phi_o) = out[pos].1.clone();
        if lo > plo {
        } else if plo > lo {
            lo = plo;
            lo_o = plo_o;
        } else {
            lo_o = lo_o || plo_o;
        }
        match (&phi, &hi) {
            (None, _) => {}
            (Some(_), None) => {
                hi = phi;
                hi_o = phi_o;
            }
            (Some(p), Some(h)) => {
                if h < p {
                } else if p < h {
                    hi = phi;
                    hi_o = phi_o;
                } else {
                    hi_o = hi_o || phi_o;
                }
            }
        }
        out[pos].1 = (lo, hi, lo_o, hi_o);
    } else {
        out.push((kind, (lo, hi, lo_o, hi_o)));
    }
}

fn parse_small_krw(t: &str) -> Option<BigRational> {
    let mut v = BigRational::zero();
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
                BigRational::one()
            } else {
                if num.matches('.').count() > 1 {
                    return None;
                }
                frac_of(&num)
            };
            v += f * BigRational::from_integer(BigInt::from(u));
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
            if f >= BigRational::from_integer(BigInt::from(prev)) {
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
        if run.matches('.').count() > 1
            || int_part.len() != run.len() && run[int_part.len() + 1..].contains(',')
        {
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
    let mut s: String = raw
        .chars()
        .filter(|&c| !(klaw_xml::py::is_space(c) || c == ','))
        .collect();
    if s.is_empty() {
        return None;
    }
    let mut total = BigRational::zero();
    let mut had_higher = false;
    for (u, pow10) in [("조", 12usize), ("억", 8), ("만", 4)] {
        if let Some(pos) = s.find(u) {
            let head = &s[..pos];
            let rest = &s[pos + u.len()..];
            if rest.contains(u) {
                return None;
            }
            let h = if head.is_empty() {
                BigRational::one()
            } else {
                parse_small_krw(head)?
            };
            if had_higher && h >= BigRational::from_integer(BigInt::from(10_000)) {
                return None;
            }
            let scale = BigRational::from_integer(num_traits::pow(BigInt::from(10), pow10));
            total += h * scale;
            s = rest.to_string();
            had_higher = true;
        }
    }
    if !s.is_empty() {
        let rem = parse_small_krw(&s)?;
        if had_higher && rem >= BigRational::from_integer(BigInt::from(10_000)) {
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

fn is_art_sep(c: char) -> bool {
    matches!(
        c,
        '·' | 'ㆍ' | '・' | '⋅' | ',' | '~' | '∼' | '〜' | '-' | '−' | '–' | '—'
    )
}

fn ends_with_je_digits(s: &str) -> bool {
    let mut saw_digit = false;
    for c in s.chars().rev() {
        if c.is_ascii_digit() {
            saw_digit = true;
        } else if is_art_sep(c) || klaw_xml::py::is_space(c) {
        } else if c == '제' {
            return saw_digit;
        } else {
            return false;
        }
    }
    false
}

/// `comp_krw` 매칭 직전 텍스트가 조문 접두(`제`, `제1·`, `제1, `, `제1~` 등)로 끝나는지 본다 (#23).
fn preceded_by_article_je(prefix: &str) -> bool {
    let p = prefix.trim_end_matches(klaw_xml::py::is_space);
    if p.ends_with('제') {
        return true;
    }
    p.chars().next_back().is_some_and(is_art_sep) && ends_with_je_digits(p)
}

/// 수량 숫자 바로 앞이 공백 없는 가지 조·항·호 접두(`제1조의`, `제1·2조의`, `제1조의2·` 등)인지 본다 (#23).
fn preceded_by_subarticle_prefix(prefix: &str) -> bool {
    let mut p = prefix;
    if p.chars().next_back().is_some_and(is_art_sep) {
        let trimmed = p.trim_end_matches(|c: char| c.is_ascii_digit() || is_art_sep(c));
        if trimmed.len() == p.len() {
            return false;
        }
        p = trimmed;
    }
    for suf in ["조의", "항의", "호의"] {
        if let Some(before) = p.strip_suffix(suf) {
            return ends_with_je_digits(before);
        }
    }
    false
}

fn is_korean_krw_unit_only(s: &str) -> bool {
    let r = s.trim_matches(klaw_xml::py::is_space);
    !r.is_empty()
        && r.chars().all(|c| {
            matches!(c, '조' | '억' | '천' | '백' | '십' | '만') || klaw_xml::py::is_space(c)
        })
        && r.chars()
            .any(|c| matches!(c, '조' | '억' | '천' | '백' | '십' | '만'))
}

pub fn normalize_compound_units(text: &str) -> String {
    let r = rx();
    // 잘못된 숫자 꼬리 뒤의 복합 수량은 접지 않는다. 접으면 `1,2시간 30분`이
    // `1,150분`이라는 바른 쉼표 묶음으로 합성된다 (#23).
    let t =
        r.ym.replace_all(text, |c: &regex::Captures| {
            if malformed_number_tail(text, c.get(0).unwrap().start()) {
                c[0].to_string()
            } else {
                format!("{}개월", py_int(&c[1]) * 12 + py_int(&c[2]))
            }
        })
        .into_owned();
    let t =
        r.hm.replace_all(&t, |c: &regex::Captures| {
            if malformed_number_tail(&t, c.get(0).unwrap().start()) {
                c[0].to_string()
            } else {
                format!("{}분", py_int(&c[1]) * 60 + py_int(&c[2]))
            }
        })
        .into_owned();
    let mut out = String::with_capacity(t.len());
    let mut last = 0usize;
    for m in r.comp_krw.captures_iter(&t) {
        let m0 = m.get(0).unwrap();
        out.push_str(&t[last..m0.start()]);
        let amt = &m[1];
        let mut kept_prefix: Option<&str> = None;
        let mut kept_sep = "";
        let replaced = if preceded_by_article_je(&t[..m0.start()]) && amt.contains('조') {
            if let Some(jpos) = amt.find('조') {
                let after_jo = &amt[jpos + '조'.len_utf8()..];
                let ws_len =
                    after_jo.len() - after_jo.trim_start_matches(klaw_xml::py::is_space).len();
                let keep_prefix = &amt[..jpos + '조'.len_utf8() + ws_len];
                let rem = &after_jo[ws_len..];
                kept_prefix = Some(keep_prefix);
                if rem.chars().any(|c| c.is_ascii_digit()) || is_korean_krw_unit_only(rem) {
                    parse_krw_amount(rem).map(|w| format!("{keep_prefix}{w}원"))
                } else {
                    // `제1조 원인으로`처럼 금액이 없는 조문 인용은 원문 그대로 둔다.
                    // 센티널을 내면 뒤의 유효 금액까지 poison된다 (#23).
                    Some(format!("{keep_prefix}{rem}원"))
                }
            } else {
                None
            }
        } else if preceded_by_subarticle_prefix(&t[..m0.start()]) {
            let digits_len = amt.len() - amt.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let after_num = &amt[digits_len..];
            let ws_len =
                after_num.len() - after_num.trim_start_matches(klaw_xml::py::is_space).len();
            let keep_prefix = &amt[..digits_len + ws_len];
            let rem = &after_num[ws_len..];
            kept_prefix = Some(keep_prefix);
            // 숫자와 화폐 단위가 공백 없이 붙은 `제1조의2억원`에서는 가지 번호(`2`)와 금액(`억`)을
            // 구분자 없이 잇자 `2100000000원`처럼 자릿수가 합병되고 금액이 사라진다(blk-1).
            // 공백판 `제1조의2 억원`과 같이 구분자를 하나 두어 `제1조의2 100000000원`으로 접는다.
            let sep = if ws_len == 0 { " " } else { "" };
            kept_sep = sep;
            if !rem.is_empty()
                && unit_boundary_ok(&t, m0.end(), "원")
                && (rem.chars().any(|c| c.is_ascii_digit()) || is_korean_krw_unit_only(rem))
            {
                parse_krw_amount(rem).map(|w| format!("{keep_prefix}{sep}{w}원"))
            } else {
                Some(format!("{keep_prefix}{rem}원"))
            }
        } else {
            parse_krw_amount(amt).map(|w| format!("{w}원"))
        };
        match replaced {
            Some(rep) => out.push_str(&rep),
            // 파싱 실패한 복합 금액을 원문으로 남기면 하위 구간만 부분 매칭돼
            // 잘못된 정확값이 된다 (`1,23억 5,000만원` -> 5,000만원). 조문 접두는
            // 남기고 쉼표 꼬리 표지를 내어 won 구간 전체를 버리게 한다 (#23).
            None => {
                if let Some(kp) = kept_prefix {
                    out.push_str(kp);
                }
                out.push_str(kept_sep);
                out.push_str(",0원");
            }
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
                ',' | '.'
                    | '-'
                    | '_'
                    | '~'
                    | '\u{2212}'
                    | '\u{ff0d}'
                    | '\u{2013}'
                    | '\u{2014}'
                    | '\u{223c}'
                    | '\u{ff5e}'
                    | '\u{ff0c}'
                    | '\u{ff0e}'
                    | '\u{00b1}'
            )
    })
}

fn next_is_non_hangul(s: &str) -> bool {
    s.chars()
        .next()
        .is_none_or(|c| !('\u{ac00}'..='\u{d7a3}').contains(&c))
}

/// 관계어 바로 뒤에 붙은 한글이 조사·어미이면 수량 문맥이 이어지고, 명사 어간이
/// 붙으면 (`1-2일이내신고`·`30일이내일정`·`30일이내네트워크`) 수량이 아니라 복합 낱말의 일부다 (#23).
fn rel_boundary_ok(text: &str, end: usize) -> bool {
    let rest = &text[end..];
    if next_is_non_hangul(rest) {
        return true;
    }
    const OPEN_TAILS: &[&str] = &[
        "하여", "하고", "하면", "해서", "해야", "으로", "든지", "라도", "조차", "마저", "밖에",
        "처럼", "보다", "지만", "부터", "까지", "라고", "라면", "라서", "라는", "라야", "라니",
        "라던", "라든", "라기", "라며", "여야", "여서", "여도", "입니", "니까", "므로", "는데",
        "면서", "도록", "거나", "하", "해", "되", "된", "인", "에", "로", "시", "의", "를", "을",
        "은", "는", "이", "가", "도", "만", "와", "과", "나", "며", "고", "다", "면", "임", "든",
        "듯", "바", "수", "였",
    ];
    if OPEN_TAILS.iter().any(|s| rest.starts_with(s)) {
        return true;
    }
    if let Some(after) = rest.strip_prefix("일") {
        return next_is_non_hangul(after)
            || ["것", "때", "경우", "뿐", "지", "까"]
                .iter()
                .any(|w| after.starts_with(w));
    }
    if let Some(after) = rest.strip_prefix("자") {
        return next_is_non_hangul(after)
            || after.starts_with("마자")
            || UNIT_SUFFIX_TAILS.iter().any(|w| after.starts_with(w));
    }
    if let Some(after) = rest.strip_prefix("게") {
        return next_is_non_hangul(after)
            || ["끔", "는", "도", "만"]
                .iter()
                .any(|w| after.starts_with(w));
    }
    if let Some(after) = rest.strip_prefix("네요") {
        return next_is_non_hangul(after);
    }
    for s in ["라", "란", "죠", "네", "여"] {
        if let Some(after) = rest.strip_prefix(s) {
            return next_is_non_hangul(after);
        }
    }
    false
}

pub fn quantities_ex(text: &str) -> Vec<(&'static str, Iv)> {
    let r = rx();
    let text = r
        .ratio
        .replace_all(text, |c: &regex::Captures| c[0].replace("분의", "⁄"))
        .into_owned();
    let text = mask_nonbounds(&text);
    let text = normalize_compound_units(&text);
    let mut out: Vec<(&'static str, Iv)> = Vec::new();
    let mut exact: Vec<(&'static str, u32)> = Vec::new();
    let zero = || BigRational::zero();
    for m in r.qty.captures_iter(&text) {
        let all = m.get(0).unwrap();
        let u_match = m.get(2).unwrap();
        let u = strip_all_ws(u_match.as_str());
        // 생산자 klaw-rec와 같은 단위 경계: 달력 `월`·`3원칙` 같은 비수량 낱말은
        // 수량이 아니므로 malformed 꼬리 판정·poison 대상에서도 뺀다 (#23 BLK-1).
        // 맨 `월`은 관계어가 붙어도 달력의 달이다 (`3월부터`를 기간으로 읽지 않는다).
        // 쉼표·소수점 꼬리(`제1조의2,0원` 파싱 실패 센티널 포함)와 쉼표·소수점이 든 숫자
        // (`제1조의2,000원`)는 subarticle 가지번호로 건너뛰지 않고 poison·충돌 판정 대상으로 둔다 (#23 blk-1).
        let num_txt = &m[1];
        let punct_tail = text[..all.start()]
            .chars()
            .next_back()
            .is_some_and(|c| matches!(c, ',' | '.'));
        let subarticle_num = preceded_by_subarticle_prefix(&text[..all.start()])
            && !punct_tail
            && !num_txt.contains(',')
            && !num_txt.contains('.');
        if u == "월" || subarticle_num {
            continue;
        }
        match m.get(3) {
            // 관계어 없이 붙은 낱말은 단위 경계로 거른다 (`3원칙`·`2일전망`).
            None => {
                if !unit_boundary_ok(&text, u_match.end(), &u) {
                    continue;
                }
            }
            // 관계어가 단위에 붙어 있으면 관계어 뒤 경계를 본다 (`30일을초과하여`는
            // 살리고 `1-2일이내신고`는 복합 낱말로 거른다). 띄어 쓴 관계어는 확정이다.
            Some(rel)
                if rel.start() == u_match.end() || malformed_number_tail(&text, all.start()) =>
            {
                if !rel_boundary_ok(&text, all.end()) {
                    continue;
                }
            }
            Some(_) => {}
        }
        if malformed_number_tail(&text, all.start()) {
            // 잘못된 표기의 참값을 모르므로 같은 종류의 다른 구간까지 버린다.
            // 꼬리만 건너뛰면 `5일-10일`에서 앞의 `5일` 정확값만 남아 구간이 좁아진다.
            if let Some((kind, _)) = unit(&u) {
                match exact.iter_mut().find(|(k, _)| *k == kind) {
                    Some(e) => e.1 = e.1.max(2),
                    None => exact.push((kind, 2)),
                }
            }
            continue;
        }
        // `인당`·`명당`은 인원 정확값이 아니라 비율 분모다. `당첨`의 `당`은 제외한다 (#23).
        if matches!(u.as_str(), "인" | "명") {
            let rest = text[u_match.end()..].trim_start_matches(klaw_xml::py::is_space);
            if rest.starts_with('당') && !rest.starts_with("당첨") {
                continue;
            }
        }
        if r.period_after.is_match(&text[all.end()..])
            || r.period_before.is_match(&text[..all.start()])
        {
            continue;
        }
        let mut v = frac_of(&m[1].replace(',', ""));
        let (kind, mul) = unit(&u).expect("UNIT 표에 없는 단위");
        v = match mul {
            None => v / BigRational::from_integer(BigInt::from(100)),
            Some(k) => v * BigRational::from_integer(BigInt::from(k)),
        };
        let rel = norm_rel(m.get(3).map(|x| x.as_str()));
        let (mut lo, mut hi) = match rel {
            None => (v.clone(), Some(v.clone())),
            Some("이상") | Some("초과") | Some("부터") => (v.clone(), None),
            _ => (zero(), Some(v.clone())),
        };
        let (mut lo_o, mut hi_o) = (rel == Some("초과"), rel == Some("미만"));
        if matches!(rel, Some("미만") | Some("초과")) && kind == "person" && v.denom().is_one()
        {
            if rel == Some("미만") {
                if v.is_positive() {
                    hi = hi.map(|h| h - BigRational::one());
                    hi_o = false;
                }
                // "0명 미만" 등은 [0, 0) 으로 유지해 음수 경계(-1) 방출을 막는다 (#535).
            } else {
                lo = lo + BigRational::one();
                lo_o = false;
            }
        }
        if rel.is_none() {
            match exact.iter_mut().find(|(k, _)| *k == kind) {
                Some(e) => e.1 += 1,
                None => exact.push((kind, 1)),
            }
        }
        put(&mut out, kind, lo, hi, lo_o, hi_o);
    }
    for m in r.frac.captures_iter(&text) {
        if malformed_number_tail(&text, m.get(0).unwrap().start()) {
            match exact.iter_mut().find(|(k, _)| *k == "ratio") {
                Some(e) => e.1 = e.1.max(2),
                None => exact.push(("ratio", 2)),
            }
            continue;
        }
        // 분자 뒤에 쉼표·소수점 꼬리가 붙으면 (`100분의 1,23`) 잘린 값으로 접지 않는다.
        let tail = &text[m.get(2).unwrap().end()..];
        let mut tail_chars = tail.chars();
        let malformed_tail = match tail_chars.next() {
            Some(',' | '.') => tail_chars.next().is_some_and(|c| c.is_ascii_digit()),
            Some(c) => c.is_ascii_digit(),
            None => false,
        };
        if malformed_tail {
            match exact.iter_mut().find(|(k, _)| *k == "ratio") {
                Some(e) => e.1 = e.1.max(2),
                None => exact.push(("ratio", 2)),
            }
            continue;
        }
        let den = py_int(&m[1].replace(',', ""));
        let num = py_int(&m[2].replace(',', ""));
        let rel = norm_rel(m.get(3).map(|x| x.as_str()));
        if den.is_zero() {
            continue;
        }
        let v = BigRational::new(num, den);
        let (lo, hi) = match rel {
            None => (v.clone(), Some(v.clone())),
            Some("이상") | Some("초과") | Some("부터") => (v.clone(), None),
            _ => (zero(), Some(v.clone())),
        };
        put(
            &mut out,
            "ratio",
            lo,
            hi,
            rel == Some("초과"),
            rel == Some("미만"),
        );
    }
    out.into_iter()
        .filter(|(k, (lo, hi, lo_o, hi_o))| {
            let ex = exact.iter().find(|(e, _)| e == k).map_or(0, |e| e.1);
            ex < 2
                && match hi {
                    None => true,
                    Some(h) => lo < h || (lo == h && !lo_o && !hi_o),
                }
        })
        .collect()
}

/// quantities(): 닫힌 구간만
pub fn quantities(text: &str) -> Vec<(&'static str, (BigRational, Option<BigRational>))> {
    quantities_ex(text)
        .into_iter()
        .filter(|(_, (_, _, lo_o, hi_o))| !lo_o && !hi_o)
        .map(|(k, (lo, hi, _, _))| (k, (lo, hi)))
        .collect()
}

pub fn qual_template(q: &str) -> String {
    let norm_q = normalize_compound_units(q);
    rx().qty.replace_all(&norm_q, "#").into_owned()
}

pub type Win = (BigInt, Option<BigInt>);

pub fn iv_is_empty(iv: &Iv) -> bool {
    let (lo, hi, lo_o, hi_o) = iv;
    hi.as_ref()
        .is_some_and(|h| lo > h || (lo == h && (*lo_o || *hi_o)))
}

pub fn iv_intersect(a: &Iv, b: &Iv) -> Iv {
    let (la, ha, la_o, ha_o) = a;
    let (lb, hb, lb_o, hb_o) = b;
    let (lo, lo_o) = if la > lb {
        (la.clone(), *la_o)
    } else if lb > la {
        (lb.clone(), *lb_o)
    } else {
        (la.clone(), *la_o || *lb_o)
    };
    let (hi, hi_o) = match (ha, hb) {
        (None, None) => (None, false),
        (None, Some(h)) => (Some(h.clone()), *hb_o),
        (Some(h), None) => (Some(h.clone()), *ha_o),
        (Some(ha), Some(hb)) => {
            if ha < hb {
                (Some(ha.clone()), *ha_o)
            } else if hb < ha {
                (Some(hb.clone()), *hb_o)
            } else {
                (Some(ha.clone()), *ha_o || *hb_o)
            }
        }
    };
    (lo, hi, lo_o, hi_o)
}

pub fn iv_sub(a: &Iv, b: &Iv) -> bool {
    if iv_is_empty(a) {
        return true;
    }
    if iv_is_empty(b) {
        return false;
    }
    let lo_ok = a.0 > b.0 || (a.0 == b.0 && (a.2 || !b.2));
    let hi_ok = match (&a.1, &b.1) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(ha), Some(hb)) => ha < hb || (ha == hb && (a.3 || !b.3)),
    };
    lo_ok && hi_ok
}

pub fn iv_witness_nat(a: &Iv, b: &Iv) -> Option<(BigInt, Win, Win)> {
    if iv_is_empty(a) {
        return None;
    }
    let int_bounds = |(lo, hi, lo_o, hi_o): &Iv| -> (BigInt, Option<BigInt>) {
        let ilo = if lo.is_integer() {
            if *lo_o {
                lo.to_integer() + 1
            } else {
                lo.to_integer()
            }
        } else {
            lo.ceil().to_integer()
        }
        .max(BigInt::zero());
        let ihi = hi.as_ref().map(|h| {
            if h.is_integer() {
                if *hi_o {
                    h.to_integer() - 1
                } else {
                    h.to_integer()
                }
            } else {
                h.floor().to_integer()
            }
        });
        (ilo, ihi)
    };
    let (la, ha) = int_bounds(a);
    if ha.as_ref().is_some_and(|h| h < &la) {
        return None;
    }
    let wa = (la, ha);
    let (lb, hb) = int_bounds(b);
    let wb = if hb.as_ref().is_some_and(|h| h < &lb) {
        (BigInt::one(), Some(BigInt::zero()))
    } else {
        (lb, hb)
    };
    let t = window_witness(&wa, &wb)?;
    Some((t, wa, wb))
}

/// qual_window: 정수 구간만, 하나라도 정수가 아니면 빈 것
#[allow(dead_code)]
pub fn qual_window(q: &str) -> Vec<(&'static str, Win)> {
    let mut out = Vec::new();
    for (kind, (lo, hi)) in quantities(q) {
        if !lo.denom().is_one() || hi.as_ref().is_some_and(|h| !h.denom().is_one()) {
            return Vec::new();
        }
        out.push((kind, (lo.to_integer(), hi.map(|h| h.to_integer()))));
    }
    out
}

pub fn window_witness(wa: &Win, wb: &Win) -> Option<BigInt> {
    let ((la, ha), (lb, hb)) = (wa, wb);
    if la < lb {
        return Some(la.clone());
    }
    if let Some(hb) = hb {
        if ha.as_ref().is_none_or(|ha| ha > hb) {
            let t = std::cmp::max(la.clone(), hb + 1);
            return if ha.as_ref().is_none_or(|ha| &t <= ha) {
                Some(t)
            } else {
                None
            };
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_person_under_does_not_produce_negative_bound() {
        // "0명 미만" 은 [0, 0) 으로 유지해 음수 상한(-1)을 만들지 않아야 한다 (#535).
        assert!(quantities("0명 미만인 경우").is_empty());
        // "5명 미만" 은 기존과 같이 [0, 4] 로 정규화한다.
        let qs = quantities("5명 미만인 경우");
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].0, "person");
        assert_eq!((qs[0].1).0, BigRational::zero());
        assert_eq!(
            (qs[0].1).1,
            Some(BigRational::from_integer(BigInt::from(4)))
        );
    }

    #[test]
    fn compound_units_person_in_ranges_and_krw_intervals_work() {
        let hm = quantities_ex("회의는 1시간 30분 이내로 한다");
        assert_eq!(hm.len(), 1);
        assert_eq!(hm[0].0, "minute");
        assert_eq!((hm[0].1).0, BigRational::zero());
        assert_eq!(
            (hm[0].1).1,
            Some(BigRational::from_integer(BigInt::from(90)))
        );

        let ps = quantities_ex("위원은 15인 이내로 한다");
        assert_eq!(ps.len(), 1);
        assert_eq!(ps[0].0, "person");
        assert_eq!((ps[0].1).0, BigRational::zero());
        assert_eq!(
            (ps[0].1).1,
            Some(BigRational::from_integer(BigInt::from(15)))
        );

        let rng = quantities_ex("15일부터25일까지");
        assert_eq!(rng.len(), 1);
        assert_eq!((rng[0].1).0, BigRational::from_integer(BigInt::from(15)));
        assert_eq!(
            (rng[0].1).1,
            Some(BigRational::from_integer(BigInt::from(25)))
        );
        assert!(!(rng[0].1).2 && !(rng[0].1).3);

        let exc = quantities_ex("30일을초과하여");
        assert_eq!(exc.len(), 1);
        assert_eq!((exc[0].1).0, BigRational::from_integer(BigInt::from(30)));
        assert_eq!((exc[0].1).1, None);
        assert!((exc[0].1).2);

        for (txt, expected) in [
            ("1억 5,000만원으로", 150_000_000i64),
            ("2억 5,000만원으로", 250_000_000),
            ("1억 500만원으로", 105_000_000),
            ("1억 2천5백만원으로", 125_000_000),
            ("1만 5,000원으로", 15_000),
            ("1만 500원으로", 10_500),
        ] {
            let qs = quantities_ex(txt);
            assert_eq!(qs.len(), 1, "{txt}");
            assert_eq!(qs[0].0, "won", "{txt}");
            assert_eq!(
                (qs[0].1).0,
                BigRational::from_integer(BigInt::from(expected)),
                "{txt}"
            );
            assert_eq!(qual_template(txt), "#으로", "{txt}");
        }
    }

    #[test]
    fn mask_nonbounds_handles_deep_and_unmatched_parens_linearly() {
        assert_eq!(mask_nonbounds("a(b(c)d)e"), "a e");
        assert_eq!(mask_nonbounds("a(b)c(d)"), "a c ");
        assert_eq!(mask_nonbounds("(a"), "(a");
        assert_eq!(mask_nonbounds("((a)"), "( ");
        let deep = format!("{}가{} 10일 이내", "(".repeat(40_000), ")".repeat(40_000));
        let t = std::time::Instant::now();
        let masked = mask_nonbounds(&deep);
        assert_eq!(masked, "  10일 이내");
        assert!(
            t.elapsed() < std::time::Duration::from_secs(1),
            "mask_nonbounds too slow: {:?}",
            t.elapsed()
        );
    }
    #[test]
    fn non_unit_fraction_ratio_is_numerator_over_denominator() {
        // "3분의 2" -> ratio 2/3: numerator=2, denominator=3 (swap mutant [3, 2] must fail).
        let qs = quantities_ex("3분의 2");
        assert_eq!(qs.len(), 1);
        assert_eq!(qs[0].0, "ratio");
        assert_eq!(
            (qs[0].1).0,
            BigRational::new(BigInt::from(2), BigInt::from(3))
        );
        assert_eq!(
            (qs[0].1).1,
            Some(BigRational::new(BigInt::from(2), BigInt::from(3)))
        );
        let qs2 = quantities_ex("3분의 2 이상");
        assert_eq!(qs2.len(), 1);
        assert_eq!(
            (qs2[0].1).0,
            BigRational::new(BigInt::from(2), BigInt::from(3))
        );
        assert_eq!((qs2[0].1).1, None);
    }

    #[test]
    fn decimal_frac_of_and_quantities_preserve_exact_power_of_ten_scale() {
        // frac_of("12.34") = 1234/100 = 617/50; scaling by 10^(digits +/- 1) must fail.
        assert_eq!(
            frac_of("12.34"),
            BigRational::new(BigInt::from(617), BigInt::from(50))
        );
        assert_eq!(
            frac_of("0.125"),
            BigRational::new(BigInt::from(1), BigInt::from(8))
        );

        // "연 2.5퍼센트 이상" -> ratio 2.5/100 = 1/40 exactly, 이상 so lower bound only.
        let pct = quantities_ex("연 2.5퍼센트 이상");
        assert_eq!(pct.len(), 1);
        assert_eq!(pct[0].0, "ratio");
        assert_eq!(
            (pct[0].1).0,
            BigRational::new(BigInt::from(1), BigInt::from(40))
        );
        assert_eq!((pct[0].1).1, None);
        assert!(!(pct[0].1).2);
        assert!(!(pct[0].1).3);

        // "1.5억원 이하" -> won interval [0, 150,000,000].
        let won = quantities_ex("1.5억원 이하");
        assert_eq!(won.len(), 1);
        assert_eq!(won[0].0, "won");
        assert_eq!((won[0].1).0, BigRational::zero());
        assert_eq!(
            (won[0].1).1,
            Some(BigRational::from_integer(BigInt::from(150_000_000)))
        );
        assert!(!(won[0].1).2);
        assert!(!(won[0].1).3);
    }

    #[test]
    fn malformed_number_boundaries_do_not_fold_into_valid_quantities_23() {
        // 음성: 부호·잘못된 쉼표/소수점 표기의 꼬리만 읽어 유효 수량으로 접지 않는다 (#23).
        for txt in [
            "-5일",
            "−5일",
            "1,23원",
            "12,3456원",
            "1.2.3원",
            ".5일",
            "3-5일",
            "5일-10일",
            "5일~10일",
            "-3분의 2",
        ] {
            assert!(
                quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        // `명당`·`인당`은 인원 정확값이 아니라 비율 분모다. 금액 수량은 남는다.
        for txt in ["5명당 10만원", "1인당 10만원"] {
            let qs = quantities_ex(txt);
            assert_eq!(qs.len(), 1, "{txt}: {qs:?}");
            assert_eq!(qs[0].0, "won", "{txt}");
        }
        // 양성: 바른 표기와 `당첨`의 `당`은 수량으로 남는다.
        for (txt, kind) in [
            ("5일", "day"),
            ("1,234원", "won"),
            ("5명", "person"),
            ("5명 당첨된다", "person"),
        ] {
            let qs = quantities_ex(txt);
            assert_eq!(qs.len(), 1, "{txt}");
            assert_eq!(qs[0].0, kind, "{txt}");
        }
    }

    #[test]
    fn adversarial_review_blk_cases_23() {
        // BLK-1: 비수량 낱말·달력 월은 유효 구간을 poison하지 않는다 (klaw-rec 패리티).
        for (txt, kind) in [
            ("3개월 이내, 1-2월에 시행", "month"),
            ("10만원 이하, 제1-3원칙", "won"),
            ("5일 이내, 1-2일전망", "day"),
            ("5명 이상, 제1-2명칭", "person"),
        ] {
            let qs = quantities_ex(txt);
            assert_eq!(qs.len(), 1, "{txt}: {qs:?}");
            assert_eq!(qs[0].0, kind, "{txt}");
        }
        // BLK-2a: 원문자 항·호 표지는 숫자 표기의 일부가 아니다.
        for txt in [
            "①5일 이내에 신고하여야 한다",
            "①100만원 이하의 과태료",
            "⑴5일 이내",
        ] {
            assert_eq!(
                quantities_ex(txt).len(),
                1,
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        // BLK-2b: 쉼표 자리 묶음 분모는 유효한 비율이다.
        let qs = quantities_ex("1,000분의 25");
        assert_eq!(qs.len(), 1, "{qs:?}");
        assert_eq!(
            (qs[0].1).0,
            BigRational::new(BigInt::from(25), BigInt::from(1000))
        );
        assert_eq!(quantities_ex("10,000분의 5 이상").len(), 1);
        // BLK-3: 복합 금액 쉼표 묶음·분자 꼬리·±는 침묵 접히지 않는다.
        for txt in [
            "1,23만원",
            "12,3456만원",
            "1억 1,23만원",
            "100분의 1,23",
            "100분의 1.2.3",
            "±5퍼센트",
        ] {
            assert!(
                quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        // 양성 대조: 바른 쉼표 묶음 복합 금액은 남는다.
        assert_eq!(quantities_ex("1억 5,000만원").len(), 1);
    }

    #[test]
    fn adversarial_review_round2_blk_cases_23() {
        // R2 BLK-1: 맨 월은 관계어가 붙어도 달력의 달이라 기간이 되지 않는다.
        for txt in [
            "3월부터 시행한다",
            "3월부터 6월까지",
            "5월까지 제출하여야 한다",
            "6월 전까지",
        ] {
            assert!(
                quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        // 달력 월·복합 낱말이 유효 구간을 poison하거나 좁히지 않는다.
        let qs = quantities_ex("3개월 이내, 1-2월부터 시행");
        assert_eq!(qs.len(), 1, "{qs:?}");
        assert_eq!(
            (qs[0].1).1,
            Some(BigRational::from_integer(BigInt::from(3)))
        );
        let qs = quantities_ex("3개월 이내, 3월부터 6월까지");
        assert_eq!(qs.len(), 1, "{qs:?}");
        assert_eq!((qs[0].1).0, BigRational::zero());
        assert_eq!(quantities_ex("5일 이내, 1-2일이내신고").len(), 1);
        // 양성: 붙여 쓴 관계어·범위는 남는다.
        assert_eq!(quantities_ex("30일을초과하여").len(), 1);
        assert_eq!(quantities_ex("15일부터25일까지").len(), 1);
        // R2 BLK-2: 다중 구간 복합 수량의 잘못된 앞 구간이 하위 구간만 남기지 않는다.
        for txt in [
            "1,23억 5,000만원",
            "1,23조 5,000억원",
            "1,2시간 30분",
            "1,10년 6개월",
            "100분의 12,3456",
        ] {
            assert!(
                quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        assert_eq!(quantities_ex("1시간 30분").len(), 1);
        assert_eq!(quantities_ex("1년 6개월").len(), 1);
    }

    #[test]
    fn adversarial_review_round3_blk_cases_23() {
        // R3 BLK-1: 금액 없는 조문 인용이 뒤 유효 금액을 poison하지 않는다.
        for txt in [
            "제1조 원인으로 인하여 10만원 이하",
            "제2조 원인이 된 경우 100만원 이하",
            "제5조 원에 한하여 100만원 이하",
        ] {
            assert_eq!(
                quantities_ex(txt).len(),
                1,
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        // R3 BLK-2: 붙여 쓴 관계어 뒤 조사·어미는 수량 문맥이다.
        for txt in [
            "10만원이상부터 100만원이하까지",
            "3개월이내일 것",
            "1년이상일 경우",
            "30일이내라고",
            "3개월이내임을",
            "3년이상자",
        ] {
            assert!(
                !quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        // NB-1: 띄어 쓴 관계어라도 잘못된 꼬리+붙은 명사 어절은 유효 구간을 poison하지 않는다.
        assert_eq!(quantities_ex("5일 이내, 1-2일 이내신고").len(), 1);
    }

    #[test]
    fn adversarial_review_round4_blk_cases_23() {
        // R4 BLK-1 + R5 NB-5 (`죠`·`네` 포함): 모음 어간 계사·관형·종결 어미가 붙은 관계어 구간은 탈락하지 않는다.
        for txt in [
            "3개월이내여야 한다",
            "30일이내라는 조건",
            "30일이내라야 유효하다",
            "3개월이내란 뜻",
            "3개월이내였다",
            "30일이내였고",
            "3개월이내입니다",
            "10만원이상여야",
            "3개월이내죠",
            "30일이내네",
            "3개월이내네요",
        ] {
            assert!(
                !quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        // 대조: 붙은 명사 어절은 여전히 거른다.
        assert_eq!(quantities_ex("5일 이내, 1-2일이내신고").len(), 1);
    }

    #[test]
    fn adversarial_review_nb6_followup_cases_23() {
        let won = |n: i64| BigRational::from_integer(BigInt::from(n));

        // 1) NB-1: 다중/가지 조·항·호 인용 접두 및 `원인으로` 명사는 화폐로 접히지 않는다.
        for (txt, hi) in [
            ("제1·2조 원인으로 인하여 10만원 이하", 100_000i64),
            ("제1ㆍ2조 원인으로 인하여 10만원 이하", 100_000),
            ("제1~2조 원인으로 인하여 10만원 이하", 100_000),
            ("제1-2조 원인으로 인하여 10만원 이하", 100_000),
            ("제1, 2조 원인으로 인하여 10만원 이하", 100_000),
            ("제1조의2 원인으로 인하여 10만원 이하", 100_000),
            ("제5조의2 원에 한하여 100만원 이하", 1_000_000),
            ("제4조의2 원내에서 50만원 이하", 500_000),
            ("제1조의2~3 원에 한하여 10만원 이하", 100_000),
            ("별표 2 원인으로 인하여 10만원 이하", 100_000),
        ] {
            let qs = quantities_ex(txt);
            assert_eq!(qs.len(), 1, "{txt}: {qs:?}");
            assert_eq!(qs[0].0, "won", "{txt}");
            assert_eq!((qs[0].1).0, BigRational::zero(), "{txt}");
            assert_eq!((qs[0].1).1, Some(won(hi)), "{txt}");
        }
        assert_eq!(
            normalize_compound_units("제1·2조 원인으로 인하여 10만원 이하"),
            "제1·2조 원인으로 인하여 100000원 이하"
        );
        // 양성 대조: 소유격 `제1조의 2만원` 및 서술격 관형사형 `10만원인 경우`는 그대로 추출된다.
        let qs = quantities_ex("제1조의 2만원");
        assert_eq!(qs.len(), 1);
        assert_eq!((qs[0].1).0, won(20_000));
        let qs = quantities_ex("10만원인 경우");
        assert_eq!(qs.len(), 1);
        assert_eq!((qs[0].1).0, won(100_000));

        // 2) NB-2: 화폐 `상당`·`어치`·`권` 추출 및 비화폐 `3일권`·`3원권리` 거부.
        for (txt, expected) in [
            ("3억 원상당", 300_000_000i64),
            ("1억 원상당의 재산", 100_000_000),
            ("3억 원어치", 300_000_000),
            ("1만원권", 10_000),
            ("5천원권", 5_000),
            ("1만원권으로", 10_000),
        ] {
            let qs = quantities_ex(txt);
            assert_eq!(qs.len(), 1, "{txt}: {qs:?}");
            assert_eq!(qs[0].0, "won", "{txt}");
            assert_eq!((qs[0].1).0, won(expected), "{txt}");
            assert_eq!((qs[0].1).1, Some(won(expected)), "{txt}");
        }
        for txt in ["3일권", "1개월권", "5인권", "3원권리", "3원칙"] {
            assert!(
                quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        assert_eq!(quantities_ex("5일 이내, 1-3일권").len(), 1);

        // 3) NB-3: `제N조` 뒤 무숫자 한글 수사 금액 추출.
        for (txt, expected) in [
            ("제1조 억원", 100_000_000i64),
            ("제1조 만 원", 10_000),
            ("제1조 천만원", 10_000_000),
            ("제1조 백만원", 1_000_000),
            ("제1조의2 억원", 100_000_000),
        ] {
            let qs = quantities_ex(txt);
            assert_eq!(qs.len(), 1, "{txt}: {qs:?}");
            assert_eq!(qs[0].0, "won", "{txt}");
            assert_eq!((qs[0].1).0, won(expected), "{txt}");
            assert_eq!((qs[0].1).1, Some(won(expected)), "{txt}");
        }

        // 4) NB-4: 관계어 뒤 접미 접두 일치 명사 복합어는 거부하고 유효 구간도 poison하지 않는다.
        for txt in [
            "30일이내일정",
            "30일이내일반",
            "3개월이내자격",
            "3개월이내자료",
            "2개월이내게시",
            "30일이내여부",
            "30일이내여건",
            "30일이내입장",
            "30일이내입력",
            "30일이내네트워크",
            "3개월이내네이버",
            "30일이내라인",
            "30일이내라벨",
            "30일이내란말",
        ] {
            assert!(
                quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        assert_eq!(quantities_ex("5일 이내, 1-2일이내일정").len(), 1);
        assert_eq!(quantities_ex("5일 이내, 1-2일이내네트워크").len(), 1);
        for txt in ["30일이내라", "3년이상자의", "3개월이내일것"] {
            assert!(
                !quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }

        // 6) QWEN-F1: 복합 금액 파싱 실패 센티널에서도 `제N조` 인용 접두는 소실되지 않는다.
        for (txt, expected_norm) in [
            ("제1조 1,23억 5,000만원", "제1조 ,0원"),
            ("제12조 1,23억 5,000만원", "제12조 ,0원"),
            ("제1조 1,23원", "제1조 ,0원"),
            ("제1조 1,23만원", "제1조 ,0원"),
            ("제1조 12,3456원", "제1조 ,0원"),
            ("제1·2조 1,23억 5,000만원", "제1·2조 ,0원"),
        ] {
            assert_eq!(normalize_compound_units(txt), expected_norm, "{txt}");
            assert!(
                quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        assert!(quantities_ex("제1조 1,23억 5,000만원 또는 10만원").is_empty());
        assert_eq!(
            normalize_compound_units("제1조 1억 5,000만원"),
            "제1조 150000000원"
        );
    }

    #[test]
    fn adversarial_review_blk1_subarticle_no_space_keeps_amount() {
        let won = |n: i64| BigRational::from_integer(BigInt::from(n));
        // blk-1: 공백 없는 `제N조의N`+화폐 한글단위에서 가지 번호와 금액을 구분자 없이
        // 이어 붙이면 `제1조의2100000000원`처럼 자릿수가 합병되고 금액이 []로 사라진다.
        // 공백판 `제1조의2 억원`과 같이 구분자를 두어 `제1조의2 100000000원`으로 접는다.
        for (txt, expected_norm, expected) in [
            ("제1조의2억원", "제1조의2 100000000원", 100_000_000i64),
            ("제1조의2만원", "제1조의2 10000원", 10_000),
            ("제1조의2천만원", "제1조의2 10000000원", 10_000_000),
            ("제1조의2천만 원", "제1조의2 10000000원", 10_000_000),
            ("제1조의2백만원", "제1조의2 1000000원", 1_000_000),
            ("제1조의2만 5천원", "제1조의2 15000원", 15_000),
            ("제1조의25천만원", "제1조의25 10000000원", 10_000_000),
            ("제1조의2억5천만원", "제1조의2 150000000원", 150_000_000),
            ("제1항의2억원", "제1항의2 100000000원", 100_000_000),
            ("제1호의2만원", "제1호의2 10000원", 10_000),
            ("제1조의2억원의", "제1조의2 100000000원의", 100_000_000),
            ("제1조의2만원을", "제1조의2 10000원을", 10_000),
        ] {
            assert_eq!(normalize_compound_units(txt), expected_norm, "{txt}");
            let qs = quantities_ex(txt);
            assert_eq!(qs.len(), 1, "{txt}: {qs:?}");
            assert_eq!(qs[0].0, "won", "{txt}");
            assert_eq!((qs[0].1).0, won(expected), "{txt}");
            assert_eq!((qs[0].1).1, Some(won(expected)), "{txt}");
        }
        // `이하` 구간도 같은 금액 위에서 [0..금액]으로 유지된다.
        for (txt, hi) in [
            ("제1조의2억원 이하", 100_000_000i64),
            ("제1조의2천만원 이하", 10_000_000),
        ] {
            let qs = quantities_ex(txt);
            assert_eq!(qs.len(), 1, "{txt}: {qs:?}");
            assert_eq!(qs[0].0, "won", "{txt}");
            assert_eq!((qs[0].1).0, BigRational::zero(), "{txt}");
            assert_eq!((qs[0].1).1, Some(won(hi)), "{txt}");
        }
        // 공백판 `제1조의2 억원`(조의2 + 억원=1억)은 기존 동작을 유지한다.
        assert_eq!(
            normalize_compound_units("제1조의2 억원"),
            "제1조의2 100000000원"
        );
        let qs = quantities_ex("제1조의2 억원");
        assert_eq!(qs.len(), 1);
        assert_eq!((qs[0].1).0, won(100_000_000));
    }
    #[test]
    fn adversarial_review_r38442_blk1_sentinel_and_valid_nb1_followup() {
        let won = |n: i64| BigRational::from_integer(BigInt::from(n));
        // blk-1 후속: 공백 없는 가지 번호(`제1조의2`) 뒤 파싱 실패(None) 분기에서 센티널을
        // `제1조의2,0원`으로 붙이면 quantities_ex의 subarticle skip이 이 꼬리를 건너뛰어
        // poison이 풀리고 뒤의 `10만원`이 누출된다. 구분자 한 칸을 두어 `제1조의2 ,0원`으로
        // 남기고, 쉼표 꼬리 센티널은 subarticle skip보다 먼저 poison한다 (#23 blk-1).
        for (txt, expected_norm) in [
            ("제1조의2억 1,23만원", "제1조의2 ,0원"),
            ("제1조의2억 1,23만원 10만원", "제1조의2 ,0원 100000원"),
            (
                "제1조의2억 1,23만원 또는 10만원",
                "제1조의2 ,0원 또는 100000원",
            ),
            ("제1조의21,23만원 10만원", "제1조의21 ,0원 100000원"),
            ("제1조의2,0억원 10만원", "제1조의2 ,0원 100000원"),
            ("제1조의21,23억원 10만원", "제1조의21 ,0원 100000원"),
            ("제1조의2만 1,23원 10만원", "제1조의2 ,0원 100000원"),
            ("제1조의2 1,23만원 10만원", "제1조의2 ,0원 100000원"),
            ("제1조의2,0원", "제1조의2,0원"),
            ("제1조의2,0원 10만원", "제1조의2,0원 100000원"),
            ("제1조의2 ,0원 10만원", "제1조의2 ,0원 100000원"),
            ("제1조의2,000원 10만원", "제1조의2,000원 100000원"),
            ("제1조의2.0원 10만원", "제1조의2.0원 100000원"),
        ] {
            assert_eq!(normalize_compound_units(txt), expected_norm, "{txt}");
            assert!(
                quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        // 대조: 같은 접두의 정상 금액과 `제1조의2~3 원에 한하여 10만원 이하`는 유지된다.
        let qs = quantities_ex("제1조의2억원");
        assert_eq!(qs.len(), 1);
        assert_eq!((qs[0].1).0, won(100_000_000));
        let qs = quantities_ex("제1조의2~3 원에 한하여 10만원 이하");
        assert_eq!(qs.len(), 1);
        assert_eq!((qs[0].1).1, Some(won(100_000)));

        // valid_nb1 후속: 단위 경계가 없는 비수량 낱말에는 구분자를 넣지 않고 원문을 유지한다.
        for txt in [
            "제1조의2만원칙",
            "제1조의2억원의무",
            "제1조의2억원칙",
            "제1조의2만원권리",
            "제1조의2천만원칙",
            "제1조의2백만원칙",
            "제1조의2만 원칙",
            "제1조의2원칙",
        ] {
            assert_eq!(normalize_compound_units(txt), txt, "{txt}");
            assert!(
                quantities_ex(txt).is_empty(),
                "{txt}: {:?}",
                quantities_ex(txt)
            );
        }
        // 대조: 비수량 낱말 뒤에 떨어진 유효 금액 `10만원`은 그대로 추출된다.
        assert_eq!(
            normalize_compound_units("제1조의2만원칙 10만원"),
            "제1조의2만원칙 100000원"
        );
        let qs = quantities_ex("제1조의2만원칙 10만원");
        assert_eq!(qs.len(), 1);
        assert_eq!((qs[0].1).0, won(100_000));
    }
}
