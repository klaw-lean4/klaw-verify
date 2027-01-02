//! 문언 신호 (#142, M): `klawc.py` 의 `_SIG_*`, `days_in`, `text_signals`, `_CIRC_NO`, `_SIG_MSG`, `_first_gap`,
//! `signal_faults` 를 옮긴 것. 법령을 읽을 때(본문을 버리기 전에) 법령마다 결함을 만들어 둔다.
//!
//! 파이썬 정규식의 뒤보기·앞보기·역참조는 Rust `regex` 에 없어서, 그것을 뺀 정규식으로 찾은 뒤 조건을 손으로 보고
//! 어긋나면 한 글자 뒤에서 다시 찾는다(파이썬 finditer 가 그 자리에서 실패하고 다음 자리로 가는 것과 같다).
//! 뺀 정규식이 한 자리에서 낼 수 있는 일치는 하나뿐이라(각 함수 주석) 이렇게 해도 일치 범위가 같다.

use crate::py::*;
use regex::Regex;
use serde_json::{Map, Value};
use std::sync::OnceLock;

type Obj = Map<String, Value>;

fn rx(pat: &str) -> Regex {
    regex::RegexBuilder::new(pat)
        .size_limit(1 << 26)
        .build()
        .unwrap_or_else(|e| panic!("{pat}: {e}"))
}

macro_rules! lazy_rx {
    ($name:ident, $make:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| rx(&$make))
        }
    };
}

// _SIG_SEQ_RX, _SIG_UNIT_RX: 둘러보기 없음
lazy_rx!(
    seq_rx,
    pyre(
        r"(?:제\d+(?:조|항|호)(?:의\d+)?|[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)(?:제\d+(?:조|항|호)(?:의\d+)?|[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]목)+"
    )
);
lazy_rx!(
    unit_rx,
    pyre(
        r"제\d+(조|항|호)(?:의\d+)?|[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허](목)"
    )
);
// _SIG_SEQ_SKIP_RX 의 search: 파이썬 `$`(MULTILINE 아님)는 끝 또는 끝 줄바꿈 바로 앞. 참거짓만 보므로 `\n?\z` 와 같다.
// `\S` 는 파이썬 공백표의 여집합으로.
lazy_rx!(skip_rx, {
    let sp = format!("[{}]", space_class());
    let ns = format!("[^{}]", space_class());
    format!(r"별표{sp}*{ns}*{sp}*\n?\z|(?:법령|법률|령|규칙|고시|훈령|예규|조례|공고){sp}*\n?\z")
});
// _SIG_DATE_RXS 에서 (?<!\d), (?<![\d.]), (?!\d) 를 뺀 것
lazy_rx!(
    date1_rx,
    pyre(r"([1-9]\d{3})년\s*(\d{1,2})월\s*(\d{1,2})일")
);
lazy_rx!(
    date2_rx,
    pyre(r"([1-9]\d{3})\.\s*(\d{1,2})\.\s*(\d{1,2})\.?")
);
// _SIG_DUP_RX 에서 (?<![^\s(]), \1, (?=\s) 를 뺀 것. 낱말들은 첫 글자가 모두 달라 한 자리에서 맞는 낱말은 하나뿐이고,
// \1 은 공백이 아닌 글자로 시작하므로 \s+ 는 공백을 모두 먹는다: 두 낱말이 같을 때 범위가 파이썬과 같다.
lazy_rx!(
    dup_rx,
    pyre(r"(및|또는|그|이|의|을|를|에|는|은|등)\s+(및|또는|그|이|의|을|를|에|는|은|등)")
);
// 「…」·『…』 겹낫표는 한국 법령 인용에 모두 쓰이므로 둘 다 가린다(#217 후속 검증).
lazy_rx!(
    quote_rx,
    r#""[^"]*"|“[^”]*”|「[^」]*」|『[^』]*』|‘[^’]*’|'[^']*'"#.to_string()
);
// HEADING (units 의 조문 머리 지우기, count=1). `^` 는 문자열 처음만.
lazy_rx!(heading_rx, pyre(r"\A\s*제\d+조(?:의\d+)?(?:\([^)]*\))?"));
// 항 본문에만 남은 호 삭제 표지 (#20 잔여): 호 항목으로 쪼개지지 않은
// `2. 삭제 <2024. 6. 1.>` 조각. 뒤 경계(다음 호 표지·줄 끝 등)는
// para_body_deleted_items 가 손으로 본다: `삭제된`·`삭제한다`·
// `삭제 사항은` 같은 산문은 자리 표지가 아니다.
lazy_rx!(deleted_item_rx, r"(?:\A|[\s①-⑳])([0-9]{1,4})(?:의([0-9]{1,4}))?\.\s*삭제(?:\s*(?:<[^>\n]*>|\[[^\]\n]*\]|\([^)\n]*\)|〈[^〉\n]*〉))*".to_string());

const SIG_DAYS: [i64; 12] = [31, 0, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
const CIRC_NO: [&str; 20] = [
    "①", "②", "③", "④", "⑤", "⑥", "⑦", "⑧", "⑨", "⑩", "⑪", "⑫", "⑬", "⑭", "⑮", "⑯", "⑰", "⑱", "⑲",
    "⑳",
];

/// `days_in(y, m)` (lean/KLawC/Core/Calendar.lean 의 daysIn)
pub fn days_in(y: i64, m: i64) -> i64 {
    if y <= 0 {
        return 0;
    }
    if m == 2 {
        return if y.rem_euclid(4) == 0 && (y.rem_euclid(100) != 0 || y.rem_euclid(400) == 0) {
            29
        } else {
            28
        };
    }
    if (1..=12).contains(&m) {
        SIG_DAYS[(m - 1) as usize]
    } else {
        0
    }
}

/// `text[max(0, s - 30): e + 30]` (글자 단위). s, e 는 바이트 위치.
fn ctx(text: &str, s: usize, e: usize, n: usize) -> &str {
    let a = text[..s]
        .char_indices()
        .rev()
        .take(n)
        .last()
        .map_or(s, |(i, _)| i);
    let b = match text[e..].char_indices().nth(n) {
        Some((i, _)) => e + i,
        None => text.len(),
    };
    &text[a..b]
}

fn char_before(text: &str, i: usize) -> Option<char> {
    text[..i].chars().next_back()
}

fn next_pos(text: &str, i: usize) -> usize {
    i + text[i..].chars().next().map_or(1, |c| c.len_utf8())
}

fn s(x: &str) -> Value {
    Value::String(x.to_string())
}

/// 한 신호: (종류, 내용 dict, 원문 조각)
pub struct Signal {
    pub kind: &'static str,
    pub info: Obj,
    pub quote: String,
}

/// 인용 자리와 표 줄을 지운 본문. 파이썬은 인용 글자를 "Q", 표 줄 글자를 " " 로 바꾸어 글자 수를 지키는데,
/// 여기서는 바이트 수까지 지켜 위치를 그대로 원문에 쓸 수 있게 한다: 인용 글자는 같은 바이트 길이의 공백 아닌 글자
/// (낱말·'(' 가 아닌 것), 표 줄 글자는 같은 바이트 길이의 파이썬 공백(4바이트 글자는 2바이트 공백 둘)으로.
/// 같은 어절 찾기에는 공백인지, '(' 인지, 낱말 글자인지만 쓰이므로 결과가 같다.
///
/// 전역 영향(#225 nb1 고정): masked()는 text_signals 의 repeatedWord 중복 어절 검사와
/// para_body_deleted_items 의 삭제 표지 판정이 함께 쓴다. 따라서 quote_rx 가 매치하는
/// 모든 따옴표 — #225 에서 추가된 『…』 겹낫표 포함 — 의 내부는 두 검사 모두에서 가려진다.
/// 『…』 안의 중복 어절은 「…」 와 마찬가지로 repeatedWord 로 잡히지 않는다(#217 후속
/// 일관성). 이 전역 영향은 두 시험이 나눠 고정한다 — repeatedWord 쪽 가림은
/// issue_225_nb1_quote_masking_repeated_word_global_effect, para_body_deleted_items 쪽
/// 『…』 가림은 issue_20_para_body_deleted_item_branch_markers_circle_cap_and_quote_tails.
fn masked(text: &str) -> String {
    let mut tq = String::with_capacity(text.len());
    let mut last = 0;
    for m in quote_rx().find_iter(text) {
        tq.push_str(&text[last..m.start()]);
        for c in m.as_str().chars() {
            tq.push(match c.len_utf8() {
                1 => 'Q',
                2 => 'Ω',
                3 => '丂',
                _ => '𐀀',
            });
        }
        last = m.end();
    }
    tq.push_str(&text[last..]);
    let mut out = String::with_capacity(tq.len());
    for (k, ln) in tq.split('\n').enumerate() {
        if k > 0 {
            out.push('\n');
        }
        if ln.contains('│') || ln.contains('┃') {
            for c in ln.chars() {
                match c.len_utf8() {
                    1 => out.push(' '),
                    2 => out.push('\u{a0}'),
                    3 => out.push('\u{3000}'),
                    _ => out.push_str("\u{a0}\u{a0}"),
                }
            }
        } else {
            out.push_str(ln);
        }
    }
    debug_assert_eq!(out.len(), text.len());
    out
}

/// `text_signals(text)`
pub fn text_signals(text: &str) -> Vec<Signal> {
    let mut out = Vec::new();
    for m in seq_rx().find_iter(text) {
        let rk: Vec<u8> = unit_rx()
            .captures_iter(m.as_str())
            .map(|u| match u.get(1).or_else(|| u.get(2)).unwrap().as_str() {
                "조" => 0,
                "항" => 1,
                "호" => 2,
                _ => 3,
            })
            .collect();
        if rk[0] == 3 || skip_rx().is_match(ctx_before(text, m.start(), 12)) {
            continue;
        }
        if rk.windows(2).any(|w| w[1] <= w[0]) {
            let mut info = Obj::new();
            info.insert("cite".into(), s(m.as_str()));
            out.push(Signal {
                kind: "citeOrder",
                info,
                quote: ctx(text, m.start(), m.end(), 30).to_string(),
            });
        }
    }
    for (k, re) in [date1_rx(), date2_rx()].into_iter().enumerate() {
        let mut pos = 0;
        while pos <= text.len() {
            let Some(c) = re.captures_at(text, pos) else {
                break;
            };
            let m = c.get(0).unwrap();
            let bad_before = match char_before(text, m.start()) {
                Some(b) => is_decimal(b) || (k == 1 && b == '.'),
                None => false,
            };
            let bad_after = k == 1 && text[m.end()..].chars().next().is_some_and(is_decimal);
            if bad_before || bad_after {
                pos = next_pos(text, m.start());
                continue;
            }
            pos = m.end();
            let y = small_int(&c[1]);
            let mo = small_int(&c[2]);
            let d = small_int(&c[3]);
            if mo == 0 || d == 0 {
                continue; // "6월 00일", "2017. 5. 0." 은 자리 표시자
            }
            if d > days_in(y, mo) {
                let mut info = Obj::new();
                info.insert(
                    "date".into(),
                    Value::Array(vec![y.into(), mo.into(), d.into()]),
                );
                info.insert("text".into(), s(m.as_str()));
                out.push(Signal {
                    kind: "invalidDate",
                    info,
                    quote: ctx(text, m.start(), m.end(), 30).to_string(),
                });
            }
        }
    }
    let tq = masked(text);
    let mut pos = 0;
    while pos <= tq.len() {
        let Some(c) = dup_rx().captures_at(&tq, pos) else {
            break;
        };
        let m = c.get(0).unwrap();
        let ok_before = char_before(&tq, m.start())
            .map_or(true, |b| is_space(b) || matches!(b, '(' | '[' | '{'));
        let ok_after = tq[m.end()..].chars().next().map_or(true, |ch| {
            is_space(ch)
                || matches!(
                    ch,
                    '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '·' | 'ㆍ'
                )
        });
        if !(ok_before && &c[1] == &c[2] && ok_after) {
            pos = next_pos(&tq, m.start());
            continue;
        }
        pos = m.end();
        let mut info = Obj::new();
        info.insert("word".into(), s(&c[1]));
        out.push(Signal {
            kind: "repeatedWord",
            info,
            quote: ctx(text, m.start(), m.end(), 30).to_string(),
        });
    }
    out
}

/// `text[max(0, start - n):start]`
fn ctx_before(text: &str, start: usize, n: usize) -> &str {
    let a = text[..start]
        .char_indices()
        .rev()
        .take(n)
        .last()
        .map_or(start, |(i, _)| i);
    &text[a..start]
}

fn get_str<'a>(o: &'a Obj, k: &str) -> Result<&'a str, String> {
    o.get(k)
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("신호 내용에 {k} 가 없다"))
}

/// `_SIG_MSG[kind](info)`
pub fn sig_msg(kind: &str, info: &Obj) -> Result<String, String> {
    Ok(match kind {
        "citeOrder" => format!(
            "인용 '{}'의 단위가 조 > 항 > 호 > 목 순서로 내려가지 않는다",
            get_str(info, "cite")?
        ),
        "invalidDate" => {
            let d = info
                .get("date")
                .and_then(|v| v.as_array())
                .ok_or("date 가 없다")?;
            let y = d.first().and_then(|v| v.as_i64()).ok_or("date[0]")?;
            let mo = d.get(1).and_then(|v| v.as_i64()).ok_or("date[1]")?;
            format!(
                "날짜 '{}'은 달력에 없다({}월은 {}일까지)",
                get_str(info, "text")?,
                d[1],
                days_in(y, mo)
            )
        }
        "repeatedWord" => format!("같은 어절 '{}'가 잇달아 나온다", get_str(info, "word")?),
        k => return Err(format!("모르는 신호 종류: {k}")),
    })
}

/// `_first_gap(nos)`
fn first_gap(nos: &[Code]) -> Option<(Code, Code)> {
    for (k, n) in nos.iter().enumerate() {
        if *n != Code::S(k as i64 + 1) {
            return Some((
                if k > 0 {
                    nos[k - 1].clone()
                } else {
                    Code::ZERO
                },
                n.clone(),
            ));
        }
    }
    None
}

fn f0(n: &Code) -> String {
    match n {
        Code::S(v) if (1..=20).contains(v) => CIRC_NO[(*v - 1) as usize].to_string(),
        n => n.to_string(),
    }
}

/// 항 본문에만 남은 호 삭제 표지의 번호들 (#20 잔여).
///
/// 삭제된 호가 호 항목으로 쪼개지지 않고 항 본문에만 `2. 삭제` 로
/// 남아 있으면 items 번호열에는 그 자리가 없어 itemJump 로 오탐된다.
/// 표지 뒤가 다음 호 표지(`3.`·`3의2.`)·원문자 항 표지(`①`..`⑳`)·`,`·`;`·
/// 줄 끝·본문 끝일 때만 자리 표지로 센다. 이때 `삭제` 뒤의 날짜·연혁 꼬리
/// (`<…>`·`[…]`·`(…)`·`〈…〉`)는 먼저 소비한 뒤 경계를 본다. `2의2. 삭제` 는
/// 제2호 자리가 아니므로 빼고, 산문 속 삭제 언급(`제2호를 삭제한다`,
/// `2. 삭제된 사항`)도 뒤 경계에서 걸러진다. `0. 삭제` 는 자리 표지가 아니고,
/// 따옴표로 인용한 다른 열거(`「별표 1. 가 2. 삭제 3. 나」`·`『별표 1. 가 2. 삭제 3. 나』`)
/// 안의 표지는 따옴표를 가려 무시한다(#217 후속). 다만 따옴표 없이 다른
/// 법령 별표의 열거를 인용한 산문(`「갑법」 별표 1. … 2. 삭제 3. … 의 예에 따른다`)은
/// 여전히 자리 표지로 볼 수 있다(남은 한계).
fn para_body_deleted_items(text: &str) -> Vec<Code> {
    // 인용문 안의 `N. 삭제` 는 인용된 다른 열거라 자리 표지가 아니다.
    // text_signals 의 중복 어절 검사와 같은 따옴표 가림(masked)을 쓴다:
    // 글자 수와 바이트 경계가 그대로라 위치 계산도 원문과 같다.
    let masked_text = masked(text);
    let text = masked_text.as_str();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos <= text.len() {
        let Some(c) = deleted_item_rx().captures_at(text, pos) else {
            break;
        };
        let m = c.get(0).unwrap();
        let rest = text[m.end()..].trim_start_matches([' ', '\t', '\r']);
        let next_marker = {
            let digits = rest.chars().take_while(|ch| ch.is_ascii_digit()).count();
            let after_digits = &rest[digits..];
            let after_sub = if digits > 0 && after_digits.starts_with('의') {
                let sub = &after_digits['의'.len_utf8()..];
                let sub_digits = sub.chars().take_while(|ch| ch.is_ascii_digit()).count();
                if sub_digits > 0 {
                    &sub[sub_digits..]
                } else {
                    after_digits
                }
            } else {
                after_digits
            };
            (digits > 0 && after_sub.starts_with('.'))
                || rest
                    .chars()
                    .next()
                    .is_some_and(|ch| ('①'..='⑳').contains(&ch))
        };
        let terminated = rest.is_empty()
            || rest.starts_with('\n')
            || rest.starts_with([',', ';'])
            || next_marker;
        if terminated && c.get(2).is_none() {
            if let Ok(no) = c[1].parse::<i64>() {
                if no > 0 {
                    out.push(Code::S(no));
                }
            }
        }
        // 거른 조각 뒤에 진짜 표지가 겹쳐 있을 수 있어 한 글자만 전진한다
        pos = if terminated {
            m.end()
        } else {
            next_pos(text, m.start())
        };
    }
    out
}

/// 신호 계산에 쓰는 법령 본문 (compact_law 가 버리기 전에 넘겨준다)
pub struct SArt<'a> {
    pub code: Code,
    pub deleted: bool,
    /// 별표·관계 문서·영문법령 조의 자리 표지(#841). 본문 자리가 제목·영문이라 신호를 세지 않는다.
    pub no_sem: bool,
    pub text: &'a str,
    pub paras: Vec<SPara<'a>>,
}
pub struct SPara<'a> {
    pub no: Code,
    pub deleted: bool,
    pub text: &'a str,
    /// (호 번호, 본문, 삭제 여부). 삭제된 호는 본문을 비워 넘긴다: 본문은
    /// 문언 신호 대상이 아니지만(#839) 번호는 자리 표지라 itemJump 판정에서
    /// 그 자리를 차지해야 한다(#20). 번호까지 빼면 삭제가 있는 항마다
    /// 건너뜀으로 오탐된다. 삭제된 항 번호를 paraJump 에 포함하는 것과 같다.
    pub items: Vec<(Code, String, bool)>,
}

/// `add_signals` 내용 객체가 종류 계약과 맞는지 검증한다 (#24).
/// 내용 칸은 종류별로 정해진 것만 받는다. grade·kind·law·art 같은 결함
/// 정체성 칸이나 모르는 칸이 섞이면 결함 객체에 그대로 덮어써져 등급·
/// 종류·법령이 변조되므로 명시 오류다. 날짜·인용 칸 타입도 함께 본다.
fn validate_add_signal_info(kind: &str, info: &Obj) -> Result<(), String> {
    let allowed: &[&str] = match kind {
        "citeOrder" => {
            get_str(info, "cite")?;
            &["cite"]
        }
        "invalidDate" => {
            let d = info
                .get("date")
                .and_then(|v| v.as_array())
                .ok_or("add_signals 내용에 date 목록이 없다")?;
            if d.len() != 3 || d.iter().any(|v| v.as_i64().is_none()) {
                return Err(format!(
                    "add_signals 내용의 date 가 [연, 월, 일] 정수 셋이 아니다: {:?}",
                    info.get("date")
                ));
            }
            get_str(info, "text")?;
            &["date", "text"]
        }
        "repeatedWord" => {
            get_str(info, "word")?;
            &["word"]
        }
        k => return Err(format!("모르는 신호 종류: {k}")),
    };
    for k in info.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(format!(
                "add_signals 내용에 허용되지 않은 칸 '{k}'가 있다(결함 등급·종류·법령 칸은 덮어쓸 수 없다)"
            ));
        }
    }
    Ok(())
}

/// `signal_faults([l])` (문맥 전용 법령이 아닐 때)
pub fn signal_faults(
    id: &str,
    name: &str,
    arts: &[SArt],
    add_signals: &Value,
) -> Result<Vec<Obj>, String> {
    let base = |kind: &str| {
        let mut o = Obj::new();
        o.insert("grade".into(), s("M"));
        o.insert("law".into(), s(id));
        o.insert("law_name".into(), s(name));
        o.insert("kind".into(), s(kind));
        o
    };
    let mut out = Vec::new();
    let unit = |out: &mut Vec<Obj>,
                code: &Code,
                pno: &Code,
                ino: &Code,
                text: &str|
     -> Result<(), String> {
        for sg in text_signals(text) {
            let mut o = base(sg.kind);
            o.insert("art".into(), code.to_value());
            o.insert("para".into(), pno.to_value());
            o.insert("item".into(), ino.to_value());
            let msg = sig_msg(sg.kind, &sg.info)?;
            o.extend(sg.info);
            o.insert("quote".into(), s(&sg.quote));
            o.insert("msg".into(), s(&msg));
            out.push(o);
        }
        Ok(())
    };
    // units(l)
    for a in arts {
        if a.deleted || a.no_sem {
            continue;
        }
        let head = heading_rx().find(a.text).map_or(0, |m| m.end());
        unit(&mut out, &a.code, &Code::ZERO, &Code::ZERO, &a.text[head..])?;
        for p in &a.paras {
            if p.deleted {
                continue;
            }
            unit(&mut out, &a.code, &p.no, &Code::ZERO, p.text)?;
            for (ino, t, deleted) in &p.items {
                if *deleted {
                    continue;
                }
                unit(&mut out, &a.code, &p.no, ino, t)?;
            }
        }
    }
    // l.get("add_signals", ())
    match add_signals {
        Value::Null => {}
        Value::Array(xs) => {
            for x in xs {
                let t = x
                    .as_array()
                    .filter(|t| t.len() == 4)
                    .ok_or("add_signals 항목이 4짝이 아니다")?;
                let kind = t[1].as_str().ok_or("add_signals 종류")?;
                let info = t[2].as_object().ok_or("add_signals 내용")?;
                validate_add_signal_info(kind, info)?;
                let quote = t[3].as_str().ok_or_else(|| {
                    format!("add_signals 인용(quote)이 문자열이 아니다: {}", t[3])
                })?;
                // 부칙공포일자는 달력에 있는 YYYYMMDD 문자열이거나, 모르면 null 이다.
                // 빈 문자열·부분 날짜를 조용히 addendum_date 로 내보내지 않는다 (#843).
                let add_date =
                    match &t[0] {
                        Value::Null => None,
                        Value::String(s) if s.is_empty() => return Err(
                            "add_signals 의 부칙공포일자가 빈 문자열이다(모르면 null 이어야 한다)"
                                .into(),
                        ),
                        Value::String(s) => {
                            let ok = s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit());
                            let ymd = ok.then(|| {
                                (
                                    s[0..4].parse::<i64>().unwrap_or(0),
                                    s[4..6].parse::<i64>().unwrap_or(0),
                                    s[6..8].parse::<i64>().unwrap_or(0),
                                )
                            });
                            match ymd {
                                Some((y, m, d))
                                    if y >= 1
                                        && (1..=12).contains(&m)
                                        && (1..=days_in(y, m)).contains(&d) =>
                                {
                                    Some(s.clone())
                                }
                                _ => {
                                    return Err(format!(
                                        "add_signals 의 부칙공포일자가 달력 날짜가 아니다: '{s}'"
                                    ))
                                }
                            }
                        }
                        other => {
                            return Err(format!(
                                "add_signals 의 부칙공포일자가 문자열도 null 도 아니다: {other}"
                            ))
                        }
                    };
                let mut o = base(kind);
                o.insert("art".into(), 0.into());
                o.insert("para".into(), 0.into());
                o.insert("item".into(), 0.into());
                o.insert(
                    "addendum_date".into(),
                    add_date.clone().map(Value::String).unwrap_or(Value::Null),
                );
                // 위에서 종류별 허용 칸만 남겼음을 검증했으므로 이 복사는
                // 결함 정체성 칸(grade·kind·law·art 등)을 덮어쓰지 않는다.
                for (k, v) in info {
                    o.insert(k.clone(), v.clone());
                }
                o.insert("quote".into(), s(quote));
                let day = match &add_date {
                    Some(d) => d.clone(),
                    None => "공포일자 미상".to_string(),
                };
                o.insert(
                    "msg".into(),
                    s(&format!("부칙({day}): {}", sig_msg(kind, info)?)),
                );
                out.push(o);
            }
        }
        v => return Err(format!("add_signals 가 목록이 아니다: {v}")),
    }
    // 항·호 번호 건너뜀
    let mut seen: std::collections::HashMap<&Code, usize> = std::collections::HashMap::new();
    for a in arts {
        *seen.entry(&a.code).or_default() += 1;
    }
    for a in arts {
        // 본문 신호와 같이 no_sem 조의 번호 건너뜀도 세지 않는다 (#33).
        if a.deleted || a.no_sem || seen[&a.code] > 1 {
            continue;
        }
        // 삭제된 항 번호도 자리 표지라 포함한다(#20): ①·②삭제·③은 건너뜀이 아니다.
        let mut nos: Vec<Code> = a
            .paras
            .iter()
            .filter(|p| p.no.nz())
            .map(|p| p.no.clone())
            .collect();
        if !nos.is_empty() && nos[0] == Code::S(2) && a.text.contains('①') {
            nos.insert(0, Code::S(1));
        }
        if let Some((g0, g1)) = first_gap(&nos) {
            let mut o = base("paraJump");
            o.insert("art".into(), a.code.to_value());
            o.insert("para".into(), 0.into());
            o.insert("item".into(), 0.into());
            o.insert(
                "numbers".into(),
                Value::Array(nos.iter().map(Code::to_value).collect()),
            );
            let tail = if g0.nz() {
                format!("{} 다음 {}로 이어진다", f0(&g0), f0(&g1))
            } else {
                format!("{}부터 시작한다", f0(&g1))
            };
            o.insert(
                "msg".into(),
                s(&format!(
                    "원문 XML의 {} 항 번호가 {tail}",
                    artlabel(&a.code)
                )),
            );
            out.push(o);
        }
        for p in &a.paras {
            // 삭제된 항 안의 호 번호 빈자리는 세지 않는다(#20): 항 자체가
            // 자리 표지라 그 아래 호 배열은 현행 번호열이 아니다.
            // 살아 있는 호에 번호 없는(0) 호가 섞이면 종전대로 판정을 건너뛰고,
            // 삭제된 호의 0 번호는 자리 표지가 아니라 그냥 뺀다.
            if p.deleted
                || p.items.is_empty()
                || p.items.iter().any(|(n, _, deleted)| !deleted && !n.nz())
            {
                continue;
            }
            // 삭제된 호 번호도 자리 표지라 포함한다(#20).
            let mut bases: Vec<Code> = p
                .items
                .iter()
                .filter(|(n, _, _)| n.nz())
                .filter_map(|(n, _, _)| {
                    let (q, r) = n.divmod1000();
                    (r == 0).then(|| Code::from_dec(&q))
                })
                .collect();
            // 호 항목으로 쪼개지지 않고 항 본문에만 남은 삭제 표지도
            // 자리 표지다(#20 잔여). 이미 번호열에 있는 번호는 중복으로
            // 세지 않고, 현행 번호열 범위 밖 표지는 다른 열거일 수 있어
            // 빈자리만 메운다.
            if let Some(max) = bases.iter().max().cloned() {
                for no in para_body_deleted_items(p.text) {
                    if no <= max && !bases.contains(&no) {
                        let at = bases.iter().position(|b| b > &no).unwrap_or(bases.len());
                        bases.insert(at, no);
                    }
                }
            }
            if let Some((g0, g1)) = first_gap(&bases) {
                let where_ = artlabel(&a.code)
                    + &if p.no.nz() {
                        format!(" 제{}항", p.no)
                    } else {
                        String::new()
                    };
                let mut o = base("itemJump");
                o.insert("art".into(), a.code.to_value());
                o.insert("para".into(), p.no.to_value());
                o.insert("item".into(), 0.into());
                o.insert(
                    "numbers".into(),
                    Value::Array(bases.iter().map(Code::to_value).collect()),
                );
                let tail = if g0.nz() {
                    format!("제{g0}호 다음 제{g1}호로 이어진다")
                } else {
                    format!("제{g1}호부터 시작한다")
                };
                o.insert(
                    "msg".into(),
                    s(&format!("원문 XML의 {where_} 호 번호가 {tail}")),
                );
                out.push(o);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// no_sem 조의 항·호 번호 빈자리는 세지 않고 현행 조의 빈자리는 센다 (#33).
    #[test]
    fn issue_33_no_sem_para_gap_is_not_signaled() {
        let art = |no_sem| SArt {
            code: Code::S(1000),
            deleted: false,
            no_sem,
            text: "",
            paras: vec![
                SPara {
                    no: Code::S(1),
                    deleted: false,
                    text: "",
                    items: vec![
                        (Code::S(1000), String::new(), false),
                        (Code::S(3000), String::new(), false),
                    ],
                },
                SPara {
                    no: Code::S(3),
                    deleted: false,
                    text: "",
                    items: vec![],
                },
            ],
        };
        let kinds = |no_sem| {
            signal_faults("L", "시험법", &[art(no_sem)], &Value::Null)
                .unwrap()
                .into_iter()
                .map(|s| s["kind"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert!(kinds(false).contains(&"paraJump".into()));
        assert!(kinds(false).contains(&"itemJump".into()));
        assert!(!kinds(true).contains(&"paraJump".into()));
        assert!(!kinds(true).contains(&"itemJump".into()));
    }
    /// #20: 삭제된 항·호 번호는 자리 표지라 건너뜀 판정에서 자리를 차지하고,
    /// 삭제된 호 본문과 삭제된 항 안의 호 빈자리는 세지 않는다.
    #[test]
    fn issue_20_deleted_numbers_occupy_jump_slots() {
        let item = |no: i64, deleted: bool| {
            (
                Code::S(no),
                "2023년 2월 29일 또는 또는".to_string(),
                deleted,
            )
        };
        let art = |last_para: i64, last_item: i64| SArt {
            code: Code::S(1000),
            deleted: false,
            no_sem: false,
            text: "",
            paras: vec![
                SPara {
                    no: Code::S(1),
                    deleted: false,
                    text: "",
                    items: vec![
                        (Code::S(1000), String::new(), false),
                        item(2000, true),
                        (Code::S(last_item), String::new(), false),
                    ],
                },
                // 삭제된 항 안의 호 빈자리(1·3)는 세지 않는다
                SPara {
                    no: Code::S(2),
                    deleted: true,
                    text: "",
                    items: vec![
                        (Code::S(1000), String::new(), false),
                        (Code::S(3000), String::new(), false),
                    ],
                },
                SPara {
                    no: Code::S(last_para),
                    deleted: false,
                    text: "",
                    items: vec![],
                },
            ],
        };
        let kinds = |a: &SArt| {
            signal_faults("L", "시험법", std::slice::from_ref(a), &Value::Null)
                .unwrap()
                .into_iter()
                .map(|s| s["kind"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        // 음성: ①·②삭제·③, 제1호·제2호삭제·제3호는 건너뜀이 아니고 삭제 호 본문 신호도 없다
        assert!(
            kinds(&art(3, 3000)).is_empty(),
            "{:?}",
            kinds(&art(3, 3000))
        );
        // 양성 대조: 삭제 자리 뒤가 실제로 비면(④·제4호) 둘 다 낸다
        let ks = kinds(&art(4, 4000));
        assert!(ks.contains(&"paraJump".into()), "{ks:?}");
        assert!(ks.contains(&"itemJump".into()), "{ks:?}");
        // 삭제된 호 번호가 0이면 자리 표지가 아니라 뺀다: 1·0삭제·2는
        // 건너뜀이 아니고, 1·0삭제·3은 numbers=[1,3]으로 그대로 센다
        let mut a = art(3, 2000);
        a.paras[0].items[1] = item(0, true);
        assert!(kinds(&a).is_empty(), "{:?}", kinds(&a));
        let mut b = art(3, 3000);
        b.paras[0].items[1] = item(0, true);
        let out = signal_faults("L", "시험법", std::slice::from_ref(&b), &Value::Null).unwrap();
        let jump: Vec<_> = out.iter().filter(|s| s["kind"] == "itemJump").collect();
        assert_eq!(jump.len(), 1, "{out:?}");
        assert_eq!(jump[0]["numbers"], serde_json::json!([1, 3]));
        assert!(
            jump[0]["msg"]
                .as_str()
                .unwrap()
                .contains("제1호 다음 제3호"),
            "{out:?}"
        );
        // 삭제 호와 같은 번호의 살아 있는 호가 겹치면 중복 번호열로 센다
        let mut c = art(3, 3000);
        c.paras[0]
            .items
            .insert(2, (Code::S(2000), String::new(), false));
        let out = signal_faults("L", "시험법", std::slice::from_ref(&c), &Value::Null).unwrap();
        let jump: Vec<_> = out.iter().filter(|s| s["kind"] == "itemJump").collect();
        assert_eq!(jump.len(), 1, "{out:?}");
        assert_eq!(jump[0]["numbers"], serde_json::json!([1, 2, 2, 3]));
    }
    /// #20 잔여: 호 삭제 표지가 호 항목으로 쪼개지지 않고 항 본문에만
    /// 남아 있어도(`1. 첫째 2. 삭제 3. 셋째`, items=[1,3]) 그 번호는
    /// 자리 표지라 itemJump 로 오탐하면 안 된다.
    #[test]
    fn issue_20_para_body_deleted_item_occupies_jump_slot() {
        let art = |text: &'static str, last_item: i64| SArt {
            code: Code::S(1000),
            deleted: false,
            no_sem: false,
            text: "",
            paras: vec![SPara {
                no: Code::S(1),
                deleted: false,
                text,
                items: vec![
                    (Code::S(1000), String::new(), false),
                    (Code::S(last_item), String::new(), false),
                ],
            }],
        };
        let jump_numbers = |a: &SArt| {
            let out = signal_faults("L", "시험법", std::slice::from_ref(a), &Value::Null).unwrap();
            out.iter()
                .filter(|s| s["kind"] == "itemJump")
                .map(|s| s["numbers"].clone())
                .collect::<Vec<_>>()
        };
        // 음성: 항 본문의 `2. 삭제` 가 빈자리를 차지한다 (날짜 괄호 유무 모두)
        assert!(jump_numbers(&art(
            "① 다음 각 호와 같다. 1. 첫째 2. 삭제 <2024. 6. 1.> 3. 셋째",
            3000
        ))
        .is_empty());
        assert!(jump_numbers(&art(
            "① 다음 각 호와 같다.\n1. 첫째\n2. 삭제\n3. 셋째",
            3000
        ))
        .is_empty());
        // 음성: 삭제 표지가 이미 호 항목으로도 있으면 중복으로 세지 않는다
        let mut dup = art("① 1. 첫째 2. 삭제 3. 셋째", 3000);
        dup.paras[0]
            .items
            .insert(1, (Code::S(2000), String::new(), true));
        assert!(jump_numbers(&dup).is_empty());
        // 음성: 삭제 표지가 여럿이어도 모두 자리를 차지한다
        assert!(jump_numbers(&art(
            "① 1. 첫째 2. 삭제 3. 삭제 <2024. 6. 1.> 4. 넷째",
            4000
        ))
        .is_empty());
        // 음성: 첫 호 삭제 표지가 항 본문에만 있어도 시작 빈자리가 아니다
        let mut first = art("① 1. 삭제 <2024. 6. 1.> 2. 둘째 3. 셋째", 3000);
        first.paras[0].items[0] = (Code::S(2000), String::new(), false);
        assert!(jump_numbers(&first).is_empty());
        // 양성 대조: 삭제 자리 뒤가 실제로 비면 numbers 에 삭제 번호를 넣어 낸다
        assert_eq!(
            jump_numbers(&art("① 1. 첫째 2. 삭제 <2024. 6. 1.> 4. 넷째", 4000)),
            vec![serde_json::json!([1, 2, 4])]
        );
        // 양성 대조: 삭제 표지가 없으면 종전대로 [1,3] 건너뜀이다
        assert_eq!(
            jump_numbers(&art("① 다음 각 호와 같다.", 3000)),
            vec![serde_json::json!([1, 3])]
        );
        // 양성 대조: 산문 속 삭제 언급은 자리 표지가 아니다
        assert_eq!(
            jump_numbers(&art(
                "① 제2호를 삭제한다. 2. 삭제된 사항은 종전 규정에 따른다.",
                3000
            )),
            vec![serde_json::json!([1, 3])]
        );
        // 양성 대조: `2의2. 삭제` 는 제2호 자리가 아니다
        assert_eq!(
            jump_numbers(&art("① 1. 첫째 2의2. 삭제 3. 셋째", 3000)),
            vec![serde_json::json!([1, 3])]
        );
    }
    /// #20 잔여 후속(#217 검증 validNB): 항 본문 삭제 표지의 범위 가드·종료
    /// 경계·따옴표 가림을 각각 고정한다.
    /// - 현행 호 번호열 최댓값을 넘는 표지는 다른 열거일 수 있어 무시한다.
    /// - `,`·`;`·원문자 항 표지(①..⑳)·본문 끝·`[...]`/`(...)` 날짜 꼬리 뒤는
    ///   종료로 보고, `0. 삭제` 는 자리 표지로 세지 않는다.
    /// - 따옴표(`「…」`) 안의 다른 열거는 자리 표지로 세지 않는다(따옴표 가림).
    #[test]
    fn issue_20_para_body_deleted_item_bounds_terminators_and_quotes() {
        let art = |text: &'static str, last_item: i64| SArt {
            code: Code::S(1000),
            deleted: false,
            no_sem: false,
            text: "",
            paras: vec![SPara {
                no: Code::S(1),
                deleted: false,
                text,
                items: vec![
                    (Code::S(1000), String::new(), false),
                    (Code::S(last_item), String::new(), false),
                ],
            }],
        };
        let jump_numbers = |a: &SArt| {
            let out = signal_faults("L", "시험법", std::slice::from_ref(a), &Value::Null).unwrap();
            out.iter()
                .filter(|s| s["kind"] == "itemJump")
                .map(|s| s["numbers"].clone())
                .collect::<Vec<_>>()
        };
        // 범위 가드: 현행 호 번호열 최댓값(3)을 넘는 `5. 삭제` 는 다른 열거일 수 있어 무시한다
        assert_eq!(
            jump_numbers(&art("① 다음 각 호와 같다. 1. 첫째 5. 삭제 3. 셋째", 3000)),
            vec![serde_json::json!([1, 3])]
        );
        // 범위 가드 양성 대조: 최댓값 안의 `2. 삭제` 는 빈자리를 메운다
        assert!(
            jump_numbers(&art("① 다음 각 호와 같다. 1. 첫째 2. 삭제 3. 셋째", 3000)).is_empty()
        );
        // 종료 경계: `,` 와 `;`
        assert!(jump_numbers(&art("① 1. 첫째 2. 삭제, 3. 셋째", 3000)).is_empty());
        assert!(jump_numbers(&art("① 1. 첫째 2. 삭제; 3. 셋째", 3000)).is_empty());
        // 종료 경계: 다음 원문자 항 표지(①..⑳)
        assert!(jump_numbers(&art("① 1. 첫째 2. 삭제 ② 다음 항", 3000)).is_empty());
        // 종료 경계: 본문 끝
        assert!(jump_numbers(&art("① 다음 각 호와 같다. 1. 첫째 2. 삭제", 3000)).is_empty());
        // 날짜 꼬리 `[...]`·`(...)` 뒤의 다음 호 표지까지 종료로 본다
        assert!(jump_numbers(&art("① 1. 첫째 2. 삭제 [2024. 6. 1.] 3. 셋째", 3000)).is_empty());
        assert!(jump_numbers(&art("① 1. 첫째 2. 삭제 (2024. 6. 1.) 3. 셋째", 3000)).is_empty());
        // `0. 삭제` 는 자리 표지가 아니다(제0호 없음): numbers 에 0 을 넣지 않는다
        assert_eq!(
            jump_numbers(&art("① 1. 첫째 0. 삭제 3. 셋째", 3000)),
            vec![serde_json::json!([1, 3])]
        );
        // 따옴표 안의 다른 열거(`「별표 1. 가 2. 삭제 3. 나」`)는 자리 표지로 세지 않는다
        assert_eq!(
            jump_numbers(&art("① 1. 첫째 「별표 1. 가 2. 삭제 3. 나」 3. 셋째", 3000)),
            vec![serde_json::json!([1, 3])]
        );
        // 양성 대조: 같은 열거가 따옴표 밖에 있으면 종전대로 빈자리를 메운다
        assert!(jump_numbers(&art("① 1. 첫째 별표 1. 가 2. 삭제 3. 나 3. 셋째", 3000)).is_empty());
        // 따옴표 가림이 뒤의 진짜 표지까지 지우지 않는다: 앞 인용문 뒤의 `2. 삭제` 는 자리를 메운다
        assert!(jump_numbers(&art("① 1. 첫째 「가」 2. 삭제 3. 셋째", 3000)).is_empty());
        // 남은 한계(고정): 따옴표 없이 다른 법령 별표 열거를 인용한 산문의 `2. 삭제` 는
        // 여전히 자리 표지로 본다(P4-인용, #217 검증 기록)
        assert!(jump_numbers(&art("① 다음 각 호와 같다. 1. 첫째 3. 셋째. 이 경우 「갑법」 별표 1. 정상 2. 삭제 3. 정상 의 예에 따른다", 3000)).is_empty());
    }
    /// #20 잔여 후속 검증(verify#221 validNB): 가지번호 다음 호 표지(`2의2.`·`3의2.`),
    /// 원문자 항 표지 상한(`⑳`), 비종료 꼬리 뒤 한 글자 전진 재탐색, 겹낫표 `『…』`
    /// 인용 가림과 전각 연혁 꼬리 `〈…〉` 소비를 각각 고정한다.
    #[test]
    fn issue_20_para_body_deleted_item_branch_markers_circle_cap_and_quote_tails() {
        let art = |text: &'static str, last_item: i64| SArt {
            code: Code::S(1000),
            deleted: false,
            no_sem: false,
            text: "",
            paras: vec![SPara {
                no: Code::S(1),
                deleted: false,
                text,
                items: vec![
                    (Code::S(1000), String::new(), false),
                    (Code::S(last_item), String::new(), false),
                ],
            }],
        };
        let jump_numbers = |a: &SArt| {
            let out = signal_faults("L", "시험법", std::slice::from_ref(a), &Value::Null).unwrap();
            out.iter()
                .filter(|s| s["kind"] == "itemJump")
                .map(|s| s["numbers"].clone())
                .collect::<Vec<_>>()
        };
        // 가지번호 다음 호 표지(`2의2.`·`3의2.`)는 종료 경계다: `2. 삭제` 가 제2호 자리를 메운다
        assert!(jump_numbers(&art("① 1. 첫째 2. 삭제 2의2. 둘째의이 3. 셋째", 3000)).is_empty());
        assert!(jump_numbers(&art("① 1. 첫째 2. 삭제 3의2. 둘째의이 3. 셋째", 3000)).is_empty());
        // 음성 대조: 가지번호 표지의 점(`2의2`)이 빠지면 종료가 아니다
        assert_eq!(
            jump_numbers(&art("① 1. 첫째 2. 삭제 2의2 둘째 3. 셋째", 3000)),
            vec![serde_json::json!([1, 3])]
        );
        // 원문자 표지 상한 `⑳` 도 종료다
        assert!(jump_numbers(&art("① 1. 첫째 2. 삭제 ⑳ 스무째항", 3000)).is_empty());
        // 양성 대조: 상한 밖 원문자(`㉑`, U+3251)는 종료가 아니다
        assert_eq!(
            jump_numbers(&art("① 1. 첫째 2. 삭제 ㉑ 스물한째항", 3000)),
            vec![serde_json::json!([1, 3])]
        );
        // 비종료 꼬리(`(구 2. 삭제, 3. 셋째)` — 괄호 꼬리로 소비되는 조각) 안에 겹친
        // 진짜 표지는 한 글자 전진 재탐색으로 찾는다
        assert!(
            jump_numbers(&art("① 1. 첫째 2. 삭제 (구 2. 삭제, 3. 셋째)와 같다", 3000)).is_empty()
        );
        // 겹낫표 `『…』` 안의 다른 열거도 가려서 자리 표지로 세지 않는다
        assert_eq!(
            jump_numbers(&art("① 1. 첫째 『별표 1. 가 2. 삭제 3. 나』 3. 셋째", 3000)),
            vec![serde_json::json!([1, 3])]
        );
        // 양성 대조: 같은 열거가 겹낫표 밖에 있으면 종전대로 빈자리를 메운다
        assert!(jump_numbers(&art("① 1. 첫째 별표 1. 가 2. 삭제 3. 나 3. 셋째", 3000)).is_empty());
        // 전각 연혁 꼬리 `〈2024. 6. 1.〉` 도 날짜 꼬리로 소비한 뒤 종료를 본다
        assert!(jump_numbers(&art("① 1. 첫째 2. 삭제 〈2024. 6. 1.〉 3. 셋째", 3000)).is_empty());
        // 음성 대조: `〈…〉` 뒤에 비종료 꼬리가 이어지면 자리 표지가 아니다
        assert_eq!(
            jump_numbers(&art("① 1. 첫째 2. 삭제 〈각주〉 아닌 산문 3. 셋째", 3000)),
            vec![serde_json::json!([1, 3])]
        );
    }
    /// #225 nb1: quote_rx 에 『…』 가 추가된 것은 masked() 경유로 전역 영향을 가진다 —
    /// text_signals 의 repeatedWord 중복 어절 검사도 『…』 내부를 함께 가린다. 이 전역
    /// 영향과 마스킹의 바이트 보존(인접 텍스트를 삼키지 않음)을 고정한다.
    #[test]
    fn issue_225_nb1_quote_masking_repeated_word_global_effect() {
        // 양성 대조: 따옴표 밖 중복 어절은 종전대로 잡힌다
        let plain = text_signals("제1조 및 및 그 그");
        let plain_dups: Vec<_> = plain.iter().filter(|s| s.kind == "repeatedWord").collect();
        assert_eq!(
            plain_dups.len(),
            2,
            "{:?}",
            plain.iter().map(|s| (s.kind, &s.quote)).collect::<Vec<_>>()
        );
        // 음성: 「…」·『…』 안의 중복 어절은 masked() 가림으로 잡히지 않는다
        // (『…』 는 #225 에서 quote_rx 에 추가되어 「…」 와 같은 대우를 받는다)
        for quoted in ["「그 및 및 그」", "『그 및 및 그』"] {
            let v = text_signals(quoted);
            assert!(
                v.iter().all(|s| s.kind != "repeatedWord"),
                "{quoted}: {:?}",
                v.iter().map(|s| (s.kind, &s.quote)).collect::<Vec<_>>()
            );
        }
        // 바이트 보존: 겹낫표 뒤 인접 텍스트의 중복 어절은 여전히 잡히고,
        // 가림이 인접 낱말까지 삼키지 않는다
        let mixed = text_signals("『그 및 및 그』 및 및");
        let dups: Vec<_> = mixed.iter().filter(|s| s.kind == "repeatedWord").collect();
        assert_eq!(
            dups.len(),
            1,
            "{:?}",
            mixed.iter().map(|s| (s.kind, &s.quote)).collect::<Vec<_>>()
        );
        assert!(dups[0].quote.contains("및 및"), "{:?}", dups[0].quote);
    }
    /// #235 후속: masked() doc 이 적은 대로 quote_rx 가 매치하는 모든 따옴표 — 겹낫표
    /// `『…』`·`「…」` 뿐 아니라 ASCII `"…"`, 굽은 `“…”`·`‘…’`, 홑 `'…'` — 의 내부는
    /// 두 검사(repeatedWord·para_body_deleted_items) 모두에서 가려진다. #235 검증까지
    /// 「…」·『…』 두 형태만 고정되어 있어 나머지 4종은 quote_rx 에서 지워도 전체 스위트가
    /// 통과했다(뮤테이션 생존) — 네 형태를 양쪽 검사에서 각각 고정한다.
    #[test]
    fn issue_235_quote_rx_all_forms_masked_in_both_checks() {
        let art = |text: &'static str, last_item: i64| SArt {
            code: Code::S(1000),
            deleted: false,
            no_sem: false,
            text: "",
            paras: vec![SPara {
                no: Code::S(1),
                deleted: false,
                text,
                items: vec![
                    (Code::S(1000), String::new(), false),
                    (Code::S(last_item), String::new(), false),
                ],
            }],
        };
        let jump_numbers = |a: &SArt| {
            let out = signal_faults("L", "시험법", std::slice::from_ref(a), &Value::Null).unwrap();
            out.iter()
                .filter(|s| s["kind"] == "itemJump")
                .map(|s| s["numbers"].clone())
                .collect::<Vec<_>>()
        };
        // repeatedWord 쪽: 따옴표 6종 안의 중복 어절은 masked() 가림으로 잡히지 않는다
        for quoted in [
            "\"그 및 및 그\"",
            "“그 및 및 그”",
            "‘그 및 및 그’",
            "'그 및 및 그'",
            "「그 및 및 그」",
            "『그 및 및 그』",
        ] {
            let v = text_signals(quoted);
            assert!(
                v.iter().all(|s| s.kind != "repeatedWord"),
                "{quoted}: {:?}",
                v.iter().map(|s| (s.kind, &s.quote)).collect::<Vec<_>>()
            );
        }
        // 양성 대조: 따옴표 밖 중복 어절은 종전대로 잡힌다
        assert!(text_signals("그 및 및 그")
            .iter()
            .any(|s| s.kind == "repeatedWord"));
        // para_body_deleted_items 쪽: 따옴표 6종 안의 다른 열거 `2. 삭제` 도 가려 자리 표지로
        // 세지 않는다
        for text in [
            "① 1. 첫째 \"별표 1. 가 2. 삭제 3. 나\" 3. 셋째",
            "① 1. 첫째 “별표 1. 가 2. 삭제 3. 나” 3. 셋째",
            "① 1. 첫째 ‘별표 1. 가 2. 삭제 3. 나’ 3. 셋째",
            "① 1. 첫째 '별표 1. 가 2. 삭제 3. 나' 3. 셋째",
            "① 1. 첫째 「별표 1. 가 2. 삭제 3. 나」 3. 셋째",
            "① 1. 첫째 『별표 1. 가 2. 삭제 3. 나』 3. 셋째",
        ] {
            assert_eq!(
                jump_numbers(&art(text, 3000)),
                vec![serde_json::json!([1, 3])],
                "{text}"
            );
        }
        // 양성 대조: 같은 열거가 따옴표 밖에 있으면 종전대로 빈자리를 메운다
        assert!(jump_numbers(&art("① 1. 첫째 별표 1. 가 2. 삭제 3. 나 3. 셋째", 3000)).is_empty());
    }
    #[test]
    fn basic() {
        let v = text_signals("제3조제2항제1호제4조 및 및 2023년 2월 29일 2024. 2. 30. (그 그 것)");
        let k: Vec<_> = v.iter().map(|x| x.kind).collect();
        assert_eq!(
            k,
            [
                "citeOrder",
                "invalidDate",
                "invalidDate",
                "repeatedWord",
                "repeatedWord"
            ]
        );
        assert_eq!(days_in(1900, 2), 28);
        assert_eq!(days_in(2000, 2), 29);
    }

    #[test]
    fn add_signal_unknown_date_is_null_and_bad_dates_are_rejected_843() {
        let sig = |date: Value| serde_json::json!([date, "repeatedWord", {"word": "및"}, "및 및"]);
        let out =
            signal_faults("1", "시험법", &[], &serde_json::json!([sig(Value::Null)])).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["addendum_date"], Value::Null);
        assert!(
            out[0]["msg"].as_str().unwrap().contains("공포일자 미상"),
            "{out:?}"
        );

        let ok = signal_faults(
            "1",
            "시험법",
            &[],
            &serde_json::json!([sig(serde_json::json!("20240229"))]),
        )
        .unwrap();
        assert_eq!(ok[0]["addendum_date"], serde_json::json!("20240229"));
        for bad in [
            serde_json::json!(""),
            serde_json::json!("2024"),
            serde_json::json!("20240230"),
            serde_json::json!(20240101),
        ] {
            let v = serde_json::json!([sig(bad.clone())]);
            assert!(signal_faults("1", "시험법", &[], &v).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn issue_16_date_century_dotless_days_in_zero_and_punct_repeated_word() {
        // 양성 대조: 19/20세기 밖 4자리 연도, 끝점 없는 점 표기 날짜, 문말·구두점 앞 중복 어절 탐지
        let v = text_signals("1899년 2월 29일과 2100년 2월 29일 및 2023.2.29 시행 (그 그) 신청서 및 및. [및 및] {그 그}");
        let kinds: Vec<_> = v.iter().map(|x| x.kind).collect();
        assert_eq!(
            kinds,
            [
                "invalidDate",
                "invalidDate",
                "invalidDate",
                "repeatedWord",
                "repeatedWord",
                "repeatedWord",
                "repeatedWord"
            ]
        );
        let eof_dup = text_signals("서류 또는 또는");
        assert_eq!(eof_dup.len(), 1);
        assert_eq!(eof_dup[0].kind, "repeatedWord");
        assert_eq!(days_in(0, 2), 0);
        assert_eq!(days_in(-4, 2), 0);

        // 음성 대조: 적법한 윤년·평년 날짜, 4단 점 번호(2023.2.29.1), 어절 접두('그 그라운드', '이 이유')는 오탐하지 않음
        let clean = text_signals(
            "2000년 2월 29일 2400.2.29 2023.2.29.1 그 그라운드 이 이유 [및 및x] {그 그라운드}",
        );
        assert!(
            clean.is_empty(),
            "unexpected signals: {:?}",
            clean.iter().map(|s| (s.kind, &s.quote)).collect::<Vec<_>>()
        );
    }

    /// #841: no_sem 조(별표 제목·영문 본문 자리)는 문언 신호를 세지 않는다.
    #[test]
    fn issue_841_no_sem_article_is_not_scanned() {
        let code = Code::S(1000);
        let art = |no_sem: bool| SArt {
            code: code.clone(),
            deleted: false,
            no_sem,
            text: "별표 제목 2023년 2월 29일 및 및",
            paras: vec![],
        };
        let out = signal_faults("L1", "시험법", &[art(false)], &Value::Null).unwrap();
        assert!(!out.is_empty(), "no_sem 이 아니면 신호를 낸다");
        let none = signal_faults("L1", "시험법", &[art(true)], &Value::Null).unwrap();
        assert!(none.is_empty(), "no_sem 조는 신호를 내지 않는다: {none:?}");
    }

    #[test]
    fn issue_24_add_signal_info_cannot_overwrite_fault_identity() {
        // 양성 대조: 종류별 정상 내용은 등급·종류·법령·좌표가 검사기 값 그대로다.
        for (kind, info) in [
            ("citeOrder", serde_json::json!({"cite": "제3조제2조"})),
            (
                "invalidDate",
                serde_json::json!({"date": [2023, 2, 29], "text": "2023년 2월 29일"}),
            ),
            ("repeatedWord", serde_json::json!({"word": "및"})),
        ] {
            let v = serde_json::json!([["20240101", kind, info, "인용 조각"]]);
            let out = signal_faults("000001", "시험법", &[], &v).unwrap();
            assert_eq!(out.len(), 1, "{kind}: {out:?}");
            assert_eq!(out[0]["grade"], serde_json::json!("M"), "{kind}");
            assert_eq!(out[0]["kind"], serde_json::json!(kind), "{kind}");
            assert_eq!(out[0]["law"], serde_json::json!("000001"), "{kind}");
            assert_eq!(out[0]["law_name"], serde_json::json!("시험법"), "{kind}");
            assert_eq!(out[0]["art"], serde_json::json!(0), "{kind}");
            assert_eq!(
                out[0]["addendum_date"],
                serde_json::json!("20240101"),
                "{kind}"
            );
            assert_eq!(out[0]["quote"], serde_json::json!("인용 조각"), "{kind}");
        }

        // 음성 대조: 내용 객체에 결함 정체성 칸이나 모르는 칸이 있으면 명시 오류다.
        for key in [
            "grade",
            "kind",
            "law",
            "law_name",
            "art",
            "para",
            "item",
            "addendum_date",
            "quote",
            "msg",
            "unknown_field",
        ] {
            let mut info = serde_json::json!({"word": "및"});
            info[key] = serde_json::json!("A");
            let v = serde_json::json!([["20240101", "repeatedWord", info, "및 및"]]);
            assert!(signal_faults("000001", "시험법", &[], &v).is_err(), "{key}");
        }
        // 인용 칸은 문자열이어야 한다(숫자·null·목록이 그대로 실리지 않는다).
        for quote in [
            serde_json::json!(123),
            Value::Null,
            serde_json::json!(["및 및"]),
        ] {
            let v = serde_json::json!([["20240101", "repeatedWord", {"word": "및"}, quote]]);
            assert!(
                signal_faults("000001", "시험법", &[], &v).is_err(),
                "{quote:?}"
            );
        }
        // 내용 칸 타입·모양이 종류 계약과 다르면 명시 오류다.
        for (what, kind, info) in [
            ("cite 숫자", "citeOrder", serde_json::json!({"cite": 123})),
            ("cite 없음", "citeOrder", serde_json::json!({})),
            (
                "date 문자열",
                "invalidDate",
                serde_json::json!({"date": "20230229", "text": "2023년 2월 29일"}),
            ),
            (
                "date 짧음",
                "invalidDate",
                serde_json::json!({"date": [2023, 2], "text": "2023년 2월 29일"}),
            ),
            (
                "date 김",
                "invalidDate",
                serde_json::json!({"date": [2023, 2, 29, 1], "text": "2023년 2월 29일"}),
            ),
            (
                "date 원소 문자열",
                "invalidDate",
                serde_json::json!({"date": [2023, 2, "29"], "text": "2023년 2월 29일"}),
            ),
            (
                "text 숫자",
                "invalidDate",
                serde_json::json!({"date": [2023, 2, 29], "text": 123}),
            ),
            (
                "word 숫자",
                "repeatedWord",
                serde_json::json!({"word": 123}),
            ),
            (
                "모르는 종류",
                "unknownKind",
                serde_json::json!({"word": "및"}),
            ),
        ] {
            let v = serde_json::json!([["20240101", kind, info, "인용 조각"]]);
            assert!(
                signal_faults("000001", "시험법", &[], &v).is_err(),
                "{what}"
            );
        }
    }
}
