//! `ksem/kcap.py`: 법률이 한도를 정해 위임한 값과 시행령 값의 짝짓기 (`scan`), caps.jsonl 과 KLawC/Caps.lean (`run`, `emit`).

use crate::frac::Frac;
use crate::json::J;
use crate::karith::{krw, NUMK};
use crate::laws::{units, Law};
use crate::pyre::{back, char_idx, int_sat, nchars, rm_ws, sl, strip, ws1, Re};
use crate::re;
use std::collections::HashMap;
use std::io::Write;

pub const RATE: &str = r"(?:\d[\d,]*\s*[십백천만]?|[십백천만])\s*분\s*의\s*\d+(?:\.\d+)?|\d+(?:\.\d+)?\s*(?:퍼센트|%|％)";
fn val() -> String {
    format!("(?:{}|{}원)", RATE, NUMK)
}
const IN: &str = r"\s*(?:에서|안에서|내에서)";
/// (문구, 상한인가, 엄격한가)
fn phrases() -> Vec<(String, bool, bool)> {
    vec![
        (format!(r"미만의\s*범위{}", IN), true, true),
        (format!(r"이상의\s*범위{}", IN), false, false),
        (r"이상으로서".to_string(), false, false),
        (format!(r"[을를]?\s*초과하는\s*범위{}", IN), false, true),
        (format!(r"이하의\s*범위{}", IN), true, false),
        (r"이내(?:의\s*범위)?\s*에서".to_string(), true, false),
        (
            format!(
                r"[을를]\s*(?:넘지|초과하지)\s*(?:아니하는|않는)\s*범위{}",
                IN
            ),
            true,
            false,
        ),
        (format!(r"의\s*범위{}", IN), true, false),
    ]
}
fn phrase_res() -> &'static Vec<(Re, bool, bool)> {
    static R: std::sync::OnceLock<Vec<(Re, bool, bool)>> = std::sync::OnceLock::new();
    R.get_or_init(|| {
        phrases()
            .into_iter()
            .map(|(p, u, s)| (Re::new(&p), u, s))
            .collect()
    })
}
fn phrase_alt() -> String {
    phrases()
        .into_iter()
        .map(|x| x.0)
        .collect::<Vec<_>>()
        .join("|")
}
const DELEG: &str = r"대통령령(?:으로|이)\s*정하는";
/// 한도 문구와 위임 문구 사이 구간(#871 재리뷰). 조 번호(`법 제5조에 따라`)처럼
/// 숫자가 끼는 정상 문구는 받되, 다른 금액·비율 문구는 삼키지 않는다.
/// 예전 `[^.\d]` 는 숫자 전체를 막아 조 번호가 낀 문구를 통째로 떨어뜨렸다.
fn cap_gap(n: usize) -> String {
    format!(
        r"(?:(?!\d[\d,]*(?:\.\d+)?\s*(?:천억|백억|십억|조|억|천만|백만|십만|만|천|백|십)?\s*원|(?:\d[\d,]*\s*[십백천만]?|[십백천만])\s*분\s*의|\d+(?:\.\d+)?\s*(?:퍼센트|%|％))[^.]){{0,{}}}?",
        n
    )
}
re!(quote, format!(r#"["“]\s*{}\s*([^"”]+?)\s*["”]"#, DELEG));
re!(
    tail_rx,
    r#"\s*(?:이란|란|은|는)\s*([^"“]*?)\s*(?:[을를]\s*말(?:한다|하며|하고)|(?:으로|로)\s*한다)"#
);
// 법인용 위치 하나와 그 뒤의 연쇄(`및 제6조`, `및 제2항`, `, 제3호` …).
const LOC1: &str = r"제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?";
const LOC_CHAIN: &str = r"(?:\s*(?:및|,)\s*(?:제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?|제\d+항|제\d+호(?:의\d+)?))*";
re!(
    lawref,
    format!(r"(?<![가-힣」])(?:동)?법\s*({})({})", LOC1, LOC_CHAIN)
);
re!(
    chain_tok_rx,
    r"제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?(?:\s*제(\d+)호(?:의(\d+))?)?|제(\d+)항|제(\d+)호(?:의(\d+))?"
);
re!(
    same_rx,
    r"같은\s*(조|항|호)(?:\s*제(\d+)항)?(?:\s*제(\d+)호(?:의(\d+))?)?(?=$|[^가-힣]|에서|으로|에|의|은|는|이|가|을|를|도|만|와|과|로|부터|까지|및|또는|제)"
);
re!(other_rx, r"「|(?<![가-힣])영\s*제\d+조");
re!(more_para_rx, r"제(\d+)항");
re!(
    loc_rx,
    r"제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?(?:\s*제(\d+)호(?:의(\d+))?)?"
);
re!(
    v_rate,
    r"((?:\d[\d,]*\s*[십백천만]?|[십백천만]))\s*분\s*의\s*(\d+(?:\.\d+)?)"
);
re!(v_pct, r"(\d+(?:\.\d+)?)\s*(?:퍼센트|%|％)");
re!(v_won, format!("({})원", NUMK));
// 하한 창: 창 끝(한도 문구 앞)에서 거꾸로 닿는 마지막 하한 경계를 잡는다.
// #611: 조사·연결어미가 붙은 '을 초과하고', '이상에서' 등도 경계로 쓴다. 경계 낱말(이상·초과) 뒤의 연결 꼬리만 받고,
// '미만'·'이하' 등 상한 문구는 낱말 자체가 없어 잡히지 않는다.
// #611 후속: '초과하여'·'초과한'·'이상인'·'이상이며' 같은 활용형도 창 끝에서 잡는다.
// '초과하지 아니하고'는 꼬리 어형이 달라 여기서 잡히지 않는다(하한이 없는 문장이므로 맞다).
re!(
    lo_rx,
    format!(
        r"({})\s*(?:을|를)?\s*(이상|초과)(?:하고|하여도|하여|해도|하거나|하더라도|하며|하는|한|으로서|이며|인|이면|이라도)*(?:\s*(?:에서|에서도))*\s*$",
        val()
    )
);
re!(
    rate_of,
    format!(
        r"(.+?)의\s*({})(?:\s*(?:에\s*(?:해당|상당)하는|인)\s*[가-힣]+(?:\s*수)?)?",
        RATE
    )
);
re!(each_rx, r"다음\s*각\s*호의\s*구분에\s*따른\s*[가-힣 ]+");
re!(
    malhaedoe_rx,
    r"(.+?)\s*[을를]\s*말하되\s*,?.*?다음\s*각\s*호의\s*[가-힣 ]+"
);
re!(
    mok_head_rx,
    r"다음\s*각\s*목의\s*구분에\s*따른\s*[가-힣 ]+?\s+(?=[가-하]\.\s)"
);
re!(mok_split_rx, r"\s(?=[가-하]\.\s)");
re!(lead_rx, r"^(?:연\s*이율|연|각각)\s*");
re!(tag_rx, r"<[^>]*>");
re!(item_no_rx, r"^\d+(?:의\d+)?\.\s*");
re!(proviso_rx, r"[.,]?\s*다만\s*,");
re!(paren_rx, r"\([^()]*\)");
re!(
    item_range_rx,
    format!(
        r"(?:(.+?)\s*의\s*)?({})\s*(?:부터|에서)\s*({})\s*까지\s*\.?",
        val(),
        val()
    )
);
re!(
    item_ile_range_rx,
    format!(
        r"(?:(.+?)\s*의\s*)?({})\s*(이상|초과)\s*({})\s*(이하|미만|이내|까지)(?:\s*의\s*범위\s*(?:에서|안에서|내에서))?\s*\.?",
        val(),
        val()
    )
);
re!(
    item_single_bound_rx,
    format!(
        r"(?:(.+?)\s*의\s*)?({})\s*(이하|미만|이내|까지|이상|초과)(?:\s*의\s*범위\s*(?:에서|안에서|내에서))?\s*\.?",
        val()
    )
);
re!(
    final_rx,
    format!(
        r"({})\s*({})({})대통령령(?:으로|이)\s*정한다",
        val(),
        phrase_alt(),
        cap_gap(60)
    )
);
re!(
    obj_rx,
    format!(
        r"({})\s*({})({})대통령령(?:으로|이)\s*정하는\s*바에\s*따라\s*([^.]{{0,40}}?)\s*(?:을|를)\s*(?:부과|징수|받|지급|납부)",
        val(),
        phrase_alt(),
        cap_gap(60)
    )
);
re!(
    subj_rx,
    r"^\s*(?:[①-⑳]|\d+\.|[가-하]\.)?\s*(.+?)(?:은|는)\s"
);
re!(art_head_rx, r"^제\d+조(?:의\d+)?\([^)]*\)\s*");
re!(rate_noun_end_rx, r"(?:요율|비율|금액)$");
re!(of_split_rx, r"의\s*");
re!(
    assign_rx,
    format!(
        r#"(?<![가-힣」])(?:동)?법\s*({})({})(?:\s*(?:본문|전단))?\s*에\s*따른\s*([^"“”.,:]{{1,80}}?)\s*(?<!같)(?:은|는)\s+((?:각각\s*)?(?:[^.]|\.(?=\d)){{1,120}}?)\s*(?:으로|로)\s*한다"#,
        LOC1, LOC_CHAIN
    )
);
re!(
    same_part_rx,
    r"\s*및\s*같은\s*조\s*(제\d+항)\s*에\s*따른\s*"
);

fn upto() -> String {
    format!(
        r"(?:({})원\s*의\s*({})\s*에\s*(?:해당|상당)하는\s*금액|({}))",
        NUMK,
        RATE,
        val()
    )
}
fn each_cap_prefix() -> String {
    format!(
        r"다음\s*각\s*호의\s*어느\s*하나에서\s*정한\s*범위{}\s*{}\s*",
        IN, DELEG
    )
}

pub type Kind = &'static str; // "rate" | "won"

/// kcap.value
pub fn value(s: &str) -> Option<(Kind, Frac)> {
    let s = strip(s);
    if let Some(m) = v_rate().fullmatch(s) {
        let d = krw(m.gs(1)).ok()?;
        if num_traits::Zero::is_zero(&d) {
            return None;
        }
        return Some(("rate", Frac::parse(m.gs(2))?.div(&Frac::int(d))));
    }
    if let Some(m) = v_pct().fullmatch(s) {
        return Some(("rate", Frac::parse(m.gs(1))?.div(&Frac::from_i64(100))));
    }
    if let Some(m) = v_won().fullmatch(s) {
        return krw(m.gs(1)).ok().map(|v| ("won", Frac::int(v)));
    }
    None
}

pub type Bound = (bool, bool, Frac);

/// 한도 문구 하나. `start` 는 그 문구가 본문에서 시작하는 바이트 자리다(#754).
/// 예전에는 주어 판정에 `text.find(first_tok)` 를 써서 앞선 무관한 출현을 잡을 수 있었다.
#[derive(Clone, Debug)]
pub struct Cap {
    pub kind: Kind,
    pub bounds: Vec<Bound>,
    pub ctext: String,
    pub pre: String,
    /// 공백을 지우지 않은 앞말. 기준 이름의 낱말 경계를 보려고 둔다(#867).
    pub pre_raw: String,
    pub start: usize,
}

/// 한도 이름 뒤에 올 수 있는 경계. 닫는 따옴표·`인`·`만`·`부터`를 포함한다(#867).
/// #871 재리뷰: `인`·`만`은 뒤 경계까지 보고 `부`는 `부터` 전체를 봐서
/// `기준인원`·`기준부분`·`기준만료` 같은 낱말 중간에서 통과하지 않는다.
const W_END: &str = r##"(?:[을를이가은는의과와으로에도및\s,.)」”"'』》]|인(?=$|[^가-힣]|으로|로|에|은|는|이|가|을|를|도|만|와|과|부터|까지|및|또는|경우)|만(?=$|[^가-힣]|으로|로|에|은|는|이|가|을|를|도|와|과|부터|까지|및|또는)|부터)"##;

fn caps_rx(what: &str) -> Re {
    let w = w_pat(what);
    Re::new(&format!(
        r"({})\s*({}){}{}\s*{}(?={}|$)",
        val(),
        phrase_alt(),
        cap_gap(40),
        DELEG,
        w,
        W_END
    ))
}

fn caps_rr_rx(what: &str) -> Re {
    let w = w_pat(what);
    Re::new(&format!(
        r"({})\s*(?:부터|에서)\s*{}\s*까지의\s*범위{}{}{}\s*{}(?={}|$)",
        val(),
        upto(),
        IN,
        cap_gap(40),
        DELEG,
        w,
        W_END
    ))
}

/// W 마다 한 번만 정규식을 만든다. 스레드들이 함께 쓴다(파이썬은 부를 때마다 패턴을 다시 만든다; 결과는 같다)
#[derive(Default)]
pub struct CapsCache;

/// 이름마다 정규식을 만드는 전역 캐시의 상한. 넘으면 비운다(이름이 끊임없이 들어와도 메모리가 자라지 않게, #817).
const REGEX_CACHE_MAX: usize = 1024;

fn caps_rx_cached(what: &str) -> (std::sync::Arc<Re>, std::sync::Arc<Re>) {
    static M: std::sync::OnceLock<
        std::sync::Mutex<HashMap<String, (std::sync::Arc<Re>, std::sync::Arc<Re>)>>,
    > = std::sync::OnceLock::new();
    let m = M.get_or_init(Default::default);
    let mut g = m.lock().unwrap();
    if let Some(r) = g.get(what) {
        return r.clone();
    }
    if g.len() >= REGEX_CACHE_MAX {
        g.clear();
    }
    let r = (
        std::sync::Arc::new(caps_rr_rx(what)),
        std::sync::Arc::new(caps_rx(what)),
    );
    g.entry(what.to_string()).or_insert(r).clone()
}

fn w_pat(what: &str) -> String {
    let w: Vec<String> = rm_ws(what)
        .chars()
        .map(|c| fancy_regex::escape(&c.to_string()).into_owned())
        .collect();
    w.join(r"\s*")
}

fn gate_cached(what: &str) -> std::sync::Arc<Re> {
    static M: std::sync::OnceLock<std::sync::Mutex<HashMap<String, std::sync::Arc<Re>>>> =
        std::sync::OnceLock::new();
    let m = M.get_or_init(Default::default);
    let mut g = m.lock().unwrap();
    if let Some(r) = g.get(what) {
        return r.clone();
    }
    if g.len() >= REGEX_CACHE_MAX {
        g.clear();
    }
    let r = std::sync::Arc::new(Re::new(&format!(
        r"(?:{}|까지의\s*범위{})[^.]{{0,40}}?{}\s*{}",
        phrase_alt(),
        IN,
        DELEG,
        w_pat(what)
    )));
    g.entry(what.to_string()).or_insert(r).clone()
}

/// kcap.caps_for
pub fn caps_for(text: &str, what: &str, _cache: &mut CapsCache) -> Vec<Cap> {
    // #754: 빈 이름은 게이트를 그대로 통과해 대통령령 위임 문구 아무거나 한도로 잡는다.
    let key = rm_ws(what);
    if key.is_empty() {
        return Vec::new();
    }
    if !text.contains("대통령령") || !rm_ws(text).contains(&key) {
        return Vec::new();
    }
    if !gate_cached(what).is_search(text) {
        return Vec::new();
    }
    let (rr, rx) = caps_rx_cached(what);
    let mut out = Vec::new();
    for m in rr.finditer(text) {
        let g = m.all();
        let b = g.rfind("대통령령").unwrap();
        if sl(g, 0, b).contains("대통령령") {
            continue;
        }
        let lo = match value(m.gs(1)) {
            Some(v) => v,
            None => continue,
        };
        let hi = if let Some(g4) = m.g(4) {
            value(g4)
        } else {
            match value(m.gs(3)) {
                Some(("rate", r)) => krw(m.gs(2)).ok().map(|k| ("won", Frac::int(k).mul(&r))),
                _ => None,
            }
        };
        let hi = match hi {
            Some(v) if v.0 == lo.0 => v,
            _ => continue,
        };
        // #754: 하한이 상한보다 큰 구간(`5억원부터 1억원까지`)은 한도가 아니다.
        if lo.1 > hi.1 {
            continue;
        }
        let raw = &text[back(text, m.start(), 40)..m.start()];
        let pre = rm_ws(raw);
        out.push(Cap {
            kind: lo.0,
            bounds: vec![(false, false, lo.1), (true, false, hi.1)],
            ctext: ws1(g),
            pre,
            pre_raw: raw.to_string(),
            start: m.start(),
        });
    }
    for m in rx.finditer(text) {
        let g = m.all();
        let a = m.e(2) - m.start();
        let b = g.rfind("대통령령").unwrap();
        if sl(g, a, b).contains("대통령령") {
            continue;
        }
        let v = match value(m.gs(1)) {
            Some(v) => v,
            None => continue,
        };
        let g2 = m.gs(2);
        let (upper, strict) = phrase_res()
            .iter()
            .find(|(p, _, _)| p.is_full(g2))
            .map(|(_, u, s)| (*u, *s))
            .unwrap();
        // #817: 역주된 구간(`5억원 이상 1억원 이하`)은 한도가 아니다.
        let mut bounds: Vec<Bound> = vec![(upper, strict, v.1.clone())];
        let mut start = m.start();
        let w0 = back(text, start, 40);
        if let Some(lo) = lo_rx().search(&text[w0..start]) {
            if upper {
                if let Some(lv) = value(lo.gs(1)) {
                    if lv.0 == v.0 {
                        let lo_strict = lo.gs(2) == "초과";
                        // #817: 역주된 구간은 한도가 아니다. #867: 같은 값에 엄격 경계가 하나라도 있으면 빈 구간이다.
                        if lv.1 > v.1 || (lv.1 == v.1 && (lo_strict || strict)) {
                            continue;
                        }
                        bounds.insert(0, (false, lo_strict, lv.1));
                        start = w0 + lo.start();
                    }
                }
            }
        }
        let raw = &text[back(text, start, 40)..start];
        let pre = rm_ws(raw);
        out.push(Cap {
            kind: v.0,
            bounds,
            ctext: ws1(&text[start..m.end()]),
            pre,
            pre_raw: raw.to_string(),
            start,
        });
    }
    out
}

fn item_value(t: &str) -> Option<(String, String, bool)> {
    let t = strip(&tag_rx().sub(&ws1(t), "")).to_string();
    let idx = t.find(':')?;
    let head = strip(&item_no_rx().sub1(&t[..idx], "")).to_string();
    let mut body = &t[idx + 1..];
    let has_proviso = if let Some(pm) = proviso_rx().search(body) {
        body = &body[..pm.start()];
        true
    } else {
        false
    };
    let body = strip(body).trim_end_matches('.').to_string();
    Some((head, body, has_proviso))
}

fn noparen(s: &str) -> String {
    let mut cur = s.to_string();
    while paren_rx().is_search(&cur) {
        cur = paren_rx().sub(&cur, "");
    }
    cur
}

/// 절 주어로 보기 어려운 의존명사 꼬리(`…경우에`, `…때` 등)를 거른다.
fn plausible_subject(s: &str) -> bool {
    const DEP: [&str; 11] = [
        "경우에",
        "경우",
        "때에",
        "때",
        "중",
        "후",
        "전",
        "데",
        "것",
        "수",
        "바",
    ];
    !DEP.iter().any(|w| s.ends_with(w))
}

fn subject_at(text: &str, pos: usize) -> Option<String> {
    let sub = &text[..pos];
    let p1 = sub.rfind(". ").map(|i| i as i64).unwrap_or(-1);
    let p2 = sub.rfind(".\n").map(|i| i as i64).unwrap_or(-1);
    let st = (p1.max(p2) + 1).max(0) as usize;
    let slice = art_head_rx().sub1(&text[st..pos], "");
    // #897: 한 문장에 주어가 둘이면(`기준은 정하고, 비율은 …`) 마지막 절의 주어를 본다.
    let mut cut: Option<usize> = slice.rfind(',').map(|i| i + 1);
    for pat in ["하고 ", "하여 ", "하며 ", "되고 ", "이며 ", "거나 "] {
        if let Some(i) = slice.rfind(pat) {
            let s = i + pat.len();
            if cut.map(|b| s > b).unwrap_or(true) {
                cut = Some(s);
            }
        }
    }
    if let Some(c) = cut {
        if c < slice.len() {
            if let Some(m) = subj_rx().match_at(&slice[c..], 0) {
                let cand = rm_ws(&noparen(m.gs(1)));
                if !cand.is_empty() && plausible_subject(&cand) {
                    return Some(cand);
                }
            }
        }
    }
    let m = subj_rx().match_at(&slice, 0)?;
    Some(rm_ws(&noparen(m.gs(1))))
}

fn split_by_re<'a>(rx: &Re, s: &'a str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut last = 0;
    for (a, b) in rx.spans(s) {
        out.push(&s[last..a]);
        last = b;
    }
    out.push(&s[last..]);
    out
}

pub fn caps_named(text: &str, name: &str, cache: &mut CapsCache) -> Vec<Cap> {
    let key = rm_ws(name);
    let mut out = Vec::new();
    if key.is_empty() {
        return out;
    }
    for m in final_rx().finditer(text) {
        if m.gs(3).contains("대통령령")
            || subject_at(text, m.start()).as_deref() != Some(key.as_str())
        {
            continue;
        }
        let v = match value(m.gs(1)) {
            Some(v) => v,
            None => continue,
        };
        let g2 = m.gs(2);
        let (upper, strict) = phrase_res()
            .iter()
            .find(|(p, _, _)| p.is_full(g2))
            .map(|(_, u, s)| (*u, *s))
            .unwrap();
        let mut bounds: Vec<Bound> = vec![(upper, strict, v.1.clone())];
        let mut start = m.start();
        let w0 = back(text, start, 40);
        if let Some(lo) = lo_rx().search(&text[w0..start]) {
            if upper {
                if let Some(lv) = value(lo.gs(1)) {
                    if lv.0 == v.0 {
                        let lo_strict = lo.gs(2) == "초과";
                        // #817: 역주된 구간은 한도가 아니다. #867: 같은 값의 엄격 경계는 빈 구간이다.
                        if lv.1 > v.1 || (lv.1 == v.1 && (lo_strict || strict)) {
                            continue;
                        }
                        bounds.insert(0, (false, lo_strict, lv.1));
                        start = w0 + lo.start();
                    }
                }
            }
        }
        let raw = &text[back(text, start, 40)..start];
        let pre = rm_ws(raw);
        out.push(Cap {
            kind: v.0,
            bounds,
            ctext: ws1(&text[start..m.end()]),
            pre,
            pre_raw: raw.to_string(),
            start,
        });
    }
    for m in obj_rx().finditer(text) {
        if m.gs(3).contains("대통령령") {
            continue;
        }
        let x = rm_ws(&noparen(m.gs(4)));
        if x.is_empty()
            || !(key.ends_with(&x) || (key.contains(&x) && rate_noun_end_rx().is_search(&key)))
        {
            continue;
        }
        let v = match value(m.gs(1)) {
            Some(v) => v,
            None => continue,
        };
        let g2 = m.gs(2);
        let (upper, strict) = phrase_res()
            .iter()
            .find(|(p, _, _)| p.is_full(g2))
            .map(|(_, u, s)| (*u, *s))
            .unwrap();
        // #867: obj_rx 경로도 앞의 하한을 버리지 않는다.
        let mut bounds: Vec<Bound> = vec![(upper, strict, v.1.clone())];
        let mut start = m.start();
        if upper {
            let w0 = back(text, start, 40);
            if let Some(lo) = lo_rx().search(&text[w0..start]) {
                if let Some(lv) = value(lo.gs(1)) {
                    if lv.0 == v.0 {
                        let lo_strict = lo.gs(2) == "초과";
                        if lv.1 > v.1 || (lv.1 == v.1 && (lo_strict || strict)) {
                            continue;
                        }
                        bounds.insert(0, (false, lo_strict, lv.1));
                        start = w0 + lo.start();
                    }
                }
            }
        }
        let raw = &text[back(text, start, 40)..start];
        let pre = rm_ws(raw);
        out.push(Cap {
            kind: v.0,
            bounds,
            ctext: ws1(&text[start..m.end()]),
            pre,
            pre_raw: raw.to_string(),
            start,
        });
    }
    let parts = split_by_re(of_split_rx(), name);
    for k in 0..parts.len() {
        let what = parts[k..].join("의 ");
        for c in caps_for(text, &what, cache) {
            // #754: 이름의 `의` 접미사마다 같은 한도를 다시 찾아 두 번 세면 `ambiguousCap` 으로 접혀 짝이 사라진다.
            if out
                .iter()
                .any(|p| p.kind == c.kind && p.bounds == c.bounds && p.ctext == c.ctext)
            {
                continue;
            }
            let subj = subject_at(text, c.start);
            if k == 0 || subj.as_deref() == Some(rm_ws(&parts[..k].join("의")).as_str()) {
                out.push(c);
            }
        }
    }
    out
}

pub fn assignments(text: &str) -> Vec<(String, Loc, String)> {
    let mut out = Vec::new();
    for m in assign_rx().finditer(text) {
        let base = loc(m.gs(1));
        let mut locs = vec![base];
        locs.extend(chain_locs(base, m.gs(2)));
        let what = m.gs(3);
        let g3 = m.gs(4).to_string();
        let mut pieces: Vec<&str> = Vec::new();
        let mut caps: Vec<&str> = Vec::new();
        let mut last = 0;
        for sm in same_part_rx().finditer(what) {
            pieces.push(&what[last..sm.start()]);
            caps.push(sm.gs(1));
            last = sm.end();
        }
        pieces.push(&what[last..]);
        let w0 = strip(pieces[0]).to_string();
        for &lc in &locs {
            out.push((w0.clone(), lc, g3.clone()));
        }
        for (idx, para_s) in caps.into_iter().enumerate() {
            let pn = int_sat(&para_s["제".len()..para_s.len() - "항".len()])
                .unwrap_or(crate::laws::INVALID_CODE);
            out.push((
                strip(pieces[idx + 1]).to_string(),
                (base.0, pn, 0),
                g3.clone(),
            ));
        }
    }
    out
}

pub type Vals = Result<Vec<(Kind, Frac, String)>, &'static str>;

/// 한도 앞말(`law_pre`)이 기준 이름 `base` 와 맞는지 본다.
/// #867: 공백을 지우기 전의 앞말을 받아, `상한기준의` 속 `기준` 같은 낱말 안 접미사를 거른다.
/// `의` 접미사가 있는 경우에는 낱말 경계를 요구하고, 없는 경우에는 종전(#817) 접미사 일치를 유지한다.
fn base_matches(law_pre: &str, base: &str) -> bool {
    let pre = law_pre.trim_end();
    if let Some(core) = pre.strip_suffix('의') {
        let cs: Vec<char> = core.chars().collect();
        let bcs: Vec<char> = base.chars().collect();
        let mut ci = cs.len();
        let mut bi = bcs.len();
        while bi > 0 {
            if ci == 0 {
                return false;
            }
            ci -= 1;
            if cs[ci].is_whitespace() {
                continue;
            }
            if cs[ci] != bcs[bi - 1] {
                return false;
            }
            bi -= 1;
        }
        if ci > 0 && cs[ci - 1].is_alphanumeric() {
            return false;
        }
        true
    } else {
        // #897: 한 글자 기준명(`율` 등)이 긴 이름 끝에서 우연히 맞지 않게 낱말 경계를 본다.
        let p = rm_ws(pre);
        if !p.ends_with(base) {
            return false;
        }
        let bc = base.chars().count();
        let pc = p.chars().count();
        if bc <= 1 && pc > bc {
            let before = p.chars().nth(pc - bc - 1).unwrap();
            if before.is_alphanumeric() {
                return false;
            }
        }
        true
    }
}

/// kcap.values. 바깥 Err 는 파이썬이 예외(TypeError)를 내는 경우
pub fn values(
    s: &str,
    law_pre: &str,
    kids: &[String],
    mut notes: Option<&mut Vec<&'static str>>,
) -> Result<Vals, String> {
    let s = strip(&ws1(s)).to_string();
    let core = lead_rx().sub1(&s, "");
    if let Some(v) = value(&core) {
        return Ok(Ok(vec![(v.0, v.1, s)]));
    }
    if let Some(m) = rate_of().fullmatch(&core) {
        let base = rm_ws(&noparen(m.gs(1)));
        // #817: 기준 이름이 빈 괄호 구간(`()의 100분의 20`)은 `ends_with("")` 로 늘 통과하지 않는다.
        // #867: 공백을 지운 접미사 일치 대신 낱말 경계를 본다.
        if base.is_empty() || !base_matches(law_pre, &base) {
            return Ok(Err("baseMismatch"));
        }
        let v = value(m.gs(2))
            .ok_or_else(|| "TypeError: 'NoneType' object is not subscriptable".to_string())?;
        return Ok(Ok(vec![(v.0, v.1, s)]));
    }
    if let Some(m) = malhaedoe_rx().fullmatch(&s) {
        let head = match values(m.gs(1), law_pre, &[], None)? {
            Ok(v) if v.len() == 1 => v,
            _ => return Ok(Err("notSingleValue")),
        };
        if kids.is_empty() {
            return Ok(Err("noItems"));
        }
        let rest = values("다음 각 호의 구분에 따른 값", law_pre, kids, notes)?;
        return Ok(match rest {
            Ok(mut r) => {
                let mut all = head;
                all.append(&mut r);
                Ok(all)
            }
            Err(e) => Err(e),
        });
    }
    if each_rx().is_full(&s) {
        if kids.is_empty() {
            return Ok(Err("noItems"));
        }
        let mut out = Vec::new();
        for t in kids {
            let Some(iv) = item_value(t) else {
                return Ok(Err("itemNotValue"));
            };
            let tt = strip(&tag_rx().sub(&ws1(t), "")).to_string();
            let segs: Vec<Option<String>> = if let Some(mk) = mok_head_rx().match_at(&iv.1, 0) {
                let rest = format!(" {}", &iv.1[mk.end()..]);
                split_by_re(mok_split_rx(), &rest)
                    .into_iter()
                    .filter(|g| !strip(g).is_empty())
                    .map(|g| Some(g.to_string()))
                    .collect()
            } else {
                vec![None]
            };
            for g in segs {
                let val_s: String = match g {
                    Some(gs) => {
                        let Some(ci) = gs.find(':') else {
                            return Ok(Err("itemNotValue"));
                        };
                        strip(&gs[ci + 1..]).trim_end_matches('.').to_string()
                    }
                    None => iv.1.clone(),
                };
                let r = values(&val_s, law_pre, &[], None)?;
                match r {
                    Ok(v) if v.len() == 1 => {
                        let (k, q, _) = v.into_iter().next().unwrap();
                        out.push((k, q, tt.clone()));
                    }
                    _ => return Ok(Err("itemNotValue")),
                }
            }
            if iv.2 {
                if let Some(n) = notes.as_deref_mut() {
                    n.push("proviso");
                }
            }
        }
        return Ok(Ok(out));
    }
    Ok(Err("notSingleValue"))
}

pub type Loc = (i64, i64, i64);

/// 호 갈래(제N호의M) 인코딩은 `호*1000 + 갈래`라 갈래를 0~999까지만 표현할 수 있다.
/// 범위를 벗어난 갈래를 그대로 더하면 `제1호의1000` 이 `제2호` 와 같은 값이 되어 없는 위치가 생기므로,
/// 표현할 수 없는 갈래는 쓰지 않고 호만 남긴다.
pub const ITEM_SUB_MAX: i64 = 999;

/// 호 갈래(제N호의M) 를 `호*1000 + 갈래` 로 인코딩한다. 호가 0 이하이거나 갈래가 0~999 밖이면
/// 기본 위치(0·호만)로 접지 않고 `laws::INVALID_CODE` 를 낸다(#817).
pub fn encode_item(item: i64, sub: i64) -> i64 {
    if item <= 0 || !(0..=ITEM_SUB_MAX).contains(&sub) {
        return crate::laws::INVALID_CODE;
    }
    match item.checked_mul(1000).and_then(|x| x.checked_add(sub)) {
        Some(v) => v,
        None => crate::laws::INVALID_CODE,
    }
}

pub fn loc(s: &str) -> Loc {
    use crate::laws::{encode_branch, INVALID_CODE};
    let t = rm_ws(s);
    let m = loc_rx().fullmatch(&t).expect("loc");
    let num = |x: &str| -> Option<i64> { int_sat(x) };
    // #817: 숫자가 아닌 글자·i64 밖 번호·0~999 밖 갈래는 기본 위치로 접지 않고 INVALID_CODE 로 표시한다.
    let art = match (num(m.gs(1)), m.g(2)) {
        (Some(n), None) => encode_branch(n, 0),
        (Some(n), Some(b)) => match num(b) {
            Some(bn) => encode_branch(n, bn),
            None => INVALID_CODE,
        },
        _ => INVALID_CODE,
    };
    let para = match m.g(3) {
        None => 0,
        Some(x) => match num(x) {
            // #867: 제0항을 기본 위치(항 없음)로 접지 않는다.
            Some(p) if p > 0 => p,
            _ => INVALID_CODE,
        },
    };
    let item = match m.g(4) {
        None => 0,
        Some(x) => {
            let iv = match num(x) {
                Some(v) => v,
                None => return (art, para, INVALID_CODE),
            };
            match m.g(5) {
                None => encode_item(iv, 0),
                Some(sub) => match num(sub) {
                    Some(sv) => encode_item(iv, sv),
                    None => INVALID_CODE,
                },
            }
        }
    };
    (art, para, item)
}

pub fn locstr(a: i64, p: i64, i: i64) -> String {
    // #817: 음수 위치 코드를 `제-1조의999` 처럼 되돌려 쓰지 않는다.
    if a < 0 || p < 0 || i < 0 {
        return "알 수 없는 위치".to_string();
    }
    let mut s = format!("제{}조", a.div_euclid(1000));
    if a.rem_euclid(1000) != 0 {
        s += &format!("의{}", a.rem_euclid(1000));
    }
    if p != 0 {
        s += &format!("제{}항", p);
    }
    if i != 0 {
        // #611: 같은 호 갈래(제N호의M)도 되돌려 쓴다. 호가 0 이면 뒤의 갈래 번호는 의미가 없다.
        let item = i.div_euclid(1000);
        let item_sub = i.rem_euclid(1000);
        s += &format!("제{}호", item);
        if item_sub != 0 {
            s += &format!("의{}", item_sub);
        }
    }
    s
}

pub type Def = (String, Option<Loc>, Option<String>, Option<&'static str>);

/// 법 인용의 뒤 연쇄(`및 제6조`, `및 제2항`, `, 제3호` …)를 위치들로 푼다(#867).
fn chain_locs(base: Loc, chain: &str) -> Vec<Loc> {
    let (a, p, _) = base;
    let mut out = Vec::new();
    for m in chain_tok_rx().finditer(chain) {
        if m.g(1).is_some() {
            out.push(loc(m.all()));
        } else if let Some(x) = m.g(6) {
            let pn = int_sat(x).unwrap_or(crate::laws::INVALID_CODE);
            out.push((
                a,
                if pn > 0 {
                    pn
                } else {
                    crate::laws::INVALID_CODE
                },
                0,
            ));
        } else if let Some(x) = m.g(7) {
            let iv = int_sat(x).unwrap_or(crate::laws::INVALID_CODE);
            let sub = match m.g(8) {
                None => 0,
                Some(s) => int_sat(s).unwrap_or(crate::laws::INVALID_CODE),
            };
            out.push((a, p, encode_item(iv, sub)));
        }
    }
    out
}

/// kcap.definitions
pub fn definitions(text: &str) -> Vec<Def> {
    let mut out = Vec::new();
    let mut seg = 0usize;
    let mut prev: Option<Loc> = None;
    for q in quote().finditer(text) {
        let what = q.gs(1).to_string();
        let t = tail_rx().match_at(text, q.end());
        let before = sl(text, seg, q.start());
        // (끝, 종류, 잡힘): 끝은 before 안의 바이트
        let mut best: Option<(usize, bool, crate::pyre::Caps)> = None; // bool: law
        for r in lawref().finditer(before) {
            if best.as_ref().map(|b| r.end() > b.0).unwrap_or(true) {
                best = Some((r.end(), true, r));
            }
        }
        for r in same_rx().finditer(before) {
            if best.as_ref().map(|b| r.end() > b.0).unwrap_or(true) {
                best = Some((r.end(), false, r));
            }
        }
        let other = other_rx().spans(before).into_iter().map(|x| x.1).max();
        let mut where_: Option<Loc> = None;
        let mut why: Option<&'static str> = None;
        let mut more: Vec<Loc> = Vec::new();
        match best {
            None => why = Some("noLawRef"),
            Some((end, law, r)) => {
                if other.map(|o| o > end).unwrap_or(false) {
                    why = Some("otherRef");
                } else if nchars(&before[end..]) > 60 {
                    why = Some("farRef");
                } else if law {
                    let w = loc(r.gs(1));
                    where_ = Some(w);
                    // #754: 첫 항이 없는 `법 제5조 및 제2항` 연쇄에서도 뒤 항을 버리지 않는다.
                    // #867: `및 제6조` 처럼 뒤 조도 위치로 남긴다.
                    more.extend(chain_locs(w, r.gs(2)));
                } else if prev.is_none() {
                    why = Some("noLawRef");
                } else {
                    let (a, p, i) = prev.unwrap();
                    // #611: 같은 조·항 참조에서 호 갈래(제N호의M)는 N*1000+M 으로 인코딩하고, 같은 호 참조는 기존 호 갈래를 보존한다.
                    let item_of = |r: &crate::pyre::Caps| -> i64 {
                        match r.g(3) {
                            // #828 재리뷰: 갈래 번호가 있는데 i64 밖이면 기본 갈래(0)로 접지 않는다.
                            Some(x) => match r.g(4) {
                                None => {
                                    encode_item(int_sat(x).unwrap_or(crate::laws::INVALID_CODE), 0)
                                }
                                Some(sub) => match int_sat(sub) {
                                    Some(sv) => encode_item(
                                        int_sat(x).unwrap_or(crate::laws::INVALID_CODE),
                                        sv,
                                    ),
                                    None => crate::laws::INVALID_CODE,
                                },
                            },
                            None => 0,
                        }
                    };
                    where_ = Some(match r.gs(1) {
                        // #754: `같은 조` 처럼 항·호를 새로 정하지 않으면 앞 참조의 호 지정을 그대로 둔다.
                        "조" => {
                            let para = match r.g(2) {
                                None => p,
                                Some(x) => int_sat(x).unwrap_or(crate::laws::INVALID_CODE),
                            };
                            let item = if r.g(3).is_some() {
                                item_of(&r)
                            } else if r.g(2).is_none() {
                                i
                            } else {
                                0
                            };
                            (a, para, item)
                        }
                        "항" => (a, p, item_of(&r)),
                        _ => (a, p, i),
                    });
                }
            }
        }
        // #817: 실패한 정의 뒤에는 앞 참조를 버린다(옛 참조가 `같은 조`와 이어진다).
        prev = where_;
        match t {
            None => {
                out.push((what, where_, None, Some(why.unwrap_or("defShape"))));
                seg = q.end();
            }
            Some(t) => {
                let v = t.gs(1).to_string();
                out.push((what.clone(), where_, Some(v.clone()), why));
                if why.is_none() {
                    for w2 in more {
                        out.push((what.clone(), Some(w2), Some(v.clone()), None));
                    }
                }
                seg = t.end();
            }
        }
    }
    let _ = char_idx;
    out
}

pub struct Pair {
    pub j: J,
    pub ok: bool,
    pub dec_name: String,
    pub art: i64,
    pub what: String,
    pub val_text: String,
    pub law_name: String,
    pub law_loc: String,
    pub cap_text: String,
    pub kind: Kind,
    pub upper: bool,
    pub strict: bool,
    pub cap: Frac,
    pub val: Frac,
    pub form: Option<&'static str>,
}

fn frac_j(q: &Frac) -> J {
    J::Arr(vec![J::Int(q.n.clone()), J::Int(q.d.clone())])
}

type ItemCap = (i64, String, Kind, Vec<Bound>, String, String, bool);

enum ItemCapsResult {
    NotForm,
    Bad(&'static str),
    Ok(Vec<ItemCap>),
}

fn each_cap_rx_cached(what: &str) -> std::sync::Arc<Re> {
    static M: std::sync::OnceLock<std::sync::Mutex<HashMap<String, std::sync::Arc<Re>>>> =
        std::sync::OnceLock::new();
    let m = M.get_or_init(Default::default);
    let mut g = m.lock().unwrap();
    if let Some(r) = g.get(what) {
        return r.clone();
    }
    if g.len() >= REGEX_CACHE_MAX {
        g.clear();
    }
    let r = std::sync::Arc::new(Re::new(&format!(
        r"{}{}(?={}|$)",
        each_cap_prefix(),
        w_pat(what),
        W_END
    )));
    g.entry(what.to_string()).or_insert(r).clone()
}

fn item_caps(head_text: &str, items: &[(i64, &str)], what: &str) -> ItemCapsResult {
    if !head_text.contains("다음") || !each_cap_rx_cached(what).is_search(head_text) {
        return ItemCapsResult::NotForm;
    }
    let mut out = Vec::new();
    for &(code, t) in items {
        let Some(iv) = item_value(t) else {
            return ItemCapsResult::Bad("itemCapShape");
        };
        // #897: `부터~까지` 외에 `이하`, `이상~이하`, `미만` 등 본문에서 읽히는 한도 형태를 받는다.
        let (base, kind, bounds): (String, Kind, Vec<Bound>) =
            if let Some(m) = item_range_rx().fullmatch(&iv.1) {
                let (Some(lo), Some(hi)) = (value(m.gs(2)), value(m.gs(3))) else {
                    return ItemCapsResult::Bad("itemCapShape");
                };
                if lo.0 != hi.0 || lo.1 > hi.1 {
                    return ItemCapsResult::Bad("itemCapShape");
                }
                (
                    rm_ws(m.gs(1)),
                    lo.0,
                    vec![(false, false, lo.1), (true, false, hi.1)],
                )
            } else if let Some(m) = item_ile_range_rx().fullmatch(&iv.1) {
                let (Some(lo), Some(hi)) = (value(m.gs(2)), value(m.gs(4))) else {
                    return ItemCapsResult::Bad("itemCapShape");
                };
                if lo.0 != hi.0 {
                    return ItemCapsResult::Bad("itemCapShape");
                }
                let lo_strict = m.gs(3) == "초과";
                let hi_strict = m.gs(5) == "미만";
                // #897: 뒤집힌 구간과 같은 값의 엄격 경계(빈 구간)는 한도가 아니다.
                if lo.1 > hi.1 || (lo.1 == hi.1 && (lo_strict || hi_strict)) {
                    return ItemCapsResult::Bad("itemCapShape");
                }
                (
                    rm_ws(m.gs(1)),
                    lo.0,
                    vec![(false, lo_strict, lo.1), (true, hi_strict, hi.1)],
                )
            } else if let Some(m) = item_single_bound_rx().fullmatch(&iv.1) {
                let Some(v) = value(m.gs(2)) else {
                    return ItemCapsResult::Bad("itemCapShape");
                };
                let (upper, strict) = match m.gs(3) {
                    "이하" | "이내" | "까지" => (true, false),
                    "미만" => (true, true),
                    "이상" => (false, false),
                    "초과" => (false, true),
                    _ => return ItemCapsResult::Bad("itemCapShape"),
                };
                (rm_ws(m.gs(1)), v.0, vec![(upper, strict, v.1)])
            } else {
                return ItemCapsResult::Bad("itemCapShape");
            };
        let pre = if base.is_empty() {
            String::new()
        } else {
            format!("{}의", base)
        };
        out.push((code, iv.0, kind, bounds, iv.1, pre, iv.2));
    }
    if out.is_empty() {
        ItemCapsResult::Bad("itemCapShape")
    } else {
        ItemCapsResult::Ok(out)
    }
}

#[allow(clippy::too_many_arguments)]
fn add_pairs(
    pairs: &mut Vec<Pair>,
    parent: &Law,
    dec: &Law,
    law_loc: &str,
    art: i64,
    para: i64,
    item: i64,
    sub: i64,
    what: &str,
    kind: Kind,
    bounds: &[Bound],
    ctext: &str,
    v: &Frac,
    vt: &str,
    form: Option<&'static str>,
) {
    for (upper, strict, cap) in bounds {
        let ok = if *upper {
            if *strict {
                v < cap
            } else {
                v <= cap
            }
        } else if *strict {
            v > cap
        } else {
            v >= cap
        };
        let mut kv = vec![
            ("law", J::s(&parent.id)),
            ("law_name", J::s(&parent.name)),
            ("law_loc", J::s(law_loc)),
            ("dec", J::s(&dec.id)),
            ("dec_name", J::s(&dec.name)),
            ("art", J::i(art)),
            ("para", J::i(para)),
            ("item", J::i(item)),
            ("sub", J::i(sub)),
            ("what", J::s(what)),
            ("kind", J::s(kind)),
            ("upper", J::Bool(*upper)),
            ("strict", J::Bool(*strict)),
            ("cap", frac_j(cap)),
            ("val", frac_j(v)),
            ("cap_text", J::s(ctext)),
            ("val_text", J::s(vt)),
            ("ok", J::Bool(ok)),
        ];
        if let Some(fm) = form {
            kv.push(("form", J::s(fm)));
        }
        pairs.push(Pair {
            j: J::obj(kv),
            ok,
            dec_name: dec.name.clone(),
            art,
            what: what.to_string(),
            val_text: vt.to_string(),
            law_name: parent.name.clone(),
            law_loc: law_loc.to_string(),
            cap_text: ctext.to_string(),
            kind,
            upper: *upper,
            strict: *strict,
            cap: cap.clone(),
            val: v.clone(),
            form,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn pair_items(
    ic: ItemCapsResult,
    dec: &Law,
    parent: &Law,
    art: i64,
    para: i64,
    item: i64,
    what: &str,
    vtext: &str,
    dunits: &[(i64, i64, i64, String)],
    la: i64,
    lp: i64,
    pairs: &mut Vec<Pair>,
    why: &mut Vec<String>,
) -> Result<(), String> {
    let ic = match ic {
        ItemCapsResult::Bad(r) => {
            why.push(r.to_string());
            return Ok(());
        }
        ItemCapsResult::Ok(v) => v,
        ItemCapsResult::NotForm => return Ok(()),
    };
    if item != 0 || !each_rx().is_full(strip(&ws1(vtext))) {
        why.push("itemMismatch".into());
        return Ok(());
    }
    let kids: Vec<&(i64, i64, i64, String)> = dunits
        .iter()
        .filter(|u| u.0 == art && u.1 == para && u.2 != 0)
        .collect();
    let ivs: Vec<Option<(String, String, bool)>> = kids.iter().map(|u| item_value(&u.3)).collect();
    if kids.len() != ic.len()
        || ivs.iter().zip(ic.iter()).any(|(iv, c)| {
            iv.as_ref()
                .map(|x| rm_ws(&x.0) != rm_ws(&c.1))
                .unwrap_or(true)
        })
    {
        why.push("itemMismatch".into());
        return Ok(());
    }
    for ((code, _, kind, bounds, ctext, pre, prov), (iv, u)) in
        ic.into_iter().zip(ivs.into_iter().zip(kids.into_iter()))
    {
        let iv = iv.unwrap();
        let vs = values(&iv.1, &pre, &[], None)?;
        match vs {
            Ok(v) if v.len() == 1 && v[0].0 == kind => {
                if prov || iv.2 {
                    why.push("proviso".into());
                }
                let vt = strip(&tag_rx().sub(&ws1(&u.3), "")).to_string();
                let ll = locstr(la, lp, code);
                add_pairs(
                    pairs, parent, dec, &ll, art, para, u.2, 0, what, kind, &bounds, &ctext,
                    &v[0].1, &vt, None,
                );
            }
            Err(_) => why.push("itemNotValue".into()),
            _ => why.push("kindMismatch".into()),
        }
    }
    Ok(())
}

/// 시행령 하나의 짝과 실패 사유 (순서대로)
pub fn scan_dec(
    laws: &[Law],
    by_name: &HashMap<String, usize>,
    di: usize,
    cache: &mut CapsCache,
) -> Result<(Vec<Pair>, Vec<String>), String> {
    let dec = &laws[di];
    let mut pairs = Vec::new();
    let mut why: Vec<String> = Vec::new();
    if dec.context || !dec.name.ends_with("시행령") {
        return Ok((pairs, why));
    }
    let pname = rm_ws(&dec.name[..dec.name.len() - "시행령".len()]);
    let pi = match by_name.get(&pname) {
        Some(&p) => p,
        None => {
            // #817: 짝지을 모법이 없으면 사유 없이 빈 결과를 내지 않는다.
            why.push("noParent".into());
            return Ok((pairs, why));
        }
    };
    let parent = &laws[pi];
    let punits = units(parent);
    let parent_dup_loc = |la: i64, lp: i64, li: i64| -> bool {
        parent.dup_articles.contains(&la)
            || if lp == 0 {
                parent.dup_paras.iter().any(|&(ac, _)| ac == la)
            } else {
                parent.dup_paras.contains(&(la, lp))
            }
            || (li != 0 && parent.dup_items.contains(&(la, lp, li)))
    };
    let dunits = units(dec);
    for (art, para, item, text) in &dunits {
        for (what, where_, vtext, bad) in definitions(text) {
            if let Some(b) = bad {
                why.push(b.to_string());
                continue;
            }
            let (la, lp, li) = where_.unwrap();
            let scope: Vec<&(i64, i64, i64, String)> = punits
                .iter()
                .filter(|u| u.0 == la && (lp == 0 || u.1 == lp) && (li == 0 || u.2 == li))
                .collect();
            let mut cs = Vec::new();
            for u in &scope {
                cs.extend(caps_for(&u.3, &what, cache));
            }
            if cs.is_empty() {
                let mut ic: Vec<ItemCapsResult> = Vec::new();
                for u in &scope {
                    if u.2 == 0 {
                        let pitems: Vec<(i64, &str)> = punits
                            .iter()
                            .filter(|v| v.0 == u.0 && v.1 == u.1 && v.2 != 0)
                            .map(|v| (v.2, v.3.as_str()))
                            .collect();
                        let r = item_caps(&u.3, &pitems, &what);
                        if !matches!(r, ItemCapsResult::NotForm) {
                            ic.push(r);
                        }
                    }
                }
                if ic.len() == 1 && !parent_dup_loc(la, lp, li) {
                    pair_items(
                        ic.pop().unwrap(),
                        dec,
                        parent,
                        *art,
                        *para,
                        *item,
                        &what,
                        vtext.as_deref().unwrap_or(""),
                        &dunits,
                        la,
                        lp,
                        &mut pairs,
                        &mut why,
                    )?;
                    continue;
                }
                why.push(
                    if ic.is_empty() {
                        "noCap"
                    } else {
                        "ambiguousCap"
                    }
                    .into(),
                );
                continue;
            }
            if parent_dup_loc(la, lp, li) {
                why.push("ambiguousCap".into());
                continue;
            }
            if cs.len() > 1 {
                // #817: 같은 상한이 조·항 본문에 겹쳐 두 번 잡힌 것은 같은 한도다.
                let mut uniq: Vec<Cap> = Vec::new();
                for c in cs {
                    if !uniq
                        .iter()
                        .any(|p| p.kind == c.kind && p.bounds == c.bounds && p.ctext == c.ctext)
                    {
                        uniq.push(c);
                    }
                }
                cs = uniq;
            }
            if cs.len() > 1 {
                why.push("ambiguousCap".into());
                continue;
            }
            let Cap {
                kind,
                bounds,
                ctext,
                pre_raw,
                ..
            } = cs.pop().unwrap();
            let kids: Vec<String> = if *item == 0 {
                dunits
                    .iter()
                    .filter(|u| u.0 == *art && u.1 == *para && u.2 != 0)
                    .map(|u| u.3.clone())
                    .collect()
            } else {
                vec![]
            };
            let mut notes = Vec::new();
            let vs = values(
                vtext.as_deref().unwrap_or(""),
                &pre_raw,
                &kids,
                Some(&mut notes),
            )?;
            for n in notes {
                why.push(n.to_string());
            }
            let vs = match vs {
                Ok(v) => v,
                Err(w) => {
                    why.push(w.to_string());
                    continue;
                }
            };
            if vs.iter().any(|v| v.0 != kind) {
                why.push("kindMismatch".into());
                continue;
            }
            let multi = vs.len() > 1;
            let ll = locstr(la, lp, li);
            for (j, (_, v, vt)) in vs.iter().enumerate() {
                add_pairs(
                    &mut pairs,
                    parent,
                    dec,
                    &ll,
                    *art,
                    *para,
                    *item,
                    if multi { j as i64 + 1 } else { 0 },
                    &what,
                    kind,
                    &bounds,
                    &ctext,
                    v,
                    vt,
                    None,
                );
            }
        }
        // 따옴표 없이 '법 제X조제Y항에 따른 W은 V로 한다' 로 채운 꼴. 사유는 assign: 을 붙여 따로 센다.
        for (what, (la, lp, li), vtext) in assignments(text) {
            let scope: Vec<&(i64, i64, i64, String)> = punits
                .iter()
                .filter(|u| u.0 == la && (lp == 0 || u.1 == lp) && (li == 0 || u.2 == li))
                .collect();
            let mut cs = Vec::new();
            for u in &scope {
                cs.extend(caps_named(&u.3, &what, cache));
            }
            if cs.is_empty() {
                why.push("assign:noCap".into());
                continue;
            }
            if parent_dup_loc(la, lp, li) {
                why.push("assign:ambiguousCap".into());
                continue;
            }
            if cs.len() > 1 {
                // #817: 조 본문과 항 본문에 같은 한도가 겹쳐 두 번 잡힌 것은 같은 한도다.
                let mut uniq: Vec<Cap> = Vec::new();
                for c in cs {
                    if !uniq
                        .iter()
                        .any(|p| p.kind == c.kind && p.bounds == c.bounds && p.ctext == c.ctext)
                    {
                        uniq.push(c);
                    }
                }
                cs = uniq;
            }
            if cs.len() > 1 {
                why.push("assign:ambiguousCap".into());
                continue;
            }
            let Cap {
                kind,
                bounds,
                ctext,
                pre_raw,
                ..
            } = cs.pop().unwrap();
            let kids: Vec<String> = if *item == 0 {
                dunits
                    .iter()
                    .filter(|u| u.0 == *art && u.1 == *para && u.2 != 0)
                    .map(|u| u.3.clone())
                    .collect()
            } else {
                vec![]
            };
            let mut notes = Vec::new();
            let r = values(&vtext, &pre_raw, &kids, Some(&mut notes))?;
            for n in notes {
                why.push(n.to_string());
            }
            let vs = match r {
                Ok(v) => v,
                Err(w) => {
                    why.push(format!("assign:{w}"));
                    continue;
                }
            };
            if vs.iter().any(|v| v.0 != kind) {
                why.push("assign:kindMismatch".into());
                continue;
            }
            let multi = vs.len() > 1;
            let ll = locstr(la, lp, li);
            for (j, (_, v, vt)) in vs.iter().enumerate() {
                add_pairs(
                    &mut pairs,
                    parent,
                    dec,
                    &ll,
                    *art,
                    *para,
                    *item,
                    if multi { j as i64 + 1 } else { 0 },
                    &what,
                    kind,
                    &bounds,
                    &ctext,
                    v,
                    vt,
                    Some("assign"),
                );
            }
        }
    }
    Ok((pairs, why))
}

/// kcap.scan: (짝들, 실패 사유 집계 — Counter 의 삽입 순서)
pub fn scan(laws: &[Law], jobs: usize) -> Result<(Vec<Pair>, Vec<(String, i64)>), String> {
    use rayon::prelude::*;
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for (i, l) in laws.iter().enumerate() {
        let k = rm_ws(&l.name);
        let keep_existing = by_name
            .get(&k)
            .is_some_and(|&prev| !laws[prev].context && l.context);
        if !keep_existing {
            by_name.insert(k, i);
        }
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs)
        .build()
        .unwrap();
    let idx: Vec<usize> = (0..laws.len())
        .filter(|&i| !laws[i].context && laws[i].name.ends_with("시행령"))
        .collect();
    let res: Vec<Result<(Vec<Pair>, Vec<String>), String>> = pool.install(|| {
        idx.par_iter()
            .map_init(CapsCache::default, |c, &i| scan_dec(laws, &by_name, i, c))
            .collect()
    });
    let mut pairs = Vec::new();
    let mut why: Vec<(String, i64)> = Vec::new();
    for r in res {
        let (p, w) = r?;
        pairs.extend(p);
        for k in w {
            match why.iter_mut().find(|x| x.0 == k) {
                Some(x) => x.1 += 1,
                None => why.push((k, 1)),
            }
        }
    }
    Ok((pairs, why))
}

pub fn fmt(kind: &str, q: &Frac) -> String {
    match kind {
        // #754: `int()` 로 절삭하면 `3/2` 이 `1원` 이 된다. 원 단위는 반올림한다.
        "won" => format!("{}원", crate::kfine::commas(&q.round())),
        "rate" => format!("{}%", crate::frac::fmt_g(q.mul_i(100).to_f64())),
        // #754: 모르는 종류를 비율로 취급하지 않는다.
        _ => q.to_str(),
    }
}

pub fn lean_doc(t: &str) -> String {
    t.replace("/-", "/ -").replace("-/", "- /")
}

pub fn artlabel(code: i64) -> String {
    // #817: 음수 코드를 `제-1조의999` 처럼 되돌려 쓰지 않는다.
    if code < 0 {
        return "알 수 없는 위치".to_string();
    }
    let (n, b) = (code.div_euclid(1000), code.rem_euclid(1000));
    format!("제{}조", n)
        + &if b != 0 {
            format!("의{}", b)
        } else {
            String::new()
        }
}

fn b(x: bool) -> &'static str {
    if x {
        "true"
    } else {
        "false"
    }
}

/// kcap.emit 이 쓰는 KLawC/Caps.lean 본문 (짝이 없으면 None)
pub fn lean_text(pairs: &[Pair]) -> Option<String> {
    if pairs.is_empty() {
        return None;
    }
    let mut l: Vec<String> = vec![
        "import KLawC.Core".into(),
        "".into(),
        "/-! 법률이 한도를 정해 위임한 값을 시행령이 채운 짝. 생성됨: 손으로 고치지 말 것. -/"
            .into(),
        "namespace KLawC.Caps".into(),
        "open KLawC.Cap".into(),
        "".into(),
    ];
    for (k, p) in pairs.iter().enumerate() {
        let lhs = if p.form == Some("assign") {
            format!("법 {}에 따른 {}", p.law_loc, p.what)
        } else {
            format!("대통령령으로 정하는 {}", p.what)
        };
        l.push(format!(
            "/-- {} {}: \"{}\" = {} → {} {} {} -/",
            lean_doc(&p.dec_name),
            artlabel(p.art),
            lean_doc(&lhs),
            lean_doc(crate::pyre::head(&p.val_text, 60)),
            lean_doc(&p.law_name),
            p.law_loc,
            lean_doc(crate::pyre::head(&p.cap_text, 60))
        ));
        l.push(format!(
            "def c{} : Item := ⟨{}, {}, {}, {}, {}, {}⟩",
            k,
            p.val.n,
            p.val.d,
            p.cap.n,
            p.cap.d,
            b(p.upper),
            b(p.strict)
        ));
    }
    let good: Vec<String> = pairs
        .iter()
        .enumerate()
        .filter(|(_, p)| p.ok)
        .map(|(k, _)| format!("c{}", k))
        .collect();
    l.push(format!("\ndef kept : List Item := [{}]", good.join(", ")));
    l.push("/-- 짝지은 위임 가운데 시행령이 법률의 한도를 지킨 것 전부. -/".into());
    l.push("theorem kept_ok : kept.all Item.ok = true := by decide +kernel\n".into());
    for (k, p) in pairs.iter().enumerate() {
        if p.ok {
            continue;
        }
        let rel = if p.upper {
            if p.strict {
                "<"
            } else {
                "≤"
            }
        } else if p.strict {
            ">"
        } else {
            "≥"
        };
        let label = if p.form == Some("assign") {
            p.what.clone()
        } else {
            format!("대통령령으로 정하는 {}", p.what)
        };
        l.push(format!(
            "/-- [delegationCapExceeded] {} {}: \"{}\" = {}, 법률 {} 한도 {} {} -/",
            lean_doc(&p.dec_name),
            artlabel(p.art),
            lean_doc(&label),
            fmt(p.kind, &p.val),
            p.law_loc,
            rel,
            fmt(p.kind, &p.cap)
        ));
        l.push(format!(
            "theorem over_{} : c{}.wf = true ∧ c{}.ok = false := by decide +kernel\n",
            k, k, k
        ));
    }
    l.push("end KLawC.Caps\n".into());
    Some(l.join("\n"))
}

/// klawc.write_if_changed
///
/// #754: 고정 이름 임시 파일(`Caps.lean.tmp`)은 미리 심은 링크를 따라가고 동시 실행과 다툰다.
/// 이제 프로세스·호출마다 다른 이름을 `create_new` 로 열고, 파일을 동기화한 뒤 바꾼다.
/// 읽기 실패(권한·비UTF-8)는 "내용이 같다"로 접지 않고 오류로 올린다.
/// #817: 기존 파일 권한을 유지하고, 바꾼 뒤 디렉터리를 동기화하며, 같은 pid·순번의 임시 파일이
/// 남아 있으면 다음 번호로 다시 연다.
pub fn write_if_changed(path: &std::path::Path, text: &str) -> std::io::Result<bool> {
    // 파일 이름 없는 경로(`..`·`/`·빈 경로)는 패닉이 아니라 오류로 돌려준다(#754 재리뷰).
    let file_name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "파일 이름이 없는 경로")
    })?;
    match std::fs::read_to_string(path) {
        Ok(old) => {
            if old == text {
                return Ok(false);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => std::path::Path::new("."),
    };
    std::fs::create_dir_all(dir)?;
    // 기존 파일이 보통 파일이면 권한을 옮겨 심는다(교체 뒤 실행 비트·읽기 권한을 잃지 않게).
    let perm = std::fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.file_type().is_file())
        .map(|m| m.permissions());
    let mut opened = None;
    for _ in 0..64 {
        let n = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_file_name(format!(
            "{}.tmp.{}.{}",
            file_name.to_string_lossy(),
            std::process::id(),
            n
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => {
                opened = Some((tmp, f));
                break;
            }
            // 같은 pid·순번의 임시 파일이 남아 있으면 다음 번호로 다시 시도한다.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let (tmp, mut f) = opened.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "임시 파일 이름을 고를 수 없다",
        )
    })?;
    if let Some(p) = perm {
        // #828 재리뷰: 권한 복원 실패를 침묵으로 버리지 않는다(교체 전이라 원본은 그대로다).
        if let Err(e) = f.set_permissions(p) {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(std::io::Error::new(
                e.kind(),
                format!("기존 파일 권한을 임시 파일에 옮기지 못했다: {e}"),
            ));
        }
    }
    let r = f.write_all(text.as_bytes()).and_then(|_| f.sync_all());
    drop(f);
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // 바꾼 이름이 디렉터리 항목에 남도록 디렉터리도 동기화한다.
    // #828 재리뷰: 이 지점 실패는 파일이 이미 교체된 뒤이므로 그 사실을 구분해 알린다.
    let replaced = |e: std::io::Error| {
        std::io::Error::new(
            e.kind(),
            format!("파일은 이미 교체됐으나 디렉터리 동기화에 실패했다: {e}"),
        )
    };
    let d = std::fs::File::open(dir).map_err(replaced)?;
    match d.sync_all() {
        Ok(()) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::Unsupported
            ) => {}
        Err(e) => return Err(replaced(e)),
    }
    Ok(true)
}

/// 임시 파일 번호(프로세스 안에서만 오른다).
static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `text` 를 담은 임시 파일을 대상과 같은 디렉터리에 만들어 동기화한다(교체 전 단계).
fn prepare_temp(path: &std::path::Path, text: &str) -> std::io::Result<std::path::PathBuf> {
    prepare_temp_with_perm(path, text, None)
}

/// 권한을 따로 받아 임시 파일을 만든다. 대상이 이미 지워진 뒤 되돌릴 때
/// 옛 파일 권한을 되살리려고 둔다(#871 재리뷰).
fn prepare_temp_with_perm(
    path: &std::path::Path,
    text: &str,
    keep_perm: Option<std::fs::Permissions>,
) -> std::io::Result<std::path::PathBuf> {
    let file_name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "파일 이름이 없는 경로")
    })?;
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => std::path::Path::new("."),
    };
    std::fs::create_dir_all(dir)?;
    let perm = keep_perm.or_else(|| {
        std::fs::symlink_metadata(path)
            .ok()
            .filter(|m| m.file_type().is_file())
            .map(|m| m.permissions())
    });
    let mut opened = None;
    for _ in 0..64 {
        let n = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_file_name(format!(
            "{}.tmp.{}.{}",
            file_name.to_string_lossy(),
            std::process::id(),
            n
        ));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(f) => {
                opened = Some((tmp, f));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let (tmp, mut f) = opened.ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "임시 파일 이름을 고를 수 없다",
        )
    })?;
    if let Some(p) = perm {
        if let Err(e) = f.set_permissions(p) {
            drop(f);
            let _ = std::fs::remove_file(&tmp);
            return Err(std::io::Error::new(
                e.kind(),
                format!("기존 파일 권한을 임시 파일에 옮기지 못했다: {e}"),
            ));
        }
    }
    let r = f.write_all(text.as_bytes()).and_then(|_| f.sync_all());
    drop(f);
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(tmp)
}

/// `Caps.lean` 과 `caps.jsonl` 을 함께 바꿔 쓴다(#867).
/// 예전에는 Lean 을 먼저 바꾸고 caps.jsonl 을 나중에 썼으므로, 뒤 쓰기가 실패하면 새 Lean 과
/// 옛 caps.jsonl 이 함께 남았다. 이제 둘 다 임시 파일로 준비한 뒤 교체하고, 어느 한 단계라도
/// 실패하면 이미 바꾼 쪽을 옛 내용으로 되돌린다.
pub fn write_outputs(
    lean_path: &std::path::Path,
    lean_text: Option<&str>,
    caps_path: &std::path::Path,
    caps_text: &str,
) -> std::io::Result<()> {
    fn read_old(path: &std::path::Path) -> std::io::Result<Option<String>> {
        match std::fs::read_to_string(path) {
            Ok(s) => Ok(Some(s)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    let old_lean = read_old(lean_path)?;
    // #871 재리뷰: 삭제 경로에서 되돌릴 때 옛 권한을 되살리려고 지우기 전에 보관한다.
    let old_lean_perm = std::fs::symlink_metadata(lean_path)
        .ok()
        .filter(|m| m.file_type().is_file())
        .map(|m| m.permissions());
    let old_caps = read_old(caps_path)?;
    let lean_write: Option<&str> = match lean_text {
        Some(t) => {
            if old_lean.as_deref() == Some(t) {
                None
            } else {
                Some(t)
            }
        }
        None => None,
    };
    let lean_remove = lean_text.is_none() && old_lean.is_some();
    let caps_write: Option<&str> = if old_caps.as_deref() == Some(caps_text) {
        None
    } else {
        Some(caps_text)
    };
    let mut lean_tmp: Option<std::path::PathBuf> = None;
    let mut caps_tmp: Option<std::path::PathBuf> = None;
    if let Some(t) = lean_write {
        lean_tmp = Some(prepare_temp(lean_path, t)?);
    }
    if let Some(t) = caps_write {
        match prepare_temp(caps_path, t) {
            Ok(p) => caps_tmp = Some(p),
            Err(e) => {
                if let Some(p) = &lean_tmp {
                    let _ = std::fs::remove_file(p);
                }
                return Err(e);
            }
        }
    }
    let mut lean_done = false;
    if let Some(tmp) = &lean_tmp {
        if let Err(e) = std::fs::rename(tmp, lean_path) {
            let _ = std::fs::remove_file(tmp);
            if let Some(c) = &caps_tmp {
                let _ = std::fs::remove_file(c);
            }
            return Err(e);
        }
        lean_done = true;
    } else if lean_remove {
        if let Err(e) = std::fs::remove_file(lean_path) {
            if let Some(c) = &caps_tmp {
                let _ = std::fs::remove_file(c);
            }
            return Err(e);
        }
        lean_done = true;
    }
    if let Some(tmp) = &caps_tmp {
        if let Err(e) = std::fs::rename(tmp, caps_path) {
            let _ = std::fs::remove_file(tmp);
            if lean_done {
                let restore = match &old_lean {
                    Some(old) => prepare_temp_with_perm(lean_path, old, old_lean_perm.clone())
                        .and_then(|tp| {
                            std::fs::rename(&tp, lean_path).map_err(|e| {
                                let _ = std::fs::remove_file(&tp);
                                e
                            })
                        }),
                    None => std::fs::remove_file(lean_path),
                };
                let _ = restore;
            }
            return Err(e);
        }
    }
    for p in [lean_path, caps_path] {
        if p.exists() {
            if let Some(dir) = p.parent() {
                let dir = if dir.as_os_str().is_empty() {
                    std::path::Path::new(".")
                } else {
                    dir
                };
                if let Ok(d) = std::fs::File::open(dir) {
                    let _ = d.sync_all();
                }
            }
        }
    }
    Ok(())
}

pub fn pair_to_caps_line(p: &Pair) -> String {
    p.j.dump()
}

pub fn _unused(_: &Re) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::laws::Article;

    #[test]
    fn scan_keeps_non_context_parent_over_later_context_shadow_and_normalizes_whitespace() {
        let parent_raw = Law {
            id: "ACT_RAW".into(),
            name: "시험 세법".into(),
            kind: Some("법률".into()),
            context: false,
            articles: vec![Article {
                code: 3000,
                title: "한도".into(),
                text: Some("제3조(한도) 세율은 100분의 30 이하의 범위에서 대통령령으로 정하는 비율로 한다.".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let dec_raw = Law {
            id: "DEC_RAW".into(),
            name: "시험세법 시행령".into(),
            kind: Some("대통령령".into()),
            context: false,
            articles: vec![Article {
                code: 2000,
                title: "비율".into(),
                text: Some(
                    "제2조(비율) 법 제3조에서 “대통령령으로 정하는 비율”이란 100분의 40을 말한다."
                        .into(),
                ),
                ..Default::default()
            }],
            ..Default::default()
        };
        let parent_ctx = Law {
            id: "ACT_CTX".into(),
            name: "시험세법".into(),
            kind: Some("법률".into()),
            context: true,
            articles: vec![Article {
                code: 3000,
                title: "한도".into(),
                text: Some(String::new()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let (pairs, _) = scan(&[parent_raw, dec_raw, parent_ctx], 1).unwrap();
        assert_eq!(
            pairs.len(),
            1,
            "non-context parent law must not be shadowed by trailing context skeleton"
        );
        assert!(!pairs[0].ok);
    }

    /// #611: '초과하고 … 미만의' 구간의 하한이 사라지지 않아야 한다.
    #[test]
    fn caps_for_keeps_strict_lower_bound_before_miman_range() {
        let caps = caps_for(
            "기준은 100분의 10을 초과하고 100분의 20 미만의 범위에서 대통령령으로 정하는 기준",
            "기준",
            &mut CapsCache,
        );
        assert_eq!(
            caps.len(),
            1,
            "one closed-open range cap expected: {:?}",
            caps
        );
        let Cap { bounds, .. } = &caps[0];
        assert_eq!(bounds.len(), 2, "both bounds must survive: {:?}", bounds);
        assert_eq!(
            bounds[0],
            (
                false,
                true,
                Frac::parse("10").unwrap().div(&Frac::from_i64(100))
            ),
            "하한(초과, 엄격)"
        );
        assert_eq!(
            bounds[1],
            (
                true,
                true,
                Frac::parse("20").unwrap().div(&Frac::from_i64(100))
            ),
            "상한(미만, 엄격)"
        );
    }

    /// #611: 이상 … 미만의 기존 닫힌 구간도 그대로 2 경계를 낸다(회귀 방지).
    #[test]
    fn caps_for_closed_range_still_has_both_bounds() {
        let caps = caps_for(
            "기준은 100분의 10 이상 100분의 20 미만의 범위에서 대통령령으로 정하는 기준",
            "기준",
            &mut CapsCache,
        );
        assert_eq!(caps.len(), 1, "{:?}", caps);
        let Cap { bounds, .. } = &caps[0];
        assert_eq!(bounds.len(), 2, "{:?}", bounds);
        assert_eq!(bounds[0].0, false, "lower");
        assert_eq!(bounds[1].0, true, "upper");
    }

    /// #611: 호의2(제N호의M) 위치가 호 1000 배 인코딩에서 잘리지 않아야 한다.
    #[test]
    fn definitions_resolves_item_sub_location() {
        let defs = definitions(
            "법 제2조제1항제1호의2에서 “대통령령으로 정하는 기준”이란 100분의 10을 말한다.",
        );
        assert_eq!(defs.len(), 1, "{:?}", defs);
        assert_eq!(
            defs[0].1,
            Some((2000, 1, 1002)),
            "호의2 는 [2000, 1, 1002] 로 인코딩된다: {:?}",
            defs[0].1
        );
        assert!(
            defs[0].3.is_none(),
            "근거 위치가 맞으면 사유가 없다: {:?}",
            defs[0].3
        );
    }

    /// #611: loc 인코딩 자체가 호의2 를 보존한다.
    #[test]
    fn loc_encodes_item_sub_number() {
        assert_eq!(loc("제2조제1항제1호의2"), (2000, 1, 1002));
        assert_eq!(loc("제2조제1항제1호"), (2000, 1, 1000));
        assert_eq!(locstr(2000, 1, 1002), "제2조제1항제1호의2");
    }

    /// #611: 호의2 는 같은 조·항 참조에서도 같은 인코딩을 쓴다. 항 참조가 호를 새로 정하면 기존 호를 덮는다.
    #[test]
    fn definitions_resolves_item_sub_location_via_same_ref() {
        let defs = definitions(
            "법 제3조제1항제2호에서 “대통령령으로 정하는 기준”이란 100분의 5을 말한다. 같은 항 제1호의2에서 “대통령령으로 정하는 기준”이란 100분의 10을 말한다.",
        );
        assert_eq!(defs.len(), 2, "{:?}", defs);
        assert_eq!(defs[0].1, Some((3000, 1, 2000)));
        assert_eq!(
            defs[1].1,
            Some((3000, 1, 1002)),
            "같은 항 제1호의2 는 같은 항의 호 갈래로 잡힌다: {:?}",
            defs[1].1
        );
        // 호를 새로 정한 같은 참조는 기존 호 갈래를 덮는다.
        let defs2 = definitions(
            "법 제3조제1항제2호에서 “대통령령으로 정하는 기준”이란 100분의 5을 말한다. 같은 조 제1항제3호에서 “대통령령으로 정하는 기준”이란 100분의 10을 말한다.",
        );
        assert_eq!(defs2[1].1, Some((3000, 1, 3000)), "{:?}", defs2[1].1);
    }

    /// #611: 원(금액) 하한도 '을 초과하고' 꼬리를 잃지 않는다.
    #[test]
    fn caps_for_keeps_won_lower_bound_with_particle_tail() {
        let caps = caps_for(
            "금액은 1억원을 초과하고 5억원 미만의 범위에서 대통령령으로 정하는 금액",
            "금액",
            &mut CapsCache,
        );
        assert_eq!(caps.len(), 1, "{:?}", caps);
        let Cap { kind, bounds, .. } = &caps[0];
        assert_eq!(*kind, "won");
        assert_eq!(bounds.len(), 2, "{:?}", bounds);
        assert_eq!(bounds[0], (false, true, Frac::from_i64(100000000)));
        assert_eq!(bounds[1], (true, true, Frac::from_i64(500000000)));
    }

    /// #611: '이상에서' 꼬리와 호가 없는 위치는 예전과 같다(회귀 방지).
    #[test]
    fn loc_without_item_sub_and_caps_without_tail_are_unchanged() {
        assert_eq!(loc("제12조제3항제4호"), (12000, 3, 4000));
        assert_eq!(loc("제2조의2제1항"), (2002, 1, 0));
        let caps = caps_for(
            "요율은 100분의 5 이상에서 100분의 10 미만의 범위에서 대통령령으로 정하는 요율",
            "요율",
            &mut CapsCache,
        );
        assert_eq!(caps.len(), 1, "{:?}", caps);
        let Cap { bounds, .. } = &caps[0];
        assert_eq!(bounds.len(), 2, "{:?}", bounds);
        assert_eq!(
            bounds[0],
            (
                false,
                false,
                Frac::parse("5").unwrap().div(&Frac::from_i64(100))
            ),
            "이상(닫힌 하한)"
        );
        assert_eq!(
            bounds[1],
            (
                true,
                true,
                Frac::parse("10").unwrap().div(&Frac::from_i64(100))
            ),
            "미만(엄격 상한)"
        );
    }

    /// #611 후속(비차단): 하한 꼬리의 활용형('초과하여'·'초과한'·'이상인'·'이상이며')도 하한을 남긴다.
    #[test]
    fn caps_for_keeps_lower_bound_with_conjugated_tails() {
        let pct = |n: &str| Frac::parse(n).unwrap().div(&Frac::from_i64(100));
        for text in [
            "기준은 100분의 10을 초과하여 100분의 20 미만의 범위에서 대통령령으로 정하는 기준",
            "기준은 100분의 10을 초과한 100분의 20 미만의 범위에서 대통령령으로 정하는 기준",
            "기준은 100분의 10 이상인 100분의 20 미만의 범위에서 대통령령으로 정하는 기준",
            "기준은 100분의 10 이상이며 100분의 20 미만의 범위에서 대통령령으로 정하는 기준",
        ] {
            let caps = caps_for(text, "기준", &mut CapsCache);
            assert_eq!(caps.len(), 1, "{text}: {:?}", caps);
            let Cap { bounds, .. } = &caps[0];
            assert_eq!(bounds.len(), 2, "{text}: 하한이 사라짐 {:?}", bounds);
            assert_eq!(bounds[0].0, false, "{text}: 하한 자리");
            assert_eq!(bounds[0].2, pct("10"), "{text}: {:?}", bounds[0]);
            assert_eq!(bounds[1].0, true, "{text}: 상한 자리");
            assert_eq!(bounds[1].2, pct("20"), "{text}: {:?}", bounds[1]);
        }
    }

    /// #611 후속(비차단): '초과하지 아니하고'는 하한이 아니므로 하한을 만들지 않는다(음성).
    #[test]
    fn caps_for_does_not_take_negated_lower_bound() {
        let caps = caps_for(
            "기준은 100분의 10을 초과하지 아니하고 100분의 20 이하의 범위에서 대통령령으로 정하는 기준",
            "기준",
            &mut CapsCache,
        );
        assert_eq!(caps.len(), 1, "{:?}", caps);
        let Cap { bounds, .. } = &caps[0];
        assert_eq!(
            bounds.len(),
            1,
            "'초과하지 아니하고'를 하한으로 잡음: {:?}",
            bounds
        );
        assert_eq!(bounds[0].0, true, "상한 하나만 남아야 함: {:?}", bounds);
    }

    /// #611 후속(비차단): 호 갈래 인코딩은 0~999 만 표현한다.
    /// #817: 범위를 벗어난 갈래·음수 갈래는 기본 위치(호만)로 접지 않고 `INVALID_CODE` 로 표시한다.
    #[test]
    fn item_sub_encoding_stays_within_thousand_and_does_not_collide() {
        use crate::laws::INVALID_CODE;
        assert_eq!(encode_item(1, 2), 1002);
        assert_eq!(encode_item(1, ITEM_SUB_MAX), 1999);
        assert_eq!(
            encode_item(1, 1000),
            INVALID_CODE,
            "범위 밖 갈래를 호만으로 접으면 제1호와 같아진다"
        );
        assert_eq!(
            encode_item(1, -1),
            INVALID_CODE,
            "음수 갈래를 기본 위치로 접음"
        );
        assert_ne!(
            encode_item(1, 1000),
            encode_item(1, 0),
            "제1호의1000 이 제1호와 같은 값이 됨"
        );
        assert_ne!(
            encode_item(1, 1000),
            encode_item(2, 0),
            "제1호의1000 이 제2호와 같은 값이 됨"
        );
        assert_eq!(encode_item(0, 5), INVALID_CODE, "제0호는 호 지정이 아니다");
        assert_eq!(
            loc("제2조제1항제1호의1000"),
            (2000, 1, INVALID_CODE),
            "범위 밖 갈래는 표현할 수 없는 위치"
        );
        assert_ne!(loc("제2조제1항제1호의1000"), loc("제2조제1항제1호"));
        assert_ne!(loc("제2조제1항제1호의1000"), loc("제2조제1항제2호"));
        assert_eq!(
            loc("제2조제1항제1호의0"),
            (2000, 1, 1000),
            "제1호의0 은 제1호와 같다"
        );
        assert_eq!(loc("제2조제1항제1호의999"), (2000, 1, 1999));
        assert_ne!(loc("제1조의1000"), loc("제1조"));
        assert_ne!(loc("제1조의1000"), loc("제2조"));
        assert_eq!(
            locstr(INVALID_CODE, 0, 0),
            "알 수 없는 위치",
            "음수 코드를 제-1조의999 처럼 되돌려 쓰지 않는다"
        );
    }

    /// #611: 앞 참조가 제N호의M 일 때 '같은 호'는 기존 갈래 번호를 잃지 않고 유지해야 한다.
    #[test]
    fn definitions_same_item_preserves_item_sub_branch() {
        let defs = definitions(
            "법 제2조제1항제1호의2에서 “대통령령으로 정하는 기준”이란 100분의 10을 말한다. 같은 호에서 “대통령령으로 정하는 비율”이란 100분의 5를 말한다.",
        );
        assert_eq!(defs.len(), 2, "{:?}", defs);
        assert_eq!(defs[0].1, Some((2000, 1, 1002)));
        assert_eq!(
            defs[1].1,
            Some((2000, 1, 1002)),
            "같은 호 참조는 제1호의2(1002)를 유지한다: {:?}",
            defs[1].1
        );
    }

    /// #611: assign_rx 도 제N호의M 위치를 그대로 보존한다.
    #[test]
    fn assignments_resolves_item_sub_location() {
        let xs = assignments("법 제2조제1항제1호의2에 따른 기준은 100분의 10으로 한다.");
        assert_eq!(xs.len(), 1, "{:?}", xs);
        assert_eq!(xs[0].1, (2000, 1, 1002));
    }

    /// #817: item_caps 는 뒤집힌 구간을 한도로 받지 않는다.
    #[test]
    fn item_caps_rejects_reversed_range_and_accepts_forward() {
        let head = "다음 각 호의 어느 하나에서 정한 범위에서 대통령령으로 정하는 기준";
        match item_caps(head, &[(1000, "가. 소형: 5억원부터 1억원까지")], "기준") {
            ItemCapsResult::Bad(w) => assert_eq!(w, "itemCapShape"),
            _ => panic!("뒤집힌 구간을 한도로 받음"),
        }
        match item_caps(head, &[(1000, "가. 소형: 1억원부터 5억원까지")], "기준") {
            ItemCapsResult::Ok(v) => {
                assert_eq!(v[0].3[0], (false, false, Frac::from_i64(100_000_000)));
                assert_eq!(v[0].3[1], (true, false, Frac::from_i64(500_000_000)));
            }
            _ => panic!("정상 구간을 거부함"),
        }
    }

    /// #817: 교체할 때 기존 파일 권한을 지키고, 같은 pid·순번의 남은 임시 파일을 건너뛴다.
    #[test]
    fn write_if_changed_keeps_mode_and_retries_leftover_temp() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::Ordering;
        let d = std::env::temp_dir().join(format!("klaw-num-817-wifc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("Caps.lean");
        std::fs::write(&p, "옛 내용\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
        let seq = TMP_SEQ.load(Ordering::Relaxed);
        let leftover = d.join(format!("Caps.lean.tmp.{}.{}", std::process::id(), seq));
        std::fs::write(&leftover, "남은 임시\n").unwrap();
        assert!(write_if_changed(&p, "새 내용\n").unwrap());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "새 내용\n");
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640, "교체 뒤 기존 파일 권한을 잃음");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #871 재리뷰: 대상이 이미 지워진 뒤 되돌릴 때도 보관한 옛 권한을 되살린다.
    #[test]
    fn prepare_temp_with_perm_restores_deleted_file_mode() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("klaw-num-871-perm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("Caps.lean");
        std::fs::write(&p, "옛 내용\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o751)).unwrap();
        let perm = std::fs::metadata(&p).unwrap().permissions();
        std::fs::remove_file(&p).unwrap();
        let tmp = prepare_temp_with_perm(&p, "옛 내용\n", Some(perm)).unwrap();
        std::fs::rename(&tmp, &p).unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o751, "삭제 뒤 되돌리기에서 옛 권한을 잃음");
        let _ = std::fs::remove_dir_all(&d);
    }
}
