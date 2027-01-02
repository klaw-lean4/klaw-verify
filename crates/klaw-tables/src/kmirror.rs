//! ksem/kmirror.py 포팅: 지방세특례제한법 제3장 ↔ 소득세법·조세특례제한법 숫자 대응, 숫자 위치·역할 IR.

use crate::frac::{commas, dec_int, f64_g, fraction_str, int, q_f64, q_int, q_str, ValueError, Q};
use crate::json::J;
use crate::ktax::{krw, note_bad_number, rate, rxs};
use crate::law::{truthy, units, Law};
use crate::lean::{artlabel, lean_doc, write_if_changed};
use crate::py::{is_decimal, is_space};
use crate::re::{rx, sub, Lb};
use num_bigint::BigInt;
use num_traits::{One, ToPrimitive, Zero};
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;

pub const LOCAL: &str = "지방세특례제한법";
pub const NATIONAL: [&str; 2] = ["소득세법", "조세특례제한법"];
const FIRST: i64 = 92000;
const LAST: i64 = 167002;

fn deny_num(c: char) -> bool {
    is_decimal(c) || c == ',' || c == '.'
}

struct Rx {
    title_noise: Regex,
    date: Regex,
    sunset: Regex,
    cite: Regex,
    cite_path: Regex,
    share: Regex,
    person: Lb,
    year: Lb,
    cap_suffixes: [Regex; 2],
    ck1: Regex,
    ck2: Regex,
}

fn rxs_m() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| Rx {
        title_noise: rx(r"[\s·ㆍ등에대한의및]|개인지방소득세|지방소득세|양도소득분|양도소득세|소득세|법인세"),
        date: rx(r"\d{4}\s*년\s*\d{1,2}\s*월\s*\d{1,2}\s*일|<(?:개정|신설)[^>]*>|\[[^\]]*\]"),
        sunset: rx(r"(\d{4})\s*년\s*12\s*월\s*31\s*일\s*(?:까지|이\s*속하는\s*과세연도\s*까지|이전에\s*(?:양도|취득))"),
        cite: rx(r"「(소득세법|조세특례제한법)」\s*제(\d+)조(?:의(\d+))?"),
        cite_path: rx(r"「(소득세법|조세특례제한법)」\s*제(\d+)조(?:의(\d+))?(?:\s*제(\d+)항)?(?:\s*제(\d+)호(?:의(\d+))?)?"),
        share: rx(r"(?:공제|감면)(?:되는|받는|하는|한)?\s*(?:금액|세액|액)\s*의\s*100\s*분의\s*(\d+(?:\.\d+)?)"),
        person: Lb::new(r"(\d[\d,]*)\s*명").not_after(deny_num),
        year: Lb::new(r"(\d{4})\s*년").not_after(deny_num),
        cap_suffixes: [
            rx(r"\A\s*(?:을|를)?\s*초과하는\s*경우에는\s*그\s*초과하는\s*금액은\s*없는\s*것으로"),
            rx(r"\A\s*이내의\s*금액"),
        ],
        ck1: rx(r"「[^」]+」"),
        ck2: rx(r"제\d+(?:조|항|호)(?:의\d+)?"),
    })
}

const ROLE_HINTS: [(&str, &[&str]); 2] = [
    ("cap", &["한도", "상한", "최대", "한정", "초과할 수 없"]),
    (
        "threshold",
        &["기준", "이상", "이하", "초과", "미만", "요건"],
    ),
];

pub fn title_key(t: &Option<String>) -> String {
    sub(&rxs_m().title_noise, t.as_deref().unwrap_or(""), |_| {
        String::new()
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cite {
    law: String,
    art: BigInt,
    para: BigInt,
    item: BigInt,
}

fn opt_int(m: Option<regex::Match>) -> Result<BigInt, ValueError> {
    match m {
        Some(m) => dec_int(m.as_str()),
        None => Ok(BigInt::zero()),
    }
}

fn citation(text: &str) -> Result<Option<Cite>, ValueError> {
    let Some(c) = rxs_m().cite_path.captures(text) else {
        return Ok(None);
    };
    let item = match c.get(5) {
        Some(m) => dec_int(m.as_str())? * 1000 + opt_int(c.get(6))?,
        None => BigInt::zero(),
    };
    Ok(Some(Cite {
        law: c[1].to_string(),
        art: dec_int(&c[2])? * 1000 + opt_int(c.get(3))?,
        para: opt_int(c.get(4))?,
        item,
    }))
}

#[derive(Clone, Debug)]
pub struct Num {
    pub art: i64,
    pub para: i64,
    pub item: i64,
    pub mok: i64,
    pub val: Q,
    pub unit: &'static str,
    pub role: &'static str,
    pub citation: Option<std::sync::Arc<Cite>>,
    pub text: String,
    pub ordinal: usize,
    pub role_count: usize,
    /// _context_key(context): 짝 검사에 쓰는 법령만 채운다
    pub ckey: std::sync::Arc<String>,
}

/// 바이트 위치 → 글자 위치
struct CharIdx {
    starts: Vec<usize>,
}
impl CharIdx {
    fn new(t: &str) -> CharIdx {
        CharIdx {
            starts: t.char_indices().map(|(i, _)| i).collect(),
        }
    }
    fn ci(&self, b: usize) -> usize {
        self.starts.partition_point(|&s| s < b)
    }
}

fn role(
    text: &str,
    chars: &[char],
    ix: &CharIdx,
    sb: usize,
    eb: usize,
    unit: &str,
) -> &'static str {
    let r = rxs_m();
    if r.cap_suffixes.iter().any(|x| x.is_match(&text[eb..])) {
        return "cap";
    }
    let (start, end) = (ix.ci(sb) as i64, ix.ci(eb) as i64);
    let lo = (start - 14).max(0) as usize;
    let hi = ((end + 14) as usize).min(chars.len());
    let near = &chars[lo..hi];
    let mut best: Option<(i64, usize, &'static str)> = None;
    for (priority, (rl, hints)) in ROLE_HINTS.iter().enumerate() {
        for hint in hints.iter() {
            let h: Vec<char> = hint.chars().collect();
            if h.len() > near.len() {
                continue;
            }
            for at in 0..=near.len() - h.len() {
                if near[at..at + h.len()] == h[..] {
                    let abs_start = (lo + at) as i64;
                    let abs_end = abs_start + h.len() as i64;
                    let d = (start - abs_end).max(abs_start - end).max(0);
                    let cand = (d, priority, *rl);
                    if best.map_or(true, |b| cand < b) {
                        best = Some(cand);
                    }
                }
            }
        }
    }
    if let Some(b) = best {
        return b.2;
    }
    match unit {
        "rate" => "rate",
        "won" => "amount",
        _ => "other",
    }
}

pub fn context_key(text: &str) -> String {
    let r = rxs_m();
    let t = sub(&r.ck1, text, |_| String::new());
    let t = sub(&r.ck2, &t, |_| String::new());
    t.chars()
        .filter(|c| ('가'..='힣').contains(c))
        .take(12)
        .collect()
}

pub fn extract_numbers(
    art: i64,
    para: i64,
    item: i64,
    mok: i64,
    text: &str,
    with_ckey: bool,
) -> Result<Vec<Num>, ValueError> {
    let tr = rxs();
    let r = rxs_m();
    // (시작 바이트, 끝 바이트, 값, 단위)
    let mut found: Vec<(usize, usize, Q, &'static str)> = Vec::new();
    let add = |s: usize,
               e: usize,
               v: Q,
               unit: &'static str,
               found: &mut Vec<(usize, usize, Q, &'static str)>| {
        if found.iter().any(|&(a, b, _, _)| s < b && a < e) {
            return;
        }
        found.push((s, e, v, unit));
    };
    // 잘못된 쉼표 표기(`1,0000분의 1`·`31,0000원`)는 값을 만들지 않고 항목만
    // 건너뛰되 경고·통계에 남긴다. 예전에는 비율만 `?` 로 전파돼 법령 하나의
    // 원문 오타가 샤드 전체를 실패시켰고, 금액은 침묵 건너뜀이었다 (#105).
    for c in tr.rate.finditer(text) {
        match rate(&c) {
            Ok(Some((n, d))) => {
                let m = c.get(0).unwrap();
                add(m.start(), m.end(), Q::new(n, d), "rate", &mut found);
            }
            Ok(None) => {}
            Err(e) => note_bad_number(&e),
        }
    }
    for c in tr.money.finditer(text) {
        match krw(&c[1]) {
            Ok(v) => {
                let m = c.get(0).unwrap();
                add(m.start(), m.end(), q_int(v), "won", &mut found);
            }
            Err(e) => note_bad_number(&e),
        }
    }
    for (x, unit) in [(&r.person, "person"), (&r.year, "year")] {
        for c in x.finditer(text) {
            let g: String = c[1].chars().filter(|&ch| ch != ',').collect();
            let m = c.get(0).unwrap();
            add(m.start(), m.end(), q_int(dec_int(&g)?), unit, &mut found);
        }
    }
    if found.is_empty() {
        return Ok(vec![]);
    }
    let cit = citation(text)?.map(std::sync::Arc::new);
    let chars: Vec<char> = text.chars().collect();
    let ix = CharIdx::new(text);
    let ckey = std::sync::Arc::new(if with_ckey {
        context_key(text)
    } else {
        String::new()
    });
    // 역할은 add 할 때 정하지만 위치만 보므로 여기서 정해도 같다
    let mut rows: Vec<(usize, Num)> = found
        .into_iter()
        .map(|(s, e, v, unit)| {
            (
                s,
                Num {
                    art,
                    para,
                    item,
                    mok,
                    val: v,
                    unit,
                    role: role(text, &chars, &ix, s, e, unit),
                    citation: cit.clone(),
                    text: text[s..e].to_string(),
                    ordinal: 0,
                    role_count: 0,
                    ckey: ckey.clone(),
                },
            )
        })
        .collect();
    rows.sort_by_key(|x| x.0);
    let mut counts: HashMap<(&str, &str), usize> = HashMap::new();
    for (_, n) in &rows {
        *counts.entry((n.unit, n.role)).or_default() += 1;
    }
    let mut seen: HashMap<(&str, &str), usize> = HashMap::new();
    let mut out = Vec::with_capacity(rows.len());
    for (_, mut n) in rows {
        let k = (n.unit, n.role);
        n.ordinal = *seen.get(&k).unwrap_or(&0);
        n.role_count = counts[&k];
        *seen.entry(k).or_default() += 1;
        out.push(n);
    }
    Ok(out)
}

pub fn law_numbers(law: &Law, with_ckey: bool) -> Result<Vec<Num>, ValueError> {
    // 단위 스캔과 같은 현행 범위만 센다: 삭제뿐 아니라 시행 전·no_sem·만료·보조 문서
    // (`own_name` 삼단비교 포함, #20) 숫자가 문서 이름 기준 행으로 나가지 않게 한다.
    let mut out = Vec::new();
    for a in &law.articles {
        if !law.art_live(a) {
            continue;
        }
        out.extend(extract_numbers(a.code, 0, 0, 0, &a.text, with_ckey)?);
        for p in &a.paras {
            if !law.para_live(a, p) {
                continue;
            }
            out.extend(extract_numbers(a.code, p.no, 0, 0, &p.text, with_ckey)?);
            for it in &p.items {
                if !law.item_live(a, p, it) {
                    continue;
                }
                out.extend(extract_numbers(
                    a.code, p.no, it.no, 0, &it.text, with_ckey,
                )?);
                for sb in &it.subs {
                    if !law.sub_live(a, p, it, sb) {
                        continue;
                    }
                    out.extend(extract_numbers(
                        a.code, p.no, it.no, sb.no, &sb.text, with_ckey,
                    )?);
                }
            }
        }
    }
    Ok(out)
}

fn q_json(q: &Q) -> J {
    J::Arr(vec![J::Int(q.numer().clone()), J::Int(q.denom().clone())])
}

fn cite_json(c: &Option<std::sync::Arc<Cite>>) -> J {
    match c {
        None => J::Null,
        Some(c) => J::Obj(vec![
            ("law", J::s(&c.law)),
            ("art", J::Int(c.art.clone())),
            ("para", J::Int(c.para.clone())),
            ("item", J::Int(c.item.clone())),
        ]),
    }
}

/// number_roles.jsonl 한 줄
pub fn number_role_line(law_id: &J, n: &Num, out: &mut String) {
    let unit = match n.unit {
        "rate" => "율",
        "won" => "원",
        "person" => "명",
        _ => "년",
    };
    J::Obj(vec![
        ("law_id", law_id.clone()),
        ("art", J::I(n.art)),
        ("para", J::I(n.para)),
        ("item", J::I(n.item)),
        ("mok", J::I(n.mok)),
        ("val", q_json(&n.val)),
        ("unit", J::s(unit)),
        ("role", J::s(n.role)),
        ("citation", cite_json(&n.citation)),
        ("text", J::s(&n.text)),
    ])
    .write(out);
    out.push('\n');
}

pub fn corr(a: &Q, b: &Q) -> bool {
    a == b || &(q_int(int(10)) * a) == b
}

/// 대응 검사에 쓰는 법령 셋 (by[LOCAL], by[소득세법], by[조세특례제한법]) 과 그 숫자 IR
pub struct Pack<'a> {
    pub laws: [&'a Law; 3],
    pub ids: [J; 3],
    pub numbers: [Vec<Num>; 3],
}

struct Item {
    art: i64,
    label: String,
    title: Option<String>,
    check: &'static str,
    kind: &'static str,
    role: &'static str,
    val: Q,
    xs: Vec<Q>,
    nat: Vec<String>,
    ok: Option<bool>,
    result: Option<&'static str>,
    how: &'static str,
    local_pos: J,
    national_pos: Vec<J>,
    text: String,
}

fn pos_json(ids: &[J; 3], li: usize, n: &Num) -> J {
    J::Obj(vec![
        ("law_id", ids[li].clone()),
        ("art", J::I(n.art)),
        ("para", J::I(n.para)),
        ("item", J::I(n.item)),
        ("mok", J::I(n.mok)),
    ])
}

fn matches_at_position<'a>(row: &Num, cands: &[&'a Num], pair_how: &str) -> Option<Vec<&'a Num>> {
    let mut paths: Vec<(BigInt, BigInt, BigInt)> = Vec::new();
    if let Some(c) = &row.citation {
        if pair_how == "cite" && (!c.para.is_zero() || !c.item.is_zero()) {
            paths.push((c.para.clone(), c.item.clone(), BigInt::zero()));
        }
    }
    paths.push((int(row.para), int(row.item), int(row.mok)));
    let same_kind: Vec<&Num> = cands
        .iter()
        .copied()
        .filter(|x| x.unit == row.unit && x.role == row.role)
        .collect();
    for (p, i, m) in &paths {
        let group: Vec<&Num> = same_kind
            .iter()
            .copied()
            .filter(|x| (int(x.para), int(x.item), int(x.mok)) == (p.clone(), i.clone(), m.clone()))
            .collect();
        if !group.is_empty() {
            return Some(group);
        }
        let key = &row.ckey;
        if !key.is_empty() {
            let relaxed: Vec<&Num> = same_kind
                .iter()
                .copied()
                .filter(|x| (int(x.item), int(x.mok)) == (i.clone(), m.clone()) && x.ckey == *key)
                .collect();
            if !relaxed.is_empty() {
                let nearest = relaxed
                    .iter()
                    .map(|x| (x.para - row.para).abs())
                    .min()
                    .unwrap();
                let group: Vec<&Num> = relaxed
                    .into_iter()
                    .filter(|x| (x.para - row.para).abs() == nearest)
                    .collect();
                let target =
                    row.ordinal as i64 - (row.role_count as i64 - group.len() as i64).max(0);
                return Some(if target >= 0 {
                    group
                        .into_iter()
                        .filter(|x| x.ordinal as i64 == target)
                        .collect()
                } else {
                    vec![]
                });
            }
        }
    }
    None
}

pub fn comparison_candidates<'a>(
    row: &Num,
    cands: &[&'a Num],
    pair_how: &str,
) -> (Vec<&'a Num>, &'static str) {
    if let Some(c) = matches_at_position(row, cands, pair_how) {
        return (c, "position");
    }
    let mut paths: Vec<(BigInt, BigInt, BigInt)> = Vec::new();
    if let Some(c) = &row.citation {
        if pair_how == "cite" && (!c.para.is_zero() || !c.item.is_zero()) {
            paths.push((c.para.clone(), c.item.clone(), BigInt::zero()));
        }
    }
    paths.push((int(row.para), int(row.item), int(row.mok)));
    let same_position = cands
        .iter()
        .any(|x| x.unit == row.unit && paths.contains(&(int(x.para), int(x.item), int(x.mok))));
    if same_position {
        return (vec![], "no_role_peer");
    }
    (
        cands
            .iter()
            .copied()
            .filter(|x| x.unit == row.unit)
            .collect(),
        "set",
    )
}

fn raw_text(us: &[(i64, i64, i64, String)], code: i64) -> String {
    us.iter()
        .filter(|u| u.0 == code)
        .map(|u| u.3.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// int(str(J.get("effective") or "0")[:4] or 0)
fn eff_year(v: &serde_json::Value) -> i64 {
    let s = if truthy(v) {
        match v {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Number(n) => n.to_string(),
            serde_json::Value::Bool(_) => "True".into(),
            v => panic!("effective: {v}"),
        }
    } else {
        "0".into()
    };
    let h = crate::py::prefix_chars(&s, 4);
    if h.is_empty() {
        return 0;
    }
    let t = h.trim_matches(is_space);
    dec_int(t)
        .ok()
        .and_then(|v| v.to_i64())
        .unwrap_or_else(|| panic!("ValueError: int({h:?})"))
}

pub type Stats = BTreeMap<String, i64>;

pub fn scan(pack: Option<&Pack>) -> Result<(Vec<J>, Vec<Item2>, Stats), ValueError> {
    let mut st: Stats = BTreeMap::new();
    let Some(pk) = pack else {
        st.insert("lawMissing".into(), 1);
        return Ok((vec![], vec![], st));
    };
    let r = rxs_m();
    let jl = pk.laws[0];
    let year = eff_year(&jl.effective);
    let junits = units(jl);
    let natunits = [units(pk.laws[1]), units(pk.laws[2])];
    // title_key → [(법령 순번 1|2, 조코드)]
    let mut nat: HashMap<String, Vec<(usize, i64)>> = HashMap::new();
    for li in [1usize, 2] {
        for a in &pk.laws[li].articles {
            if !truthy(&a.deleted) {
                let tk = title_key(&a.title);
                if !tk.is_empty() {
                    nat.entry(tk).or_default().push((li, a.code));
                }
            }
        }
    }
    let mut items: Vec<Item> = Vec::new();
    let inc = |st: &mut Stats, k: &str| *st.entry(k.to_string()).or_insert(0) += 1;
    for a in &jl.articles {
        if truthy(&a.deleted) || !(FIRST <= a.code && a.code < LAST) {
            continue;
        }
        let raw = raw_text(&junits, a.code);
        let t = sub(&r.date, &raw, |_| " ".into());
        inc(&mut st, "articles");
        let mut ys = Vec::new();
        for c in r.sunset.captures_iter(&raw) {
            ys.push(dec_int(&c[1])?);
        }
        if let Some(mx) = ys.iter().max() {
            if *mx < BigInt::from(year) {
                inc(&mut st, "sunsetPassed");
                continue;
            }
        }
        let label = artlabel(a.code);
        let local_rows: Vec<&Num> = pk.numbers[0]
            .iter()
            .filter(|x| x.art == a.code && (x.unit == "won" || x.unit == "rate"))
            .collect();
        let default_local = J::Obj(vec![
            ("law_id", pk.ids[0].clone()),
            ("art", J::I(a.code)),
            ("para", J::I(0)),
            ("item", J::I(0)),
            ("mok", J::I(0)),
        ]);
        for c in r.share.captures_iter(&t) {
            let v = fraction_str(&c[1])? / q_int(int(100));
            let src = local_rows.iter().find(|x| x.val == v && x.unit == "rate");
            let one = Q::one();
            items.push(Item {
                art: a.code,
                label: label.clone(),
                title: a.title.clone(),
                check: "share",
                kind: "rate",
                role: "rate",
                ok: Some(corr(&v, &one)),
                val: v,
                xs: vec![one],
                nat: vec![],
                result: None,
                how: "position",
                local_pos: src.map_or(default_local.clone(), |x| pos_json(&pk.ids, 0, x)),
                national_pos: vec![],
                text: c[0].to_string(),
            });
        }
        let mut pair_how = "title";
        let tk = title_key(&a.title);
        let mut cs: Vec<(usize, i64)> = if !tk.is_empty() {
            nat.get(&tk).cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        if cs.is_empty() {
            pair_how = "cite";
            for c in r.cite.captures_iter(&raw) {
                let code: BigInt = dec_int(&c[2])? * 1000 + opt_int(c.get(3))?;
                let li = if &c[1] == NATIONAL[0] { 1 } else { 2 };
                let Some(code) = code.to_i64() else { continue };
                if natunits[li - 1].iter().any(|u| u.0 == code) && !cs.contains(&(li, code)) {
                    cs.push((li, code));
                }
            }
        }
        if cs.is_empty() {
            inc(&mut st, "noCounterpart");
            continue;
        }
        inc(&mut st, "paired");
        inc(&mut st, &format!("paired_{pair_how}"));
        let names: Vec<String> = cs
            .iter()
            .map(|&(li, c)| format!("{} {}", pk.laws[li].name, artlabel(c)))
            .collect();
        let national_rows: Vec<(usize, &Num)> = cs
            .iter()
            .flat_map(|&(li, c)| {
                pk.numbers[li]
                    .iter()
                    .filter(move |x| x.art == c && (x.unit == "won" || x.unit == "rate"))
                    .map(move |x| (li, x))
            })
            .collect();
        let nat_only: Vec<&Num> = national_rows.iter().map(|x| x.1).collect();
        // 같은 Num 이 어느 법령 것인지 (주소로 찾는다)
        let li_of = |x: &Num| {
            national_rows
                .iter()
                .find(|(_, y)| std::ptr::eq(*y, x))
                .unwrap()
                .0
        };
        let tenth = Q::new(BigInt::one(), BigInt::from(10));
        for row in &local_rows {
            if row.unit == "rate" && row.val == tenth {
                continue;
            }
            let (cand, how) = comparison_candidates(row, &nat_only, pair_how);
            let xs: Vec<Q> = cand.iter().map(|x| x.val.clone()).collect();
            let result = if how == "no_role_peer" {
                "no_role_peer"
            } else if xs.iter().any(|x| corr(&row.val, x)) {
                "matched"
            } else {
                "mismatch"
            };
            items.push(Item {
                art: a.code,
                label: label.clone(),
                title: a.title.clone(),
                check: "local",
                kind: row.unit,
                role: row.role,
                val: row.val.clone(),
                xs,
                nat: names.clone(),
                ok: if result == "no_role_peer" {
                    None
                } else {
                    Some(result == "matched")
                },
                result: Some(result),
                how,
                local_pos: pos_json(&pk.ids, 0, row),
                national_pos: cand
                    .iter()
                    .map(|x| pos_json(&pk.ids, li_of(x), x))
                    .collect(),
                text: row.text.clone(),
            });
        }
        if local_rows.iter().any(|x| x.unit == "won") {
            for (li, row) in national_rows.iter().filter(|x| x.1.unit == "won") {
                let (cand, how) = comparison_candidates(row, &local_rows, "title");
                let xs: Vec<Q> = cand.iter().map(|x| x.val.clone()).collect();
                let result = if how == "no_role_peer" {
                    "no_role_peer"
                } else if xs.iter().any(|x| corr(x, &row.val)) {
                    "matched"
                } else {
                    "mismatch"
                };
                items.push(Item {
                    art: a.code,
                    label: label.clone(),
                    title: a.title.clone(),
                    check: "national",
                    kind: "won",
                    role: row.role,
                    val: row.val.clone(),
                    xs,
                    nat: names.clone(),
                    ok: if result == "no_role_peer" {
                        None
                    } else {
                        Some(result == "matched")
                    },
                    result: Some(result),
                    how,
                    local_pos: cand
                        .first()
                        .map_or(default_local.clone(), |x| pos_json(&pk.ids, 0, x)),
                    national_pos: vec![pos_json(&pk.ids, *li, row)],
                    text: row.text.clone(),
                });
            }
        }
    }
    let is_mismatch = |i: &Item| {
        i.result.unwrap_or(if i.ok == Some(true) {
            "matched"
        } else {
            "mismatch"
        }) == "mismatch"
    };
    st.insert("items".into(), items.len() as i64);
    st.insert(
        "unmatched".into(),
        items.iter().filter(|i| is_mismatch(i)).count() as i64,
    );
    st.insert(
        "noRolePeer".into(),
        items
            .iter()
            .filter(|i| i.result == Some("no_role_peer"))
            .count() as i64,
    );
    st.insert(
        "articlesFlagged".into(),
        items
            .iter()
            .filter(|i| is_mismatch(i))
            .map(|i| i.art)
            .collect::<HashSet<_>>()
            .len() as i64,
    );
    st.insert(
        "position".into(),
        items.iter().filter(|i| i.how == "position").count() as i64,
    );
    st.insert(
        "set".into(),
        items.iter().filter(|i| i.how == "set").count() as i64,
    );
    let js = items.iter().map(item_json).collect();
    let i2 = items.into_iter().map(Item2::from).collect();
    Ok((js, i2, st))
}

fn item_json(i: &Item) -> J {
    let mut kv = vec![
        ("art", J::I(i.art)),
        ("label", J::s(&i.label)),
        ("title", i.title.as_ref().map_or(J::Null, |t| J::s(t))),
        ("check", J::s(i.check)),
        ("kind", J::s(i.kind)),
        ("role", J::s(i.role)),
        ("val", q_json(&i.val)),
        ("xs", J::Arr(i.xs.iter().map(q_json).collect())),
        ("nat", J::Arr(i.nat.iter().map(|s| J::s(s)).collect())),
        ("ok", i.ok.map_or(J::Null, J::Bool)),
    ];
    if let Some(r) = i.result {
        kv.push(("result", J::s(r)));
    }
    kv.push(("how", J::s(i.how)));
    kv.push(("local_pos", i.local_pos.clone()));
    kv.push(("national_pos", J::Arr(i.national_pos.clone())));
    kv.push(("text", J::s(&i.text)));
    J::Obj(kv)
}

/// Lean 생성에 쓰는 항목 (위치는 Lean 꼴 문자열로)
pub struct Item2 {
    label: String,
    title: Option<String>,
    check: &'static str,
    kind: &'static str,
    role: &'static str,
    val: Q,
    xs: Vec<Q>,
    nat: Vec<String>,
    ok: Option<bool>,
    result: Option<&'static str>,
    local_pos: String,
    national_pos: Vec<String>,
}

fn lean_pos_j(j: &J) -> String {
    let J::Obj(kv) = j else { unreachable!() };
    let g = |k: &str| match &kv.iter().find(|x| x.0 == k).unwrap().1 {
        J::I(v) => v.to_string(),
        J::Int(v) => v.to_string(),
        _ => unreachable!(),
    };
    format!("⟨{}, {}, {}, {}⟩", g("art"), g("para"), g("item"), g("mok"))
}

impl From<Item> for Item2 {
    fn from(i: Item) -> Item2 {
        Item2 {
            local_pos: lean_pos_j(&i.local_pos),
            national_pos: i.national_pos.iter().map(lean_pos_j).collect(),
            label: i.label,
            title: i.title,
            check: i.check,
            kind: i.kind,
            role: i.role,
            val: i.val,
            xs: i.xs,
            nat: i.nat,
            ok: i.ok,
            result: i.result,
        }
    }
}

fn fmt(kind: &str, q: &Q) -> String {
    if kind == "won" {
        // int(Fraction) 은 0 쪽으로 자른다
        let n = q.numer() / q.denom();
        format!("{}원", commas(&n))
    } else {
        let p = q * q_int(int(100));
        // 아주 큰 비는 2진 부동소수로 나타낼 수 없다. 예전에는 `inf` 로 침묵 변형됐다 (#822).
        match q_f64(&p) {
            Some(v) => format!("{}%", f64_g(v)),
            None => format!("{}%", q_str(&p)),
        }
    }
}

fn lean_item(i: &Item2) -> String {
    let xs: Vec<String> =
        i.xs.iter()
            .map(|x| format!("({}, {})", x.numer(), x.denom()))
            .collect();
    let side = if i.check == "national" {
        "false"
    } else {
        "true"
    };
    format!(
        "⟨{}, {}, [{}], .{}, {}, [{}], {}⟩",
        i.val.numer(),
        i.val.denom(),
        xs.join(", "),
        i.role,
        i.local_pos,
        i.national_pos.join(", "),
        side
    )
}

pub fn emit(items: &[Item2], out: &Path) -> Vec<String> {
    let mpath = out.join("lean/KLawC/Mirrors.lean");
    if items.is_empty() {
        crate::lean::remove_stale_lean_file_checked(&mpath);
        return vec![];
    }
    let mut l: Vec<String> = vec![
        "import KLawC.Core".into(),
        "".into(),
        "/-! 국세 ↔ 개인지방소득세 대응. 생성됨: 손으로 고치지 말 것. -/".into(),
        "namespace KLawC.Mirrors".into(),
        "open KLawC.Mirror".into(),
        "".into(),
    ];
    let proof: Vec<&Item2> = items
        .iter()
        .filter(|i| i.result != Some("no_role_peer"))
        .collect();
    let natname = |i: &Item2| {
        let s = i.nat.join(", ");
        lean_doc(if s.is_empty() {
            "국세 공제·감면액"
        } else {
            &s
        })
    };
    for (k, i) in proof.iter().enumerate() {
        l.push(format!(
            "/-- 지방세특례제한법 {}({}) {} {} ↔ {} -/",
            i.label,
            lean_doc(i.title.as_deref().unwrap_or("")),
            i.check,
            fmt(i.kind, &i.val),
            natname(i)
        ));
        l.push(format!("def m{k} : Item := {}", lean_item(i)));
    }
    let good: Vec<String> = proof
        .iter()
        .enumerate()
        .filter(|(_, i)| i.ok == Some(true))
        .map(|(k, _)| format!("m{k}"))
        .collect();
    l.push(format!("\ndef kept : List Item := [{}]", good.join(", ")));
    l.push("/-- 짝지은 값 가운데 국세와 대응하는 것 전부. -/".into());
    l.push("theorem kept_ok : kept.all Item.ok = true := by decide +kernel\n".into());
    for (k, i) in proof.iter().enumerate() {
        if i.ok == Some(true) {
            continue;
        }
        let side = if i.check != "national" {
            "지방"
        } else {
            "국세"
        };
        l.push(format!(
            "/-- [nationalMirrorMismatch] 지방세특례제한법 {}: {} 값 {} 이 {} 의 어느 값과도 같지 않고 10분의 1 도 아니다 -/",
            i.label,
            side,
            fmt(i.kind, &i.val),
            natname(i)
        ));
        l.push(format!(
            "theorem unmatched_{k} : m{k}.wf = true ∧ m{k}.ok = false := by decide +kernel\n"
        ));
    }
    l.push("end KLawC.Mirrors\n".into());
    write_if_changed(&out.join("lean/KLawC/Mirrors.lean"), &l.join("\n"));
    vec!["KLawC.Mirrors".into()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #20: 삼단비교(`own_name`) 숫자는 문서 이름 기준 number_roles 로 나가지 않는다.
    #[test]
    fn issue_20_own_name_law_numbers_are_empty() {
        let law: Law = serde_json::from_value(serde_json::json!({
            "id": "THD1", "name": "시험법 삼단비교", "kind": "법률",
            "doc": "thdCmp_deleg", "own_name": "시험법",
            "articles": [{"code": 1000, "text": "제1조 과태료 100만원", "own_name": "시험법 시행령",
                "paras": [{"no": 1, "text": "500만원 이하", "items": []}]}]
        }))
        .expect("law");
        assert!(law_numbers(&law, false).unwrap().is_empty());
        // 양성 대조: 같은 본문의 현행 법령은 숫자가 잡힌다.
        let law: Law = serde_json::from_value(serde_json::json!({
            "id": "L1", "name": "시험법", "kind": "법률",
            "articles": [{"code": 1000, "text": "제1조 과태료 100만원",
                "paras": [{"no": 1, "text": "500만원 이하", "items": []}]}]
        }))
        .expect("law");
        assert!(!law_numbers(&law, false).unwrap().is_empty());
    }

    #[test]
    fn citation_item_uses_scaled_code_and_preserves_branch() {
        let c1 = citation("「소득세법」 제59조제1항제2호에 따른 공제")
            .unwrap()
            .unwrap();
        assert_eq!(c1.art, BigInt::from(59000));
        assert_eq!(c1.para, BigInt::from(1));
        assert_eq!(c1.item, BigInt::from(2000));

        let c2 = citation("「조세특례제한법」 제126조의2제3항제2호의2에 따른 감면")
            .unwrap()
            .unwrap();
        assert_eq!(c2.art, BigInt::from(126002));
        assert_eq!(c2.para, BigInt::from(3));
        assert_eq!(c2.item, BigInt::from(2002));
    }
}
