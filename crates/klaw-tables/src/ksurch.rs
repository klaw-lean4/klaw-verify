//! 과징금 산정 사슬 검사 (ksem/ksurch.py 포팅, #224).

use crate::frac::{fraction_str, q_int, Q};
use crate::json::J;
use crate::ktax::{krw, NUMK};
use crate::law::{truthy, units, Law};
use crate::lean::{artlabel, lean_doc, write_if_changed};
use crate::py::is_space;
use crate::re::rx;
use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{One, Zero};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::OnceLock;

const FRAC_RX: &str = r"(\d[\d,]*)\s*분\s*의\s*(\d+(?:\.\d+)?)";
const NOT_EXCEED: &str = r"(?:을|를)?\s*(?:초과하지|넘지)\s*(?:아니하는|않는)\s*범위";

fn r_ws() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"\s+"))
}
fn r_law_rate() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        rx(&format!(
            r"(?P<base>[^,.]{{0,60}}?)에\s*{FRAC_RX}\s*(?:을|를)\s*곱한\s*금액{NOT_EXCEED}"
        ))
    })
}
fn r_law_times() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        rx(&format!(
            r"(?P<base>[^,.]{{0,60}}?)의\s*(?P<k>\d+)\s*배{NOT_EXCEED}"
        ))
    })
}
fn r_law_amt() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        rx(&format!(
            r"(?P<amt>{NUMK})\s*원\s*(?:{NOT_EXCEED}|이하의\s*(?:범위에서\s*)?과징금|의\s*범위에서\s*과징금)"
        ))
    })
}
fn r_law_base() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        rx(&format!(
            r"(?P<base>대통령령으로\s*정하는\s*[^,.을를]{{1,40}}?){NOT_EXCEED}"
        ))
    })
}
fn r_surch() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"과징금을\s*부과(?:ㆍ징수)?할\s*수\s*있다|과징금을\s*부과한다"))
}
fn r_lawref_raw() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"법\s*제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?"))
}
fn r_artref_raw() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?"))
}
fn r_box() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"[│┃]"))
}
fn r_sep() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"^\s*[┌├┠┏└┗┣┝]"))
}
fn r_part_mid() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"[├┼┤┠┨]"))
}
fn r_part_split() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"[│┃├┼┤┠┨]"))
}
fn r_basic_rate() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        rx(&format!(
            r"{FRAC_RX}\s*(?:을|를)\s*곱한\s*금액(?:의\s*범위(?:에서|\s*내에서|\s*안에서)|{NOT_EXCEED})"
        ))
    })
}
fn r_basic_amt() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        rx(&format!(
            r"(?P<amt>{NUMK})\s*원\s*(?:이내에서|의\s*범위(?:에서|\s*내에서))"
        ))
    })
}
fn r_stage() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(&format!(r"(?:산정기준|과징금|금액|산정금액)의\s*{FRAC_RX}\s*(?:의\s*)?범위(?:에서|\s*내에서|\s*안에서)")))
}
fn r_up_word() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"가중|가산"))
}
fn r_adj_word() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"조정(?:한다|하되|하며|할\s*수)"))
}
fn r_down_only() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"감경|감액|줄여"))
}
fn r_decree_clamp() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"(?:과징금의\s*총액|부과과징금|과징금(?:의\s*금액)?)[은는이가]?\s*[^.]{0,60}?(?:초과할|넘을)\s*수\s*없다"))
}
fn r_gosi_clamp() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"법정\s*한도액?을\s*(?:넘는|초과하는)\s*경우[^.]{0,30}법정\s*한도액?을\s*부과과징금으로"))
}
fn r_gosi_sum() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"여러\s*(?:개의\s*|유형의\s*)?위반행위를\s*함께\s*심리하여[^.]{0,200}?(?:한도|상한액?)[^.]{0,120}"))
}

fn is_hangul_or_rquote(c: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&c) || c == '」'
}

fn find_lawrefs(s: &str) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    for m in r_lawref_raw().captures_iter(s) {
        let start = m.get(0).unwrap().start();
        if let Some(prev) = s[..start].chars().next_back() {
            if is_hangul_or_rquote(prev) {
                continue;
            }
        }
        let a = m[1].parse::<i64>().unwrap_or(0) * 1000
            + m.get(2)
                .and_then(|x| x.as_str().parse::<i64>().ok())
                .unwrap_or(0);
        let p = m
            .get(3)
            .and_then(|x| x.as_str().parse::<i64>().ok())
            .unwrap_or(0);
        out.push((a, p));
    }
    out
}

fn find_artrefs(s: &str) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    for m in r_artref_raw().captures_iter(s) {
        let start = m.get(0).unwrap().start();
        if let Some(prev) = s[..start].chars().next_back() {
            if is_hangul_or_rquote(prev) {
                continue;
            }
        }
        let a = m[1].parse::<i64>().unwrap_or(0) * 1000
            + m.get(2)
                .and_then(|x| x.as_str().parse::<i64>().ok())
                .unwrap_or(0);
        let p = m
            .get(3)
            .and_then(|x| x.as_str().parse::<i64>().ok())
            .unwrap_or(0);
        out.push((a, p));
    }
    out
}

fn fold_dots(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '·' | '・' | '•' => 'ㆍ',
            _ => c,
        })
        .collect()
}

fn frac(den: &str, num: &str) -> Option<Q> {
    let d = krw(den).ok()?;
    if d.is_zero() {
        return None;
    }
    let n = fraction_str(num).ok()?;
    Some(n / q_int(d))
}

fn won(s: &str) -> Option<Q> {
    let clean: String = s.chars().filter(|&c| !is_space(c)).collect();
    if clean.is_empty() {
        return None;
    }
    krw(&clean).ok().map(q_int)
}

fn sentences(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut depth: i32 = 0;
    let mut cur = String::new();
    for (k, &ch) in chars.iter().enumerate() {
        cur.push(ch);
        if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
        }
        if ch == '.' && depth <= 0 && k > 0 && chars[k - 1] == '다' {
            out.push(cur.trim().to_string());
            cur.clear();
            depth = 0;
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// (상대인가, 값 Q, 기준 문구)
type CapSpec = (bool, Q, String);

fn cap_of(s: &str) -> Option<CapSpec> {
    if let Some(m) = r_law_rate().captures(s) {
        let v = frac(&m[2], &m[3])?;
        return Some((true, v, m.name("base").unwrap().as_str().trim().to_string()));
    }
    if let Some(m) = r_law_times().captures(s) {
        let k: i64 = m.name("k").unwrap().as_str().parse().ok()?;
        return Some((
            true,
            q_int(BigInt::from(k)),
            m.name("base").unwrap().as_str().trim().to_string(),
        ));
    }
    if let Some(m) = r_law_amt().captures(s) {
        return Some((false, won(m.name("amt").unwrap().as_str())?, String::new()));
    }
    if let Some(m) = r_law_base().captures(s) {
        return Some((
            true,
            Q::one(),
            m.name("base").unwrap().as_str().trim().to_string(),
        ));
    }
    None
}

struct LawCap {
    main: CapSpec,
    fallback: Option<CapSpec>,
    viol: Vec<(i64, i64)>,
    text: String,
}

fn law_caps(u_list: &[(i64, i64, i64, String)]) -> BTreeMap<(i64, i64), LawCap> {
    let mut out = BTreeMap::new();
    for (art, para, item, text) in u_list {
        if *item != 0 || !text.contains("과징금") {
            continue;
        }
        let mut main: Option<CapSpec> = None;
        let mut fb: Option<CapSpec> = None;
        let mut viol: Vec<(i64, i64)> = Vec::new();
        for s in sentences(text) {
            if !r_surch().is_match(&s) {
                continue;
            }
            let Some(c) = cap_of(&s) else {
                continue;
            };
            if main.is_none() && !s.starts_with("다만") && !s.starts_with("이 경우") {
                main = Some(c);
                let idx = s.find("과징금").unwrap_or(0);
                viol = find_artrefs(&s[..idx]);
            } else if main.is_some() && !c.0 && fb.is_none() {
                fb = Some(c);
            }
        }
        if let Some(m) = main {
            out.insert(
                (*art, *para),
                LawCap {
                    main: m,
                    fallback: fb,
                    viol,
                    text: text.clone(),
                },
            );
        }
    }
    out
}

fn table_rows(text: &str) -> (Vec<String>, String) {
    let mut rows: Vec<String> = Vec::new();
    let mut outside: Vec<&str> = Vec::new();
    let mut cur: Option<Vec<Vec<String>>> = None;

    let flush = |cur: &mut Option<Vec<Vec<String>>>, rows: &mut Vec<String>| {
        if let Some(cs) = cur.as_ref() {
            if !cs.is_empty() {
                let joined: Vec<String> = cs
                    .iter()
                    .map(|c| c.concat().chars().filter(|&ch| !is_space(ch)).collect())
                    .collect();
                rows.push(joined.join(" | "));
            }
        }
    };

    for ln in text.split('\n') {
        let part = cur.is_some() && ln.contains('─') && r_part_mid().is_match(ln);
        if part {
            let split_all: Vec<&str> = r_part_split().split(ln).collect();
            let cells = if split_all.len() >= 2 {
                &split_all[1..split_all.len() - 1]
            } else {
                &[]
            };
            if let Some(last_c) = cells.last() {
                if !last_c
                    .trim_matches(|c| c == '─' || c == '━' || c == ' ')
                    .is_empty()
                {
                    let cs = cur.as_mut().unwrap();
                    while cs.len() < cells.len() {
                        cs.push(Vec::new());
                    }
                    for (k, c) in cells.iter().enumerate() {
                        if !c
                            .trim_matches(|ch| ch == '─' || ch == '━' || ch == ' ')
                            .is_empty()
                        {
                            cs[k].push(c.trim().to_string());
                        }
                    }
                    continue;
                }
            }
        }
        if r_sep().is_match(ln) || part {
            flush(&mut cur, &mut rows);
            let first = ln.trim_start().chars().next();
            cur = if matches!(first, Some('└') | Some('┗')) {
                None
            } else {
                Some(Vec::new())
            };
            continue;
        }
        if let Some(cs) = cur.as_mut() {
            if r_box().is_match(ln) {
                let split_all: Vec<&str> = r_box().split(ln).collect();
                let cells = if split_all.len() >= 2 {
                    &split_all[1..split_all.len() - 1]
                } else {
                    &[]
                };
                while cs.len() < cells.len() {
                    cs.push(Vec::new());
                }
                for (k, c) in cells.iter().enumerate() {
                    cs[k].push(c.trim().to_string());
                }
                continue;
            }
        }
        outside.push(ln);
    }
    flush(&mut cur, &mut rows);
    (rows, outside.join("\n"))
}

fn basic_bounds(rows: &[String]) -> HashMap<(i64, i64), (Option<Q>, Option<Q>)> {
    let mut per = HashMap::new();
    for r in rows {
        let cells: Vec<&str> = r.split(" | ").collect();
        if cells.len() < 2 {
            continue;
        }
        let refs = find_lawrefs(cells[cells.len() - 2]);
        let last = cells[cells.len() - 1];
        let mr = r_basic_rate().captures(last);
        let ma = r_basic_amt().captures(last);
        if mr.is_none() && ma.is_none() {
            continue;
        }
        let rate = mr.and_then(|m| frac(&m[1], &m[2]));
        let amt = ma.and_then(|m| won(m.name("amt").unwrap().as_str()));
        for a in refs {
            per.entry(a)
                .and_modify(|(prev_r, prev_a): &mut (Option<Q>, Option<Q>)| {
                    if let Some(ref r) = rate {
                        if prev_r.as_ref().map_or(true, |p| r > p) {
                            *prev_r = Some(r.clone());
                        }
                    }
                    if let Some(ref am) = amt {
                        if prev_a.as_ref().map_or(true, |p| am > p) {
                            *prev_a = Some(am.clone());
                        }
                    }
                })
                .or_insert_with(|| (rate.clone(), amt.clone()));
        }
    }
    per
}

fn stage_text(outside: &str) -> Option<String> {
    let t: String = outside.chars().filter(|&c| !is_space(c)).collect();
    let min_i = ["기본산정", "산정기준", "기본과징금"]
        .iter()
        .filter_map(|w| t.find(w))
        .min();
    min_i.map(|i| t[i..].to_string())
}

fn char_slice_after(s: &str, byte_pos: usize, max_chars: usize) -> &str {
    let rest = &s[byte_pos..];
    match rest.char_indices().nth(max_chars) {
        Some((end, _)) => &rest[..end],
        None => rest,
    }
}

fn char_slice_before(s: &str, byte_pos: usize, back_chars: usize) -> &str {
    let pre = &s[..byte_pos];
    let mut it = pre.char_indices().rev();
    let mut start = 0;
    for _ in 0..back_chars {
        if let Some((idx, _)) = it.next() {
            start = idx;
        } else {
            return pre;
        }
    }
    &pre[start..]
}

fn stages(t: &str) -> (Vec<(Q, &'static str)>, BTreeSet<String>) {
    static R_BIG: OnceLock<Regex> = OnceLock::new();
    static R_TAIL_SEP: OnceLock<Regex> = OnceLock::new();
    static R_NOT_EX_LEAD: OnceLock<Regex> = OnceLock::new();
    static R_NOT_EX: OnceLock<Regex> = OnceLock::new();
    static R_EACH: OnceLock<Regex> = OnceLock::new();
    let r_big = R_BIG.get_or_init(|| rx(r"큰\s*금액"));
    let r_tail_sep = R_TAIL_SEP.get_or_init(|| rx(r"하고,|하며,|하되,"));
    let r_not_ex_lead = R_NOT_EX_LEAD.get_or_init(|| rx(r"^\s*를\s*초과할\s*수\s*없다"));
    let r_not_ex = R_NOT_EX.get_or_init(|| rx(r"초과할\s*수\s*없다"));
    let r_each = R_EACH.get_or_init(|| rx(r"각각\s*(?:기본\s*)?(?:산정기준|과징금)"));

    let mut out = Vec::new();
    let mut flags = BTreeSet::new();
    for s in sentences(t) {
        if r_big.is_match(&s) && s.contains("범위") {
            flags.insert("maxOther".to_string());
        }
        for m in r_stage().captures_iter(&s) {
            let Some(u) = frac(&m[1], &m[2]) else {
                continue;
            };
            let m0 = m.get(0).unwrap();
            let seg = char_slice_after(&s, m0.end(), 80);
            let tail = r_tail_sep.split(seg).next().unwrap_or(seg);
            let pre6 = char_slice_before(&s, m0.end(), 6);
            let post20 = char_slice_after(&s, m0.end(), 20);
            let win_end = format!("{pre6}{post20}");
            let tail20 = char_slice_after(tail, 0, 20);
            if r_not_ex_lead.is_match(&win_end) || r_not_ex.is_match(tail20) {
                continue;
            }
            let kind = if r_up_word().is_match(tail) {
                "up"
            } else if r_adj_word().is_match(tail) || tail.contains("조정") {
                "adj"
            } else if r_down_only().is_match(tail) {
                continue;
            } else {
                continue;
            };
            let pre12 = char_slice_before(&s, m0.start(), 12);
            let each_win = format!("{pre12}{}", m0.as_str());
            let n = if r_each.is_match(&each_win) { 2 } else { 1 };
            for _ in 0..n {
                out.push((u.clone(), kind));
            }
        }
    }
    (out, flags)
}

fn decree_clamp(t: &str, cap: Option<&CapSpec>) -> Option<String> {
    static R_FRAC_EX: OnceLock<Regex> = OnceLock::new();
    static R_LAW_WORD: OnceLock<Regex> = OnceLock::new();
    static R_HANGUL3: OnceLock<Regex> = OnceLock::new();
    static R_TIMES: OnceLock<Regex> = OnceLock::new();
    let r_frac_ex = R_FRAC_EX.get_or_init(|| rx(&format!(r"{FRAC_RX}\s*의\s*범위를\s*초과")));
    let r_law_word = R_LAW_WORD.get_or_init(|| rx(r"법(?:\s*제\s*\d|정|률|상)|한도"));
    let r_hangul3 = R_HANGUL3.get_or_init(|| rx(r"[가-힣]{3,}"));
    let r_times = R_TIMES.get_or_init(|| rx(r"(\d+)\s*배"));

    for s in sentences(t) {
        for m in r_decree_clamp().find_iter(&s) {
            let seg = m.as_str();
            if r_frac_ex.is_match(seg) {
                continue;
            }
            if r_law_word.is_match(seg) {
                return Some(seg.to_string());
            }
            if let Some((true, cap_v, cap_base)) = cap {
                let words: Vec<&str> = r_hangul3.find_iter(cap_base).map(|x| x.as_str()).collect();
                let tm = r_times.captures(seg);
                if let Some(last_w) = words.last() {
                    if seg.contains(last_w)
                        && tm.map_or(true, |c| {
                            q_int(BigInt::from(c[1].parse::<i64>().unwrap_or(0))) == *cap_v
                        })
                    {
                        return Some(seg.to_string());
                    }
                }
            }
        }
    }
    None
}

/// 고시 본문 검사에 쓰는 글. 생산자가 없는 `plain_text` 에 기대지 않고 조문(제목 포함)·항·호·목과 별표 본문을
/// 모두 모은다. `limit_chars` 는 어느 경로에서든 같게 적용한다 (#843).
fn gosi_text(gosi: &Law, limit_chars: Option<usize>) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for a in &gosi.articles {
        if truthy(&a.deleted) {
            continue;
        }
        parts.push(&a.text);
        for p in &a.paras {
            if truthy(&p.deleted) {
                continue;
            }
            parts.push(&p.text);
            for it in &p.items {
                if truthy(&it.deleted) {
                    continue;
                }
                parts.push(&it.text);
                for sb in &it.subs {
                    if !truthy(&sb.deleted) {
                        parts.push(&sb.text);
                    }
                }
            }
        }
    }
    for ax in &gosi.annexes {
        parts.push(&ax.title);
        parts.push(&ax.text);
    }
    match limit_chars {
        // 상한이 있으면 전체를 join·정규화하지 않고, 공백 접기를 흘려보내며
        // 상한에 닿는 즉시 멈춘다. 결과는 정규화한 전체의 앞 n글자와 같다.
        Some(n) => {
            let mut out = String::new();
            let mut count = 0usize;
            let mut prev_ws = false;
            'outer: for (i, part) in parts.iter().enumerate() {
                let sep = if i == 0 { "" } else { " " };
                for c in sep.chars().chain(part.chars()) {
                    if count >= n {
                        break 'outer;
                    }
                    if c.is_whitespace() {
                        if !prev_ws {
                            out.push(' ');
                            count += 1;
                        }
                        prev_ws = true;
                    } else {
                        out.push(c);
                        count += 1;
                        prev_ws = false;
                    }
                }
            }
            out
        }
        None => r_ws().replace_all(&parts.join(" "), " ").into_owned(),
    }
}

fn gosi_link(gosi: &Law, by_name: &HashMap<String, &Law>) -> Option<(String, i64)> {
    static R_LINK: OnceLock<Regex> = OnceLock::new();
    let r_link = R_LINK.get_or_init(|| {
        rx(r"「([^」(]+)(?:\([^)]*\))?」[^.]{0,120}?같은\s*법\s*시행령[^.]{0,120}?\[?별표\s*(\d+)(?:의(\d+))?")
    });
    let t = gosi_text(gosi, Some(4000));
    let m = r_link.captures(&t)?;
    let name = format!("{} 시행령", fold_dots(&m[1]).trim());
    if by_name.contains_key(&name) {
        let code = m[2].parse::<i64>().unwrap_or(0) * 1000
            + m.get(3)
                .and_then(|x| x.as_str().parse::<i64>().ok())
                .unwrap_or(0);
        Some((name, code))
    } else {
        None
    }
}

fn gosi_clamp(gosi: &Law) -> (Option<&'static str>, Option<String>) {
    let t = gosi_text(gosi, None);
    if let Some(m) = r_gosi_clamp().find(&t) {
        return (Some("all"), Some(m.as_str().to_string()));
    }
    if let Some(m) = r_gosi_sum().find(&t) {
        return (Some("sum"), Some(m.as_str().to_string()));
    }
    (None, None)
}

fn contains_annex_lab(t: &str, lab: &str) -> bool {
    let mut pos = 0;
    while let Some(i) = t[pos..].find(lab) {
        let end = pos + i + lab.len();
        let rest = &t[end..];
        let blocked = if let Some(c) = rest.chars().next() {
            if c.is_ascii_digit() {
                true
            } else if c == '의' {
                rest['의'.len_utf8()..]
                    .chars()
                    .next()
                    .map_or(false, |d| d.is_ascii_digit())
            } else {
                false
            }
        } else {
            false
        };
        if !blocked {
            return true;
        }
        pos = end;
    }
    false
}

// ------------------------------------------------------------------ 사슬과 증인
#[derive(Clone, Debug)]
struct Item {
    basic: Option<Q>,
    basic_rel: bool,
    cap: Q,
    cap_rel: bool,
    ups: Vec<Q>,
    clamp: bool,
}

#[derive(Clone, Debug)]
struct Wit {
    b: BigInt,
    v0: BigInt,
    vs: Vec<BigInt>,
}

fn closed_by_stages(it: &Item) -> bool {
    let Some(basic) = &it.basic else {
        return false;
    };
    if it.basic_rel != it.cap_rel {
        return false;
    }
    let mut g = basic.clone();
    for u in &it.ups {
        g *= Q::one() + u;
    }
    g <= it.cap
}

fn lcm_all(xs: &[BigInt]) -> BigInt {
    xs.iter().fold(BigInt::one(), |acc, x| acc.lcm(x))
}

fn witness(it: &Item) -> Option<Wit> {
    let cap = &it.cap;
    let Some(rho) = &it.basic else {
        let b = BigInt::one();
        let lim = if it.cap_rel {
            cap * q_int(b.clone())
        } else {
            cap.clone()
        };
        let mut v0 = lim.to_integer() + BigInt::one();
        let mut vs: Vec<Q> = Vec::new();
        let mut v = q_int(v0.clone());
        for u in &it.ups {
            v *= Q::one() + u;
            vs.push(v.clone());
        }
        let dens: Vec<BigInt> = vs.iter().map(|x| x.denom().clone()).collect();
        let k = lcm_all(&dens);
        v0 *= &k;
        let vs_i: Vec<BigInt> = vs
            .into_iter()
            .map(|x| (x * q_int(k.clone())).to_integer())
            .collect();
        return Some(Wit { b, v0, vs: vs_i });
    };
    let mult: Vec<Q> = it.ups.iter().map(|u| Q::one() + u).collect();
    let mut b = if it.basic_rel == it.cap_rel {
        BigInt::one()
    } else if it.basic_rel {
        let mut g = rho.clone();
        for x in &mult {
            g *= x;
        }
        if g.is_zero() {
            return None;
        }
        (cap / g).to_integer() + BigInt::one()
    } else {
        BigInt::one()
    };
    let mut vals: Vec<Q> = vec![if it.basic_rel {
        rho * q_int(b.clone())
    } else {
        rho.clone()
    }];
    for x in &mult {
        let nxt = vals.last().unwrap() * x;
        vals.push(nxt);
    }
    let dens: Vec<BigInt> = vals.iter().map(|v| v.denom().clone()).collect();
    let k = lcm_all(&dens);
    if it.basic_rel {
        b *= &k;
        vals = vals.into_iter().map(|v| v * q_int(k.clone())).collect();
    } else if vals.iter().any(|v| !v.denom().is_one()) {
        return None;
    }
    let vals_i: Vec<BigInt> = vals.into_iter().map(|v| v.to_integer()).collect();
    let last = vals_i.last().unwrap();
    let rhs_b = if it.cap_rel { b.clone() } else { BigInt::one() };
    if last * cap.denom() <= rhs_b * cap.numer() {
        return None;
    }
    Some(Wit {
        b,
        v0: vals_i[0].clone(),
        vs: vals_i[1..].to_vec(),
    })
}

fn readings(
    ups: &[(Q, &'static str)],
    gclamp: Option<&'static str>,
) -> Vec<(String, Vec<Q>, bool)> {
    let has_adj = ups.iter().any(|(_, k)| *k == "adj");
    let adj_opts: &[bool] = if has_adj { &[true, false] } else { &[true] };
    let sum_opts: &[bool] = if gclamp == Some("sum") {
        &[true, false]
    } else {
        &[true]
    };
    let mut out = Vec::new();
    for &adj_up in adj_opts {
        for &sum_one in sum_opts {
            let us: Vec<Q> = ups
                .iter()
                .filter(|(_, k)| *k == "up" || adj_up)
                .map(|(u, _)| u.clone())
                .collect();
            let g = gclamp == Some("all") || (gclamp == Some("sum") && sum_one);
            let mut parts: Vec<&str> = Vec::new();
            if has_adj {
                parts.push(if adj_up { "adjUp" } else { "adjDown" });
            }
            if gclamp == Some("sum") {
                parts.push(if sum_one { "sumOne" } else { "sumMany" });
            }
            let name = if parts.is_empty() {
                "only".to_string()
            } else {
                parts.join(",")
            };
            out.push((name, us, g));
        }
    }
    out
}

#[derive(Clone, Debug)]
struct ReadingRec {
    reading: String,
    item: Item,
    closed: Option<String>,
    wit: Option<Wit>,
    has_wit_key: bool,
}

#[derive(Clone, Debug)]
struct ChainRec {
    law: Value,
    law_name: String,
    art: i64,
    para: i64,
    which: String,
    dec: Value,
    dec_name: String,
    annex: i64,
    annex_title: String,
    gosi: Option<String>,
    decree_clamp: Option<String>,
    gosi_clamp: Option<String>,
    gosi_clamp_kind: Option<String>,
    flags: Vec<String>,
    law_text: String,
    readings: Vec<ReadingRec>,
    status: String,
}

fn scan(laws: &[Law]) -> (Vec<ChainRec>, HashMap<String, usize>) {
    let mut by_name: HashMap<String, &Law> = HashMap::new();
    for l in laws {
        if !l.is_context() {
            by_name.insert(fold_dots(&l.name), l);
        }
    }
    let mut st: HashMap<String, usize> = HashMap::new();
    let mut gosis: HashMap<(String, i64), Vec<&Law>> = HashMap::new();
    for g in laws {
        if g.is_context()
            || !g.name.contains("과징금")
            || g.kind == "법률"
            || g.kind == "대통령령"
            || g.kind.ends_with('령')
        {
            continue;
        }
        if let Some(lk) = gosi_link(g, &by_name) {
            gosis.entry(lk).or_default().push(g);
        }
    }
    let mut chains = Vec::new();
    for law in laws {
        if law.is_context() || law.kind != "법률" {
            continue;
        }
        let u_law = units(law);
        let caps = law_caps(&u_law);
        if caps.is_empty() {
            continue;
        }
        *st.entry("lawCaps".into()).or_insert(0) += caps.len();
        let dec_key = format!("{} 시행령", fold_dots(&law.name));
        let Some(&dec) = by_name.get(&dec_key) else {
            *st.entry("noDecree".into()).or_insert(0) += caps.len();
            continue;
        };
        let staged: Vec<_> = dec
            .annexes
            .iter()
            .filter(|a| {
                a.kind == 1
                    && a.title.contains("과징금")
                    && !a.text.is_empty()
                    && r_stage()
                        .is_match(&a.text.chars().filter(|&c| !is_space(c)).collect::<String>())
            })
            .collect();
        if staged.is_empty() {
            *st.entry("noStagedAnnex".into()).or_insert(0) += caps.len();
            continue;
        }
        let dunits = units(dec);
        for ax in staged {
            let code = ax.code;
            let lab = if code % 1000 != 0 {
                format!("별표 {}의{}", code / 1000, code % 1000)
            } else {
                format!("별표 {}", code / 1000)
            };
            let mut cited: HashSet<i64> = HashSet::new();
            for (_, _, _, t) in &dunits {
                if contains_annex_lab(t, &lab) {
                    for (a, _) in find_lawrefs(t) {
                        cited.insert(a);
                    }
                }
            }
            let (rows, outside) = table_rows(&ax.text);
            let per = basic_bounds(&rows);
            for &(a, _) in per.keys() {
                cited.insert(a);
            }
            let mine: BTreeMap<(i64, i64), &LawCap> = caps
                .iter()
                .filter(|(&(k0, _), v)| {
                    cited.contains(&k0) || v.viol.iter().any(|x| per.contains_key(x))
                })
                .map(|(&k, v)| (k, v))
                .collect();
            if mine.is_empty() {
                *st.entry("annexNoCitedCap".into()).or_insert(0) += 1;
                continue;
            }
            let Some(t) = stage_text(&outside) else {
                *st.entry("notStaged".into()).or_insert(0) += 1;
                continue;
            };
            let (ups, flags) = stages(&t);
            let gl = gosis
                .get(&(fold_dots(&dec.name), code))
                .cloned()
                .unwrap_or_default();
            let (mut gkind, mut gtext, mut gname): (
                Option<&'static str>,
                Option<String>,
                Option<String>,
            ) = (None, None, None);
            for g in &gl {
                let (gk, gt) = gosi_clamp(g);
                if gk.is_some() {
                    gkind = gk;
                    gtext = gt;
                    gname = Some(g.name.clone());
                    break;
                }
            }
            if gname.is_none() && !gl.is_empty() {
                gname = Some(gl[0].name.clone());
            }
            let pre_na = t.split("나.").next().unwrap_or(&t);
            let mr_g = if rows.is_empty() {
                r_basic_rate().captures(pre_na)
            } else {
                None
            };
            let ma_g = if rows.is_empty() {
                r_basic_amt().captures(pre_na)
            } else {
                None
            };
            let uniq_arts: HashSet<i64> = mine.keys().map(|&(a, _)| a).collect();
            for (&(art, para), c) in &mine {
                let (rel, ref capv, _) = c.main;
                let mut keys: Vec<(i64, i64)> = vec![(art, para), (art, 0)];
                keys.extend(c.viol.iter().copied());
                keys.extend(c.viol.iter().map(|&(a, _)| (a, 0)));
                let (mut prate, mut pamt) = keys
                    .iter()
                    .find_map(|k| per.get(k).cloned())
                    .unwrap_or((None, None));
                if rows.is_empty() && uniq_arts.len() == 1 {
                    prate = mr_g.as_ref().and_then(|m| frac(&m[1], &m[2]));
                    pamt = ma_g
                        .as_ref()
                        .and_then(|m| won(m.name("amt").unwrap().as_str()));
                }
                let dclamp = decree_clamp(&t, Some(&c.main));
                let mut variants: Vec<(&str, Option<Q>, bool, bool, Q)> = vec![(
                    "main",
                    if rel { prate.clone() } else { pamt.clone() },
                    rel,
                    rel,
                    capv.clone(),
                )];
                if let Some(fb) = &c.fallback {
                    variants.push(("fallback", pamt.clone(), false, false, fb.1.clone()));
                } else if pamt.is_some() && rel {
                    variants.push(("fallbackNoLaw", pamt.clone(), false, true, capv.clone()));
                }
                for (which, basic, brel, crel, cv) in variants {
                    let mut rec = ChainRec {
                        law: law.id.clone(),
                        law_name: law.name.clone(),
                        art,
                        para,
                        which: which.to_string(),
                        dec: dec.id.clone(),
                        dec_name: dec.name.clone(),
                        annex: code,
                        annex_title: ax.title.clone(),
                        gosi: gname.clone(),
                        decree_clamp: dclamp.clone(),
                        gosi_clamp: gtext.clone(),
                        gosi_clamp_kind: gkind.map(|s| s.to_string()),
                        flags: flags.iter().cloned().collect(),
                        law_text: c.text.chars().take(300).collect(),
                        readings: Vec::new(),
                        status: String::new(),
                    };
                    if flags.contains("maxOther") {
                        rec.status = "unread:maxOther".into();
                        *st.entry("unread:maxOther".into()).or_insert(0) += 1;
                        chains.push(rec);
                        continue;
                    }
                    for (rname, us, g) in readings(&ups, gkind) {
                        let it = Item {
                            basic: basic.clone(),
                            basic_rel: brel,
                            cap: cv.clone(),
                            cap_rel: crel,
                            ups: us,
                            clamp: dclamp.is_some() || g,
                        };
                        let mut layer: Option<&'static str> =
                            if dclamp.is_some() || (!g && closed_by_stages(&it)) {
                                Some("decree")
                            } else if g {
                                Some("gosi")
                            } else {
                                None
                            };
                        if closed_by_stages(&it) {
                            layer = Some("decree");
                        }
                        if layer.is_none() && basic.is_none() {
                            layer = Some("unbounded");
                        }
                        let mut closed = layer.map(|s| s.to_string());
                        let (wit, has_wit_key) = if layer.is_none() {
                            let w = witness(&it);
                            if w.is_none() {
                                closed = Some("noWitness".to_string());
                            }
                            (w, true)
                        } else {
                            (None, false)
                        };
                        rec.readings.push(ReadingRec {
                            reading: rname,
                            item: it,
                            closed,
                            wit,
                            has_wit_key,
                        });
                    }
                    let all_decree = rec
                        .readings
                        .iter()
                        .all(|r| r.closed.as_deref() == Some("decree"));
                    let all_shut = rec
                        .readings
                        .iter()
                        .all(|r| matches!(r.closed.as_deref(), Some("decree") | Some("gosi")));
                    let any_shut = rec
                        .readings
                        .iter()
                        .any(|r| matches!(r.closed.as_deref(), Some("decree") | Some("gosi")));
                    let bad = if rec.readings.iter().any(|r| r.closed.is_none()) {
                        "open"
                    } else {
                        "unbounded"
                    };
                    rec.status = if all_decree {
                        "closed@decree".into()
                    } else if all_shut {
                        "closed@gosi".into()
                    } else if any_shut {
                        format!("{bad}@some")
                    } else {
                        format!("{bad}@all")
                    };
                    *st.entry(rec.status.clone()).or_insert(0) += 1;
                    chains.push(rec);
                }
            }
        }
    }
    (chains, st)
}

// ------------------------------------------------------------------ JSON & Lean
fn val_to_j(v: &Value) -> J {
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => J::Bool(*b),
        Value::Number(n) => J::I(n.as_i64().unwrap_or(0)),
        Value::String(s) => J::Str(s.clone()),
        Value::Array(a) => J::Arr(a.iter().map(val_to_j).collect()),
        Value::Object(_) => J::Str(v.to_string()),
    }
}

fn q_pair_j(q: &Q) -> J {
    J::Arr(vec![J::Int(q.numer().clone()), J::Int(q.denom().clone())])
}

fn item_j(it: &Item) -> J {
    J::Obj(vec![
        (
            "basic",
            match &it.basic {
                Some(q) => q_pair_j(q),
                None => J::Null,
            },
        ),
        ("basicRel", J::Bool(it.basic_rel)),
        ("cap", q_pair_j(&it.cap)),
        ("capRel", J::Bool(it.cap_rel)),
        ("ups", J::Arr(it.ups.iter().map(q_pair_j).collect())),
        ("clamp", J::Bool(it.clamp)),
    ])
}

fn reading_j(r: &ReadingRec) -> J {
    let mut fs = vec![
        ("reading", J::Str(r.reading.clone())),
        ("item", item_j(&r.item)),
        (
            "closed",
            match &r.closed {
                Some(s) => J::Str(s.clone()),
                None => J::Null,
            },
        ),
    ];
    if r.has_wit_key {
        let wj = match &r.wit {
            Some(w) => J::Obj(vec![
                ("b", J::Int(w.b.clone())),
                ("v0", J::Int(w.v0.clone())),
                (
                    "vs",
                    J::Arr(w.vs.iter().map(|x| J::Int(x.clone())).collect()),
                ),
            ]),
            None => J::Null,
        };
        fs.push(("wit", wj));
    }
    J::Obj(fs)
}

fn chain_j(c: &ChainRec) -> J {
    J::Obj(vec![
        ("law", val_to_j(&c.law)),
        ("law_name", J::Str(c.law_name.clone())),
        ("art", J::I(c.art)),
        ("para", J::I(c.para)),
        ("which", J::Str(c.which.clone())),
        ("dec", val_to_j(&c.dec)),
        ("dec_name", J::Str(c.dec_name.clone())),
        ("annex", J::I(c.annex)),
        ("annex_title", J::Str(c.annex_title.clone())),
        (
            "gosi",
            match &c.gosi {
                Some(s) => J::Str(s.clone()),
                None => J::Null,
            },
        ),
        (
            "decree_clamp",
            match &c.decree_clamp {
                Some(s) => J::Str(s.clone()),
                None => J::Null,
            },
        ),
        (
            "gosi_clamp",
            match &c.gosi_clamp {
                Some(s) => J::Str(s.clone()),
                None => J::Null,
            },
        ),
        (
            "gosi_clamp_kind",
            match &c.gosi_clamp_kind {
                Some(s) => J::Str(s.clone()),
                None => J::Null,
            },
        ),
        (
            "flags",
            J::Arr(c.flags.iter().map(|s| J::Str(s.clone())).collect()),
        ),
        ("law_text", J::Str(c.law_text.clone())),
        (
            "readings",
            J::Arr(c.readings.iter().map(reading_j).collect()),
        ),
        ("status", J::Str(c.status.clone())),
    ])
}

fn lean_frac(q: &Q) -> String {
    format!("⟨{}, {}⟩", q.numer(), q.denom())
}

fn lean_item(it: &Item) -> String {
    let b = |x: bool| if x { "true" } else { "false" };
    let basic = match &it.basic {
        Some(q) => format!("some {}", lean_frac(q)),
        None => "none".to_string(),
    };
    let ups: Vec<String> = it.ups.iter().map(lean_frac).collect();
    format!(
        "{{ basic := {basic}, basicRel := {}, cap := {}, capRel := {}, ups := [{}], clamp := {} }}",
        b(it.basic_rel),
        lean_frac(&it.cap),
        b(it.cap_rel),
        ups.join(", "),
        b(it.clamp)
    )
}

fn emit(chains: &[ChainRec], out: &Path) -> Vec<String> {
    let spath = out.join("lean").join("KLawC").join("Surcharges.lean");
    let items: Vec<(usize, usize, &ReadingRec)> = chains
        .iter()
        .enumerate()
        .flat_map(|(k, c)| c.readings.iter().enumerate().map(move |(j, r)| (k, j, r)))
        .collect();
    if items.is_empty() {
        crate::lean::remove_stale_lean_file_checked(&spath);
        return vec![];
    }
    let mut lines: Vec<String> = vec![
        "import KLawC.Core".into(),
        "".into(),
        "/-! 과징금 산정 사슬: 법률 상한 ↔ 시행령 별표 단계 ↔ 고시. 생성됨: 손으로 고치지 말 것 (#224). -/".into(),
        "namespace KLawC.Surcharges".into(),
        "open KLawC.Surcharge".into(),
        "".into(),
    ];
    for (k, j, r) in items {
        let c = &chains[k];
        let para_s = if c.para != 0 {
            format!("제{}항", c.para)
        } else {
            String::new()
        };
        lines.push(format!(
            "/-- {} {}{para_s} ({}) ← {} 별표 {}, 읽기 {} -/",
            lean_doc(&c.law_name),
            artlabel(c.art),
            c.which,
            lean_doc(&c.dec_name),
            c.annex / 1000,
            r.reading
        ));
        lines.push(format!("def s{k}_{j} : Item := {}", lean_item(&r.item)));
        if r.closed.as_deref() == Some("decree") && !r.item.clamp {
            lines.push("/-- 모든 기준액·모든 궤적에서 법률 상한 안 (단계 곱으로 닫힘). -/".into());
            lines.push(format!(
                "theorem s{k}_{j}_within : ∀ b v₀ vs, basicOk s{k}_{j} b v₀ = true → path s{k}_{j}.ups v₀ vs = true → within s{k}_{j} b (last v₀ vs) = true :=\n  stages_within s{k}_{j} (by decide +kernel)"
            ));
        } else if r.item.clamp {
            lines.push(format!(
                "theorem s{k}_{j}_ok : s{k}_{j}.ok = true := by decide +kernel"
            ));
        } else if let Some(w) = &r.wit {
            let vs: Vec<String> = w.vs.iter().map(|x| x.to_string()).collect();
            lines.push(format!(
                "def w{k}_{j} : Wit := ⟨{}, {}, [{}]⟩",
                w.b,
                w.v0,
                vs.join(", ")
            ));
            let layer_s = if c.gosi.is_some() { "·고시" } else { "" };
            lines.push(format!(
                "/-- [surchargeChainOpen] 시행령{layer_s}의 단계를 지키면서 법률 상한을 넘는 궤적. -/"
            ));
            lines.push(format!(
                "theorem s{k}_{j}_open : w{k}_{j}.breaks s{k}_{j} = true := by decide +kernel"
            ));
        }
        lines.push("".into());
    }
    lines.push("end KLawC.Surcharges\n".into());
    write_if_changed(
        &out.join("lean").join("KLawC").join("Surcharges.lean"),
        &lines.join("\n"),
    );
    vec!["KLawC.Surcharges".into()]
}

pub fn run(laws: &[Law], out: &Path, no_lean: bool) -> Result<J, String> {
    let (chains, st) = scan(laws);
    let fh = File::create(out.join("surcharges.jsonl"))
        .map_err(|e| format!("surcharges.jsonl 쓰기 실패: {e}"))?;
    let mut w = BufWriter::new(fh);
    for c in &chains {
        writeln!(w, "{}", chain_j(c).dumps())
            .map_err(|e| format!("surcharges.jsonl 쓰기 실패: {e}"))?;
    }
    w.flush()
        .map_err(|e| format!("surcharges.jsonl flush 실패: {e}"))?;
    let mods = if no_lean { vec![] } else { emit(&chains, out) };
    let mut scnt: BTreeMap<&str, usize> = BTreeMap::new();
    for c in &chains {
        *scnt.entry(c.status.as_str()).or_insert(0) += 1;
    }
    let mut line = format!(
        "[4f surch] 법률 과징금 상한 {}개, 단계 사슬 {}개",
        st.get("lawCaps").copied().unwrap_or(0),
        chains.len()
    );
    for (k, v) in scnt {
        line.push_str(&format!(", {k} {v}"));
    }
    for k in ["noDecree", "noStagedAnnex", "notStaged", "annexNoCitedCap"] {
        if let Some(&v) = st.get(k) {
            if v > 0 {
                line.push_str(&format!(", {k} {v}"));
            }
        }
    }
    Ok(J::Obj(vec![
        ("mods", J::Arr(mods.into_iter().map(J::Str).collect())),
        ("line", J::Str(line)),
    ]))
}

pub fn main(args: &[String]) {
    use crate::cli;
    let (mut laws_path, mut out, mut jobs) =
        (None::<String>, None::<std::path::PathBuf>, None::<usize>);
    let mut no_lean = false;
    let mut no_lean_seen = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--laws" => {
                let v = cli::value(args, &mut i, "--laws");
                cli::set_once(&mut laws_path, "--laws", v);
            }
            "--out" => {
                let v = cli::value(args, &mut i, "--out");
                cli::set_once(&mut out, "--out", std::path::PathBuf::from(v));
            }
            "--jobs" => {
                let v = cli::value(args, &mut i, "--jobs");
                cli::set_once(&mut jobs, "--jobs", cli::jobs(&v));
            }
            "--no-lean" => cli::flag_once(&mut no_lean_seen, "--no-lean", &mut no_lean),
            x => cli::usage(&format!("모르는 인자 {x}")),
        }
        i += 1;
    }
    let laws_path = laws_path.unwrap_or_else(|| cli::usage("--laws 가 없습니다"));
    let out = out.unwrap_or_else(|| cli::usage("--out 이 없습니다"));
    cli::init_pool(jobs.unwrap_or(0));
    std::fs::create_dir_all(&out).unwrap_or_else(|e| {
        crate::die_msg(&format!("{} 를 만들지 못했습니다: {e}", out.display()))
    });
    let (laws, _input) =
        crate::law::read_laws_compact(&laws_path).unwrap_or_else(|e| crate::die_msg(&e));
    match run(&laws, &out, no_lean) {
        Ok(res) => crate::print_summary(&res),
        Err(e) => crate::die_msg(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn won_returns_none_instead_of_zero_on_parse_failure() {
        assert!(
            won("알수없는금액").is_none(),
            "파싱 실패 시 0원 침묵 폴백 금지 (#542)"
        );
        assert!(won("").is_none());
        assert_eq!(won("1억"), Some(q_int(BigInt::from(100_000_000i64))));
    }

    #[test]
    fn basic_bounds_takes_max_across_duplicate_article_rows() {
        let rows = vec![
            "위반1 | 법 제10조제1항 | 100분의 2를 곱한 금액의 범위에서, 1억원 이내에서".to_string(),
            "위반2 | 법 제10조제1항 | 100분의 5를 곱한 금액의 범위에서, 3억원 이내에서".to_string(),
        ];
        let per = basic_bounds(&rows);
        let (rate, amt) = per.get(&(10000, 1)).expect("제10조제1항 행");
        assert_eq!(*rate, frac("100", "5"));
        assert_eq!(*amt, won("3억"));
    }

    #[test]
    fn gosi_text_includes_annex_and_applies_limit_consistently_843() {
        let line = r#"{"id":"G1","name":"시험고시","kind":"고시","effective":"20260101","articles":[{"code":1000,"title":"목적","text":"제1조(목적) 시험한다.","paras":[]}],"annexes":[{"kind":1,"code":1000,"title":"별표 1","text":"「시험법」 같은 법 시행령 별표 1을 따른다."}]}"#;
        let g = crate::law::law_of(line, false);
        let full = gosi_text(&g, None);
        assert!(
            full.contains("별표 1을 따른다"),
            "별표 본문이 빠졌다: {full}"
        );
        assert!(full.contains("제1조(목적)"), "조 제목이 빠졌다: {full}");

        // limit_chars 는 어느 입력에서도 앞 n글자만 남긴다.
        let long = r#"{"id":"G2","name":"긴고시","kind":"고시","articles":[{"code":1000,"text":"","paras":[{"no":1,"text":"가","items":[]}]}],"annexes":[]}"#;
        let mut g2 = crate::law::law_of(long, false);
        g2.articles[0].paras[0].text = format!("{}끝표지", "가".repeat(4500));
        let cut = gosi_text(&g2, Some(4000));
        assert_eq!(cut.chars().count(), 4000);
        assert!(!cut.contains("끝표지"));
        assert!(gosi_text(&g2, None).contains("끝표지"));

        // 상한 경로는 공백 접기를 흘려보내며 자르므로, 공백이 많은 입력에서도
        // 정규화한 전체의 앞 n글자와 모든 n에서 같아야 한다.
        g2.articles[0].text = "  앞\t 공백\n\n여러   칸  ".into();
        g2.articles[0].paras[0].text = "\r\n뒤  공백과\t탭  ".into();
        let full = gosi_text(&g2, None);
        for n in 0..=full.chars().count() + 2 {
            let expect: String = full.chars().take(n).collect();
            assert_eq!(gosi_text(&g2, Some(n)), expect, "n={n}");
        }
    }
}
