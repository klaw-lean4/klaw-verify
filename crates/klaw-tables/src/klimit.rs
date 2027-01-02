//! 공소시효 표와 법정형 (`ksem/klimit.py` Rust 포팅, #210).
//!
//! klaw-tables limit --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]

use crate::json::J;
use crate::law::Law;
use crate::lean::{artlabel, lean_doc, write_if_changed};
use crate::py::is_space;
use crate::re::{rx, Lb};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const KINDS: &[&str] = &[
    "death",
    "lifeImp",
    "lifeConf",
    "imp",
    "conf",
    "qualLoss",
    "qualSusp",
    "fine",
    "detention",
    "petty",
    "confisc",
];

const KERNEL_ORDER: &[&str] = &[
    "사형",
    "징역",
    "금고",
    "자격상실",
    "자격정지",
    "벌금",
    "구류",
    "과료",
    "몰수",
];

fn kind_word(w: &str) -> Option<&'static str> {
    match w {
        "사형" => Some("death"),
        "무기징역" => Some("lifeImp"),
        "무기금고" => Some("lifeConf"),
        "징역" => Some("imp"),
        "금고" => Some("conf"),
        "자격상실" => Some("qualLoss"),
        "자격정지" => Some("qualSusp"),
        "벌금" => Some("fine"),
        "구류" => Some("detention"),
        "과료" => Some("petty"),
        "몰수" => Some("confisc"),
        _ => None,
    }
}

fn has_term(k: &str) -> bool {
    matches!(k, "imp" | "conf" | "qualSusp" | "detention")
}

fn rank_of(k: &str) -> i32 {
    match k {
        "death" => 0,
        "lifeImp" => 1,
        "lifeConf" => 2,
        "imp" | "conf" => 3,
        "qualLoss" => 4,
        "qualSusp" => 5,
        "fine" => 6,
        "detention" => 7,
        "petty" => 8,
        "confisc" => 9,
        _ => 99,
    }
}

fn id_to_j(v: &Value) -> J {
    match v {
        Value::String(s) => J::Str(s.clone()),
        Value::Number(n) => J::I(n.as_i64().expect("법령 id")),
        v => panic!("법령 id: {v}"),
    }
}

fn strip_space(s: &str) -> &str {
    s.trim_matches(is_space)
}

fn rstrip_space(s: &str) -> &str {
    s.trim_end_matches(is_space)
}

fn tail_chars(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        s.to_string()
    } else {
        chars[chars.len() - n..].iter().collect()
    }
}

fn head_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

struct RxSet {
    tag: Regex,
    months_re: Regex,
    table_lead: Regex,
    row_rx: Regex,
    bound_rx: Regex,
    kind_split: Regex,
    comma_split: Regex,
    life_rx: Regex,
    qs_rx: Regex,
    kind_order_lead: Regex,
    item_lead: Regex,
    art_head: Regex,
    sent_lead: Regex,
    pen_end: Regex,
    ref_pen: Lb,
    not_pen: Regex,
    corp_pen: Regex,
    ref_other: Regex,
    sep: Regex,
    amt_lead: Regex,
    amt_ge_lead: Regex,
    fine_tail: Regex,
    fine_unit: Regex,
    atom_death: Regex,
    atom_life_any: Regex,
    atom_imp_range: Regex,
    atom_imp_hi: Regex,
    atom_imp_lo: Regex,
    atom_imp_bare: Regex,
    atom_qs_range: Regex,
    atom_qs_hi: Regex,
    atom_qs_lo: Regex,
    atom_qs_bare: Regex,
    atom_ql: Regex,
    atom_fine_bare: Regex,
    atom_detention: Regex,
    atom_petty: Regex,
    imp_conf: Regex,
    ovr_rx: Regex,
    ext_rx: Regex,
    unit_tok: Regex,
    tgt_corp: Regex,
    tgt_law: Regex,
    tgt_same: Regex,
    tgt_unit: Regex,
    tgt_pre_strip: Regex,
}

fn rxs() -> &'static RxSet {
    static R: OnceLock<RxSet> = OnceLock::new();
    R.get_or_init(|| {
        let num = r"\d[\d,]*";
        let yr = format!(r"(?:{num}\s*년(?:\s*{num}\s*개월)?|{num}\s*개월)");
        let amt = r"(?:\d[\d,]*\s*(?:조|억|천만|백만|십만|만|천|백)?\s*)+원";
        let term_kind = r"(?:유기\s*)?(?:징역|금고)(?:\s*(?:이나|또는|ㆍ|·)\s*(?:징역|금고))?";
        let unit = r"제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?|제\d+항(?:\s*제\d+호(?:의\d+)?)?|제\d+호(?:의\d+)?";
        RxSet {
            tag: rx(r"<[^>]*>"),
            months_re: rx(r"^(?:(\d+)년)?(?:(\d+)개월)?$"),
            table_lead: rx(r"공소시효는\s*다음\s*(?:각\s*호의\s*)?기간"),
            row_rx: rx(r"^\s*\d+\.\s*(?P<desc>.+?)\s*에\s*해당하는\s*범죄\s*(?:에는|:)\s*(?P<y>\d+)\s*년\s*$"),
            bound_rx: rx(&format!(r"^장기\s*(?P<n>{yr})\s*(?P<op>이상|미만)의\s*(?P<rest>.+)$")),
            kind_split: rx(r"\s*(?:또는|이나|및|,|ㆍ|·)\s*"),
            comma_split: rx(r"\s*,\s*"),
            life_rx: rx(r"유기는\s*(\d+)\s*개월\s*이상\s*(\d+)\s*년\s*이하"),
            qs_rx: rx(r"정지는\s*(\d+)\s*년\s*이상\s*(\d+)\s*년\s*이하"),
            kind_order_lead: rx(r"형의\s*종류는\s*다음과\s*같다"),
            item_lead: rx(r"^\s*\d+\.\s*"),
            art_head: rx(r"^\s*제\d+조(?:의\d+)?(?:\([^)]*\))?\s*"),
            sent_lead: rx(r"^\s*(?:[①-⑳]|\d+\.)\s*"),
            pen_end: rx(r"(?:(?:의\s*형)?(?:에\s*처|(?:에|으로|로)\s*처벌)|(?:을|를)\s*병과)(?:한다|하고|하며|할\s*수|하여야|하되)"),
            ref_pen: Lb::new(r"(?:제(\d+)항|전항)(?:에\s*규정하는\s*형|에\s*규정된\s*형|에서\s*정한\s*형|(?:의\s*형)?과\s*같은\s*형|의\s*형)?$")
                .not_after(|c| c == '조' || c == '의'),
            not_pen: rx(r"과태료|감치|과징금|약식명령"),
            corp_pen: rx(r"(?:해당\s*조문|각\s*해당\s*조)의\s*벌금형$"),
            ref_other: rx(r"(?:정한|규정된|같은)\s*형$|형과\s*같다"),
            sep: rx(r"^\s*(?:,|ㆍ|·|또는|이나|나|와|과|및)\s*"),
            amt_lead: rx(&format!(r"^(?:{amt})")),
            amt_ge_lead: rx(&format!(r"^(?:{amt})\s*이상\s*")),
            fine_tail: rx(r"^\s*(?:이하|이상|이내)?\s*(?:의|에\s*상당하는)\s*벌금"),
            fine_unit: rx(r"^(?:배|금액|액수|상당액|가액)"),
            atom_death: rx(r"^사형"),
            atom_life_any: rx(r"^무기\s*(?P<k>징역|금고)?"),
            atom_imp_range: rx(&format!(r"^(?P<lo>{yr})\s*이상\s*(?P<hi>{yr})\s*이하의\s*(?P<k>{term_kind})")),
            atom_imp_hi: rx(&format!(r"^(?P<hi>{yr})\s*이하의\s*(?P<k>{term_kind})")),
            atom_imp_lo: rx(&format!(r"^(?P<lo>{yr})\s*이상의\s*(?P<k>{term_kind})")),
            atom_imp_bare: rx(&format!(r"^(?P<k>{term_kind})")),
            atom_qs_range: rx(&format!(r"^(?P<lo>{yr})\s*이상\s*(?P<hi>{yr})\s*이하의\s*자격정지")),
            atom_qs_hi: rx(&format!(r"^(?P<hi>{yr})\s*이하의\s*자격정지")),
            atom_qs_lo: rx(&format!(r"^(?P<lo>{yr})\s*이상의\s*자격정지")),
            atom_qs_bare: rx(r"^자격정지"),
            atom_ql: rx(r"^자격상실"),
            atom_fine_bare: rx(r"^벌금"),
            atom_detention: rx(r"^구류"),
            atom_petty: rx(r"^과료"),
            imp_conf: rx(r"징역|금고"),
            ovr_rx: rx(
                r"(?P<tgt>[^.]{0,120}?)(?:에\s*대한|의)\s*공소시효(?:의\s*기간)?(?:은|는)\s*(?P<mid>[^.]{0,80}?)(?P<n>\d+)\s*(?P<u>년|개월)\s*(?:\([^)]*\))?\s*(?:으로\s*한다|로\s*한다|이\s*지나면\s*완성|이\s*지남으로써\s*완성|을\s*경과함으로써\s*완성)",
            ),
            ext_rx: rx(r"공소시효가\s*(\d+)\s*년\s*연장된다"),
            unit_tok: rx(r"제(?P<a>\d+)조(?:의(?P<ab>\d+))?|제(?P<p>\d+)항|제(?P<i>\d+)호(?:의(?P<ib>\d+))?"),
            tgt_corp: rx(r"법인|개인에\s*대한"),
            tgt_law: rx(r"이\s*법에\s*규정(?:한|된)\s*죄"),
            tgt_same: rx(r"(?:^|\s)그\s*죄$"),
            tgt_unit: rx(&format!(
                r"((?:{unit})(?:(?:\s*(?:부터|까지|~|～|와|과|및|또는|,|ㆍ|·)\s*)+(?:{unit}))*)\s*(?:까지)?\s*(?:에\s*규정된|에\s*따른|의\s*규정에\s*따른|의)\s*(?:죄|범칙행위)$"
            )),
            tgt_pre_strip: rx(r"^.*?(?:처하고|하고|이며|이고),\s*"),
        }
    })
}

fn months(s: &str) -> i64 {
    let clean: String = s.chars().filter(|&c| c != ',' && c != ' ').collect();
    let c = rxs()
        .months_re
        .captures(&clean)
        .unwrap_or_else(|| panic!("months: {s}"));
    let y: i64 = c.get(1).map_or(0, |m| m.as_str().parse().unwrap());
    let mo: i64 = c.get(2).map_or(0, |m| m.as_str().parse().unwrap());
    assert!(c.get(1).is_some() || c.get(2).is_some(), "months: {s}");
    y * 12 + mo
}

/// `\([^()]*\)` 를 변화 없을 때까지 빈 문자열로 바꾸는 것과 같은 결과를 한 번의 선형 훑기로 낸다 (#910).
/// 가장 바깥의 짝지어진 괄호 덩어리가 지워지고, 짝이 없는 괄호는 남는다.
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
        last = e;
    }
    out.push_str(&text[last..]);
    out
}

fn strip_paren(t: &str) -> String {
    strip_nested_parens(t)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Bound {
    op: &'static str, // "ge" | "lt"
    months: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Group {
    bound: Option<Bound>,
    kinds: Vec<&'static str>,
}

#[derive(Clone, Debug)]
struct Row {
    item: i64,
    groups: Vec<Group>,
    years: i64,
}

#[derive(Clone, Debug)]
struct OverlapInfo {
    periods: Vec<i64>,
    witness: (&'static str, i64),
    spec: Option<i64>,
}

#[derive(Clone, Debug)]
struct ReadingInfo {
    undefined: usize,
    uncovered_kinds: Vec<&'static str>,
    overlaps: Vec<OverlapInfo>,
    rel: Vec<(&'static str, Group, Group)>,
}

#[derive(Clone, Debug)]
struct Table {
    law: Value,
    law_str: String,
    law_name: String,
    art: i64,
    para: i64,
    rows: Option<Vec<Row>>,
    failed: Vec<String>,
    readings: Option<Vec<(&'static str, ReadingInfo)>>,
    lean: Option<String>,
}

fn parse_kinds(s: &str) -> Option<Vec<&'static str>> {
    let mut out = Vec::new();
    for w in rxs().kind_split.split(strip_space(s)) {
        let clean: String = w.chars().filter(|&c| c != ' ').collect();
        out.push(kind_word(&clean)?);
    }
    Some(out)
}

fn parse_row_desc(desc: &str) -> Option<Vec<Group>> {
    let cleaned = strip_paren(desc);
    let mut groups: Vec<Group> = Vec::new();
    for seg in rxs().comma_split.split(strip_space(&cleaned)) {
        if let Some(m) = rxs().bound_rx.captures(seg) {
            let ks = parse_kinds(m.name("rest").unwrap().as_str())?;
            let op = if m.name("op").unwrap().as_str() == "이상" {
                "ge"
            } else {
                "lt"
            };
            let mo = months(m.name("n").unwrap().as_str());
            groups.push(Group {
                bound: Some(Bound { op, months: mo }),
                kinds: ks,
            });
        } else {
            let ks = parse_kinds(seg)?;
            if let Some(last) = groups.last_mut() {
                if last.bound.is_some() {
                    last.kinds.extend(ks);
                    continue;
                }
            }
            groups.push(Group {
                bound: None,
                kinds: ks,
            });
        }
    }
    Some(groups)
}

fn find_tables_in(laws: &[Law], allow_context: bool) -> Vec<Table> {
    let mut out = Vec::new();
    for l in laws {
        if !allow_context && l.is_context() {
            continue;
        }
        if allow_context && !l.is_context() {
            continue;
        }
        for a in &l.articles {
            // 현행 조·항·호의 표만 고른다 (#33).
            if !l.art_live(a) {
                continue;
            }
            for p in &a.paras {
                if !l.para_live(a, p) || !rxs().table_lead.is_match(&p.text) || p.items.is_empty() {
                    continue;
                }
                let mut rows = Vec::new();
                let mut failed = Vec::new();
                for it in &p.items {
                    if !l.item_live(a, p, it) {
                        continue;
                    }
                    let clean = rxs().tag.replace_all(&it.text, "");
                    let m = rxs().row_rx.captures(&clean);
                    let gs = m
                        .as_ref()
                        .and_then(|c| parse_row_desc(c.name("desc").unwrap().as_str()));
                    let Some(gs) = gs else {
                        failed.push(strip_space(&it.text).to_string());
                        continue;
                    };
                    if gs.is_empty() {
                        failed.push(strip_space(&it.text).to_string());
                        continue;
                    }
                    let y: i64 = m.unwrap().name("y").unwrap().as_str().parse().unwrap();
                    rows.push(Row {
                        item: it.no,
                        groups: gs,
                        years: y,
                    });
                }
                // 현행 행이 0개면 정상 표가 아니며, 뒤 법령·문맥 표를 찾게 한다 (#33).
                if rows.is_empty() && failed.is_empty() {
                    continue;
                }
                out.push(Table {
                    law: l.id.clone(),
                    law_str: l.id_str(),
                    law_name: l.name.clone(),
                    art: a.code,
                    para: p.no,
                    rows: if failed.is_empty() { Some(rows) } else { None },
                    failed,
                    readings: None,
                    lean: None,
                });
            }
        }
    }
    out
}

fn find_tables(laws: &[Law]) -> Vec<Table> {
    let out = find_tables_in(laws, false);
    if !out.is_empty() {
        return out;
    }
    find_tables_in(laws, true)
}

fn g_fits(dist: bool, g: &Group, k: &str, hi: i64) -> bool {
    if !g.kinds.contains(&k) {
        return false;
    }
    let Some(b) = &g.bound else {
        return true;
    };
    if has_term(k) {
        if b.op == "ge" {
            hi >= b.months
        } else {
            hi < b.months
        }
    } else {
        !dist
    }
}

fn row_hit<'a>(dist: bool, r: &'a Row, k: &str, hi: i64) -> Option<&'a Group> {
    r.groups.iter().find(|g| g_fits(dist, g, k, hi))
}

fn periods(dist: bool, rows: &[Row], k: &str, hi: i64) -> Vec<i64> {
    rows.iter()
        .filter(|r| row_hit(dist, r, k, hi).is_some())
        .map(|r| r.years)
        .collect()
}

fn table_bound(rows: &[Row]) -> i64 {
    rows.iter()
        .flat_map(|r| r.groups.iter())
        .filter_map(|g| g.bound.as_ref().map(|b| b.months))
        .max()
        .unwrap_or(0)
}

fn incl(dist: bool, m: i64, k: &str, g: &Group, h: &Group) -> bool {
    (0..=m).all(|hi| !g_fits(dist, g, k, hi) || g_fits(dist, h, k, hi))
}

fn incl_rel(dist: bool, rows: &[Row], m: i64) -> Vec<(&'static str, Group, Group)> {
    let mut gs: Vec<Group> = Vec::new();
    for r in rows {
        for g in &r.groups {
            if !gs.contains(g) {
                gs.push(g.clone());
            }
        }
    }
    let mut rel = Vec::new();
    for &k in KINDS {
        for g in &gs {
            for h in &gs {
                if g != h && g.kinds.contains(&k) && h.kinds.contains(&k) && incl(dist, m, k, g, h)
                {
                    rel.push((k, g.clone(), h.clone()));
                }
            }
        }
    }
    rel
}

fn spec(
    rel: &[(&'static str, Group, Group)],
    dist: bool,
    rows: &[Row],
    k: &str,
    hi: i64,
) -> Option<i64> {
    let ms: Vec<(&Group, i64)> = rows
        .iter()
        .filter_map(|r| row_hit(dist, r, k, hi).map(|g| (g, r.years)))
        .collect();
    for &(g, y) in &ms {
        if ms.iter().all(|&(h, _)| {
            g == h
                || rel
                    .iter()
                    .any(|(rk, rg, rh)| *rk == k && rg == g && rh == h)
        }) {
            return Some(y);
        }
    }
    None
}

type Pen = (&'static str, i64);

fn heavier_eq(a: Pen, b: Pen) -> bool {
    if rank_of(a.0) != rank_of(b.0) {
        return rank_of(a.0) < rank_of(b.0);
    }
    if has_term(a.0) {
        return b.1 < a.1 || (a.1 == b.1 && (a.0 == "imp" || b.0 != "imp"));
    }
    true
}

fn heaviest(ps: &[Pen]) -> Option<Pen> {
    let mut a = *ps.first()?;
    for &b in &ps[1..] {
        if !heavier_eq(a, b) {
            a = b;
        }
    }
    Some(a)
}

// ---------------------------------------------------------------- 2. 형의 종류와 상한

struct PenalFrame {
    order: Option<Vec<String>>,
    imp_max: Option<i64>,
    qs_max: Option<i64>,
    src_order: Option<(String, i64)>,
}

fn penal_frame(laws: &[Law]) -> PenalFrame {
    let mut order = None;
    let mut imp_max = None;
    let mut qs_max = None;
    let mut src_order = None;
    for l in laws {
        for a in &l.articles {
            // 현행 조·항·호의 형종과 상한만 고른다 (#33).
            if !l.art_live(a) {
                continue;
            }
            let mut texts = vec![a.text.as_str()];
            for p in &a.paras {
                if l.para_live(a, p) {
                    texts.push(p.text.as_str());
                }
            }
            let whole = texts.join(" ");
            if order.is_none() && rxs().kind_order_lead.is_match(&whole) {
                let items: Vec<String> = a
                    .paras
                    .iter()
                    .filter(|p| l.para_live(a, p))
                    .flat_map(|p| p.items.iter().filter(|it| l.item_live(a, p, it)))
                    .map(|it| {
                        let sp = strip_paren(&it.text);
                        strip_space(&rxs().item_lead.replace(&sp, "")).to_string()
                    })
                    .collect();
                if !items.is_empty() {
                    order = Some(items);
                    src_order = Some((l.name.clone(), a.code));
                }
            }
            if imp_max.is_none() && whole.contains("징역") {
                if let Some(m) = rxs().life_rx.captures(&whole) {
                    imp_max = Some(m.get(2).unwrap().as_str().parse::<i64>().unwrap() * 12);
                }
            }
            if qs_max.is_none() && whole.contains("자격") {
                if let Some(m) = rxs().qs_rx.captures(&whole) {
                    qs_max = Some(m.get(2).unwrap().as_str().parse::<i64>().unwrap() * 12);
                }
            }
        }
    }
    PenalFrame {
        order,
        imp_max,
        qs_max,
        src_order,
    }
}

// ---------------------------------------------------------------- 3. 법정형

fn kinds_of(k: &str) -> Vec<&'static str> {
    rxs()
        .imp_conf
        .find_iter(k)
        .map(|m| kind_word(m.as_str()).unwrap())
        .collect()
}

/// ATOMS["fine"] 매칭:
/// `(?:(?:{AMT})\s*이상\s*)?(?:{AMT}|(?:(?!자는|사람은|경우에는|때에는)[^,]){1,60}?(?:배|금액|액수|상당액|가액))\s*(?:이하|이상|이내)?\s*(?:의|에\s*상당하는)\s*벌금`
fn match_fine_at(s: &str) -> Option<usize> {
    let mut prefixes = Vec::with_capacity(2);
    if let Some(m) = rxs().amt_ge_lead.find(s) {
        prefixes.push(m.end());
    }
    prefixes.push(0);
    for p in prefixes {
        let rest = &s[p..];
        if let Some(m) = rxs().amt_lead.find(rest) {
            if let Some(t) = rxs().fine_tail.find(&rest[m.end()..]) {
                return Some(p + m.end() + t.end());
            }
        }
        // non-greedy 1..=60 chars, none is ',' and no forbidden prefix at each char position
        let mut idx = 0usize;
        let mut count = 0usize;
        while idx < rest.len() && count < 60 {
            let sub = &rest[idx..];
            if sub.starts_with(',')
                || sub.starts_with("자는")
                || sub.starts_with("사람은")
                || sub.starts_with("경우에는")
                || sub.starts_with("때에는")
            {
                break;
            }
            let ch = sub.chars().next().unwrap();
            idx += ch.len_utf8();
            count += 1;
            if let Some(u) = rxs().fine_unit.find(&rest[idx..]) {
                let after_u = idx + u.end();
                if let Some(t) = rxs().fine_tail.find(&rest[after_u..]) {
                    return Some(p + after_u + t.end());
                }
            }
        }
    }
    None
}

enum Atom {
    Death,
    LifeAny(Option<String>),
    ImpRange { hi: i64, k: String },
    ImpHi { hi: i64, k: String },
    ImpLo { k: String },
    ImpBare { k: String },
    QsHi { hi: i64 },
    QsLo,
    QsBare,
    Ql,
    Fine,
    FineBare,
    Detention,
    Petty,
}

fn match_atom(s: &str) -> Option<(Atom, usize)> {
    let r = rxs();
    if let Some(m) = r.atom_death.find(s) {
        return Some((Atom::Death, m.end()));
    }
    if let Some(c) = r.atom_life_any.captures(s) {
        return Some((
            Atom::LifeAny(c.name("k").map(|m| m.as_str().to_string())),
            c.get(0).unwrap().end(),
        ));
    }
    if let Some(c) = r.atom_imp_range.captures(s) {
        return Some((
            Atom::ImpRange {
                hi: months(c.name("hi").unwrap().as_str()),
                k: c.name("k").unwrap().as_str().to_string(),
            },
            c.get(0).unwrap().end(),
        ));
    }
    if let Some(c) = r.atom_imp_hi.captures(s) {
        return Some((
            Atom::ImpHi {
                hi: months(c.name("hi").unwrap().as_str()),
                k: c.name("k").unwrap().as_str().to_string(),
            },
            c.get(0).unwrap().end(),
        ));
    }
    if let Some(c) = r.atom_imp_lo.captures(s) {
        return Some((
            Atom::ImpLo {
                k: c.name("k").unwrap().as_str().to_string(),
            },
            c.get(0).unwrap().end(),
        ));
    }
    if let Some(c) = r.atom_imp_bare.captures(s) {
        return Some((
            Atom::ImpBare {
                k: c.name("k").unwrap().as_str().to_string(),
            },
            c.get(0).unwrap().end(),
        ));
    }
    if let Some(c) = r.atom_qs_range.captures(s) {
        return Some((
            Atom::QsHi {
                hi: months(c.name("hi").unwrap().as_str()),
            },
            c.get(0).unwrap().end(),
        ));
    }
    if let Some(c) = r.atom_qs_hi.captures(s) {
        return Some((
            Atom::QsHi {
                hi: months(c.name("hi").unwrap().as_str()),
            },
            c.get(0).unwrap().end(),
        ));
    }
    if let Some(c) = r.atom_qs_lo.captures(s) {
        return Some((Atom::QsLo, c.get(0).unwrap().end()));
    }
    if let Some(m) = r.atom_qs_bare.find(s) {
        return Some((Atom::QsBare, m.end()));
    }
    if let Some(m) = r.atom_ql.find(s) {
        return Some((Atom::Ql, m.end()));
    }
    if let Some(end) = match_fine_at(s) {
        return Some((Atom::Fine, end));
    }
    if let Some(m) = r.atom_fine_bare.find(s) {
        return Some((Atom::FineBare, m.end()));
    }
    if let Some(m) = r.atom_detention.find(s) {
        return Some((Atom::Detention, m.end()));
    }
    if let Some(m) = r.atom_petty.find(s) {
        return Some((Atom::Petty, m.end()));
    }
    None
}

fn parse_phrase(ph: &str, frame: &PenalFrame) -> Result<(Vec<Pen>, Vec<Pen>, bool), &'static str> {
    let cleaned = strip_paren(ph);
    let ph = strip_space(&cleaned);
    let trimmed_end = rstrip_space(ph).len();
    let mut pos = 0usize;
    let mut atoms: Vec<Atom> = Vec::new();
    loop {
        let Some((atom, len)) = match_atom(&ph[pos..]) else {
            return Err("atom");
        };
        atoms.push(atom);
        pos += len;
        if pos >= trimmed_end {
            break;
        }
        let Some(sep) = rxs().sep.find(&ph[pos..]) else {
            return Err("atom");
        };
        pos += sep.end();
    }
    let (mut a_out, mut b_out, mut shared) = (Vec::new(), Vec::new(), false);
    for (i, atom) in atoms.iter().enumerate() {
        match atom {
            Atom::Death => {
                a_out.push(("death", 0));
                b_out.push(("death", 0));
            }
            Atom::LifeAny(opt_k) => {
                let ks = if let Some(k) = opt_k {
                    kinds_of(k)
                } else {
                    let nxt = atoms[i + 1..].iter().find_map(|x| match x {
                        Atom::ImpRange { k, .. }
                        | Atom::ImpHi { k, .. }
                        | Atom::ImpLo { k }
                        | Atom::ImpBare { k } => Some(k.as_str()),
                        _ => None,
                    });
                    nxt.map(kinds_of).unwrap_or_else(|| vec!["imp"])
                };
                for k in ks {
                    let lk = if k == "imp" { "lifeImp" } else { "lifeConf" };
                    a_out.push((lk, 0));
                    b_out.push((lk, 0));
                }
            }
            Atom::ImpRange { hi, k } | Atom::ImpHi { hi, k } => {
                let ks = kinds_of(k);
                for (j, k) in ks.into_iter().enumerate() {
                    a_out.push((k, *hi));
                    if j > 0 {
                        shared = true;
                        let Some(im) = frame.imp_max else {
                            return Err("noImpMax");
                        };
                        b_out.push((k, im));
                    } else {
                        b_out.push((k, *hi));
                    }
                }
            }
            Atom::ImpLo { k } | Atom::ImpBare { k } => {
                let Some(im) = frame.imp_max else {
                    return Err("noImpMax");
                };
                for k in kinds_of(k) {
                    a_out.push((k, im));
                    b_out.push((k, im));
                }
            }
            Atom::QsHi { hi } => {
                a_out.push(("qualSusp", *hi));
                b_out.push(("qualSusp", *hi));
            }
            Atom::QsLo | Atom::QsBare => {
                let Some(qm) = frame.qs_max else {
                    return Err("noQsMax");
                };
                a_out.push(("qualSusp", qm));
                b_out.push(("qualSusp", qm));
            }
            Atom::Ql => {
                a_out.push(("qualLoss", 0));
                b_out.push(("qualLoss", 0));
            }
            Atom::Fine | Atom::FineBare => {
                a_out.push(("fine", 0));
                b_out.push(("fine", 0));
            }
            Atom::Detention => {
                a_out.push(("detention", 0));
                b_out.push(("detention", 0));
            }
            Atom::Petty => {
                a_out.push(("petty", 0));
                b_out.push(("petty", 0));
            }
        }
    }
    Ok((a_out, b_out, shared))
}

fn phrase_candidates(t: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut prev_space = true;
    for (i, c) in t.char_indices() {
        let sp = is_space(c);
        if !sp && prev_space {
            out.push(&t[i..]);
        }
        prev_space = sp;
    }
    out
}

fn penalty_units(l: &Law) -> Vec<(i64, i64, i64, String)> {
    let mut out = Vec::new();
    for a in &l.articles {
        if !l.art_live(a) {
            continue;
        }
        if a.paras.is_empty() {
            out.push((
                a.code,
                0,
                0,
                rxs().art_head.replace(&a.text, "").into_owned(),
            ));
        }
        for p in &a.paras {
            if !l.para_live(a, p) {
                continue;
            }
            out.push((a.code, p.no, 0, p.text.clone()));
            for it in &p.items {
                if !l.item_live(a, p, it) {
                    continue;
                }
                out.push((a.code, p.no, it.no, it.text.clone()));
                for sb in &it.subs {
                    if !l.sub_live(a, p, it, sb) {
                        continue;
                    }
                    out.push((a.code, p.no, it.no, sb.text.clone()));
                }
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
struct Crime {
    law: Value,
    law_str: String,
    law_name: String,
    art: i64,
    para: i64,
    item: i64,
    phrase: String,
    pens: Vec<Pen>,
    pens_b: Vec<Pen>,
    shared_term: bool,
    ref_para: Option<i64>,
    limit: Option<CrimeLimit>,
}

#[derive(Clone, Debug)]
struct CrimeLimit {
    r1a: Option<i64>,
    r1a_lit: Vec<i64>,
    r1b: Option<i64>,
    r1b_lit: Vec<i64>,
    r2a: Option<i64>,
    r2a_lit: Vec<i64>,
    r2b: Option<i64>,
    r2b_lit: Vec<i64>,
}

#[derive(Clone, Debug)]
struct PenaltyFail {
    law: Value,
    law_name: String,
    art: i64,
    para: i64,
    item: i64,
    reason: &'static str,
    text: String,
}

fn scan_penalties(
    laws: &[Law],
    frame: &PenalFrame,
) -> (Vec<Crime>, Vec<(&'static str, i64)>, Vec<PenaltyFail>) {
    let mut crimes: Vec<Crime> = Vec::new();
    let mut fails_order: Vec<&'static str> = Vec::new();
    let mut fails_map: HashMap<&'static str, i64> = HashMap::new();
    let mut add_fail = |k: &'static str| {
        if !fails_map.contains_key(k) {
            fails_order.push(k);
        }
        *fails_map.entry(k).or_default() += 1;
    };
    let mut fail_ex: Vec<PenaltyFail> = Vec::new();

    for l in laws {
        if l.is_context() || !(l.kind.is_empty() || l.kind == "법률") {
            continue;
        }
        let mut by_para: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
        let mut refs: Vec<(i64, i64, i64, i64, String)> = Vec::new();
        for (art, pno, ino, raw_text) in penalty_units(l) {
            let text = rxs().tag.replace_all(&raw_text, "");
            for m in rxs().pen_end.find_iter(&text) {
                let head = &text[..m.start()];
                let cut = match (head.rfind("다. "), head.rfind("다.")) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (Some(a), None) | (None, Some(a)) => Some(a),
                    (None, None) => None,
                };
                let sent_raw = match cut {
                    Some(c) => &head[c + "다.".len()..],
                    None => head,
                };
                let sent = strip_space(&rxs().sent_lead.replace(sent_raw, "")).to_string();
                let tail40 = tail_chars(&sent, 40);
                if rxs().not_pen.is_match(&tail40) {
                    continue;
                }
                if m.as_str().contains("병과")
                    && !sent.chars().any(|c| c.is_ascii_digit())
                    && !sent.contains("자격정지")
                    && !sent.contains("자격상실")
                {
                    // `징역과 벌금을 병과할 수 있다` 같은 수치 없는 일반 병과 허용 조항은 별도 범죄 법정형으로 잡지 않는다.
                    continue;
                }
                let sp_sent = strip_paren(&sent);
                if rxs().corp_pen.is_match(&sp_sent) {
                    add_fail("corporate");
                    continue;
                }
                if let Some(rm) = rxs().ref_pen.search(rstrip_space(&sp_sent)) {
                    let tp = rm.get(1).map_or(pno - 1, |g| g.as_str().parse().unwrap());
                    refs.push((art, pno, ino, tp, sent));
                    continue;
                }
                let mut res = None;
                for cand in phrase_candidates(&sent) {
                    if let Ok(r) = parse_phrase(cand, frame) {
                        res = Some((cand.to_string(), r));
                        break;
                    }
                }
                let Some((cand, (a_pens, b_pens, shared))) = res else {
                    let reason = if rxs().ref_other.is_match(&sent) {
                        "refOther"
                    } else {
                        "atom"
                    };
                    add_fail(reason);
                    if fail_ex.len() < 200 {
                        fail_ex.push(PenaltyFail {
                            law: l.id.clone(),
                            law_name: l.name.clone(),
                            art,
                            para: pno,
                            item: ino,
                            reason,
                            text: tail_chars(&sent, 120),
                        });
                    }
                    continue;
                };
                let idx = crimes.len();
                crimes.push(Crime {
                    law: l.id.clone(),
                    law_str: l.id_str(),
                    law_name: l.name.clone(),
                    art,
                    para: pno,
                    item: ino,
                    phrase: cand,
                    pens: a_pens,
                    pens_b: b_pens,
                    shared_term: shared,
                    ref_para: None,
                    limit: None,
                });
                by_para.entry((art, pno)).or_default().push(idx);
            }
        }
        for (art, pno, ino, tp, sent) in refs {
            let Some(src_idxs) = by_para.get(&(art, tp)) else {
                add_fail("refMissing");
                if fail_ex.len() < 200 {
                    fail_ex.push(PenaltyFail {
                        law: l.id.clone(),
                        law_name: l.name.clone(),
                        art,
                        para: pno,
                        item: ino,
                        reason: "refMissing",
                        text: tail_chars(&sent, 120),
                    });
                }
                continue;
            };
            // 같은 항에 호별 범죄가 여럿이면 고유한 형량 조합을 모두 상속한다 (#562).
            let mut seen_sigs: Vec<(Vec<Pen>, Vec<Pen>, bool)> = Vec::new();
            for &src_idx in src_idxs {
                let src_pens = crimes[src_idx].pens.clone();
                let src_pens_b = crimes[src_idx].pens_b.clone();
                let src_shared = crimes[src_idx].shared_term;
                let sig = (src_pens.clone(), src_pens_b.clone(), src_shared);
                if seen_sigs.contains(&sig) {
                    continue;
                }
                seen_sigs.push(sig);
                crimes.push(Crime {
                    law: l.id.clone(),
                    law_str: l.id_str(),
                    law_name: l.name.clone(),
                    art,
                    para: pno,
                    item: ino,
                    phrase: tail_chars(&sent, 60),
                    pens: src_pens,
                    pens_b: src_pens_b,
                    shared_term: src_shared,
                    ref_para: Some(tp),
                    limit: None,
                });
            }
        }
    }
    let fails: Vec<(&'static str, i64)> =
        fails_order.into_iter().map(|k| (k, fails_map[k])).collect();
    (crimes, fails, fail_ex)
}

// ---------------------------------------------------------------- 4. 공소시효 특례

fn split_after_da_dot(text: &str) -> Vec<&str> {
    // re.split(r"(?<=다)\.\s*", text)
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < text.len() {
        if text[i..].starts_with("다.") {
            let dot = i + "다".len();
            out.push(&text[start..dot]);
            let mut after = dot + 1;
            while after < text.len() {
                let c = text[after..].chars().next().unwrap();
                if is_space(c) {
                    after += c.len_utf8();
                } else {
                    break;
                }
            }
            start = after;
            i = after;
        } else {
            let c = text[i..].chars().next().unwrap();
            i += c.len_utf8();
        }
    }
    out.push(&text[start..]);
    out
}

fn find_targets<'a>(
    tgt: &str,
    lid: &str,
    art: i64,
    pno: i64,
    by_law: &HashMap<String, Vec<&'a Crime>>,
) -> (&'static str, Vec<&'a Crime>) {
    let empty: Vec<&'a Crime> = Vec::new();
    let cs = by_law.get(lid).map(|v| v.as_slice()).unwrap_or(&empty);
    let tgt = strip_paren(tgt);
    if rxs().tgt_corp.is_match(&tgt) {
        return ("corporate", Vec::new());
    }
    if rxs().tgt_law.is_match(&tgt) {
        return ("law", cs.to_vec());
    }
    if rxs().tgt_same.is_match(&tgt) {
        return (
            "same",
            cs.iter()
                .copied()
                .filter(|c| c.art == art && c.para == pno)
                .collect(),
        );
    }
    let Some(m) = rxs().tgt_unit.captures(&tgt) else {
        return ("unknown", Vec::new());
    };
    let seg = m.get(1).unwrap().as_str();
    let toks: Vec<(usize, usize, regex::Captures<'_>)> = rxs()
        .unit_tok
        .captures_iter(seg)
        .map(|c| {
            let m0 = c.get(0).unwrap();
            (m0.start(), m0.end(), c)
        })
        .collect();
    if toks.is_empty() {
        return ("unknown", Vec::new());
    }
    let has_art = seg.contains('조');
    let mut cur_art: i64 = if has_art { 0 } else { art };
    let mut cur_para: i64 = if has_art || seg.contains('항') {
        0
    } else {
        pno
    };
    // (art, para, item, range_from_prev)
    let mut groups: Vec<(i64, i64, i64, bool)> = Vec::new();
    let mut idx = 0usize;
    let mut range_next = false;
    while idx < toks.len() {
        let mut g_art: Option<i64> = None;
        let mut g_para: Option<i64> = None;
        let mut g_item: Option<i64> = None;
        let mut j = idx;
        while j < toks.len() {
            if j > idx {
                let between = &seg[toks[j - 1].1..toks[j].0];
                if !between.trim().is_empty() {
                    break;
                }
            }
            let c = &toks[j].2;
            if let Some(ma) = c.name("a") {
                let a: i64 = ma.as_str().parse().unwrap();
                let ab: i64 = c.name("ab").map_or(0, |x| x.as_str().parse().unwrap());
                g_art = Some(a * 1000 + ab);
            } else if let Some(mp) = c.name("p") {
                g_para = Some(mp.as_str().parse().unwrap());
            } else if let Some(mi) = c.name("i") {
                let ii: i64 = mi.as_str().parse().unwrap();
                let ib: i64 = c.name("ib").map_or(0, |x| x.as_str().parse().unwrap());
                g_item = Some(ii * 1000 + ib);
            }
            j += 1;
        }
        let a = match g_art {
            Some(v) => {
                cur_art = v;
                cur_para = 0;
                v
            }
            None => cur_art,
        };
        let p = match g_para {
            Some(v) => {
                cur_para = v;
                v
            }
            None => {
                if g_art.is_some() {
                    0
                } else {
                    cur_para
                }
            }
        };
        let it = g_item.unwrap_or(0);
        groups.push((a, p, it, range_next));
        if j < toks.len() {
            let between = &seg[toks[j - 1].1..toks[j].0];
            range_next =
                between.contains("부터") || between.contains('~') || between.contains('～');
        }
        idx = j;
    }

    // `부터`/`~` 로 바로 이어진 인접 쌍만 범위 전개한다 (`제2조, 제5조부터 제7조까지` 오확장 방지, #562).
    let mut specs: Vec<(i64, i64, i64)> = Vec::new();
    for (k, &(a, p, it, is_range)) in groups.iter().enumerate() {
        if is_range && k > 0 {
            let (pa, pp, pit, _) = groups[k - 1];
            if pp == 0 && p == 0 && pit == 0 && it == 0 && a >= pa {
                for c in cs {
                    if pa < c.art && c.art < a && !specs.contains(&(c.art, 0, 0)) {
                        specs.push((c.art, 0, 0));
                    }
                }
            } else if pa == a && pit == 0 && it == 0 && p > pp && p - pp <= 100 {
                for mid in (pp + 1)..p {
                    if !specs.contains(&(a, mid, 0)) {
                        specs.push((a, mid, 0));
                    }
                }
            } else if pa == a
                && pp == p
                && pit % 1000 == 0
                && it % 1000 == 0
                && it > pit
                && (it - pit) / 1000 <= 100
            {
                for mid in ((pit / 1000) + 1)..(it / 1000) {
                    if !specs.contains(&(a, p, mid * 1000)) {
                        specs.push((a, p, mid * 1000));
                    }
                }
            }
        }
        if !specs.contains(&(a, p, it)) {
            specs.push((a, p, it));
        }
    }
    let out = cs
        .iter()
        .copied()
        .filter(|c| {
            specs.iter().any(|&(a, p, it)| {
                c.art == a && (p == 0 || c.para == p) && (it == 0 || c.item == it)
            })
        })
        .collect();
    (if has_art { "arts" } else { "paras" }, out)
}

#[derive(Clone, Debug)]
struct OverrideRow {
    law: Value,
    law_name: String,
    art: i64,
    para: i64,
    item: i64,
    ovr_kind: &'static str,
    months: i64,
    base: &'static str,
    target: String,
    target_kind: &'static str,
    targets: usize,
    general_r1a: Vec<(Option<i64>, i64)>,
    vs_general: Option<&'static str>,
    text: String,
}

fn scan_overrides(
    laws: &[Law],
    crimes: &[Crime],
    general: impl Fn(&Crime) -> Option<i64>,
) -> Vec<OverrideRow> {
    let mut by_law: HashMap<String, Vec<&Crime>> = HashMap::new();
    for c in crimes {
        by_law.entry(c.law_str.clone()).or_default().push(c);
    }
    let mut out = Vec::new();
    for l in laws {
        if l.is_context() || !(l.kind.is_empty() || l.kind == "법률") {
            continue;
        }
        let lid = l.id_str();
        for (art, pno, ino, raw_text) in penalty_units(l) {
            let text = rxs().tag.replace_all(&raw_text, "");
            for sent in split_after_da_dot(&text) {
                let m = rxs().ovr_rx.captures(sent);
                let e = rxs().ext_rx.captures(sent);
                if m.is_none() && e.is_none() {
                    continue;
                }
                let (mon, tgt, base, ovr_kind) = if let Some(m) = m {
                    let n: i64 = m.name("n").unwrap().as_str().parse().unwrap();
                    let u = m.name("u").unwrap().as_str();
                    let mon = n * if u == "년" { 12 } else { 1 };
                    let t1 = rxs().sent_lead.replace(m.name("tgt").unwrap().as_str(), "");
                    let t2 = rxs().tgt_pre_strip.replace(&t1, "").into_owned();
                    let mid = m.name("mid").unwrap().as_str();
                    let base = if mid.contains("선거일") {
                        "선거일"
                    } else if mid.contains("들어온 날") {
                        "귀국일"
                    } else {
                        ""
                    };
                    (mon, t2, base, "period")
                } else {
                    let e = e.unwrap();
                    let n: i64 = e.get(1).unwrap().as_str().parse().unwrap();
                    (
                        n * 12,
                        sent[..e.get(0).unwrap().start()].to_string(),
                        "",
                        "extension",
                    )
                };
                let (tk, ts) = find_targets(&tgt, &lid, art, pno, &by_law);
                let mut gens: HashMap<Option<i64>, i64> = HashMap::new();
                for c in &ts {
                    *gens.entry(general(c)).or_default() += 1;
                }
                let mut gen_sorted: Vec<(Option<i64>, i64)> = gens.into_iter().collect();
                gen_sorted.sort_by_key(|&(k, _)| (k.is_none(), k.unwrap_or(0)));
                out.push(OverrideRow {
                    law: l.id.clone(),
                    law_name: l.name.clone(),
                    art,
                    para: pno,
                    item: ino,
                    ovr_kind,
                    months: mon,
                    base,
                    target: tail_chars(strip_space(&tgt), 80),
                    target_kind: tk,
                    targets: ts.len(),
                    general_r1a: gen_sorted,
                    vs_general: None,
                    text: head_chars(strip_space(sent), 200),
                });
            }
        }
    }
    out
}

// ---------------------------------------------------------------- Lean 생성

fn lean_bound(b: &Option<Bound>) -> String {
    match b {
        None => ".none".to_string(),
        Some(b) => format!(".{} {}", b.op, b.months),
    }
}

fn lean_group(g: &Group) -> String {
    let ks = g
        .kinds
        .iter()
        .map(|k| format!(".{k}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("⟨{}, [{ks}]⟩", lean_bound(&g.bound))
}

fn lean_pen(p: Pen) -> String {
    format!("⟨.{}, {}⟩", p.0, p.1)
}

fn lean_opt(v: Option<i64>) -> String {
    match v {
        None => "none".to_string(),
        Some(x) => format!("some {x}"),
    }
}

fn table_name(t: &Table) -> String {
    format!("t_{}_{}_{}", t.law_str, t.art, t.para)
}

#[derive(Clone, Debug)]
enum EqSide {
    Same,
    Diff {
        cex: Pen,
        a: (Vec<i64>, Option<i64>),
        b: (Vec<i64>, Option<i64>),
    },
}

#[derive(Clone, Debug)]
struct TableEquiv {
    a: (String, i64),
    b: (String, i64),
    r1: EqSide,
    r2: EqSide,
}

fn emit(
    tables: &mut [Table],
    crimes: &[Crime],
    out: &Path,
) -> (Vec<String>, Vec<TableEquiv>, usize) {
    let lpath = out.join("lean").join("KLawC").join("Limitations.lean");
    let good_idx: Vec<usize> = tables
        .iter()
        .enumerate()
        .filter(|(_, t)| t.rows.is_some())
        .map(|(i, _)| i)
        .collect();
    if good_idx.is_empty() {
        crate::lean::remove_stale_lean_file_checked(&lpath);
        return (Vec::new(), Vec::new(), 0);
    }
    let mut lines: Vec<String> = vec![
        "import KLawC.Core".into(),
        "set_option maxRecDepth 100000".into(),
        "".into(),
        "/-! 공소시효 표와 법정형 (#210). 생성됨: 손으로 고치지 말 것. -/".into(),
        "namespace KLawC.Limitations".into(),
        "open KLawC.Limitation".into(),
        "".into(),
    ];
    struct Info {
        idx: usize,
        name: String,
        m: i64,
        r1: ReadingInfo,
        r2: ReadingInfo,
    }
    let mut infos: Vec<Info> = Vec::new();

    for &idx in &good_idx {
        let t = &tables[idx];
        let n = table_name(t);
        let rows = t.rows.as_ref().unwrap();
        let m = table_bound(rows);
        lines.push(format!(
            "/-- {} {}제{}항 -/",
            lean_doc(&t.law_name),
            artlabel(t.art),
            t.para
        ));
        let row_s: Vec<String> = rows
            .iter()
            .map(|r| {
                let gs = r
                    .groups
                    .iter()
                    .map(lean_group)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("⟨[{gs}], {}⟩", r.years)
            })
            .collect();
        lines.push(format!("def {n} : Table := [{}]", row_s.join(", ")));
        lines.push(format!(
            "theorem {n}_bounded : {n}.bounded {m} = true := by decide"
        ));

        let mut build_reading = |dist: bool| -> ReadingInfo {
            let d = if dist { "true" } else { "false" };
            let tag = if dist { "R2" } else { "R1" };
            let rel = incl_rel(dist, rows, m);
            lines.push(format!(
                "/-- 읽기 {tag}: 종류마다 묶음 포함 관계 (InclRel.sound 로 확인) -/"
            ));
            let rel_s = rel
                .iter()
                .map(|(k, g, h)| format!("(.{k}, {}, {})", lean_group(g), lean_group(h)))
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("def {n}_L{tag} : InclRel := [{rel_s}]"));
            lines.push(format!(
                "theorem {n}_L{tag}_ok : {n}_L{tag}.all (fun q => decide (q.2.1.bound.lim ≤ {m}) && decide (q.2.2.bound.lim ≤ {m}) && incl {d} {m} q.1 q.2.1 q.2.2) = true := by decide +kernel"
            ));
            let undef: Vec<Pen> = KINDS
                .iter()
                .flat_map(|&k| (0..=m).map(move |hi| (k, hi)))
                .filter(|&(k, hi)| {
                    !periods(dist, rows, k, hi).is_empty()
                        && spec(&rel, dist, rows, k, hi).is_none()
                })
                .collect();
            if undef.is_empty() {
                lines.push(format!(
                    "/-- 읽기 {tag}: 맞는 호가 있는 모든 형에서 가장 좁은 호가 정해진다 -/"
                ));
                lines.push(format!(
                    "theorem {n}_spec{tag} : ∀ p, specDefined {n}_L{tag} {d} {n} p = true :=\n  specDefined_all {n}_L{tag} {d} {m} {n} {n}_bounded (by decide +kernel)"
                ));
            } else {
                let p0 = undef[0];
                lines.push(format!(
                    "/-- 읽기 {tag}: 맞는 호가 있는데 가장 좁은 호가 없는 형 -/"
                ));
                lines.push(format!(
                    "theorem {n}_nospec{tag} : (periods {d} {n} {}).isEmpty = false ∧ spec {n}_L{tag} {d} {n} {} = none := by decide",
                    lean_pen(p0),
                    lean_pen(p0)
                ));
            }
            let unc: Vec<&'static str> = KINDS
                .iter()
                .copied()
                .filter(|&k| (0..=m).all(|hi| periods(dist, rows, k, hi).is_empty()))
                .collect();
            for &k in &unc {
                lines.push(format!(
                    "/-- 읽기 {tag}: 표가 {k} 를 어느 호에도 두지 않는다 -/"
                ));
                lines.push(format!(
                    "theorem {n}_uncov{tag}_{k} : ∀ hi, uncovered {d} {n} ⟨.{k}, hi⟩ = true :=\n  uncovered_kind {d} {m} {n} {n}_bounded .{k} (by decide +kernel)"
                ));
            }
            let mut hi_order: Vec<i64> = (0..=m).collect();
            hi_order.sort_by_key(|&h| (h == 0 || h % 12 != 0, h));
            let mut ov_seen: HashSet<Vec<i64>> = HashSet::new();
            let mut ov_list: Vec<OverlapInfo> = Vec::new();
            for &k in KINDS {
                for &hi in &hi_order {
                    let ps = periods(dist, rows, k, hi);
                    if ps.len() > 1 && ov_seen.insert(ps.clone()) {
                        let s = spec(&rel, dist, rows, k, hi);
                        ov_list.push(OverlapInfo {
                            periods: ps,
                            witness: (k, hi),
                            spec: s,
                        });
                    }
                }
            }
            for (j, o) in ov_list.iter().enumerate() {
                let ps_s = o
                    .periods
                    .iter()
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join(", ");
                let spec_py = match o.spec {
                    None => "None".to_string(),
                    Some(x) => x.to_string(),
                };
                lines.push(format!(
                    "/-- 읽기 {tag}: 호가 겹친다. {} 장기 {}개월에 맞는 호의 기간 [{ps_s}], 가장 좁은 호 {spec_py} -/",
                    o.witness.0, o.witness.1
                ));
                lines.push(format!(
                    "theorem {n}_overlap{tag}_{j} : periods {d} {n} {} = [{ps_s}] ∧ spec {n}_L{tag} {d} {n} {} = {} := by decide",
                    lean_pen(o.witness),
                    lean_pen(o.witness),
                    lean_opt(o.spec)
                ));
            }
            ReadingInfo {
                undefined: undef.len(),
                uncovered_kinds: unc,
                overlaps: ov_list,
                rel,
            }
        };
        let r1 = build_reading(false);
        let r2 = build_reading(true);
        infos.push(Info {
            idx,
            name: n,
            m,
            r1,
            r2,
        });
        lines.push(String::new());
    }

    // 표끼리 동치
    let mut eqs = Vec::new();
    for i in 0..infos.len() {
        for j in (i + 1)..infos.len() {
            let (ia, ib) = (&infos[i], &infos[j]);
            let (ta, tb) = (&tables[ia.idx], &tables[ib.idx]);
            let rows_a = ta.rows.as_ref().unwrap();
            let rows_b = tb.rows.as_ref().unwrap();
            let m = ia.m.max(ib.m);
            let mut check_side = |dist: bool| -> EqSide {
                let (d, tag) = if dist {
                    ("true", "R2")
                } else {
                    ("false", "R1")
                };
                let (ra, rb) = if dist {
                    (&ia.r2.rel, &ib.r2.rel)
                } else {
                    (&ia.r1.rel, &ib.r1.rel)
                };
                let cands: Vec<Pen> = KINDS
                    .iter()
                    .flat_map(|&k| (0..=m).map(move |hi| (k, hi)))
                    .collect();
                let cex = cands
                    .iter()
                    .copied()
                    .find(|&(k, hi)| spec(ra, dist, rows_a, k, hi) != spec(rb, dist, rows_b, k, hi))
                    .or_else(|| {
                        cands.iter().copied().find(|&(k, hi)| {
                            periods(dist, rows_a, k, hi) != periods(dist, rows_b, k, hi)
                        })
                    });
                let (na, nb) = (&ia.name, &ib.name);
                match cex {
                    None => {
                        lines.push(format!(
                            "/-- 읽기 {tag}: {} {} 와 {} {} 의 표는 모든 형에서 같은 값을 준다 -/",
                            lean_doc(&ta.law_name),
                            artlabel(ta.art),
                            lean_doc(&tb.law_name),
                            artlabel(tb.art)
                        ));
                        lines.push(format!(
                            "theorem same_{na}_{nb}_{tag} : ∀ p, sameAs {na}_L{tag} {nb}_L{tag} {d} {na} {nb} p = true :=\n  sameAs_all {na}_L{tag} {nb}_L{tag} {d} {m} {na} {nb} (by decide) (by decide) (by decide +kernel)"
                        ));
                        EqSide::Same
                    }
                    Some(p) => {
                        lines.push(format!(
                            "/-- 읽기 {tag}: 두 표가 다른 값을 주는 형 (반례) -/"
                        ));
                        lines.push(format!(
                            "theorem diff_{na}_{nb}_{tag} : sameAs {na}_L{tag} {nb}_L{tag} {d} {na} {nb} {} = false := by decide",
                            lean_pen(p)
                        ));
                        EqSide::Diff {
                            cex: p,
                            a: (
                                periods(dist, rows_a, p.0, p.1),
                                spec(ra, dist, rows_a, p.0, p.1),
                            ),
                            b: (
                                periods(dist, rows_b, p.0, p.1),
                                spec(rb, dist, rows_b, p.0, p.1),
                            ),
                        }
                    }
                }
            };
            let r1 = check_side(false);
            let r2 = check_side(true);
            eqs.push(TableEquiv {
                a: (ta.law_name.clone(), ta.art),
                b: (tb.law_name.clone(), tb.art),
                r1,
                r2,
            });
        }
    }

    // 법정형 서명
    let i0 = &infos[0];
    let t0 = &tables[i0.idx];
    let rows0 = t0.rows.as_ref().unwrap();
    let n0 = &i0.name;
    let mut sigs_seen: HashSet<Vec<Pen>> = HashSet::new();
    let mut sigs: Vec<(Vec<Pen>, Option<i64>, Option<i64>)> = Vec::new();
    for c in crimes {
        for ps in [&c.pens, &c.pens_b] {
            if sigs_seen.insert(ps.clone()) {
                let h = heaviest(ps);
                let v1 = h.and_then(|(k, hi)| spec(&i0.r1.rel, false, rows0, k, hi));
                let v2 = h.and_then(|(k, hi)| spec(&i0.r2.rel, true, rows0, k, hi));
                sigs.push((ps.clone(), v1, v2));
            }
        }
    }
    lines.push(format!(
        "/-- 법률 벌칙의 법정형 서명({}개)과 {} {} 의 기간 (가장 무거운 형의 가장 좁은 호, 읽기 R1·R2) -/",
        sigs.len(),
        lean_doc(&t0.law_name),
        artlabel(t0.art)
    ));
    let sig_rows: Vec<String> = sigs
        .iter()
        .map(|(ps, v1, v2)| {
            let p_s = ps
                .iter()
                .map(|&p| lean_pen(p))
                .collect::<Vec<_>>()
                .join(", ");
            format!("([{p_s}], {}, {})", lean_opt(*v1), lean_opt(*v2))
        })
        .collect();
    lines.push(format!(
        "def sigs : List (List Pen × Option Nat × Option Nat) := [\n  {}]",
        sig_rows.join(",\n  ")
    ));
    lines.push(format!(
        "theorem sigs_ok : sigs.all (fun s => crime {n0}_LR1 false {n0} s.1 == s.2.1 && crime {n0}_LR2 true {n0} s.1 == s.2.2) = true := by decide +kernel"
    ));
    lines.push("\nend KLawC.Limitations\n".into());
    write_if_changed(
        &out.join("lean").join("KLawC").join("Limitations.lean"),
        &lines.join("\n"),
    );

    let sigs_len = sigs.len();
    for info in infos {
        let t = &mut tables[info.idx];
        t.readings = Some(vec![("R1", info.r1), ("R2", info.r2)]);
        t.lean = Some(info.name);
    }
    (vec!["KLawC.Limitations".into()], eqs, sigs_len)
}

// ---------------------------------------------------------------- JSON 직렬화

fn opt_i_j(v: Option<i64>) -> J {
    match v {
        None => J::Null,
        Some(x) => J::I(x),
    }
}

fn group_to_j(g: &Group) -> J {
    let b = match &g.bound {
        None => J::Null,
        Some(b) => J::Arr(vec![J::s(b.op), J::I(b.months)]),
    };
    let ks = J::Arr(g.kinds.iter().map(|k| J::s(k)).collect());
    J::Arr(vec![b, ks])
}

fn row_to_j(r: &Row) -> J {
    J::Obj(vec![
        ("item", J::I(r.item)),
        ("groups", J::Arr(r.groups.iter().map(group_to_j).collect())),
        ("years", J::I(r.years)),
    ])
}

fn reading_to_j(r: &ReadingInfo) -> J {
    J::Obj(vec![
        ("undefined", J::I(r.undefined as i64)),
        (
            "uncovered_kinds",
            J::Arr(r.uncovered_kinds.iter().map(|k| J::s(k)).collect()),
        ),
        (
            "overlaps",
            J::Arr(
                r.overlaps
                    .iter()
                    .map(|o| {
                        J::Obj(vec![
                            (
                                "periods",
                                J::Arr(o.periods.iter().map(|&x| J::I(x)).collect()),
                            ),
                            (
                                "witness",
                                J::Arr(vec![J::s(o.witness.0), J::I(o.witness.1)]),
                            ),
                            ("spec", opt_i_j(o.spec)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
}

fn table_to_j(t: &Table) -> J {
    let mut kv = vec![
        ("kind", J::s("table")),
        ("law", id_to_j(&t.law)),
        ("law_name", J::Str(t.law_name.clone())),
        ("art", J::I(t.art)),
        ("para", J::I(t.para)),
        (
            "rows",
            match &t.rows {
                None => J::Null,
                Some(rs) => J::Arr(rs.iter().map(row_to_j).collect()),
            },
        ),
        (
            "failed",
            J::Arr(t.failed.iter().map(|s| J::Str(s.clone())).collect()),
        ),
    ];
    if let Some(rs) = &t.readings {
        kv.push((
            "readings",
            J::Obj(rs.iter().map(|(tag, r)| (*tag, reading_to_j(r))).collect()),
        ));
    }
    if let Some(ln) = &t.lean {
        kv.push(("lean", J::Str(ln.clone())));
    }
    J::Obj(kv)
}

fn eq_side_to_j(s: &EqSide) -> J {
    match s {
        EqSide::Same => J::s("same"),
        EqSide::Diff { cex, a, b } => J::Obj(vec![
            ("counterexample", J::Arr(vec![J::s(cex.0), J::I(cex.1)])),
            (
                "a",
                J::Arr(vec![
                    J::Arr(a.0.iter().map(|&x| J::I(x)).collect()),
                    opt_i_j(a.1),
                ]),
            ),
            (
                "b",
                J::Arr(vec![
                    J::Arr(b.0.iter().map(|&x| J::I(x)).collect()),
                    opt_i_j(b.1),
                ]),
            ),
        ]),
    }
}

fn equiv_to_j(e: &TableEquiv) -> J {
    J::Obj(vec![
        ("kind", J::s("tableEquiv")),
        ("a", J::Arr(vec![J::Str(e.a.0.clone()), J::I(e.a.1)])),
        ("b", J::Arr(vec![J::Str(e.b.0.clone()), J::I(e.b.1)])),
        ("R1", eq_side_to_j(&e.r1)),
        ("R2", eq_side_to_j(&e.r2)),
    ])
}

fn pens_to_j(ps: &[Pen]) -> J {
    J::Arr(
        ps.iter()
            .map(|&(k, hi)| J::Arr(vec![J::s(k), J::I(hi)]))
            .collect(),
    )
}

fn crime_to_j(c: &Crime) -> J {
    let mut kv = vec![
        ("kind", J::s("crime")),
        ("law", id_to_j(&c.law)),
        ("law_name", J::Str(c.law_name.clone())),
        ("art", J::I(c.art)),
        ("para", J::I(c.para)),
        ("item", J::I(c.item)),
        ("phrase", J::Str(c.phrase.clone())),
        ("pens", pens_to_j(&c.pens)),
        ("pensB", pens_to_j(&c.pens_b)),
        ("shared_term", J::Bool(c.shared_term)),
    ];
    if let Some(rp) = c.ref_para {
        kv.push(("ref_para", J::I(rp)));
    }
    if let Some(lim) = &c.limit {
        kv.push((
            "limit",
            J::Obj(vec![
                ("R1A", opt_i_j(lim.r1a)),
                (
                    "R1A_literal",
                    J::Arr(lim.r1a_lit.iter().map(|&x| J::I(x)).collect()),
                ),
                ("R1B", opt_i_j(lim.r1b)),
                (
                    "R1B_literal",
                    J::Arr(lim.r1b_lit.iter().map(|&x| J::I(x)).collect()),
                ),
                ("R2A", opt_i_j(lim.r2a)),
                (
                    "R2A_literal",
                    J::Arr(lim.r2a_lit.iter().map(|&x| J::I(x)).collect()),
                ),
                ("R2B", opt_i_j(lim.r2b)),
                (
                    "R2B_literal",
                    J::Arr(lim.r2b_lit.iter().map(|&x| J::I(x)).collect()),
                ),
            ]),
        ));
    }
    J::Obj(kv)
}

fn override_to_j(o: &OverrideRow) -> J {
    let mut gen_s = String::from("{");
    for (i, (k, v)) in o.general_r1a.iter().enumerate() {
        if i > 0 {
            gen_s.push_str(", ");
        }
        let ks = match k {
            None => "None".to_string(),
            Some(x) => x.to_string(),
        };
        crate::json::write_str(&ks, &mut gen_s);
        gen_s.push_str(": ");
        gen_s.push_str(&v.to_string());
    }
    gen_s.push('}');
    // J::Obj 의 키 순서와 일치하게 직접 직렬화
    let mut kv: Vec<(&'static str, J)> = vec![
        ("kind", J::s("override")),
        ("law", id_to_j(&o.law)),
        ("law_name", J::Str(o.law_name.clone())),
        ("art", J::I(o.art)),
        ("para", J::I(o.para)),
        ("item", J::I(o.item)),
        ("months", J::I(o.months)),
        ("base", J::s(o.base)),
        ("target", J::Str(o.target.clone())),
        ("target_kind", J::s(o.target_kind)),
        ("targets", J::I(o.targets as i64)),
    ];
    // general_R1A 은 동적 키라 문자열로 직접 조립
    let mut out = String::from("{");
    for (i, (k, v)) in kv.drain(..).enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        crate::json::write_str(k, &mut out);
        out.push_str(": ");
        v.write(&mut out);
    }
    out.push_str(", \"general_R1A\": ");
    out.push_str(&gen_s);
    out.push_str(", \"text\": ");
    crate::json::write_str(&o.text, &mut out);
    if let Some(vg) = o.vs_general {
        out.push_str(", \"vs_general\": ");
        crate::json::write_str(vg, &mut out);
    }
    out.push_str(", \"override\": ");
    crate::json::write_str(o.ovr_kind, &mut out);
    out.push('}');
    // 이미 완성된 JSON 줄이므로 J::Str 대신 별도 반환 함수에서 사용
    J::Str(out)
}

pub fn main(args: &[String]) {
    use crate::cli;
    let (mut laws_path, mut out, mut jobs) = (None::<String>, None::<PathBuf>, None::<usize>);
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
                cli::set_once(&mut out, "--out", PathBuf::from(v));
            }
            "--jobs" => {
                let v = cli::value(args, &mut i, "--jobs");
                cli::set_once(&mut jobs, "--jobs", cli::jobs(&v));
            }
            "--no-lean" => cli::flag_once(&mut no_lean_seen, "--no-lean", &mut no_lean),
            a => cli::usage(&format!("모르는 인자 {a}")),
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
    let out_j = run(&laws, &out, no_lean);
    let table_missing = match &out_j {
        J::Obj(kv) => kv
            .iter()
            .any(|(k, v)| *k == "table_missing" && matches!(v, J::Bool(true))),
        _ => false,
    };
    crate::print_summary(&out_j);
    if table_missing {
        eprintln!("공소시효 일반 표를 찾지 못했습니다 (limitationTableMissing)");
        std::process::exit(1);
    }
}

pub fn run(laws: &[Law], out: &Path, no_lean: bool) -> J {
    let mut tables = find_tables(laws);
    let frame = penal_frame(laws);
    let mut faults: Vec<J> = Vec::new();
    if let Some(ref ord) = frame.order {
        let want: Vec<String> = KERNEL_ORDER.iter().map(|s| s.to_string()).collect();
        if ord != &want {
            let src = match &frame.src_order {
                Some((nm, code)) => J::Arr(vec![J::Str(nm.clone()), J::I(*code)]),
                None => J::Null,
            };
            faults.push(J::Obj(vec![
                ("kind", J::s("kernelOrderDrift")),
                ("grade", J::s("M")),
                (
                    "found",
                    J::Arr(ord.iter().map(|s| J::Str(s.clone())).collect()),
                ),
                (
                    "kernel",
                    J::Arr(KERNEL_ORDER.iter().map(|s| J::s(s)).collect()),
                ),
                ("src", src),
            ]));
        }
    }
    let (mut crimes, fails, fail_ex) = scan_penalties(laws, &frame);
    let (mods, eqs, _sigs_n) = if !no_lean && tables.iter().any(|t| t.rows.is_some()) {
        emit(&mut tables, &crimes, out)
    } else {
        (Vec::new(), Vec::new(), 0)
    };

    let good_first = tables.iter().position(|t| t.rows.is_some());
    let table_missing = good_first.is_none();
    let mut agg: BTreeMap<&'static str, i64> = BTreeMap::new();
    let mut overrides: Vec<OverrideRow> = if let Some(g0) = good_first {
        let rows0 = tables[g0].rows.as_ref().unwrap().clone();
        let m = table_bound(&rows0);
        let rel_r1 = incl_rel(false, &rows0, m);
        let rel_r2 = incl_rel(true, &rows0, m);
        for c in &mut crimes {
            let h_a = heaviest(&c.pens);
            let h_b = heaviest(&c.pens_b);
            let r1a = h_a.and_then(|(k, hi)| spec(&rel_r1, false, &rows0, k, hi));
            let r1a_lit = h_a.map_or_else(Vec::new, |(k, hi)| periods(false, &rows0, k, hi));
            let r1b = h_b.and_then(|(k, hi)| spec(&rel_r1, false, &rows0, k, hi));
            let r1b_lit = h_b.map_or_else(Vec::new, |(k, hi)| periods(false, &rows0, k, hi));
            let r2a = h_a.and_then(|(k, hi)| spec(&rel_r2, true, &rows0, k, hi));
            let r2a_lit = h_a.map_or_else(Vec::new, |(k, hi)| periods(true, &rows0, k, hi));
            let r2b = h_b.and_then(|(k, hi)| spec(&rel_r2, true, &rows0, k, hi));
            let r2b_lit = h_b.map_or_else(Vec::new, |(k, hi)| periods(true, &rows0, k, hi));
            if r1a_lit.len() > 1 {
                *agg.entry("overlap").or_default() += 1;
            }
            if r1a != r2a {
                *agg.entry("readings_differ").or_default() += 1;
            }
            if r2a.is_none() {
                *agg.entry("undetermined_R2").or_default() += 1;
            }
            if r1a != r1b {
                *agg.entry("shared_term_differ").or_default() += 1;
            }
            c.limit = Some(CrimeLimit {
                r1a,
                r1a_lit,
                r1b,
                r1b_lit,
                r2a,
                r2a_lit,
                r2b,
                r2b_lit,
            });
        }
        scan_overrides(laws, &crimes, |c| {
            heaviest(&c.pens).and_then(|(k, hi)| spec(&rel_r1, false, &rows0, k, hi))
        })
    } else {
        scan_overrides(laws, &crimes, |_| None)
    };
    if table_missing {
        faults.push(J::Obj(vec![
            ("kind", J::s("limitationTableMissing")),
            ("grade", J::s("M")),
            ("tables", J::I(tables.len() as i64)),
            ("crimes", J::I(crimes.len() as i64)),
            ("overrides", J::I(overrides.len() as i64)),
            (
                "msg",
                J::s("공소시효 일반 표를 찾지 못해 일반 공소시효 대조를 완료하지 못함"),
            ),
        ]));
    }
    if good_first.is_some() {
        for o in &mut overrides {
            if o.ovr_kind == "period" && o.targets > 0 {
                let g: Vec<i64> = o.general_r1a.iter().filter_map(|&(k, _)| k).collect();
                let vg = if g.is_empty() {
                    "none"
                } else if g.iter().all(|&x| o.months > 12 * x) {
                    "longer"
                } else if g.iter().all(|&x| o.months < 12 * x) {
                    "shorter"
                } else if g.iter().all(|&x| o.months == 12 * x) {
                    "equal"
                } else {
                    "mixed"
                };
                o.vs_general = Some(vg);
                let key = match vg {
                    "longer" => "override_longer",
                    "shorter" => "override_shorter",
                    "equal" => "override_equal",
                    "mixed" => "override_mixed",
                    _ => "override_none",
                };
                *agg.entry(key).or_default() += 1;
            }
            *agg.entry("overrides").or_default() += 1;
        }
    } else {
        for _ in &overrides {
            *agg.entry("overrides").or_default() += 1;
        }
    }

    {
        let mut fo = BufWriter::new(File::create(out.join("limitation.jsonl")).unwrap());
        for o in &overrides {
            let J::Str(raw) = override_to_j(o) else {
                unreachable!()
            };
            fo.write_all(raw.as_bytes()).unwrap();
            fo.write_all(b"\n").unwrap();
        }
        for t in &tables {
            fo.write_all(table_to_j(t).dumps().as_bytes()).unwrap();
            fo.write_all(b"\n").unwrap();
        }
        for e in &eqs {
            fo.write_all(equiv_to_j(e).dumps().as_bytes()).unwrap();
            fo.write_all(b"\n").unwrap();
        }
        for f in &faults {
            fo.write_all(f.dumps().as_bytes()).unwrap();
            fo.write_all(b"\n").unwrap();
        }
        for c in &crimes {
            fo.write_all(crime_to_j(c).dumps().as_bytes()).unwrap();
            fo.write_all(b"\n").unwrap();
        }
        for x in &fail_ex {
            let j = J::Obj(vec![
                ("kind", J::s("penaltyFail")),
                ("law", id_to_j(&x.law)),
                ("law_name", J::Str(x.law_name.clone())),
                ("art", J::I(x.art)),
                ("para", J::I(x.para)),
                ("item", J::I(x.item)),
                ("reason", J::s(x.reason)),
                ("text", J::Str(x.text.clone())),
            ]);
            fo.write_all(j.dumps().as_bytes()).unwrap();
            fo.write_all(b"\n").unwrap();
        }
        fo.flush().unwrap();
    }

    let tables_read = tables.iter().filter(|t| t.rows.is_some()).count();
    let eqs_s = eqs
        .iter()
        .map(|e| {
            let s1 = if matches!(e.r1, EqSide::Same) {
                "같음"
            } else {
                "반례"
            };
            let s2 = if matches!(e.r2, EqSide::Same) {
                "같음"
            } else {
                "반례"
            };
            format!("{}·{} R1 {s1}/R2 {s2}", e.a.0, e.b.0)
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut fails_sorted = fails.clone();
    fails_sorted.sort_by_key(|&(k, _)| k);
    let fails_s = fails_sorted
        .iter()
        .map(|(k, v)| format!("{k} {v}"))
        .collect::<Vec<_>>()
        .join(", ");
    let ov_n = *agg.get("overrides").unwrap_or(&0);
    let line = format!(
        "[4f limit] 공소시효 표 {}개 중 {}개 형식화{}, 법정형 {}개 (못 읽음 {}), 호가 겹침 {}, 수식 읽기에 따라 다름 {}{}{}",
        tables.len(),
        tables_read,
        if eqs_s.is_empty() { String::new() } else { format!(" (표끼리 {eqs_s})") },
        crimes.len(),
        fails_s,
        agg.get("overlap").unwrap_or(&0),
        agg.get("readings_differ").unwrap_or(&0),
        if ov_n > 0 {
            format!(
                ", 공소시효 특례 {ov_n} (일반 기간보다 김 {}, 짧음 {}, 섞임 {})",
                agg.get("override_longer").unwrap_or(&0),
                agg.get("override_shorter").unwrap_or(&0),
                agg.get("override_mixed").unwrap_or(&0),
            )
        } else {
            String::new()
        },
        if !faults.is_empty() { format!(", 신호 {}", faults.len()) } else { String::new() }
    );
    J::Obj(vec![
        (
            "mods",
            J::Arr(mods.iter().map(|m| J::Str(m.clone())).collect()),
        ),
        ("line", J::Str(line)),
        ("table_missing", J::Bool(table_missing)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_33_expired_only_table_does_not_hide_live_table() {
        let mk = |id: &str, code: i64, expired: bool| {
            let rows = if expired {
                serde_json::json!([[code, 1, 1000, [2020, 1, 1], true]])
            } else {
                serde_json::json!([])
            };
            crate::law::law_of(&serde_json::json!({"id":id, "name":id, "expired":rows,
                "articles":[{"code":code, "text":"", "paras":[{"no":1,
                    "text":"공소시효는 다음 각 호의 기간으로 한다.",
                    "items":[{"no":1000,"text":"1. 징역에 해당하는 범죄에는 10년", "subs":[]}] }]}]
            }).to_string(), false)
        };
        let gone = mk("GONE", 1000, true);
        let live = mk("LIVE", 2000, false);
        assert!(find_tables(std::slice::from_ref(&gone)).is_empty());
        let tables = find_tables(&[gone.clone(), live.clone()]);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].art, 2000);
        assert_eq!(tables[0].rows.as_ref().unwrap().len(), 1);
        let dir = std::env::temp_dir().join(format!("klaw_issue33_table_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(run(&[gone.clone()], &dir, true)
            .dumps()
            .contains(r#""table_missing": true"#));
        assert!(run(&[gone, live], &dir, true)
            .dumps()
            .contains(r#""table_missing": false"#));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn issue_33_empty_kind_order_uses_later_live_list() {
        let mk = |id: &str, code: i64, expired: bool, kind: &str| {
            let rows = if expired {
                serde_json::json!([[code, 1, 1000, [2020, 1, 1], true]])
            } else {
                serde_json::json!([])
            };
            crate::law::law_of(&serde_json::json!({"id":id, "name":id, "expired":rows,
                "articles":[{"code":code, "text":"형의 종류는 다음과 같다.", "paras":[{"no":1, "text":"",
                    "items":[{"no":1000, "text":format!("1. {kind}"), "subs":[]}]}]}]
            }).to_string(), false)
        };
        let first_expired = mk("FIRST", 1000, true, "금고");
        let first_live = mk("FIRST", 1000, false, "금고");
        let second = mk("SECOND", 2000, false, "징역");
        let frame = penal_frame(&[first_expired, second.clone()]);
        assert_eq!(frame.order, Some(vec!["징역".into()]));
        assert_eq!(frame.src_order, Some(("SECOND".into(), 2000)));
        let frame = penal_frame(&[first_live, second]);
        assert_eq!(frame.order, Some(vec!["금고".into()]));
        assert_eq!(frame.src_order, Some(("FIRST".into(), 1000)));
    }

    /// 시행 전·만료 조의 표는 빠지고 현행 조의 표는 남는다 (#33).
    #[test]
    fn issue_33_find_tables_uses_live_units() {
        let mk = |id: &str, code: i64, future: bool, expired: bool| {
            let rows = if expired {
                serde_json::json!([[code, 0, 0, [2020, 1, 1], true]])
            } else {
                serde_json::json!([])
            };
            crate::law::law_of(&serde_json::json!({
                "id": id, "name": id, "context": false, "expired": rows,
                "articles": [{"code": code, "text": "", "future": future, "paras": [{
                    "no": 1, "text": "공소시효는 다음 각 호의 기간으로 한다.",
                    "items": [{"no": 1000, "text": "1. 징역에 해당하는 범죄에는 10년", "subs": []}]
                }]}]
            }).to_string(), false)
        };
        let future = mk("F", 1000, true, false);
        let expired = mk("E", 2000, false, true);
        let live = mk("L", 3000, false, false);
        assert!(find_tables(&[future.clone(), expired.clone()]).is_empty());
        let tables = find_tables(&[future, expired, live]);
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].art, 3000);
        assert_eq!(tables[0].rows.as_ref().unwrap().len(), 1);
    }

    /// 연혁·보조 문서의 형종과 상한은 빠지고 현행 법령의 값은 남는다 (#33).
    #[test]
    fn issue_33_penal_frame_uses_live_units() {
        let mk = |id: &str, code: i64, old: bool, doc: &str, years: i64| {
            crate::law::law_of(&serde_json::json!({
            "id": id, "name": id, "old_version": old, "doc": doc,
            "articles": [{"code": code,
                "text": format!("형의 종류는 다음과 같다. 유기는 1개월 이상 {years}년 이하의 징역으로 한다."),
                "paras": [{"no": 1, "text": "", "items": [{"no": 1000, "text": "1. 징역", "subs": []}]}]
            }]
        }).to_string(), false)
        };
        let old = mk("OLD", 1000, true, "", 30);
        let auxiliary = mk("AUX", 2000, false, "eflaw_history", 20);
        let live = mk("LIVE", 3000, false, "", 10);
        let absent = penal_frame(&[old.clone(), auxiliary.clone()]);
        assert!(absent.order.is_none() && absent.imp_max.is_none());
        let frame = penal_frame(&[old, auxiliary, live]);
        assert_eq!(frame.src_order, Some(("LIVE".into(), 3000)));
        assert_eq!(frame.order, Some(vec!["징역".into()]));
        assert_eq!(frame.imp_max, Some(120));
    }

    #[test]
    fn find_targets_expands_only_adjacent_range_and_scan_penalties_keeps_all_items() {
        let mk_crime = |art: i64, para: i64, item: i64, months: i64| Crime {
            law: Value::String("L1".into()),
            law_str: "L1".into(),
            law_name: "시험법".into(),
            art,
            para,
            item,
            phrase: String::new(),
            pens: vec![("imprison", months)],
            pens_b: vec![("imprison", months)],
            shared_term: false,
            ref_para: None,
            limit: None,
        };
        let cs = vec![
            mk_crime(2000, 1, 0, 12),
            mk_crime(3000, 1, 0, 12),
            mk_crime(5000, 1, 0, 12),
            mk_crime(6000, 1, 0, 12),
            mk_crime(7000, 1, 0, 12),
        ];
        let mut by_law: HashMap<String, Vec<&Crime>> = HashMap::new();
        by_law.insert("L1".into(), cs.iter().collect());
        let (kind, matched) =
            find_targets("제2조, 제5조부터 제7조까지의 죄", "L1", 10000, 1, &by_law);
        assert_eq!(kind, "arts");
        let matched_arts: Vec<i64> = matched.iter().map(|c| c.art).collect();
        assert_eq!(
            matched_arts,
            vec![2000, 5000, 6000, 7000],
            "제2조, 제5조부터 제7조까지에서 제3조가 오확장되거나 제7조가 탈락하면 안 됨 (#562)"
        );

        // 같은 항에 호별로 상이한 법정형이 있을 때 제2항 준용이 모든 호의 형량을 상속해야 함 (#562)
        let law = crate::law::law_of(
            r#"{
            "id": "L2",
            "name": "형벌시험법",
            "kind": "법률",
            "context": false,
            "articles": [{
                "code": 10000,
                "text": "",
                "paras": [
                    {
                        "no": 1,
                        "text": "다음 각 호의 자는 각 호의 구분에 따라 처벌한다.",
                        "items": [
                            {"no": 1000, "text": "1. 갑 행위를 한 자는 3년 이하의 징역에 처한다.", "subs": []},
                            {"no": 2000, "text": "2. 을 행위를 한 자는 7년 이하의 징역에 처한다.", "subs": []}
                        ]
                    },
                    {
                        "no": 2,
                        "text": "상습범은 제1항의 형에 처한다.",
                        "items": []
                    }
                ]
            }]
        }"#,
            false,
        );
        let frame = PenalFrame {
            order: None,
            imp_max: Some(360),
            qs_max: Some(180),
            src_order: None,
        };
        let (crimes, _, _) = scan_penalties(&[law], &frame);
        let inherited: Vec<i64> = crimes
            .iter()
            .filter(|c| c.para == 2 && c.ref_para == Some(1))
            .map(|c| c.pens[0].1)
            .collect();
        assert_eq!(
            inherited,
            vec![36, 84],
            "제1항의 모든 호 법정형(3년·7년)이 제2항에 상속되어야 함 (#562)"
        );
    }

    #[test]
    fn klimit_handles_subs_pen_end_item_targets_and_missing_table() {
        let law = crate::law::law_of(
            r#"{
            "id": "L3",
            "name": "형벌확장법",
            "kind": "법률",
            "context": false,
            "articles": [
                {
                    "code": 5000,
                    "text": "",
                    "paras": [
                        {
                            "no": 1,
                            "text": "다음 각 호의 어느 하나에 해당하는 자는 처벌한다.",
                            "items": [
                                {"no": 1000, "text": "1. 갑 행위를 한 자는 2년 이하의 징역으로 처벌한다.", "subs": [
                                    {"no": 1, "text": "가. 특수 행위를 한 자는 5년 이하의 징역에 처한다."}
                                ]},
                                {"no": 1002, "text": "1의2. 병 행위를 한 자는 3년 이하의 징역에 처한다.", "subs": []},
                                {"no": 2000, "text": "2. 을 행위를 한 자는 1년 이상 10년 이하의 자격정지를 병과할 수 있다.", "subs": []}
                            ]
                        },
                        {
                            "no": 2,
                            "text": "정 행위를 한 자는 4년 이하의 징역에 처한다. 이 경우 징역과 벌금을 병과할 수 있다.",
                            "items": []
                        }
                    ]
                },
                {
                    "code": 10000,
                    "text": "",
                    "paras": [
                        {
                            "no": 1,
                            "text": "제5조제1항제1호 및 제1호의2의 죄의 공소시효는 10년으로 한다.",
                            "items": []
                        },
                        {
                            "no": 2,
                            "text": "제5조제1항 및 제2항에 따른 죄의 공소시효는 7년으로 한다.",
                            "items": []
                        }
                    ]
                }
            ]
        }"#,
            false,
        );
        let frame = PenalFrame {
            order: None,
            imp_max: Some(360),
            qs_max: Some(180),
            src_order: None,
        };
        let (crimes, _, _) = scan_penalties(&[law.clone()], &frame);
        assert!(crimes.iter().any(|c| c.art == 5000
            && c.para == 1
            && c.item == 1000
            && c.pens == vec![("imp", 24)]));
        assert!(crimes.iter().any(|c| c.art == 5000
            && c.para == 1
            && c.item == 1000
            && c.pens == vec![("imp", 60)]));
        assert!(crimes.iter().any(|c| c.art == 5000
            && c.para == 1
            && c.item == 1002
            && c.pens == vec![("imp", 36)]));
        assert!(crimes.iter().any(|c| c.art == 5000
            && c.para == 1
            && c.item == 2000
            && c.pens == vec![("qualSusp", 120)]));
        assert_eq!(
            crimes
                .iter()
                .filter(|c| c.art == 5000 && c.para == 2)
                .count(),
            1
        );

        let mut by_law: HashMap<String, Vec<&Crime>> = HashMap::new();
        by_law.insert("L3".into(), crimes.iter().collect());
        let (k1, m1) = find_targets("제5조제1항제1호 및 제1호의2의 죄", "L3", 10000, 1, &by_law);
        assert_eq!(k1, "arts");
        assert_eq!(m1.len(), 3); // 1호 본문 + 가목 + 1호의2
        assert!(m1.iter().all(|c| c.item == 1000 || c.item == 1002));
        let (k2, m2) = find_targets("제5조제1항 및 제2항에 따른 죄", "L3", 10000, 2, &by_law);
        assert_eq!(k2, "arts");
        assert!(m2.iter().any(|c| c.para == 1));
        assert!(m2.iter().any(|c| c.para == 2));

        let dir = std::env::temp_dir().join(format!("klaw_klimit_missing_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let res = run(&[law], &dir, true);
        let s = res.dumps();
        assert!(s.contains(r#""table_missing": true"#), "got: {s}");
        let jsonl = std::fs::read_to_string(dir.join("limitation.jsonl")).unwrap();
        assert!(
            jsonl.contains(r#""kind": "limitationTableMissing""#),
            "got: {jsonl}"
        );
        assert!(
            jsonl.contains(r#""kind": "crime""#),
            "표가 없어도 범죄 스캔 결과는 남겨야 함"
        );
        assert!(
            jsonl.contains(r#""kind": "override""#),
            "표가 없어도 특례 스캔 결과는 남겨야 함"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strip_paren_handles_deep_and_unmatched_parens_linearly() {
        assert_eq!(strip_paren("a(b(c)d)e"), "ae");
        assert_eq!(strip_paren("a(b)c(d)"), "ac");
        assert_eq!(strip_paren("(a"), "(a");
        assert_eq!(strip_paren("((a)"), "(");
        let deep = format!("{}가{}나", "(".repeat(40_000), ")".repeat(40_000));
        let t = std::time::Instant::now();
        assert_eq!(strip_paren(&deep), "나");
        assert!(
            t.elapsed() < std::time::Duration::from_secs(1),
            "strip_paren too slow: {:?}",
            t.elapsed()
        );
    }
}
