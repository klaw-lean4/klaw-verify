//! 근로시간 상한과 연장 허용 검사 (ksem/khours.py 포팅, #213).

use crate::json::J;
use crate::law::{units, valid_date, valid_ymd8, Law};
use crate::lean::{artlabel, lean_doc, write_if_changed};
use crate::py::is_space;
use crate::re::rx;
use crate::xmltext::{self, TextRun};
use quick_xml::events::Event;
use quick_xml::Reader;
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::OnceLock;

const PERIODS_DW: [&str; 2] = ["day", "week"];

fn lean_per(p: &str) -> &'static str {
    match p {
        "day" => ".day",
        "week" => ".week",
        "year" => ".year",
        _ => ".day",
    }
}

fn r_rate() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"(1\s*일|1\s*주\s*간|1\s*주일|1\s*주|1\s*년|하루)\s*(?:에는|에|간에|동안)?\s*(?:총\s*)?(\d+)\s*시간"))
}
fn r_hours_unit() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"(?:1\s*일|1\s*주(?:\s*간|일)?|1\s*개월|1\s*년|연간)\s*(?:에|간에|동안|당)?\s*(?:총\s*)?\d+\s*시간"))
}
fn r_hours_topic() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"근로|근무|실습|작업|당직|훈련"))
}
fn r_tags() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"<(?:개정|신설|전문개정|본조신설|제목개정)[^>]*>"))
}
fn r_hanja_paren() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"\([^()가-힣]*\)"))
}
fn r_lead() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"^\s*(?:제\d+조(?:의\d+)?(?:\([^)]*\))?\s*)?(?:[①-⑳]\s*)?(?:\d+\.\s*)?"))
}
fn r_ws() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"\s+"))
}
fn r_prefilter() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"시간|적용하지\s*아니한다|제외한다"))
}
fn r_ref() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"제(\d+)조(?:의(\d+))?(?:제(\d+)항)?|제(\d+)항"))
}

fn per_of(raw: &str) -> Option<&'static str> {
    let s: String = raw.chars().filter(|&c| !is_space(c)).collect();
    match s.as_str() {
        "1일" | "하루" => Some("day"),
        "1주간" | "1주" | "1주일" => Some("week"),
        "1년" => Some("year"),
        _ => None,
    }
}

fn clean(t: &str) -> String {
    let t = r_tags().replace_all(t, " ");
    let t = r_hanja_paren().replace_all(&t, "");
    let t = r_lead().replace(&t, "");
    r_ws().replace_all(&t, " ").trim().to_string()
}

fn rates(s: &str) -> Option<Vec<(String, Option<i64>)>> {
    let mut out: Vec<(String, Option<i64>)> = Vec::new();
    for m in r_rate().captures_iter(s) {
        let p = per_of(&m[1])?;
        if out.iter().any(|(k, _)| k == p) {
            return None;
        }
        let v: i64 = m[2].parse().ok()?;
        out.push((p.to_string(), Some(v * 60)));
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn per_setdefault(per: &mut Vec<(String, Option<i64>)>, key: &str, val: Option<i64>) {
    if !per.iter().any(|(k, _)| k == key) {
        per.push((key.to_string(), val));
    }
}

fn per_get(per: &[(String, Option<i64>)], key: &str) -> Option<Option<i64>> {
    per.iter().find(|(k, _)| k == key).map(|(_, v)| *v)
}

// ---------------------------------------------------------------- 적용 대상
#[derive(Clone, Debug, PartialEq, Eq)]
struct Scope {
    age: (i64, Option<i64>),
    atoms: Vec<String>,
    ex_ages: Vec<(i64, Option<i64>)>,
    ex_atoms: Vec<String>,
}

fn age_key(iv: &(i64, Option<i64>)) -> (i64, u8, i64) {
    match iv.1 {
        Some(h) => (iv.0, 0, h),
        None => (iv.0, 1, 0),
    }
}

fn atom_rules() -> &'static [(Regex, &'static str)] {
    static R: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    R.get_or_init(|| {
        vec![
            (
                rx(r"산후\s*1년이\s*지나지\s*아니한\s*여성"),
                "산후 1년 미경과 여성",
            ),
            (rx(r"임신\s*중(?:인|의)\s*여성"), "임신 중인 여성"),
            (
                rx(r"유해하거나\s*위험한\s*작업"),
                "유해·위험 작업(산업안전보건법 제139조제1항)",
            ),
            (
                rx(r"상시\s*(\d+)\s*명\s*미만의\s*근로자를\s*사용하는"),
                "상시 {0}명 미만 사업장",
            ),
            (rx(r"항해당직근무를\s*하는\s*선원"), "항해당직 선원"),
            (rx(r"단시간근로자"), "단시간근로자"),
            (rx(r"직업교육훈련생"), "직업교육훈련생"),
            (rx(r"수형자"), "수형자"),
        ]
    })
}

fn r_age2() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"(\d+)\s*세\s*이상\s*(\d+)\s*세\s*미만"))
}
fn r_age_lt() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"(\d+)\s*세\s*미만"))
}
fn r_age_ge() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"(\d+)\s*세\s*이상"))
}

fn scope_of(s: &str) -> Scope {
    let (mut lo, mut hi) = (0i64, None);
    if let Some(m) = r_age2().captures(s) {
        lo = m[1].parse().unwrap_or(0);
        hi = m[2].parse().ok();
    } else if let Some(m) = r_age_lt().captures(s) {
        hi = m[1].parse().ok();
    } else if let Some(m) = r_age_ge().captures(s) {
        lo = m[1].parse().unwrap_or(0);
    }
    if s.contains("미성년자") && hi.is_none() {
        hi = Some(19);
    }
    let mut atoms = BTreeSet::new();
    for (r, name) in atom_rules() {
        if let Some(m) = r.captures(s) {
            if let Some(g1) = m.get(1) {
                atoms.insert(name.replace("{0}", g1.as_str()));
            } else {
                atoms.insert((*name).to_string());
            }
        }
    }
    Scope {
        age: (lo, hi),
        atoms: atoms.into_iter().collect(),
        ex_ages: Vec::new(),
        ex_atoms: Vec::new(),
    }
}

fn meet(a: &Scope, b: &Scope) -> Scope {
    let lo = a.age.0.max(b.age.0);
    let hi = match (a.age.1, b.age.1) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    };
    let atoms: BTreeSet<String> = a.atoms.iter().chain(b.atoms.iter()).cloned().collect();
    let mut ex_ages: Vec<(i64, Option<i64>)> =
        a.ex_ages.iter().chain(b.ex_ages.iter()).copied().collect();
    ex_ages.sort_by_key(age_key);
    ex_ages.dedup();
    let ex_atoms: BTreeSet<String> = a
        .ex_atoms
        .iter()
        .chain(b.ex_atoms.iter())
        .cloned()
        .collect();
    Scope {
        age: (lo, hi),
        atoms: atoms.into_iter().collect(),
        ex_ages,
        ex_atoms: ex_atoms.into_iter().collect(),
    }
}

fn age_mem(iv: (i64, Option<i64>), x: i64) -> bool {
    iv.0 <= x && iv.1.map_or(true, |h| x < h)
}

fn scope_mem(s: &Scope, age: i64, atoms: &[String]) -> bool {
    age_mem(s.age, age)
        && s.atoms.iter().all(|x| atoms.contains(x))
        && !s.ex_ages.iter().any(|&e| age_mem(e, age))
        && !s.ex_atoms.iter().any(|x| atoms.contains(x))
}

fn iv_is_empty(i: (i64, Option<i64>)) -> bool {
    i.1.map_or(false, |h| h <= i.0)
}

fn iv_sub(i: (i64, Option<i64>), j: (i64, Option<i64>)) -> bool {
    iv_is_empty(i)
        || (j.0 <= i.0
            && match j.1 {
                None => true,
                Some(jh) => i.1.map_or(false, |ih| ih <= jh),
            })
}

fn iv_inter(i: (i64, Option<i64>), j: (i64, Option<i64>)) -> (i64, Option<i64>) {
    let hi = match (i.1, j.1) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    (i.0.max(j.0), hi)
}

/// Lean `AgeIv.covers` 와 동일: 제외 구간 합집합이 구간을 덮는가 (#771).
/// frontier sweep: 현재 지점을 덮는 구간의 끝으로 점프한다. 점프마다 서로 다른
/// 구간을 소모하므로 최대 `es.len() + 1`회 돌고, 호출 수는 지수가 아니다.
fn iv_covers(es: &[(i64, Option<i64>)], i: (i64, Option<i64>)) -> bool {
    let mut cur = i.0;
    for _ in 0..=es.len() {
        if i.1.map_or(false, |h| h <= cur) {
            return true;
        }
        match es.iter().find(|&&e| age_mem(e, cur)) {
            None => return false,
            Some(&(_, None)) => return true,
            Some(&(_, Some(eh))) => cur = eh,
        }
    }
    i.1.map_or(false, |h| h <= cur)
}

fn scope_is_empty(s: &Scope) -> bool {
    iv_covers(&s.ex_ages, s.age) || s.atoms.iter().any(|x| s.ex_atoms.contains(x))
}

fn scope_psub(s: &Scope, g: &Scope) -> bool {
    scope_is_empty(s) || (iv_sub(s.age, g.age) && g.atoms.iter().all(|x| s.atoms.contains(x)))
}

/// Lean `KLawC.Hours.Scope.sub` 과 동일한 포함 판정 (#771).
fn scope_sub(s: &Scope, g: &Scope) -> bool {
    scope_is_empty(s)
        || (scope_psub(s, g)
            && g.ex_ages
                .iter()
                .all(|&e| iv_covers(&s.ex_ages, iv_inter(s.age, e)))
            && g.ex_atoms.iter().all(|x| s.ex_atoms.contains(x)))
}

/// Lean `KLawC.Hours.Scope.disj` 와 동일한 서로소 판정 (#771).
fn scope_disj(a: &Scope, b: &Scope) -> bool {
    if scope_is_empty(a) || scope_is_empty(b) {
        return true;
    }
    let ex_ages: Vec<(i64, Option<i64>)> =
        a.ex_ages.iter().chain(b.ex_ages.iter()).copied().collect();
    if iv_covers(&ex_ages, iv_inter(a.age, b.age)) {
        return true;
    }
    a.atoms
        .iter()
        .chain(b.atoms.iter())
        .any(|x| a.ex_atoms.contains(x) || b.ex_atoms.contains(x))
}

#[derive(Clone, Debug)]
struct Witness {
    age: i64,
    atoms: Vec<String>,
}

fn witness(a: &Scope, b: &Scope) -> Option<Witness> {
    let atoms: Vec<String> = a
        .atoms
        .iter()
        .chain(b.atoms.iter())
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let lo = a.age.0.max(b.age.0);
    let top = match (a.age.1, b.age.1) {
        (Some(x), Some(y)) => x.min(y),
        (Some(x), None) | (None, Some(x)) => x,
        (None, None) => lo + 120,
    };
    for age in (lo..top)
        .filter(|&x| x >= 15)
        .chain((lo..top).filter(|&x| x < 15))
    {
        if scope_mem(a, age, &atoms) && scope_mem(b, age, &atoms) {
            return Some(Witness { age, atoms });
        }
    }
    None
}

// ---------------------------------------------------------------- 문형
fn act_of(s: &str) -> &'static str {
    static R: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    let acts = R.get_or_init(|| {
        vec![
            ("현장실습 시간", rx(r"현장실습\s*시간")),
            ("실습시간", rx(r"실습\s*시간")),
            ("작업시간", rx(r"작업\s*시간")),
            ("근로시간", rx(r"근로\s*시간")),
        ]
    });
    for (name, r) in acts {
        if r.is_match(s) {
            return name;
        }
    }
    "근로시간"
}

fn refs_in(s: &str, art: i64) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    for m in r_ref().captures_iter(s) {
        if let Some(p) = m.get(4) {
            out.push((art, p.as_str().parse().unwrap_or(0)));
        } else {
            let a1: i64 = m[1].parse().unwrap_or(0);
            let a2: i64 = m.get(2).and_then(|x| x.as_str().parse().ok()).unwrap_or(0);
            let p: i64 = m.get(3).and_then(|x| x.as_str().parse().ok()).unwrap_or(0);
            out.push((a1 * 1000 + a2, p));
        }
    }
    out
}

const REF_UNIT: &str = r"제\d+(?:조(?:의\d+)?(?:제\d+항)?|항)";
const ART_UNIT: &str = r"제\d+조(?:의\d+)?(?:제\d+항)?";
const RATE_UNIT_DW: &str = r"1\s*(?:일|주\s*간|주일|주)\s*(?:(?:에|간에)\s*)?\d+\s*시간";
const RATE_UNIT_DWY: &str = r"1\s*(?:일|주\s*간|주일|주|년)\s*(?:(?:에|간에)\s*)?\d+\s*시간";
const RATE_UNIT_CAP: &str =
    r"1\s*(?:일|주\s*간|주일|주|년)\s*(?:(?:에|간에)\s*)?(?:총\s*)?\d+\s*시간(?:\s*[을를])?";
const RATE_UNIT_PROV: &str =
    r"1\s*(?:일|주\s*간|주일|주)\s*(?:(?:에|간에)\s*)?(?:총\s*)?\d+\s*시간(?:\s*이내)?";
const SEP_RATE: &str = r"(?:,\s*|\s+)";
const CAP_TAIL: &str = r"(?:[을를]\s*)?(?:초과하지\s*못한다|초과할\s*수\s*없다|초과하여\s*근로하게\s*해서는\s*아니\s*된다|초과하여\s*근로하게\s*할\s*수\s*없다|초과하지\s*아니할\s*것|이내로\s*한다|(?:으로|로)\s*한다)";

fn r_override() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        rx(&format!(
            r"({REF_UNIT}(?:(?:\s*(?:ㆍ|및|과|와)\s*|\s+){REF_UNIT})*)\s*(?:에도\s*불구하고|의\s*근로시간을\s*초과하여|의\s*근로시간을,)"
        ))
    })
}

#[derive(Clone, Debug)]
struct RuleRec {
    rule: String,
    kind: String, // "excl" | "cap" | "allow" | "ext"
    qty: Option<String>,
    act: Option<String>,
    scope: Option<Scope>,
    per: Option<Vec<(String, Option<i64>)>>,
    targets: Option<Vec<(i64, i64)>>,
    ex_ages: Option<Vec<(i64, Option<i64>)>>,
    ex_atoms: Option<Vec<String>>,
    replace: Option<bool>,
    cond: Option<String>,
    overrides: Option<Vec<(i64, i64)>>,
}

impl RuleRec {
    fn base(rule: &str, kind: &str) -> Self {
        Self {
            rule: rule.to_string(),
            kind: kind.to_string(),
            qty: None,
            act: None,
            scope: None,
            per: None,
            targets: None,
            ex_ages: None,
            ex_atoms: None,
            replace: None,
            cond: None,
            overrides: None,
        }
    }
}

/// re.split(r"\s*(?:와|과)\s+(?=\d+세|임신|산후)", s)
fn split_excl_parts(s: &str) -> Vec<&str> {
    static R_SEP: OnceLock<Regex> = OnceLock::new();
    static R_AHEAD: OnceLock<Regex> = OnceLock::new();
    let r_sep = R_SEP.get_or_init(|| rx(r"\s*(?:와|과)\s+"));
    let r_ahead = R_AHEAD.get_or_init(|| rx(r"^(?:\d+세|임신|산후)"));
    let mut parts = Vec::new();
    let mut last = 0;
    for m in r_sep.find_iter(s) {
        if r_ahead.is_match(&s[m.end()..]) {
            parts.push(&s[last..m.start()]);
            last = m.end();
        }
    }
    parts.push(&s[last..]);
    parts
}

fn rule_records(text: &str, art: i64, para: i64) -> Vec<RuleRec> {
    let mut out = rule_records_inner(text, art, para);
    let t = clean(text);
    let mut ov = BTreeSet::new();
    for m in r_override().captures_iter(&t) {
        for r in refs_in(&m[1], art) {
            ov.insert(r);
        }
    }
    if !ov.is_empty() {
        let ov_v: Vec<(i64, i64)> = ov.into_iter().collect();
        for r in &mut out {
            if r.kind == "allow" || r.kind == "ext" {
                r.overrides = Some(ov_v.clone());
            }
        }
    }
    out
}

fn rule_records_inner(text: &str, art: i64, para: i64) -> Vec<RuleRec> {
    static R_EXCL: OnceLock<Regex> = OnceLock::new();
    static R_EXCL_RNG: OnceLock<Regex> = OnceLock::new();
    static R_INLINE_EXCL: OnceLock<Regex> = OnceLock::new();
    static R_OT_ZERO: OnceLock<Regex> = OnceLock::new();
    static R_SINGLE: OnceLock<Regex> = OnceLock::new();
    static R_REGIME: OnceLock<Regex> = OnceLock::new();
    static R_REGIME_AVG1: OnceLock<Regex> = OnceLock::new();
    static R_REGIME_AVG2: OnceLock<Regex> = OnceLock::new();
    static R_59: OnceLock<Regex> = OnceLock::new();
    static R_59_BIZ: OnceLock<Regex> = OnceLock::new();
    static R_ADD: OnceLock<Regex> = OnceLock::new();
    static R_ADD_SUBJ: OnceLock<Regex> = OnceLock::new();
    static R_EXT_TARGET: OnceLock<Regex> = OnceLock::new();
    static R_EXT_OPEN: OnceLock<Regex> = OnceLock::new();
    static R_OT_SPLIT: OnceLock<Regex> = OnceLock::new();
    static R_CAP: OnceLock<Regex> = OnceLock::new();
    static R_OT_CAP: OnceLock<Regex> = OnceLock::new();
    static R_PRE_TIME: OnceLock<Regex> = OnceLock::new();
    static R_SUBJ: OnceLock<Regex> = OnceLock::new();
    static R_SUBJ_LEAD: OnceLock<Regex> = OnceLock::new();
    static R_OVER_CONTRACT: OnceLock<Regex> = OnceLock::new();
    static R_OR_SPLIT: OnceLock<Regex> = OnceLock::new();
    static R_PROV1: OnceLock<Regex> = OnceLock::new();
    static R_PROV2: OnceLock<Regex> = OnceLock::new();

    let t = clean(text);
    let mut out = Vec::new();
    let (main, prov) = match t.find("다만,") {
        Some(i) => (&t[..i], &t[i + "다만,".len()..]),
        None => (t.as_str(), ""),
    };

    // R-excl
    let r_excl = R_EXCL
        .get_or_init(|| rx(r"^(.+?)(?:은|는)\s*(.+?)에\s*대(?:하여|해서)는\s*적용하지\s*아니한다"));
    if let Some(m) = r_excl.captures(main) {
        if r_ref().is_match(&m[1]) && !m[1].contains("근로시간") {
            let mut ex_ages = Vec::new();
            let mut ex_atoms = BTreeSet::new();
            for ptxt in split_excl_parts(&m[2]) {
                let s1 = scope_of(ptxt);
                if s1.age != (0, None) {
                    ex_ages.push(s1.age);
                }
                for a in s1.atoms {
                    ex_atoms.insert(a);
                }
            }
            if !ex_ages.is_empty() || !ex_atoms.is_empty() {
                let r_rng = R_EXCL_RNG.get_or_init(|| rx(r"^제(\d+)항부터\s*제(\d+)항까지"));
                let tg = if let Some(rng) = r_rng.captures(&m[1]) {
                    let a: i64 = rng[1].parse().unwrap_or(0);
                    let b: i64 = rng[2].parse().unwrap_or(0);
                    (a..=b).map(|k| (art, k)).collect()
                } else {
                    refs_in(&m[1], art)
                };
                let mut rec = RuleRec::base("R-excl", "excl");
                rec.targets = Some(tg);
                rec.ex_ages = Some(ex_ages);
                rec.ex_atoms = Some(ex_atoms.into_iter().collect());
                out.push(rec);
            }
            return out;
        }
    }

    // R-inline-excl
    let r_inline =
        R_INLINE_EXCL.get_or_init(|| rx(r"대상\s*근로자의\s*범위\s*\(([^()]*?)는\s*제외한다\)"));
    if let Some(m) = r_inline.captures(text) {
        let s1 = scope_of(&m[1]);
        let mut rec = RuleRec::base("R-inline-excl", "excl");
        rec.targets = Some(vec![(art, para)]);
        rec.ex_ages = Some(if s1.age != (0, None) {
            vec![s1.age]
        } else {
            vec![]
        });
        rec.ex_atoms = Some(s1.atoms);
        out.push(rec);
        return out;
    }

    // R-ot-zero
    let r_ot_zero =
        R_OT_ZERO.get_or_init(|| rx(r"([^.,]*?)에게\s*시간외근로를\s*하게\s*하여서는\s*아니\s*되"));
    if let Some(m) = r_ot_zero.captures(main) {
        let mut rec = RuleRec::base("R-ot-zero", "cap");
        rec.qty = Some("over".into());
        rec.act = Some("근로시간".into());
        rec.scope = Some(scope_of(&m[1]));
        rec.per = Some(vec![("day".into(), Some(0)), ("week".into(), Some(0))]);
        out.push(rec);
        return out;
    }

    // R-single
    let r_single = R_SINGLE.get_or_init(|| {
        rx(r"^(1\s*주\s*간|1\s*일)의\s*근로시간은\s*휴게시간을\s*제외하고\s*(\d+)\s*시간을\s*초과할\s*수\s*없다")
    });
    if let Some(m) = r_single.captures(main) {
        let mut rec = RuleRec::base("R-single", "cap");
        rec.qty = Some("total".into());
        rec.act = Some("근로시간".into());
        rec.scope = Some(scope_of(""));
        let p = per_of(&m[1]).unwrap_or("week").to_string();
        let v: i64 = m[2].parse().unwrap_or(0) * 60;
        rec.per = Some(vec![(p, Some(v))]);
        out.push(rec);
        return out;
    }

    // R-regime
    let r_regime = R_REGIME.get_or_init(|| {
        rx(r"특정한\s*주의\s*근로시간은\s*(\d+)\s*시간을(?:,\s*특정한\s*날의\s*근로시간은\s*(\d+)\s*시간을)?\s*초과할\s*수\s*없다")
    });
    if let Some(m) = r_regime.captures(prov) {
        if main.contains("초과하여 근로하게 할 수 있다") {
            let mut per = vec![("week".into(), Some(m[1].parse::<i64>().unwrap_or(0) * 60))];
            if let Some(d) = m.get(2) {
                per.push((
                    "day".into(),
                    Some(d.as_str().parse::<i64>().unwrap_or(0) * 60),
                ));
            } else {
                per.push(("day".into(), None));
            }
            let mut rec = RuleRec::base("R-regime", "allow");
            rec.qty = Some("total".into());
            rec.act = Some("근로시간".into());
            rec.scope = Some(scope_of(""));
            rec.per = Some(per);
            out.push(rec);
            return out;
        }
    }

    // R-regime-avg
    let r_avg1 = R_REGIME_AVG1.get_or_init(|| rx(r"정산기간을\s*평균하여"));
    let r_avg2 = R_REGIME_AVG2.get_or_init(|| {
        rx(r"1\s*주\s*간에\s*제50조제1항의\s*근로시간을.*초과하여\s*근로하게\s*할\s*수\s*있다")
    });
    if r_avg1.is_match(main) && r_avg2.is_match(main) {
        let mut rec = RuleRec::base("R-regime-avg", "allow");
        rec.qty = Some("total".into());
        rec.act = Some("근로시간".into());
        rec.scope = Some(scope_of(""));
        rec.per = Some(vec![("week".into(), None), ("day".into(), None)]);
        out.push(rec);
        return out;
    }

    // R-59
    let r_59 = R_59.get_or_init(|| {
        rx(r"(제\d+조(?:의\d+)?제\d+항)에\s*따른\s*주\s*\d+\s*시간을\s*초과하여\s*연장근로를\s*하게\s*(?:하|할)")
    });
    if let Some(m) = r_59.captures(main) {
        let mut sc = scope_of("");
        let r_biz =
            R_59_BIZ.get_or_init(|| rx(r"다음\s*각\s*호의\s*어느\s*하나에\s*해당하는\s*사업"));
        if r_biz.is_match(main) {
            sc.atoms = vec![format!("제{}조제{}항 각 호 사업", art / 1000, para)];
        }
        let mut rec = RuleRec::base("R-59", "ext");
        rec.qty = Some("total".into());
        rec.act = Some("근로시간".into());
        rec.scope = Some(sc);
        rec.per = Some(vec![("week".into(), None), ("day".into(), None)]);
        rec.targets = Some(refs_in(&m[1], art));
        out.push(rec);
        return out;
    }

    // R-add
    let r_add = R_ADD.get_or_init(|| {
        rx(r"(제\d+항(?:(?:\s*(?:또는|및|과|와)\s*|\s+)제\d+항)*)\s*에\s*따라\s*연장된\s*근로시간에\s*더하여\s*(.+?)[을를]\s*초과하지\s*아니하는\s*범위에서\s*근로시간을\s*연장할\s*수\s*있다")
    });
    if let Some(m) = r_add.captures(main) {
        if let Some(r) = rates(&m[2]) {
            let r_subj = R_ADD_SUBJ.get_or_init(|| rx(r"^(.*?)(?:는|은)\s"));
            let subj = r_subj
                .captures(main)
                .map(|c| c[1].to_string())
                .unwrap_or_default();
            let mut rec = RuleRec::base("R-add", "ext");
            rec.qty = Some("total".into());
            rec.act = Some("근로시간".into());
            rec.scope = Some(scope_of(&subj));
            rec.per = Some(r);
            rec.targets = Some(refs_in(&m[1], art));
            out.push(rec);
            return out;
        }
    }

    // R-ext-target
    let r_ext_target = R_EXT_TARGET.get_or_init(|| {
        rx(&format!(
            r"({RATE_UNIT_DW}(?:{SEP_RATE}{RATE_UNIT_DW})*)\s*[을를]\s*(?:한도로|초과하지\s*아니하는\s*범위에서)\s*({ART_UNIT}(?:(?:\s*(?:및|과|와|또는)\s*|\s+){ART_UNIT})*)\s*의\s*근로시간을\s*연장할\s*수\s*있"
        ))
    });
    let mut found = false;
    for m in r_ext_target.captures_iter(main) {
        if let Some(mut r) = rates(&m[1]) {
            for p in PERIODS_DW {
                per_setdefault(&mut r, p, None);
            }
            let mut rec = RuleRec::base("R-ext-target", "ext");
            rec.qty = Some("total".into());
            rec.act = Some("근로시간".into());
            rec.scope = Some(scope_of(""));
            rec.per = Some(r);
            rec.targets = Some(refs_in(&m[2], art));
            out.push(rec);
            found = true;
        }
    }
    if found {
        return out;
    }

    // R-ext-open
    let r_ext_open = R_EXT_OPEN.get_or_init(|| {
        rx(&format!(
            r"({REF_UNIT}(?:(?:\s*(?:및|과|와|또는)\s*|\s+){REF_UNIT})*)\s*의\s*근로시간을\s*연장할\s*수\s*있다"
        ))
    });
    if let Some(m) = r_ext_open.captures(main) {
        if !r_rate().is_match(main) {
            let mut rec = RuleRec::base("R-ext-open", "ext");
            rec.qty = Some("total".into());
            rec.act = Some("근로시간".into());
            rec.scope = Some(scope_of(""));
            rec.per = Some(vec![("week".into(), None), ("day".into(), None)]);
            rec.targets = Some(refs_in(&m[1], art));
            out.push(rec);
            return out;
        }
    }

    // R-ot-split
    let r_ot_split = R_OT_SPLIT.get_or_init(|| {
        rx(r"(제\d+항)에도\s*불구하고\s*(.+?)에게\s*(.+?)의\s*범위에서,\s*그\s*밖의\s*선원에게는\s*(.+?)의\s*범위에서\s*시간외근로를\s*명할\s*수\s*있다")
    });
    if let Some(m) = r_ot_split.captures(main) {
        if let (Some(mut r1), Some(mut r2)) = (rates(&m[3]), rates(&m[4])) {
            let s1 = scope_of(&m[2]);
            let mut s2 = scope_of("");
            s2.ex_atoms = s1.atoms.clone();
            let tgs = refs_in(&m[1], art);
            for (sc, rr) in [(s1, &mut r1), (s2, &mut r2)] {
                for p in PERIODS_DW {
                    per_setdefault(rr, p, None);
                }
                let mut rec = RuleRec::base("R-ot-split", "ext");
                rec.qty = Some("total".into());
                rec.act = Some("근로시간".into());
                rec.scope = Some(sc);
                rec.per = Some(rr.clone());
                rec.targets = Some(tgs.clone());
                rec.replace = Some(true);
                out.push(rec);
            }
            return out;
        }
    }

    // R-cap / R-ot-cap (+ R-ext-self)
    let r_cap = R_CAP.get_or_init(|| {
        rx(&format!(
            r"({RATE_UNIT_CAP}(?:{SEP_RATE}{RATE_UNIT_CAP})*)\s*{CAP_TAIL}"
        ))
    });
    let r_ot_cap = R_OT_CAP.get_or_init(|| {
        rx(&format!(
            r"({RATE_UNIT_DWY}(?:{SEP_RATE}{RATE_UNIT_DWY})*)\s*[을를]\s*초과하는\s*시간외근로를\s*시키지\s*못한다"
        ))
    });
    let ot = r_ot_cap.captures(main);
    let m = r_cap.captures(main);
    let is_ot = ot.is_some();
    if let Some(mm) = ot.or(m) {
        let mut r = rates(&mm[1]);
        let m0 = mm.get(0).unwrap();
        let pre = &main[..m0.start()];
        let r_pre_time = R_PRE_TIME.get_or_init(|| rx(r"(?:근로|실습|작업)\s*시간은"));
        if r.is_some() && !(is_ot || r_pre_time.is_match(pre) || m0.as_str().contains("근로하게"))
        {
            r = None;
        }
        if let Some(r) = r {
            let r_subj = R_SUBJ.get_or_init(|| {
                rx(r"(.*?)(?:의\s*(?:근로|실습|현장실습\s*|작업)?시간은|에게는|에\s*대하여는)\s")
            });
            let r_lead_subj =
                R_SUBJ_LEAD.get_or_init(|| rx(r"^\s*(?:사용자|사업주|선박소유자)는\s*"));
            let subj0 = r_subj
                .captures(pre)
                .map(|c| c[1].to_string())
                .unwrap_or_else(|| pre.to_string());
            let subj = r_lead_subj.replace(&subj0, "").into_owned();
            let r_over_c = R_OVER_CONTRACT.get_or_init(|| rx(r"소정근로시간을\s*초과하여"));
            let qty = if r_over_c.is_match(&t) {
                "over_contract"
            } else if is_ot {
                "over"
            } else {
                "total"
            };
            let mut subjs: Vec<String> = vec![subj.clone()];
            if subj.contains(" 또는 ") {
                let r_or = R_OR_SPLIT.get_or_init(|| rx(r"\s+또는\s+"));
                let parts: Vec<String> = r_or.split(&subj).map(|x| x.to_string()).collect();
                let uniq: HashSet<String> = parts
                    .iter()
                    .map(|x| scope_json(&scope_of(x)).dumps())
                    .collect();
                if uniq.len() == parts.len() {
                    subjs = parts;
                }
            }
            let act_src = format!("{pre}{}", m0.as_str());
            let act = act_of(&act_src);
            for s0 in &subjs {
                let mut rec = RuleRec::base(if is_ot { "R-ot-cap" } else { "R-cap" }, "cap");
                rec.qty = Some(qty.into());
                rec.act = Some(act.into());
                rec.scope = Some(scope_of(s0));
                rec.per = Some(r.clone());
                out.push(rec);
            }
            let r_p1 = R_PROV1.get_or_init(|| {
                rx(&format!(
                    r"({RATE_UNIT_PROV}(?:{SEP_RATE}{RATE_UNIT_PROV})*)(?:\s*에서)?\s*(?:[을를]\s*한도로|이내에서)\s*(?:근로시간을\s*)?연장"
                ))
            });
            let r_p2 = R_PROV2.get_or_init(|| {
                rx(&format!(
                    r"({RATE_UNIT_PROV}(?:{SEP_RATE}{RATE_UNIT_PROV})*)\s*[을를]\s*한도로\s*근로시간을\s*연장"
                ))
            });
            if let Some(pm) = r_p1.captures(prov).or_else(|| r_p2.captures(prov)) {
                let mut rr: Vec<(String, Option<i64>)> = Vec::new();
                for x in r_rate().captures_iter(&pm[1]) {
                    if let Some(p) = per_of(&x[1]) {
                        let v = x[2].parse::<i64>().unwrap_or(0) * 60;
                        if let Some(slot) = rr.iter_mut().find(|(k, _)| k == p) {
                            slot.1 = Some(v);
                        } else {
                            rr.push((p.to_string(), Some(v)));
                        }
                    }
                }
                if !rr.is_empty() {
                    for p in PERIODS_DW {
                        per_setdefault(&mut rr, p, None);
                    }
                    for s0 in &subjs {
                        let mut rec = RuleRec::base("R-ext-self", "ext");
                        rec.qty = Some("total".into());
                        rec.act = Some(act.into());
                        rec.scope = Some(scope_of(s0));
                        rec.per = Some(rr.clone());
                        rec.targets = Some(vec![(art, para)]);
                        rec.cond = Some("합의".into());
                        out.push(rec);
                    }
                }
            }
            return out;
        }
    }
    out
}

// ---------------------------------------------------------------- 효력 기한 (#214)
fn r_expiry() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        rx(&format!(
            r"({ART_UNIT}(?:\s*(?:및|ㆍ|,)\s*{REF_UNIT})*)의?\s*개정규정은\s*(\d{{4}})년\s*(\d{{1,2}})월\s*(\d{{1,2}})일까지\s*(?:효력을\s*가진다|유효하다)"
        ))
    })
}
fn r_amend_date() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"<(?:개정|신설|전문개정)\s*([^>]*)>"))
}
fn r_ymd_dot() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"(\d{4})\s*\.\s*(\d{1,2})\s*\.\s*(\d{1,2})"))
}
fn r_exp_ref() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"제(\d+)조(?:의(\d+))?(?:제(\d+)항)?|제(\d+)항"))
}

fn xml_identity_score(bytes: &[u8], want_id: &str, want_name_norm: &str) -> u8 {
    const ID_TAGS: &[&str] = &[
        "법령ID",
        "자치법규ID",
        "행정규칙ID",
        "법령일련번호",
        "자치법규일련번호",
        "행정규칙일련번호",
    ];
    const NAME_TAGS: &[&str] = &[
        "법령명_한글",
        "법령명한글",
        "자치법규명",
        "행정규칙명",
        "법령명",
    ];
    const STOP_TAGS: &[&str] = &["조문", "부칙"];

    let mut reader = Reader::from_reader(bytes);
    {
        let cfg = reader.config_mut();
        // 0.42 는 텍스트를 엔티티 참조(<GeneralRef>)에서 쪼개므로 이벤트별 trim_text(true) 는
        // `&amp;` 앞뒤 공백을 지워 0.37 과 달라진다. 원문 덩어리를 복원한 뒤 아래에서 trim 한다.
        cfg.trim_text(false);
        // 0.42 기본은 고립된 `&` 에서 읽기를 멈춘다. 0.37 처럼 텍스트로 넘겨 unescape() 에서 걸러 한다.
        cfg.allow_dangling_amp = true;
    }
    let mut buf = Vec::new();
    let mut cur_kind: u8 = 0; // 1 = id, 2 = name
    let mut xml_ids: Vec<String> = Vec::new();
    let mut xml_names: Vec<String> = Vec::new();
    let mut text_run = TextRun::new();

    fn record_identity_text(
        cur_kind: u8,
        t: &str,
        xml_ids: &mut Vec<String>,
        xml_names: &mut Vec<String>,
    ) {
        let s = t.trim();
        if !s.is_empty() {
            if cur_kind == 1 {
                xml_ids.push(s.to_string());
            } else {
                xml_names.push(norm(s));
            }
        }
    }
    fn flush_identity_run(
        text_run: &mut TextRun,
        cur_kind: u8,
        xml_ids: &mut Vec<String>,
        xml_names: &mut Vec<String>,
    ) {
        let Some(raw) = text_run.take() else {
            return;
        };
        if cur_kind != 0 {
            if let Ok(t) = xmltext::unescape(&raw) {
                record_identity_text(cur_kind, &t, xml_ids, xml_names);
            }
        }
    }

    loop {
        let ev = match reader.read_event_into(&mut buf) {
            Ok(ev) => ev,
            Err(_) => {
                // 0.37 처럼 오류 직전까지 읽은 텍스트는 반영한다.
                flush_identity_run(&mut text_run, cur_kind, &mut xml_ids, &mut xml_names);
                break;
            }
        };
        if text_run.push_event(&ev) {
            buf.clear();
            continue;
        }
        // 마크업 경계: 직전 텍스트 덩어리(Text + GeneralRef)를 0.37 의 Event::Text 한 건처럼 처리한다.
        flush_identity_run(&mut text_run, cur_kind, &mut xml_ids, &mut xml_names);
        match ev {
            Event::Start(e) => {
                let n = e.name();
                if STOP_TAGS.contains(&n.as_ref()) {
                    break;
                } else if ID_TAGS.contains(&n.as_ref()) {
                    cur_kind = 1;
                } else if NAME_TAGS.contains(&n.as_ref()) {
                    cur_kind = 2;
                } else {
                    cur_kind = 0;
                }
            }
            Event::End(_) => cur_kind = 0,
            Event::CData(e) if cur_kind != 0 => {
                let t: &str = e.as_ref();
                record_identity_text(cur_kind, t, &mut xml_ids, &mut xml_names);
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }

    let id_ok = !want_id.is_empty()
        && xml_ids.iter().any(|x| {
            x == want_id
                || want_id
                    .strip_suffix(x.as_str())
                    .map_or(false, |p| p.ends_with('_') || p.ends_with(':'))
        });
    let name_ok = !want_name_norm.is_empty() && xml_names.iter().any(|x| x == want_name_norm);
    match (id_ok, name_ok) {
        (true, true) => 3,
        (true, false) => 2,
        (false, true) => 1,
        (false, false) => 0,
    }
}

fn resolve_xml_bytes(law: &Law, paths: &HashMap<String, Vec<String>>) -> Option<Vec<u8>> {
    let Some(cands) = paths.get(&law.file) else {
        return fs::read(&law.file).ok();
    };
    if cands.is_empty() {
        return fs::read(&law.file).ok();
    }
    if cands.len() == 1 {
        return fs::read(&cands[0]).ok();
    }
    let want_sha = law.sha256.trim();
    let want_id = law.id_str();
    let want_name = norm(&law.name);
    let mut best: Option<(u8, Vec<u8>)> = None;
    for p in cands {
        let Ok(bytes) = fs::read(p) else {
            continue;
        };
        if !want_sha.is_empty() {
            let digest: String = Sha256::digest(&bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            if digest.eq_ignore_ascii_case(want_sha) {
                return Some(bytes);
            }
        }
        let sc = xml_identity_score(&bytes, &want_id, &want_name);
        if best.as_ref().map_or(true, |(prev_sc, _)| sc > *prev_sc) {
            best = Some((sc, bytes));
        }
    }
    best.map(|(_, b)| b)
}

/// 달력에 없어 건너뛴 날짜의 종류별 횟수 (lean4#929 nb-2).
/// 정상 날짜만 있으면 모든 값이 0 이고 요약 줄에는 아무것도 붙지 않는다.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DateSkips {
    /// 부칙 효력 기한으로 읽었지만 없는 날짜인 만료일.
    expiry_dates: usize,
    /// 근로시간 규칙 스캔 대상 법령의 `<부칙공포일>` 중 8자리인데 달력에 없는 날짜 수.
    /// `<부칙단위>` 안의 만료 문구(`r_expiry`) 유무와 무관하게 부칙단위마다 집계하며,
    /// 근로시간 규칙이 없어 `expiries`를 호출하지 않는 법령은 세지 않는다 (#141 NB-1).
    promulgation_dates: usize,
    /// 만료 후보 `(조, 항)` 단위의 `<개정 ...>` 표지에서 읽은 없는 개정일 (단위당 1회 집계).
    amendment_dates: usize,
}

impl DateSkips {
    fn total(&self) -> usize {
        self.expiry_dates + self.promulgation_dates + self.amendment_dates
    }

    fn merge(&mut self, other: &DateSkips) {
        self.expiry_dates += other.expiry_dates;
        self.promulgation_dates += other.promulgation_dates;
        self.amendment_dates += other.amendment_dates;
    }
}

fn expiries(
    law: &Law,
    paths: &HashMap<String, Vec<String>>,
) -> (HashMap<(i64, i64), (String, String)>, DateSkips) {
    let mut out = HashMap::new();
    let mut skips = DateSkips::default();
    let Some(bytes) = resolve_xml_bytes(law, paths) else {
        return (out, skips);
    };
    let mut reader = Reader::from_reader(bytes.as_slice());
    {
        let cfg = reader.config_mut();
        cfg.trim_text(false);
        // 0.42 기본은 고립된 `&` 에서 읽기를 멈춘다. 0.37 처럼 텍스트로 넘겨 unescape() 에서 걸러 한다.
        cfg.allow_dangling_amp = true;
    }
    let mut buf = Vec::new();
    let mut in_buchik = 0usize;
    let mut in_prom = false;
    let mut prom = String::new();
    let mut texts: Vec<String> = Vec::new();
    let mut text_run = TextRun::new();

    fn flush_expiry_run(
        text_run: &mut TextRun,
        in_buchik: usize,
        in_prom: bool,
        prom: &mut String,
        texts: &mut Vec<String>,
    ) {
        let Some(raw) = text_run.take() else {
            return;
        };
        if in_buchik == 0 {
            return;
        }
        if let Ok(t) = xmltext::unescape(&raw) {
            if in_prom {
                prom.push_str(&t);
            }
            if !t.is_empty() {
                texts.push(t);
            }
        }
    }

    loop {
        let ev = match reader.read_event_into(&mut buf) {
            Ok(ev) => ev,
            Err(_) => {
                // 0.37 처럼 오류 직전까지 읽은 텍스트는 반영한다.
                flush_expiry_run(&mut text_run, in_buchik, in_prom, &mut prom, &mut texts);
                break;
            }
        };
        // 부칙 밖 텍스트는 쓰지 않는다. 안에서는 Text + GeneralRef 를 마크업 경계까지 모은다.
        if in_buchik > 0 && text_run.push_event(&ev) {
            buf.clear();
            continue;
        }
        // 마크업 경계: 직전 텍스트 덩어리(Text + GeneralRef)를 0.37 의 Event::Text 한 건처럼 처리한다.
        flush_expiry_run(&mut text_run, in_buchik, in_prom, &mut prom, &mut texts);
        match ev {
            Event::Start(e) => {
                let name = e.name();
                if name.as_ref() == "부칙단위" {
                    in_buchik += 1;
                    if in_buchik == 1 {
                        prom.clear();
                        texts.clear();
                    }
                } else if in_buchik > 0 && name.as_ref() == "부칙공포일" {
                    in_prom = true;
                }
            }
            Event::End(e) => {
                let name = e.name();
                if name.as_ref() == "부칙공포일" {
                    in_prom = false;
                } else if name.as_ref() == "부칙단위" && in_buchik > 0 {
                    in_buchik -= 1;
                    if in_buchik == 0 {
                        let prom_d: String = prom.chars().filter(|c| c.is_ascii_digit()).collect();
                        // 없는 공포일은 재개정 비교 기준으로 쓰지 않으며, 스캔된 법령의 부칙단위마다
                        // 만료 문구 유무와 무관하게 8자리 무효 공포일을 집계한다 (lean4#929, #141 NB-1).
                        if prom_d.len() == 8 && !valid_ymd8(&prom_d) {
                            skips.promulgation_dates += 1;
                        }
                        let prom_d = if valid_ymd8(&prom_d) {
                            prom_d
                        } else {
                            String::new()
                        };
                        let joined = texts.join(" ");
                        let txt = r_ws().replace_all(&joined, " ");
                        for m in r_expiry().captures_iter(&txt) {
                            let start = m.get(0).unwrap().start();
                            let pre_40: String = txt[..start]
                                .chars()
                                .rev()
                                .take(40)
                                .collect::<Vec<_>>()
                                .into_iter()
                                .rev()
                                .collect();
                            if pre_40.contains('」') {
                                continue;
                            }
                            let y = &m[2];
                            let mo: u32 = m[3].parse().unwrap_or(0);
                            let d: u32 = m[4].parse().unwrap_or(0);
                            // 없는 날짜(예: 2026년 13월 1일)를 만료일로 굳히면
                            // 문자열 비교로 만료가 침묵 판정된다 (lean4#929).
                            if !valid_date(y.parse().unwrap_or(0), mo as i64, d as i64) {
                                skips.expiry_dates += 1;
                                continue;
                            }
                            let date = format!("{y}{mo:02}{d:02}");
                            let g1 = &m[1];
                            let mut cur_art: Option<i64> = None;
                            for r in r_exp_ref().captures_iter(g1) {
                                let r0 = r.get(0).unwrap();
                                if let Some(a1) = r.get(1) {
                                    let a: i64 = a1.as_str().parse().unwrap_or(0) * 1000
                                        + r.get(2)
                                            .and_then(|x| x.as_str().parse::<i64>().ok())
                                            .unwrap_or(0);
                                    let p: i64 =
                                        r.get(3).and_then(|x| x.as_str().parse().ok()).unwrap_or(0);
                                    cur_art = Some(a);
                                    out.insert((a, p), (date.clone(), prom_d.clone()));
                                } else if let (Some(ca), Some(p)) = (cur_art, r.get(4)) {
                                    if g1[..r0.start()].ends_with("및 ") {
                                        let pv: i64 = p.as_str().parse().unwrap_or(0);
                                        out.insert((ca, pv), (date.clone(), prom_d.clone()));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Event::CData(e) if in_buchik > 0 => {
                let s: &str = e.as_ref();
                if in_prom {
                    prom.push_str(s);
                }
                if !s.is_empty() {
                    texts.push(s.to_string());
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    (out, skips)
}

fn para_text(law: &Law, code: i64, para: i64) -> String {
    for a in &law.articles {
        if a.code == code {
            if para == 0 {
                return a.text.clone();
            }
            for p in &a.paras {
                if p.no == para {
                    return p.text.clone();
                }
            }
        }
    }
    String::new()
}

fn reamended_after_counted(text: &str, prom: &str, skips: &mut DateSkips) -> bool {
    if !valid_ymd8(prom) {
        return false;
    }
    let mut hit = false;
    for m in r_amend_date().captures_iter(text) {
        for d in r_ymd_dot().captures_iter(&m[1]) {
            let y = &d[1];
            let mo: u32 = d[2].parse().unwrap_or(0);
            let dd: u32 = d[3].parse().unwrap_or(0);
            // 없는 개정일(예: 2026. 13. 1.)이 공포일 뒤로 읽혀 만료를
            // 침묵으로 지우면 안 된다 (lean4#929). 같은 표지 안의 유효 날짜
            // 순서에 따라 건너뜀 횟수가 달라지지 않도록 끝까지 훑는다 (verify#135 nb-2).
            if !valid_date(y.parse().unwrap_or(0), mo as i64, dd as i64) {
                skips.amendment_dates += 1;
                continue;
            }
            let ds = format!("{y}{mo:02}{dd:02}");
            if ds.as_str() > prom {
                hit = true;
            }
        }
    }
    hit
}

// ---------------------------------------------------------------- 스캔 · 체계 · 합성 · 분류
#[derive(Clone, Debug)]
struct Rec {
    id: usize,
    rule_rec: RuleRec,
    law: Value,
    law_key: String,
    law_name: String,
    kind_law: String,
    art: i64,
    para: i64,
    item: i64,
    expired: Option<String>,
    seq: usize,
}

#[derive(Clone, Debug)]
struct FailRec {
    law: Value,
    law_name: String,
    art: i64,
    para: i64,
    item: i64,
    text: String,
}

#[derive(Clone, Debug)]
struct Allow {
    aid: usize,
    src: usize,
    chain: Vec<usize>,
    law: Value,
    law_key: String,
    level: i64,
    act: String,
    period: String,
    qty: String,
    base: i64,
    exts: Vec<Option<i64>>,
    scope: Scope,
}

#[derive(Clone, Debug)]
struct Pair {
    cap: usize,
    aid: usize,
    period: String,
    cap_limit: i64,
    allow_limit: Option<i64>,
    verdict: String,
    witness: Option<Witness>,
    hours: Option<i64>,
    grade: Option<String>,
}

fn norm(s: &str) -> String {
    s.split_whitespace().collect()
}

fn parent_names(name: &str) -> Vec<String> {
    let n = norm(name);
    let mut out = Vec::new();
    if let Some(stem) = n.strip_suffix("시행령") {
        out.push(stem.to_string());
    }
    if let Some(stem) = n.strip_suffix("조례시행규칙") {
        out.push(format!("{stem}조례"));
    }
    if let Some(stem) = n.strip_suffix("시행규칙") {
        out.push(format!("{stem}시행령"));
        out.push(stem.to_string());
    }
    out
}

/// 생산자(`klaw-xml::kdocs::level_of`)와 같은 폴백 계산 (#20).
/// 입력에 생산자 `level` 이 있으면 그 값을 쓰고, 없을 때만 이 계산으로 구한다.
fn level_of(kind: &str, name: &str) -> i64 {
    let kd = kind.trim();
    if name == "대한민국헌법" || kd == "헌법" {
        return 0;
    }
    let cs: Vec<char> = kd.chars().collect();
    if cs.len() == 5 && cs[0] == 'C' && cs[1..].iter().all(|&c| klaw_xml::py::is_decimal(c)) {
        return if kd == "C0001" { 5 } else { 6 };
    }
    if matches!(
        kd,
        "학칙" | "학교규정" | "학교규칙" | "규정" | "내규" | "세칙" | "요령"
    ) || kd.starts_with("학교")
        || kd.contains("공단")
        || kd.contains("공공기관")
    {
        return 4;
    }
    const LEVELS: &[(&str, i64)] = &[
        ("중앙선거관리위원회규칙", 3),
        ("헌법재판소규칙", 3),
        ("대법원규칙", 3),
        ("감사원규칙", 3),
        ("대통령령", 2),
        ("국회규칙", 3),
        ("총리령", 3),
        ("헌법", 0),
        ("법률", 1),
        ("부령", 3),
        ("훈령", 4),
        ("예규", 4),
        ("고시", 4),
        ("공고", 4),
        ("지침", 4),
        ("조례", 5),
        ("규칙", 6),
    ];
    for &(k, v) in LEVELS {
        if kd == k {
            return v;
        }
    }
    for &(k, v) in LEVELS {
        if kd.contains(k) {
            return v;
        }
    }
    let n = name.trim();
    if n.ends_with("시행령") {
        2
    } else if n.ends_with("시행규칙") {
        3
    } else if n.ends_with("조례") {
        5
    } else if n.ends_with("법") || n.ends_with("법률") {
        1
    } else {
        4
    }
}

/// 법령 위계: 생산자 `level` 이 있으면 그대로, 없으면 생산자 계산 폴백 (#20).
fn law_level(l: &Law) -> i64 {
    l.level.unwrap_or_else(|| level_of(&l.kind, &l.name))
}

fn scan(
    laws: &[Law],
    date: &str,
    paths: &HashMap<String, Vec<String>>,
) -> (Vec<Rec>, usize, Vec<FailRec>, DateSkips) {
    let mut recs = Vec::new();
    let mut units_n = 0usize;
    let mut fails = Vec::new();
    let mut skips = DateSkips::default();
    for l in laws {
        if l.is_context() {
            continue;
        }
        let mut mine: Vec<(i64, i64, i64, usize, RuleRec)> = Vec::new();
        for (art, para, item, text) in units(l) {
            if !r_prefilter().is_match(&text) {
                continue;
            }
            if item == 0
                && para == 0
                && l.articles
                    .iter()
                    .any(|a| a.code == art && !a.paras.is_empty())
            {
                continue;
            }
            let body = clean(&text);
            let is_unit = r_hours_unit().is_match(&body) && r_hours_topic().is_match(&body);
            let rs = rule_records(&text, art, para);
            if is_unit {
                units_n += 1;
                if rs.is_empty() {
                    fails.push(FailRec {
                        law: l.id.clone(),
                        law_name: l.name.clone(),
                        art,
                        para,
                        item,
                        text: body.chars().take(200).collect(),
                    });
                }
            }
            for (k, r) in rs.into_iter().enumerate() {
                mine.push((art, para, item, k, r));
            }
        }
        if !mine.iter().any(|(_, _, _, _, r)| r.kind != "excl") {
            continue;
        }
        let (exp, law_skips) = expiries(l, paths);
        skips.merge(&law_skips);
        let lk = l.id_str();
        let valid_base = valid_ymd8(date);
        // 한 `(조, 항)` 에서 본문 상한·단서 연장 등 여러 규칙이 뽑혀도 같은 문단의
        // `<개정 ...>` 표지는 단위당 한 번만 판정·집계한다 (verify#135 nb-2).
        let mut reamended_cache: HashMap<(i64, i64), bool> = HashMap::new();
        for (art, para, item, k, r) in mine {
            let ex = if r.kind == "excl" {
                None
            } else {
                exp.get(&(art, para)).or_else(|| exp.get(&(art, 0)))
            };
            let expired = if let Some((edate, prom)) = ex {
                // 기준일 자체가 없는 달력 날짜면 kdeleg::after_date 와 대칭으로
                // 만료 비교를 하지 않는다 (verify#135 nb-3).
                if valid_base && edate.as_str() < date {
                    let reamended = *reamended_cache.entry((art, para)).or_insert_with(|| {
                        reamended_after_counted(&para_text(l, art, para), prom, &mut skips)
                    });
                    if !reamended {
                        Some(edate.clone())
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };
            recs.push(Rec {
                id: 0,
                rule_rec: r,
                law: l.id.clone(),
                law_key: lk.clone(),
                law_name: l.name.clone(),
                kind_law: l.kind.clone(),
                art,
                para,
                item,
                expired,
                seq: k,
            });
        }
    }
    for (i, r) in recs.iter_mut().enumerate() {
        r.id = i;
    }
    (recs, units_n, fails, skips)
}

fn families(laws: &[Law], recs: &[Rec]) -> HashMap<String, String> {
    static R_QUOTE: OnceLock<Regex> = OnceLock::new();
    let r_quote = R_QUOTE.get_or_init(|| rx(r"「([^」]+)」"));
    let mut by_name: HashMap<String, String> = HashMap::new();
    let mut by_name_non_ctx: HashSet<String> = HashSet::new();
    let mut parent: HashMap<String, String> = HashMap::new();
    for l in laws {
        let id = l.id_str();
        let k = norm(&l.name);
        if !l.is_context() {
            by_name_non_ctx.insert(k.clone());
            by_name.insert(k, id.clone());
        } else if !by_name_non_ctx.contains(&k) {
            by_name.insert(k, id.clone());
        }
        parent.insert(id.clone(), id);
    }
    fn find(parent: &mut HashMap<String, String>, mut x: String) -> String {
        while parent[&x] != x {
            let gp = parent[&parent[&x]].clone();
            parent.insert(x.clone(), gp.clone());
            x = gp;
        }
        x
    }
    let has: HashSet<String> = recs.iter().map(|r| r.law_key.clone()).collect();
    for l in laws {
        let lid = l.id_str();
        for pn in parent_names(&l.name) {
            if let Some(pid) = by_name.get(&pn).cloned() {
                let ra = find(&mut parent, lid.clone());
                let rb = find(&mut parent, pid);
                parent.insert(ra, rb);
            }
        }
        if !has.contains(&lid) {
            continue;
        }
        let rec_arts: HashSet<i64> = recs
            .iter()
            .filter(|r| r.law_key == lid)
            .map(|r| r.art)
            .collect();
        for (a, _p, _i, t) in units(l) {
            if a == 2000 || rec_arts.contains(&a) {
                for m in r_quote.captures_iter(&t) {
                    let n = norm(&m[1]);
                    if let Some(tid) = by_name.get(&n).cloned() {
                        if has.contains(&tid) {
                            let ra = find(&mut parent, lid.clone());
                            let rb = find(&mut parent, tid);
                            parent.insert(ra, rb);
                        }
                    }
                }
            }
        }
    }
    let mut out = HashMap::new();
    for l in laws {
        let id = l.id_str();
        let root = find(&mut parent, id.clone());
        out.insert(id, root);
    }
    out
}

fn compose(recs: &[Rec], levels: &HashMap<String, i64>) -> (Vec<Allow>, Vec<usize>) {
    let caps: Vec<usize> = recs
        .iter()
        .filter(|r| r.rule_rec.kind == "cap")
        .map(|r| r.id)
        .collect();
    let excl: Vec<&Rec> = recs.iter().filter(|r| r.rule_rec.kind == "excl").collect();
    let mut allows: Vec<Allow> = Vec::new();

    let excluded_scope = |rec: &Rec, scope: &Scope| -> Scope {
        let mut s = scope.clone();
        for x in &excl {
            if x.law_key == rec.law_key {
                let hit = x
                    .rule_rec
                    .targets
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .any(|&(c, p)| c == rec.art && (p == 0 || p == rec.para));
                if hit {
                    if let Some(ea) = &x.rule_rec.ex_ages {
                        s.ex_ages.extend(ea.iter().copied());
                        s.ex_ages.sort_by_key(age_key);
                        s.ex_ages.dedup();
                    }
                    if let Some(eat) = &x.rule_rec.ex_atoms {
                        let set: BTreeSet<String> =
                            s.ex_atoms.iter().chain(eat.iter()).cloned().collect();
                        s.ex_atoms = set.into_iter().collect();
                    }
                }
            }
        }
        s
    };

    // 1) 제도 허용
    for r in recs {
        if r.rule_rec.kind == "allow" {
            if let Some(per_list) = &r.rule_rec.per {
                for (per, v) in per_list {
                    let sc = r.rule_rec.scope.as_ref().unwrap();
                    allows.push(Allow {
                        aid: 0,
                        src: r.id,
                        chain: vec![r.id],
                        law: r.law.clone(),
                        law_key: r.law_key.clone(),
                        level: levels[&r.law_key],
                        act: r.rule_rec.act.clone().unwrap_or_default(),
                        period: per.clone(),
                        qty: "total".into(),
                        base: v.unwrap_or(0),
                        exts: if v.is_some() { vec![] } else { vec![None] },
                        scope: excluded_scope(r, sc),
                    });
                }
            }
        }
    }

    // 2) 연장
    let ext: Vec<&Rec> = recs.iter().filter(|r| r.rule_rec.kind == "ext").collect();
    let mut done: HashSet<(usize, Vec<usize>, String)> = HashSet::new();
    for _ in 0..4 {
        let mut new_a: Vec<Allow> = Vec::new();
        for e in &ext {
            let e_per = e.rule_rec.per.as_deref().unwrap_or(&[]);
            let e_scope = e.rule_rec.scope.as_ref().unwrap();
            for &(code, para) in e.rule_rec.targets.as_deref().unwrap_or(&[]) {
                for t in recs.iter().filter(|r| {
                    r.law_key == e.law_key && r.art == code && (para == 0 || r.para == para)
                }) {
                    if t.id == e.id {
                        continue;
                    }
                    struct Base {
                        chain: Vec<usize>,
                        period: String,
                        base: i64,
                        exts: Vec<Option<i64>>,
                        scope: Scope,
                        act: String,
                    }
                    let mut bases: Vec<Base> = Vec::new();
                    if t.rule_rec.kind == "cap" && t.rule_rec.qty.as_deref() == Some("total") {
                        for (per, v) in t.rule_rec.per.as_deref().unwrap_or(&[]) {
                            bases.push(Base {
                                chain: vec![t.id],
                                period: per.clone(),
                                base: v.unwrap_or(0),
                                exts: vec![],
                                scope: t.rule_rec.scope.clone().unwrap(),
                                act: t.rule_rec.act.clone().unwrap_or_default(),
                            });
                        }
                    } else if t.rule_rec.kind == "allow" || t.rule_rec.kind == "ext" {
                        for a in &allows {
                            if a.src == t.id {
                                bases.push(Base {
                                    chain: a.chain.clone(),
                                    period: a.period.clone(),
                                    base: a.base,
                                    exts: a.exts.clone(),
                                    scope: a.scope.clone(),
                                    act: a.act.clone(),
                                });
                            }
                        }
                    }
                    for b in bases {
                        let Some(v) = per_get(e_per, &b.period) else {
                            continue;
                        };
                        let key = (e.id, b.chain.clone(), b.period.clone());
                        if !done.insert(key) {
                            continue;
                        }
                        let mut scope = excluded_scope(e, &meet(&b.scope, e_scope));
                        let b_ex = Scope {
                            age: (0, None),
                            atoms: vec![],
                            ex_ages: b.scope.ex_ages.clone(),
                            ex_atoms: b.scope.ex_atoms.clone(),
                        };
                        scope = meet(&scope, &b_ex);
                        let mut exts = b.exts;
                        exts.push(v);
                        let mut chain = b.chain;
                        chain.push(e.id);
                        new_a.push(Allow {
                            aid: 0,
                            src: e.id,
                            chain,
                            law: e.law.clone(),
                            law_key: e.law_key.clone(),
                            level: levels[&e.law_key],
                            act: b.act,
                            period: b.period,
                            qty: "total".into(),
                            base: b.base,
                            exts,
                            scope,
                        });
                    }
                }
            }
        }
        if new_a.is_empty() {
            break;
        }
        allows.extend(new_a);
    }

    // 시간외 양
    let n_orig = allows.len();
    for i in 0..n_orig {
        if recs[allows[i].chain[0]].rule_rec.kind == "cap" && allows[i].chain.len() > 1 {
            let mut oa = allows[i].clone();
            oa.qty = "over".into();
            oa.base = 0;
            allows.push(oa);
        }
    }
    for (i, a) in allows.iter_mut().enumerate() {
        a.aid = i;
    }
    (allows, caps)
}

fn allow_limit(a: &Allow) -> Option<i64> {
    if a.exts.iter().any(|x| x.is_none()) {
        return None;
    }
    Some(a.base + a.exts.iter().filter_map(|&x| x).sum::<i64>())
}

fn delegates(cap_rec: &Rec, laws_by_id: &HashMap<String, &Law>, allow_law: &str) -> bool {
    static R_DEL: OnceLock<Regex> = OnceLock::new();
    let r_del = R_DEL.get_or_init(|| {
        rx(r#"법\s*제(\d+)조(?:의(\d+))?에서\s*["“]([^"”]*(?:으로|로)\s*정하는[^"”]*)["”]"#)
    });
    let l = laws_by_id[&cap_rec.law_key];
    let mut t = para_text(l, cap_rec.art, cap_rec.para);
    if t.is_empty() {
        if let Some(a) = l.articles.iter().find(|a| a.code == cap_rec.art) {
            t = a.text.clone();
        }
    }
    let Some(m) = r_del.captures(&t) else {
        return false;
    };
    let Some(up) = laws_by_id.get(allow_law) else {
        return false;
    };
    let code = m[1].parse::<i64>().unwrap_or(0) * 1000
        + m.get(2)
            .and_then(|x| x.as_str().parse::<i64>().ok())
            .unwrap_or(0);
    let Some(src) = up.articles.iter().find(|a| a.code == code) else {
        return false;
    };
    let p_joined: String = src
        .paras
        .iter()
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let whole: String = format!("{}{p_joined}", src.text)
        .chars()
        .filter(|&c| !is_space(c))
        .collect();
    let key: String = m[3].chars().filter(|&c| !is_space(c)).collect();
    whole.contains(&key)
}

fn classify(
    recs: &[Rec],
    allows: &[Allow],
    caps: &[usize],
    fam: &HashMap<String, String>,
    levels: &HashMap<String, i64>,
    laws_by_id: &HashMap<String, &Law>,
) -> Vec<Pair> {
    let mut pairs = Vec::new();
    for &cid in caps {
        let c = &recs[cid];
        if c.expired.is_some() {
            continue;
        }
        let c_scope = c.rule_rec.scope.as_ref().unwrap();
        let c_act = c.rule_rec.act.as_deref().unwrap_or("");
        let c_qty = c.rule_rec.qty.as_deref().unwrap_or("");
        for (per, cl_opt) in c.rule_rec.per.as_deref().unwrap_or(&[]) {
            let cl = cl_opt.unwrap_or(0);
            for a in allows {
                if a.chain.iter().any(|&x| recs[x].expired.is_some()) {
                    continue;
                }
                if fam[&a.law_key] != fam[&c.law_key]
                    || a.act != c_act
                    || &a.period != per
                    || a.qty != c_qty
                {
                    continue;
                }
                if a.chain.contains(&c.id) {
                    continue;
                }
                if a.chain.iter().any(|&x| {
                    recs[x].law_key == c.law_key && recs[x].art == c.art && recs[x].para == c.para
                }) {
                    continue;
                }
                if a.chain.iter().any(|&x| {
                    recs[x]
                        .rule_rec
                        .overrides
                        .as_deref()
                        .unwrap_or(&[])
                        .iter()
                        .any(|&(oa, op)| oa == c.art && (op == c.para || op == 0))
                }) {
                    continue;
                }
                let l_lim = allow_limit(a);
                if scope_disj(&a.scope, c_scope) {
                    pairs.push(Pair {
                        cap: c.id,
                        aid: a.aid,
                        period: per.clone(),
                        cap_limit: cl,
                        allow_limit: l_lim,
                        verdict: "disj".into(),
                        witness: None,
                        hours: None,
                        grade: None,
                    });
                    continue;
                }
                if let Some(lv) = l_lim {
                    if lv <= cl {
                        pairs.push(Pair {
                            cap: c.id,
                            aid: a.aid,
                            period: per.clone(),
                            cap_limit: cl,
                            allow_limit: l_lim,
                            verdict: "le".into(),
                            witness: None,
                            hours: None,
                            grade: None,
                        });
                        continue;
                    }
                }
                let Some(w) = witness(&a.scope, c_scope) else {
                    pairs.push(Pair {
                        cap: c.id,
                        aid: a.aid,
                        period: per.clone(),
                        cap_limit: cl,
                        allow_limit: l_lim,
                        verdict: "nowit".into(),
                        witness: None,
                        hours: None,
                        grade: None,
                    });
                    continue;
                };
                let (la, lc) = (a.level, levels[&c.law_key]);
                let v = if lc < la {
                    "superior"
                } else if lc > la {
                    if delegates(c, laws_by_id, &a.law_key) {
                        "delegated"
                    } else {
                        "open"
                    }
                } else if scope_sub(c_scope, &a.scope) {
                    "specialis"
                } else {
                    let has_anc = allows.iter().any(|x| {
                        x.aid != a.aid
                            && &x.period == per
                            && x.qty == a.qty
                            && x.chain.len() < a.chain.len()
                            && a.chain.starts_with(&x.chain)
                            && scope_sub(c_scope, &x.scope)
                            && allow_limit(x).map_or(true, |xl| xl > cl)
                    });
                    if has_anc {
                        "inherit"
                    } else {
                        "open"
                    }
                };
                let grade = match v {
                    "open" | "inherit" => Some("C".into()),
                    _ => None,
                };
                pairs.push(Pair {
                    cap: c.id,
                    aid: a.aid,
                    period: per.clone(),
                    cap_limit: cl,
                    allow_limit: l_lim,
                    verdict: v.into(),
                    witness: Some(w),
                    hours: Some(cl + 1),
                    grade,
                });
            }
        }
    }
    pairs
}

// ---------------------------------------------------------------- JSON (sort_keys=True)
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

fn opt_i64_j(v: Option<i64>) -> J {
    match v {
        Some(x) => J::I(x),
        None => J::Null,
    }
}

fn age_iv_j(iv: (i64, Option<i64>)) -> J {
    J::Arr(vec![J::I(iv.0), opt_i64_j(iv.1)])
}

fn scope_json(s: &Scope) -> J {
    J::Obj(vec![
        ("age", age_iv_j(s.age)),
        (
            "atoms",
            J::Arr(s.atoms.iter().map(|x| J::Str(x.clone())).collect()),
        ),
        (
            "exAges",
            J::Arr(s.ex_ages.iter().map(|&e| age_iv_j(e)).collect()),
        ),
        (
            "exAtoms",
            J::Arr(s.ex_atoms.iter().map(|x| J::Str(x.clone())).collect()),
        ),
    ])
}

fn sorted_obj(mut pairs: Vec<(&'static str, J)>) -> J {
    pairs.sort_by(|a, b| a.0.cmp(b.0));
    J::Obj(pairs)
}

fn per_key_static(k: &str) -> &'static str {
    match k {
        "day" => "day",
        "week" => "week",
        "year" => "year",
        _ => "day",
    }
}

fn rec_json(r: &Rec) -> J {
    let rr = &r.rule_rec;
    let mut fs: Vec<(&'static str, J)> = vec![
        ("art", J::I(r.art)),
        (
            "expired",
            match &r.expired {
                Some(s) => J::Str(s.clone()),
                None => J::Null,
            },
        ),
        ("id", J::I(r.id as i64)),
        ("item", J::I(r.item)),
        ("kind", J::Str(rr.kind.clone())),
        ("kind_law", J::Str(r.kind_law.clone())),
        ("law", val_to_j(&r.law)),
        ("law_name", J::Str(r.law_name.clone())),
        ("para", J::I(r.para)),
        ("rule", J::Str(rr.rule.clone())),
        ("seq", J::I(r.seq as i64)),
    ];
    if let Some(v) = &rr.act {
        fs.push(("act", J::Str(v.clone())));
    }
    if let Some(v) = &rr.cond {
        fs.push(("cond", J::Str(v.clone())));
    }
    if let Some(v) = &rr.ex_ages {
        fs.push(("exAges", J::Arr(v.iter().map(|&e| age_iv_j(e)).collect())));
    }
    if let Some(v) = &rr.ex_atoms {
        fs.push((
            "exAtoms",
            J::Arr(v.iter().map(|x| J::Str(x.clone())).collect()),
        ));
    }
    if let Some(v) = &rr.overrides {
        fs.push((
            "overrides",
            J::Arr(
                v.iter()
                    .map(|&(a, p)| J::Arr(vec![J::I(a), J::I(p)]))
                    .collect(),
            ),
        ));
    }
    if let Some(v) = &rr.per {
        let pv: Vec<(&'static str, J)> = v
            .iter()
            .map(|(k, x)| (per_key_static(k), opt_i64_j(*x)))
            .collect();
        fs.push(("per", sorted_obj(pv)));
    }
    if let Some(v) = &rr.qty {
        fs.push(("qty", J::Str(v.clone())));
    }
    if let Some(v) = rr.replace {
        fs.push(("replace", J::Bool(v)));
    }
    if let Some(v) = &rr.scope {
        fs.push(("scope", scope_json(v)));
    }
    if let Some(v) = &rr.targets {
        fs.push((
            "targets",
            J::Arr(
                v.iter()
                    .map(|&(a, p)| J::Arr(vec![J::I(a), J::I(p)]))
                    .collect(),
            ),
        ));
    }
    sorted_obj(fs)
}

fn allow_json(a: &Allow) -> J {
    sorted_obj(vec![
        ("act", J::Str(a.act.clone())),
        ("aid", J::I(a.aid as i64)),
        ("base", J::I(a.base)),
        (
            "chain",
            J::Arr(a.chain.iter().map(|&x| J::I(x as i64)).collect()),
        ),
        (
            "exts",
            J::Arr(a.exts.iter().map(|&x| opt_i64_j(x)).collect()),
        ),
        ("law", val_to_j(&a.law)),
        ("level", J::I(a.level)),
        ("period", J::Str(a.period.clone())),
        ("qty", J::Str(a.qty.clone())),
        ("scope", scope_json(&a.scope)),
        ("src", J::I(a.src as i64)),
    ])
}

fn pair_json(p: &Pair) -> J {
    let mut fs = vec![
        ("aid", J::I(p.aid as i64)),
        ("allow_limit", opt_i64_j(p.allow_limit)),
        ("cap", J::I(p.cap as i64)),
        ("cap_limit", J::I(p.cap_limit)),
        ("period", J::Str(p.period.clone())),
        ("verdict", J::Str(p.verdict.clone())),
    ];
    if let Some(g) = &p.grade {
        fs.push(("grade", J::Str(g.clone())));
    }
    if let Some(h) = p.hours {
        fs.push(("hours", J::I(h)));
    }
    if let Some(w) = &p.witness {
        fs.push((
            "witness",
            sorted_obj(vec![
                ("age", J::I(w.age)),
                (
                    "atoms",
                    J::Arr(w.atoms.iter().map(|x| J::Str(x.clone())).collect()),
                ),
            ]),
        ));
    }
    sorted_obj(fs)
}

fn fail_json(f: &FailRec) -> J {
    sorted_obj(vec![
        ("art", J::I(f.art)),
        ("item", J::I(f.item)),
        ("law", val_to_j(&f.law)),
        ("law_name", J::Str(f.law_name.clone())),
        ("para", J::I(f.para)),
        ("text", J::Str(f.text.clone())),
    ])
}

// ---------------------------------------------------------------- Lean
fn scope_lean(s: &Scope, atom_id: &BTreeMap<String, usize>) -> String {
    let hi = match s.age.1 {
        Some(h) => format!("some {h}"),
        None => "none".to_string(),
    };
    let ex: Vec<String> = s
        .ex_ages
        .iter()
        .map(|&(lo, h)| match h {
            Some(v) => format!("⟨{lo}, some {v}⟩"),
            None => format!("⟨{lo}, none⟩"),
        })
        .collect();
    let atoms: Vec<String> = s.atoms.iter().map(|x| atom_id[x].to_string()).collect();
    let ex_atoms: Vec<String> = s.ex_atoms.iter().map(|x| atom_id[x].to_string()).collect();
    format!(
        "⟨⟨{}, {hi}⟩, [{}], [{}], [{}]⟩",
        s.age.0,
        atoms.join(", "),
        ex.join(", "),
        ex_atoms.join(", ")
    )
}

fn emit(
    recs: &[Rec],
    allows: &[Allow],
    caps: &[usize],
    pairs: &[Pair],
    out: &Path,
) -> Result<Vec<String>, String> {
    let hpath = out.join("lean").join("KLawC").join("HoursChecks.lean");
    if pairs.is_empty() {
        crate::lean::remove_stale_lean_file_checked(&hpath);
        return Ok(vec![]);
    }
    let mut atom_set = BTreeSet::new();
    for a in allows {
        for x in a.scope.atoms.iter().chain(a.scope.ex_atoms.iter()) {
            atom_set.insert(x.clone());
        }
    }
    for &cid in caps {
        if let Some(sc) = &recs[cid].rule_rec.scope {
            for x in sc.atoms.iter().chain(sc.ex_atoms.iter()) {
                atom_set.insert(x.clone());
            }
        }
    }
    for p in pairs {
        if let Some(w) = &p.witness {
            for x in &w.atoms {
                atom_set.insert(x.clone());
            }
        }
    }
    let atom_id: BTreeMap<String, usize> = atom_set
        .into_iter()
        .enumerate()
        .map(|(i, x)| (x, i))
        .collect();
    let where_of = |r: &Rec| -> String {
        let base = format!("{} {}", lean_doc(&r.law_name), artlabel(r.art));
        if r.para != 0 {
            format!("{base} 제{}항", r.para)
        } else {
            base
        }
    };

    let mut lines: Vec<String> = vec![
        "import KLawC.Core".into(),
        "".into(),
        "/-! 근로시간 상한과 연장 허용의 짝 (#213). 생성됨: 손으로 고치지 말 것.".into(),
        "".into(),
    ];
    for (x, i) in &atom_id {
        lines.push(format!("원자 {i}: {}", lean_doc(x)));
    }
    lines.push("-/".into());
    lines.push("namespace KLawC.HoursChecks".into());
    lines.push("open KLawC.Hours".into());
    lines.push("".into());

    let used_a: BTreeSet<usize> = pairs.iter().map(|p| p.aid).collect();
    let used_c: BTreeSet<(usize, String)> =
        pairs.iter().map(|p| (p.cap, p.period.clone())).collect();
    let ab: HashMap<usize, &Allow> = allows.iter().map(|a| (a.aid, a)).collect();

    for k in used_a {
        let a = ab[&k];
        let exts: Vec<String> = a
            .exts
            .iter()
            .map(|x| match x {
                Some(v) => format!("some {v}"),
                None => "none".to_string(),
            })
            .collect();
        let chain_s: Vec<String> = a.chain.iter().map(|&x| where_of(&recs[x])).collect();
        lines.push(format!("/-- 허용: {} -/", chain_s.join(" → ")));
        lines.push(format!(
            "def a{k} : Allow := ⟨{}, {}, .{}, {}, [{}]⟩",
            scope_lean(&a.scope, &atom_id),
            lean_per(&a.period),
            a.qty,
            a.base,
            exts.join(", ")
        ));
    }
    for (cid, per) in used_c {
        let c = &recs[cid];
        let c_sc = c.rule_rec.scope.as_ref().unwrap();
        let cl = per_get(c.rule_rec.per.as_deref().unwrap_or(&[]), &per)
            .flatten()
            .unwrap_or(0);
        lines.push(format!("/-- 금지: {} -/", where_of(c)));
        lines.push(format!(
            "def c{cid}_{per} : Cap := ⟨{}, {}, .{}, {cl}⟩",
            scope_lean(c_sc, &atom_id),
            lean_per(&per),
            c.rule_rec.qty.as_deref().unwrap_or("total")
        ));
    }
    lines.push("".into());

    for (k, p) in pairs.iter().enumerate() {
        let a = format!("a{}", p.aid);
        let c = format!("c{}_{}", p.cap, p.period);
        let v = p.verdict.as_str();
        lines.push(format!(
            "/-- [{v}] {} ↔ 허용 a{} ({}) -/",
            lean_doc(&where_of(&recs[p.cap])),
            p.aid,
            p.period
        ));
        if v == "disj" {
            lines.push(format!(
                "theorem p{k}_disj : Scope.disj {a}.scope {c}.scope = true := by decide"
            ));
            lines.push(format!(
                "theorem p{k}_free : ∀ q n, clashAt {a} {c} q n = false := no_clash_of_disj _ _ p{k}_disj\n"
            ));
        } else if v == "le" {
            let al = p.allow_limit.unwrap_or(0);
            lines.push(format!(
                "theorem p{k}_le : {a}.limit = some {al} ∧ {al} ≤ {c}.limit := by decide"
            ));
            lines.push(format!(
                "theorem p{k}_free : ∀ q n, clashAt {a} {c} q n = false := no_clash_of_le _ _ _ p{k}_le.1 p{k}_le.2\n"
            ));
        } else if let Some(w) = &p.witness {
            let wa: Vec<String> = w.atoms.iter().map(|x| atom_id[x].to_string()).collect();
            let wl = format!("⟨{}, [{}]⟩", w.age, wa.join(", "));
            let h = p.hours.unwrap_or(0);
            lines.push(format!(
                "theorem p{k}_clash : clashAt {a} {c} {wl} {h} = true := by decide"
            ));
            if v == "specialis" {
                lines.push(format!(
                    "theorem p{k}_sub : Scope.sub {c}.scope {a}.scope = true := by decide"
                ));
                lines.push(format!("theorem p{k}_psub : Scope.psub {c}.scope {a}.scope = true := psub_of_sub _ _ p{k}_sub"));
            }
            lines.push("".into());
        }
    }
    lines.push("end KLawC.HoursChecks\n".into());
    write_if_changed(
        &out.join("lean").join("KLawC").join("HoursChecks.lean"),
        &lines.join("\n"),
    );
    Ok(vec!["KLawC.HoursChecks".into()])
}

pub fn run(
    laws: &[Law],
    out: &Path,
    no_lean: bool,
    date: &str,
    files: &[String],
) -> Result<J, String> {
    let mut paths: HashMap<String, Vec<String>> = HashMap::new();
    for f in files {
        if let Some(bn) = Path::new(f).file_name().and_then(|s| s.to_str()) {
            paths.entry(bn.to_string()).or_default().push(f.clone());
        }
    }
    let (recs, units_n, fails, skips) = scan(laws, date, &paths);
    let levels: HashMap<String, i64> = laws.iter().map(|l| (l.id_str(), law_level(l))).collect();
    let fam = families(laws, &recs);
    let (allows, caps) = compose(&recs, &levels);
    let by_id: HashMap<String, &Law> = laws.iter().map(|l| (l.id_str(), l)).collect();
    let pairs = classify(&recs, &allows, &caps, &fam, &levels, &by_id);

    let fh =
        File::create(out.join("hours.jsonl")).map_err(|e| format!("hours.jsonl 쓰기 실패: {e}"))?;
    let mut w = BufWriter::new(fh);
    for r in &recs {
        writeln!(w, "{}", J::Obj(vec![("rec", rec_json(r))]).dumps())
            .map_err(|e| format!("hours.jsonl 쓰기 실패: {e}"))?;
    }
    for a in &allows {
        writeln!(w, "{}", J::Obj(vec![("allow", allow_json(a))]).dumps())
            .map_err(|e| format!("hours.jsonl 쓰기 실패: {e}"))?;
    }
    for p in &pairs {
        writeln!(w, "{}", J::Obj(vec![("pair", pair_json(p))]).dumps())
            .map_err(|e| format!("hours.jsonl 쓰기 실패: {e}"))?;
    }
    for f in &fails {
        writeln!(w, "{}", J::Obj(vec![("fail", fail_json(f))]).dumps())
            .map_err(|e| format!("hours.jsonl 쓰기 실패: {e}"))?;
    }
    w.flush()
        .map_err(|e| format!("hours.jsonl flush 실패: {e}"))?;

    let mods = if no_lean {
        vec![]
    } else {
        emit(&recs, &allows, &caps, &pairs, out)?
    };
    let expired_n = recs.iter().filter(|r| r.expired.is_some()).count();
    let mut pair_counts: BTreeMap<String, usize> = BTreeMap::new();
    for p in &pairs {
        *pair_counts.entry(p.verdict.clone()).or_insert(0) += 1;
    }
    let pairs_s: Vec<String> = pair_counts
        .iter()
        .map(|(k, v)| format!("{k} {v}"))
        .collect();
    // 달력에 없는 날짜를 건너뛴 사실을 요약에 드러낸다 (lean4#929 nb-2).
    // 건너뛴 날짜가 없으면 기존 요약 줄과 바이트까지 같다.
    let skip_note = if skips.total() > 0 {
        format!(
            " (없는 날짜 건너뜀: 만료일 {}, 공포일 {}, 개정일 {})",
            skips.expiry_dates, skips.promulgation_dates, skips.amendment_dates
        )
    } else {
        String::new()
    };
    let line = format!(
        "[4f hours] 근로시간 단위 {units_n}개 중 못 읽음 {}, 레코드 {} (부칙 효력 기한 지남 {expired_n}), 허용 {}, 짝 {}{skip_note}",
        fails.len(),
        recs.len(),
        allows.len(),
        pairs_s.join(", ")
    );
    Ok(J::Obj(vec![
        ("mods", J::Arr(mods.into_iter().map(J::Str).collect())),
        ("line", J::Str(line)),
    ]))
}

pub fn main(args: &[String]) {
    use crate::cli;
    let (mut laws_path, mut out, mut date, mut files_list, mut jobs) = (
        None::<String>,
        None::<std::path::PathBuf>,
        None::<String>,
        None::<String>,
        None::<usize>,
    );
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
            "--date" => {
                let v = cli::value(args, &mut i, "--date");
                cli::set_once(&mut date, "--date", cli::date(&v, "--date"));
            }
            "--files-list" => {
                let v = cli::value(args, &mut i, "--files-list");
                cli::set_once(&mut files_list, "--files-list", v);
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
    let date = date.unwrap_or_default();
    cli::init_pool(jobs.unwrap_or(0));
    std::fs::create_dir_all(&out).unwrap_or_else(|e| {
        crate::die_msg(&format!("{} 를 만들지 못했습니다: {e}", out.display()))
    });
    let files = match files_list.as_deref() {
        Some(p) => cli::read_files_list(p).unwrap_or_else(|e| crate::die_msg(&e)),
        None => Vec::new(),
    };
    let (laws, _input) =
        crate::law::read_laws_compact(&laws_path).unwrap_or_else(|e| crate::die_msg(&e));
    match run(&laws, &out, no_lean, &date, &files) {
        Ok(res) => crate::print_summary(&res),
        Err(e) => crate::die_msg(&e),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reamended_after_rejects_nonexistent_calendar_dates() {
        // lean4#929: 없는 개정일이 만료를 침묵으로 지우면 안 된다.
        let reamended_after = |text: &str, prom: &str| {
            super::reamended_after_counted(text, prom, &mut super::DateSkips::default())
        };
        assert!(reamended_after("본문 <개정 2026. 6. 1.>", "20260101"));
        assert!(
            !reamended_after("본문 <개정 2026. 13. 1.>", "20260101"),
            "13월은 없는 날짜"
        );
        assert!(
            !reamended_after("본문 <개정 2026. 2. 30.>", "20260101"),
            "2월 30일은 없는 날짜"
        );
        assert!(
            !reamended_after("본문 <개정 2027. 2. 29.>", "20260101"),
            "평년 2월 29일은 없는 날짜"
        );
        assert!(
            reamended_after("본문 <개정 2028. 2. 29.>", "20260101"),
            "윤년 2월 29일은 유효"
        );
        assert!(
            !reamended_after("본문 <개정 2026. 6. 1.>", "20261301"),
            "공포일이 없는 날짜면 비교 안 함"
        );
        // 2026. 6. 1. 은 가드 없이도 "20260601" > "20261301" = false 라 식별력이 없다.
        // 공포일보다 뒤로 읽히는 유효한 개정일이어야 공포일 가드를 고정한다 (nb-1).
        assert!(
            !reamended_after("본문 <개정 2027. 1. 1.>", "20261301"),
            "공포일이 없는 날짜면 더 뒤인 유효 개정일도 재개정으로 보지 않는다"
        );
        assert!(
            !reamended_after("본문 <개정 2025. 12. 31.>", "20260101"),
            "공포일 이전 개정이 아님"
        );
    }

    #[test]
    fn reamended_after_counts_skipped_nonexistent_amendment_dates() {
        // lean4#929 nb-2: 없는 개정일을 건너뛴 횟수를 센다. 유효한 날짜는 세지 않는다.
        let mut skips = super::DateSkips::default();
        assert!(!super::reamended_after_counted(
            "본문 <개정 2026. 13. 1.>",
            "20260101",
            &mut skips
        ));
        assert_eq!(skips.amendment_dates, 1, "13월 개정일 1건");
        assert!(!super::reamended_after_counted(
            "본문 <개정 2026. 2. 30.>",
            "20260101",
            &mut skips
        ));
        assert_eq!(skips.amendment_dates, 2, "2월 30일 개정일 1건 추가");
        assert!(super::reamended_after_counted(
            "본문 <개정 2028. 2. 29.>",
            "20260101",
            &mut skips
        ));
        assert_eq!(
            skips.amendment_dates, 2,
            "윤년 유효 개정일은 건너뜀으로 세지 않는다"
        );
        // 같은 표지 안에서 유효 개정일이 앞에 와도 뒤의 없는 개정일 건너뜀이 누락되지 않는다 (verify#135 nb-2).
        assert!(super::reamended_after_counted(
            "본문 <개정 2026. 6. 1., 2026. 13. 1.>",
            "20260101",
            &mut skips
        ));
        assert_eq!(
            skips.amendment_dates, 3,
            "앞선 유효 날짜 뒤의 13월 개정일도 1건 센다"
        );
        assert_eq!(skips.total(), 3);
    }

    #[test]
    fn inv10_quick_xml_042_identity_score_handles_entities_and_space_boundaries() {
        // 양성 대조(quick-xml 0.42 이행): 0.42 는 엔티티 참조(&amp; · &#49;)에서 텍스트를
        // Text/GeneralRef 로 쪼개므로, 덩어리를 이어 해석해야 0.37 `unescape()` 와 같다.
        // (이벤트마다 따로 trim 하면 "제 &amp; 1호" 가 "제"·"&"·"1호" 로 가른다.)
        let xml = "<법령><법령ID>  &#49;23  </법령ID><법령명_한글>제 &amp; 1호</법령명_한글><조문/></법령>";
        assert_eq!(
            super::xml_identity_score(xml.as_bytes(), "123", &super::norm("제 & 1호")),
            3,
            "문자 참조 ID 와 엔티티가 낀 이름이 모두 맞아야 한다"
        );
        // 음성 대조: 0.37 처럼 미지 엔티티(&nbsp;)만 있는 이름 태그는 건너뛰므로 ID 만 맞다.
        let xml_bad =
            "<법령><법령ID>123</법령ID><법령명_한글>제&nbsp;1호</법령명_한글><조문/></법령>";
        assert_eq!(
            super::xml_identity_score(xml_bad.as_bytes(), "123", &super::norm("제 1호")),
            2,
            "미지 엔티티 덩어리는 이름으로 채택하지 않는다"
        );
        // 음성 대조: 고립된 & 도 0.37 처럼 그 텍스트 덩어리만 건너뛰고 뒤의 태그를 계속 읽는다.
        // (ID 태그를 뒤에 두어, 0.42 기본 UnclosedReference 로 읽기가 멈추는 회귀를 잡는다.)
        let xml_amp = "<법령><법령명_한글>제 & 1호</법령명_한글><법령ID>123</법령ID><조문/></법령>";
        assert_eq!(
            super::xml_identity_score(xml_amp.as_bytes(), "123", &super::norm("제 1호")),
            2
        );
    }

    #[test]
    fn inv10_quick_xml_042_expiries_restore_entity_split_text() {
        // 양성 대조: 엔티티 참조(1&#50;월)로 쪼개진 만료 문구도 0.37 처럼 한 덩어리로 이어 읽는다.
        // 음성 대조: 미지 엔티티(&nbsp;)가 섞인 덩어리는 0.37 `if let Ok` 처럼 통째로 건너뛴다.
        let dir = std::env::temp_dir().join(format!("klaw_khours_qx042_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let xml = "<법령><부칙>\
<부칙단위><부칙공포일>20260101</부칙공포일><부칙내용>제1조의 개정규정은 2027년 1&#50;월 31일까지 효력을 가진다. &lt;시행&gt;</부칙내용></부칙단위>\
<부칙단위><부칙공포일>20260101</부칙공포일><부칙내용>제2조의 개정규정은 2027년 12월&nbsp;31일까지 효력을 가진다.</부칙내용></부칙단위>\
</부칙></법령>";
        let path = dir.join("law.xml");
        std::fs::write(&path, xml).unwrap();
        let law = crate::law::law_of(
            &format!(
                r#"{{"id":"QX1","name":"시험법","kind":"법률","file":"{}","context":false,"articles":[]}}"#,
                path.to_string_lossy()
            ),
            false,
        );
        let (out, skips) = super::expiries(&law, &std::collections::HashMap::new());
        assert_eq!(
            out.get(&(1000, 0)).map(|x| x.0.as_str()),
            Some("20271231"),
            "엔티티 참조로 쪼개진 만료일 복원: {out:?}"
        );
        assert!(
            !out.contains_key(&(2000, 0)),
            "미지 엔티티 덩어리는 건너뛰어야 한다: {out:?}"
        );
        assert_eq!(skips.total(), 0, "{skips:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_quick_xml_042_expiries_dangling_amp_keeps_later_units() {
        // 양성 대조: 고립된 `&` 가 있는 부칙단위는 그 텍스트 덩어리만 건너뛰고(0.37 `if let Ok`),
        // 뒤의 부칙단위는 계속 읽어 만료를 얻는다(expiries allow_dangling_amp=true 고정).
        // 음성 대조: 0.42 기본(UnclosedReference)으로 멈추면 뒤의 부칙단위 만료가 사라진다.
        let dir =
            std::env::temp_dir().join(format!("klaw_khours_qx042_amp_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let xml = "<법령><부칙>\
<부칙단위><부칙공포일>20260101</부칙공포일><부칙내용>제1조의 개정규정은 2027년 1& 2월 31일까지 효력을 가진다.</부칙내용></부칙단위>\
<부칙단위><부칙공포일>20260101</부칙공포일><부칙내용>제2조의 개정규정은 2028년 6월 30일까지 효력을 가진다.</부칙내용></부칙단위>\
</부칙></법령>";
        let path = dir.join("law.xml");
        std::fs::write(&path, xml).unwrap();
        let law = crate::law::law_of(
            &format!(
                r#"{{"id":"QX1","name":"시험법","kind":"법률","file":"{}","context":false,"articles":[]}}"#,
                path.to_string_lossy()
            ),
            false,
        );
        let (out, skips) = super::expiries(&law, &std::collections::HashMap::new());
        assert!(
            !out.contains_key(&(1000, 0)),
            "고립 & 가 있는 부칙단위 텍스트는 건너뛴다: {out:?}"
        );
        assert_eq!(
            out.get(&(2000, 0)).map(|x| x.0.as_str()),
            Some("20280630"),
            "고립 & 뒤의 부칙단위도 계속 파싱해야 한다: {out:?}"
        );
        assert_eq!(skips.total(), 0, "{skips:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_quick_xml_042_expiries_trim_false_keeps_space_next_to_entity() {
        // expiries 도 trim_text(false) 로 원문 덩어리를 이어 해석한다(0.37 과 같다).
        // 엔티티 참조 앞뒤 공백이 토큰 경계로 쓰이므로, 이벤트별 trim_text(true) 면
        // `제1조제1항 &#48143; 제2항` 이 `제1조제1항및제2항` 으로 붙어 `및 ` 경계 조건이
        // 깨지고 제2항 만료가 조용히 사라진다. 양성 대조: 공백이 남으면 제1항·제2항
        // 만료가 모두 나와야 한다.
        let dir =
            std::env::temp_dir().join(format!("klaw_khours_qx042_trim_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let xml = "<법령><부칙>\
<부칙단위><부칙공포일>20260101</부칙공포일><부칙내용>제1조제1항 &#48143; 제2항의 개정규정은 2028년 6월 30일까지 효력을 가진다.</부칙내용></부칙단위>\
</부칙></법령>";
        let path = dir.join("law.xml");
        std::fs::write(&path, xml).unwrap();
        let law = crate::law::law_of(
            &format!(
                r#"{{"id":"QX1","name":"시험법","kind":"법률","file":"{}","context":false,"articles":[]}}"#,
                path.to_string_lossy()
            ),
            false,
        );
        let (out, skips) = super::expiries(&law, &std::collections::HashMap::new());
        assert_eq!(
            out.get(&(1000, 1)).map(|x| x.0.as_str()),
            Some("20280630"),
            "제1항 만료는 그대로 나와야 한다: {out:?}"
        );
        assert_eq!(
            out.get(&(1000, 2)).map(|x| x.0.as_str()),
            Some("20280630"),
            "엔티티(&#48143;) 앞뒤 공백이 `및 ` 경계를 지켜 제2항 만료를 얻어야 한다: {out:?}"
        );
        assert_eq!(skips.total(), 0, "{skips:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_quick_xml_042_identity_trim_false_keeps_space_next_to_entity() {
        // identity 는 trim_text(false) 로 원문 덩어리를 이어 해석한 뒤 trim 한다(0.37 과 같다).
        // 이름 쪽은 `norm()` 이 공백을 지워 trim_text(true) 회귀를 가리므로, ID 태그의
        // 내부 공백 + 엔티티 참조 대조로만 고정할 수 있다: 이벤트별 trim 이면 "12 34" 가 "1234" 가 된다.
        let xml = "<법령><법령ID>12 &#51;4</법령ID><법령명_한글>시험법</법령명_한글><조문/></법령>";
        assert_eq!(
            super::xml_identity_score(xml.as_bytes(), "12 34", &super::norm("시험법")),
            3,
            "엔티티 앞 공백을 이벤트별로 지우지 않아야 ID 가 맞는다"
        );
        assert_eq!(
            super::xml_identity_score(xml.as_bytes(), "1234", &super::norm("시험법")),
            1,
            "음성 대조: 공백이 지워진 ID 로는 맞지 않는다"
        );
    }

    #[test]
    fn inv10_quick_xml_042_identity_flushes_text_run_before_reader_error() {
        // 0.37 처럼 읽기 오류(절단된 XML) 직전의 텍스트 덩어리는 판정에 반영한다.
        // (오류 분기에서 flush 하지 않으면 아래 값은 버려진다.)
        assert_eq!(
            super::xml_identity_score("<법령><법령ID>123<".as_bytes(), "123", "시험법"),
            2,
            "절단 XML 오류 직전의 ID 텍스트를 반영한다"
        );
        assert_eq!(
            super::xml_identity_score(
                "<법령><법령명_한글>제 &amp; 1호<".as_bytes(),
                "123",
                &super::norm("제 & 1호")
            ),
            1,
            "절단 XML 오류 직전의 엔티티 텍스트 덩어리를 반영한다"
        );
    }

    #[test]
    fn expiries_skip_nonexistent_expiry_dates() {
        // lean4#929: 부칙 효력 기한이 없는 날짜면 만료 행을 만들지 않는다.
        let dir = std::env::temp_dir().join(format!("klaw_khours_badexp_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let xml = "<법령><부칙><부칙단위><부칙공포일>20260101</부칙공포일><부칙내용>제1조의 개정규정은 2026년 13월 1일까지 효력을 가진다. 제2조의 개정규정은 2026년 12월 31일까지 효력을 가진다.</부칙내용></부칙단위></부칙></법령>";
        let path = dir.join("law.xml");
        std::fs::write(&path, xml).unwrap();
        let law = crate::law::law_of(
            &format!(
                r#"{{"id":"EXP1","name":"시험법","kind":"법률","file":"{}","context":false,"articles":[]}}"#,
                path.to_string_lossy()
            ),
            false,
        );
        let (out, skips) = super::expiries(&law, &std::collections::HashMap::new());
        assert!(
            !out.contains_key(&(1000, 0)),
            "없는 만료일(13월)은 행이 없어야 한다: {out:?}"
        );
        assert_eq!(
            out.get(&(2000, 0)).map(|(d, _)| d.as_str()),
            Some("20261231"),
            "유효한 만료일은 그대로 남아야 한다"
        );
        assert_eq!(skips.expiry_dates, 1, "없는 만료일 1건을 건너뜀으로 센다");
        assert_eq!(
            skips.promulgation_dates, 0,
            "유효 공포일 20260101 은 건너뜀으로 세지 않는다"
        );
        assert_eq!(skips.amendment_dates, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expiries_clears_nonexistent_promulgation_date_and_counts_it() {
        // lean4#929 nb-1·nb-2: 없는 공포일(20261301)은 반환 prom 을 "" 로 비우고,
        // 유효한 공포일은 그대로 남긴다. 건너뛴 공포일은 카운터로도 센다.
        let dir = std::env::temp_dir().join(format!("klaw_khours_badprom_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("law.xml");
        let write_xml = |prom: &str| {
            let xml = format!(
                "<법령><부칙><부칙단위><부칙공포일>{prom}</부칙공포일><부칙내용>제1조의 개정규정은 2026년 12월 31일까지 효력을 가진다.</부칙내용></부칙단위></부칙></법령>"
            );
            std::fs::write(&path, xml).unwrap();
            crate::law::law_of(
                &format!(
                    r#"{{"id":"EXP1","name":"시험법","kind":"법률","file":"{}","context":false,"articles":[]}}"#,
                    path.to_string_lossy()
                ),
                false,
            )
        };
        // 음성: 없는 공포일 2026. 13. 1. 은 비교 기준에서 제외한다.
        let bad = write_xml("20261301");
        let (out_bad, skips_bad) = super::expiries(&bad, &std::collections::HashMap::new());
        assert_eq!(
            out_bad.get(&(1000, 0)),
            Some(&("20261231".to_string(), String::new())),
            "없는 공포일은 빈 문자열로 비워야 한다: {out_bad:?}"
        );
        assert_eq!(skips_bad.promulgation_dates, 1, "없는 공포일 1건");
        assert_eq!(
            skips_bad.expiry_dates, 0,
            "유효 만료일은 건너뜀으로 세지 않는다"
        );
        // 양성 대조: 유효한 공포일은 그대로 비교 기준으로 남는다.
        let good = write_xml("20260101");
        let (out_good, skips_good) = super::expiries(&good, &std::collections::HashMap::new());
        assert_eq!(
            out_good.get(&(1000, 0)),
            Some(&("20261231".to_string(), "20260101".to_string())),
            "유효 공포일은 그대로 남아야 한다: {out_good:?}"
        );
        assert_eq!(skips_good.total(), 0, "건너뛴 날짜가 없으면 카운터는 0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_summary_reports_skipped_nonexistent_dates_only_when_present() {
        // lean4#929 nb-2: 건너뛴 달력 날짜가 있으면 요약 줄에 종류별 횟수가 붙고,
        // 정상 날짜만 있으면 기존 요약 줄 그대로다.
        let dir = std::env::temp_dir().join(format!("klaw_khours_skipnote_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let xml_path = dir.join("law.xml");
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        let make_law = |prom: &str, expiry: &str| {
            let xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<법령>\n  <기본정보><법령ID>100001</법령ID><법령명_한글>근로기한법</법령명_한글><법종구분>법률</법종구분><시행일자>20200101</시행일자></기본정보>\n  <조문><조문단위><조문번호>2</조문번호><조문내용>제2조(근로시간) 1주 간의 근로시간은 휴게시간을 제외하고 40시간을 초과할 수 없다.</조문내용></조문단위></조문>\n  <부칙><부칙단위><부칙공포일>{prom}</부칙공포일><부칙내용>제2조의 개정규정은 {expiry}까지 효력을 가진다.</부칙내용></부칙단위></부칙>\n</법령>"
            );
            fs::write(&xml_path, xml).unwrap();
            crate::law::law_of(
                &format!(
                    r#"{{"id":"100001","name":"근로기한법","kind":"법률","file":"{}","context":false,"articles":[{{"code":2000,"text":"제2조(근로시간) 1주 간의 근로시간은 휴게시간을 제외하고 40시간을 초과할 수 없다.","paras":[]}}]}}"#,
                    xml_path.to_string_lossy()
                ),
                false,
            )
        };
        let files = vec![xml_path.to_string_lossy().into_owned()];
        // 음성: 없는 공포일(20261301) + 없는 만료일(2026년 13월 1일)
        let bad = make_law("20261301", "2026년 13월 1일");
        let r_bad = run(&[bad], &out, true, "20261229", &files).unwrap().dumps();
        assert!(
            r_bad.contains("없는 날짜 건너뜀: 만료일 1, 공포일 1, 개정일 0"),
            "건너뛴 날짜 횟수가 요약 줄에 드러나야 한다: {r_bad}"
        );
        // 양성 대조: 유효한 공포일 + 유효한 만료일 -> 요약에 건너뜀 표시가 없다.
        let good = make_law("20260101", "2026년 12월 31일");
        let r_good = run(&[good], &out, true, "20261229", &files)
            .unwrap()
            .dumps();
        assert!(
            !r_good.contains("없는 날짜 건너뜀"),
            "건너뛴 날짜가 없으면 기존 요약 그대로여야 한다: {r_good}"
        );

        // #141 NB-1 범위 고정: 만료 문구(r_expiry)가 없는 부칙이라도 스캔된 근로시간 법령의
        // 8자리 무효 <부칙공포일>은 공포일 1로 집계되고, 근로시간 규칙이 없는 법령이나 비8자리 공포일은 집계되지 않는다.
        let make_no_expiry_law = |prom: &str, body_text: &str| {
            let xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<법령>\n  <기본정보><법령ID>100009</법령ID><법령명_한글>부칙공포일범위법</법령명_한글><법종구분>법률</법종구분><시행일자>20200101</시행일자></기본정보>\n  <조문><조문단위><조문번호>2</조문번호><조문내용>{body_text}</조문내용></조문단위></조문>\n  <부칙><부칙단위><부칙공포일>{prom}</부칙공포일><부칙내용>이 부칙은 공포한 날부터 시행한다.</부칙내용></부칙단위></부칙>\n</법령>"
            );
            fs::write(&xml_path, xml).unwrap();
            crate::law::law_of(
                &format!(
                    r#"{{"id":"100009","name":"부칙공포일범위법","kind":"법률","file":"{}","context":false,"articles":[{{"code":2000,"text":"{}","paras":[]}}]}}"#,
                    xml_path.to_string_lossy(),
                    body_text
                ),
                false,
            )
        };
        let work_body =
            "제2조(근로시간) 1주 간의 근로시간은 휴게시간을 제외하고 40시간을 초과할 수 없다.";
        let non_work_body = "제2조(목적) 이 법은 행정 절차를 정함을 목적으로 한다.";
        let r_no_exp_bad = run(
            &[make_no_expiry_law("20261301", work_body)],
            &out,
            true,
            "20261229",
            &files,
        )
        .unwrap()
        .dumps();
        assert!(
            r_no_exp_bad.contains("없는 날짜 건너뜀: 만료일 0, 공포일 1, 개정일 0"),
            "만료 문구 없는 부칙의 8자리 무효 공포일도 문서화된 범위대로 공포일 1로 집계되어야 한다: {r_no_exp_bad}"
        );
        let r_non_work = run(
            &[make_no_expiry_law("20261301", non_work_body)],
            &out,
            true,
            "20261229",
            &files,
        )
        .unwrap()
        .dumps();
        assert!(
            !r_non_work.contains("없는 날짜 건너뜀"),
            "근로시간 규칙이 없는 법령은 expiries 호출 전 제외되어 집계되지 않아야 한다: {r_non_work}"
        );
        let r_non8 = run(
            &[make_no_expiry_law("2026.13.1", work_body)],
            &out,
            true,
            "20261229",
            &files,
        )
        .unwrap()
        .dumps();
        assert!(
            !r_non8.contains("없는 날짜 건너뜀"),
            "8자리가 아닌 공포일 문자열은 무효 8자리 날짜로 세지 않는다: {r_non8}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_counts_skipped_amendment_dates_once_per_unit_and_guards_invalid_base_date() {
        // verify#135 nb-1·nb-2·nb-3:
        // (1) scan->run 종단에서 없는 개정일(<개정 2026. 13. 1.>)이 요약 줄에 집계된다 (M_e 고정).
        // (2) 한 조·항에서 본문 상한(R-cap)과 단서 연장(R-ext-self) 2개 규칙이 함께 추출돼도
        //     같은 문단의 없는 개정일은 중복 없이 1건만 집계된다.
        // (3) 라이브러리 진입점(run/scan)에 없는 기준일(20261301)을 넘기면 만료 비교를 하지 않는다.
        let dir = std::env::temp_dir().join(format!("klaw_khours_nb135_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let xml_path = dir.join("law.xml");
        let out = dir.join("out");
        fs::create_dir_all(&out).unwrap();
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<법령>\n  <기본정보><법령ID>100002</법령ID><법령명_한글>근로연장기한법</법령명_한글><법종구분>법률</법종구분><시행일자>20200101</시행일자></기본정보>\n  <부칙><부칙단위><부칙공포일>20200101</부칙공포일><부칙내용>제3조의 개정규정은 2025년 12월 31일까지 효력을 가진다.</부칙내용></부칙단위></부칙>\n</법령>";
        fs::write(&xml_path, xml).unwrap();
        let make_multi_rule_law = |amend_tag: &str| {
            crate::law::law_of(
                &format!(
                    r#"{{"id":"100002","name":"근로연장기한법","kind":"법률","file":"{}","context":false,"articles":[{{"code":3000,"text":"제3조(연장) 근로시간은 1주 40시간을 초과할 수 없다. 다만, 당사자 간에 합의하면 1주 12시간을 한도로 근로시간을 연장할 수 있다. {amend_tag}","paras":[]}}]}}"#,
                    xml_path.to_string_lossy()
                ),
                false,
            )
        };
        let files = vec![xml_path.to_string_lossy().into_owned()];

        // 음성 1 (NB-1b·NB-2): 2개 규칙을 가진 단일 조문에 없는 개정일 1개 -> 만료 2건 유지 + 개정일 1건(중복 집계 없음).
        let law_bad_amend = make_multi_rule_law("<개정 2026. 13. 1.>");
        let r_bad_amend = run(
            std::slice::from_ref(&law_bad_amend),
            &out,
            true,
            "20261229",
            &files,
        )
        .unwrap()
        .dumps();
        assert!(
            r_bad_amend.contains("부칙 효력 기한 지남 2"),
            "없는 개정일은 만료를 지우면 안 된다: {r_bad_amend}"
        );
        assert!(
            r_bad_amend.contains("없는 날짜 건너뜀: 만료일 0, 공포일 0, 개정일 1"),
            "단일 조·항의 2규칙에서도 없는 개정일은 1건만 집계되어야 한다: {r_bad_amend}"
        );

        // 양성 대조: 유효한 재개정일(<개정 2026. 6. 1.>)이면 두 규칙 모두 만료가 해제되고 건너뜀 표시가 없다.
        let law_good_amend = make_multi_rule_law("<개정 2026. 6. 1.>");
        let r_good_amend = run(&[law_good_amend], &out, true, "20261229", &files)
            .unwrap()
            .dumps();
        assert!(
            r_good_amend.contains("부칙 효력 기한 지남 0")
                && !r_good_amend.contains("없는 날짜 건너뜀"),
            "유효한 재개정일은 만료를 해제하고 건너뜀 노트가 없어야 한다: {r_good_amend}"
        );

        // 음성 2 (NB-3): 기준일 자체가 없는 날짜(20261301)면 만료 비교를 하지 않는다 (kdeleg 와 대칭).
        let r_bad_base = run(&[law_bad_amend], &out, true, "20261301", &files)
            .unwrap()
            .dumps();
        assert!(
            r_bad_base.contains("부칙 효력 기한 지남 0")
                && !r_bad_base.contains("없는 날짜 건너뜀"),
            "없는 기준일(20261301)에서는 만료 비교·개정일 스캔을 하지 않아야 한다: {r_bad_base}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn level_of_matches_producer_fallback() {
        // #20: 생산자(klaw-xml) 계산과 같은 폴백이어야 한다.
        assert_eq!(super::level_of("", "시험규정"), 4, "모르는 종류·이름은 4");
        assert_eq!(super::level_of("", "대한민국헌법"), 0, "헌법 이름은 0");
        assert_eq!(super::level_of(" 법률 ", "민법"), 1, "종류 앞뒤 공백 제거");
        assert_eq!(
            super::level_of("", "시험법 시행령 "),
            2,
            "이름 앞뒤 공백 제거"
        );
        assert_eq!(super::level_of("", "시험법"), 1, "법으로 끝나면 1");
        assert_eq!(super::level_of("C0001", "서울특별시 조례"), 5);
        assert_eq!(super::level_of("C0002", "서울특별시 규칙"), 6);
    }

    #[test]
    fn producer_level_overrides_recompute() {
        // #20: 결정례 level 9 는 종류·이름 재계산(1)으로 덮으면 안 된다.
        let case = crate::law::law_of(
            r#"{"id":"C1","name":"시험결정례","kind":"법률","level":9,"articles":[]}"#,
            false,
        );
        assert_eq!(super::law_level(&case), 9);
        // level 이 없으면 생산자 계산 폴백(모르는 종류·이름은 4).
        let bare = crate::law::law_of(
            r#"{"id":"C2","name":"시험규정","kind":"","articles":[]}"#,
            false,
        );
        assert_eq!(super::law_level(&bare), 4);
    }
    use super::*;

    #[test]
    fn families_binds_decree_to_non_context_parent_despite_context_shadow() {
        let act_raw = crate::law::law_of(
            r#"{"id":"ACT_RAW","name":"근로시험법","kind":"법률","context":false,"articles":[]}"#,
            false,
        );
        let dec_raw = crate::law::law_of(
            r#"{"id":"DEC_RAW","name":"근로시험법 시행령","kind":"대통령령","context":false,"articles":[]}"#,
            false,
        );
        let act_ctx = crate::law::law_of(
            r#"{"id":"ACT_CTX","name":"근로시험법","kind":"법률","context":true,"articles":[]}"#,
            false,
        );
        let fams = families(&[act_raw, dec_raw, act_ctx], &[]);
        assert_eq!(fams.get("DEC_RAW"), fams.get("ACT_RAW"));
        assert_ne!(fams.get("DEC_RAW"), fams.get("ACT_CTX"));
    }

    #[test]
    fn run_disambiguates_duplicate_xml_basenames_across_directories_and_cleans_stale_lean() {
        let dir = std::env::temp_dir().join(format!("klaw_khours_dup_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let sub_a = dir.join("sub_a");
        let sub_b = dir.join("sub_b");
        let out = dir.join("out");
        fs::create_dir_all(&sub_a).unwrap();
        fs::create_dir_all(&sub_b).unwrap();
        fs::create_dir_all(out.join("lean").join("KLawC")).unwrap();
        let stale_lean = out.join("lean").join("KLawC").join("HoursChecks.lean");
        fs::write(&stale_lean, "-- stale").unwrap();

        let xml_a = r#"<?xml version="1.0" encoding="UTF-8"?>
<법령>
  <기본정보><법령ID>100001</법령ID><법령명_한글>근로기한법</법령명_한글><법종구분>법률</법종구분><시행일자>20200101</시행일자></기본정보>
  <조문><조문단위><조문번호>2</조문번호><조문내용>제2조(근로시간) 1주 간의 근로시간은 휴게시간을 제외하고 40시간을 초과할 수 없다.</조문내용></조문단위></조문>
  <부칙><부칙단위><부칙공포일>20190101</부칙공포일><부칙내용>제2조의 개정규정은 2020년 12월 31일까지 효력을 가진다.</부칙내용></부칙단위></부칙>
</법령>"#;
        let xml_b = r#"<?xml version="1.0" encoding="UTF-8"?>
<법령>
  <기본정보><법령ID>777777</법령ID><법령명_한글>무관한법</법령명_한글><법종구분>법률</법종구분><시행일자>20250101</시행일자></기본정보>
  <조문><조문단위><조문번호>1</조문번호><조문내용>제1조(목적) 목적.</조문내용></조문단위></조문>
</법령>"#;
        let pa = sub_a.join("dup.xml");
        let pb = sub_b.join("dup.xml");
        fs::write(&pa, xml_a).unwrap();
        fs::write(&pb, xml_b).unwrap();

        let law_a = crate::law::law_of(
            r#"{"id":"100001","name":"근로기한법","kind":"법률","file":"dup.xml","context":false,"articles":[{"code":2000,"text":"제2조(근로시간) 1주 간의 근로시간은 휴게시간을 제외하고 40시간을 초과할 수 없다.","paras":[]}]}"#,
            false,
        );
        let law_b = crate::law::law_of(
            r#"{"id":"777777","name":"무관한법","kind":"법률","file":"dup.xml","context":false,"articles":[{"code":1000,"text":"제1조(목적) 목적.","paras":[]}]}"#,
            false,
        );

        let files = vec![
            pa.to_string_lossy().into_owned(),
            pb.to_string_lossy().into_owned(),
        ];
        run(&[law_a, law_b], &out, false, "20261209", &files).unwrap();
        let hours_txt = fs::read_to_string(out.join("hours.jsonl")).unwrap();
        assert!(
            hours_txt.contains("\"expired\": \"20201231\""),
            "동명 파일 충돌 시에도 대상 법령의 부칙 효력 기한(20201231)이 보존되어야 함: {hours_txt}"
        );
        assert!(
            !stale_lean.exists(),
            "짝이 0건일 때 기존 HoursChecks.lean 이 삭제되어야 함"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scope_sub_checks_excluded_ages_and_atoms() {
        let g = Scope {
            age: (0, None),
            atoms: vec![],
            ex_ages: vec![(0, Some(18))],
            ex_atoms: vec!["임신".into()],
        };
        // 적극 요건은 같거나 좁아도 제외 조건을 지키지 않으면 `scope_sub` false
        let s_missing_excl = Scope {
            age: (15, None),
            atoms: vec![],
            ex_ages: vec![],
            ex_atoms: vec![],
        };
        assert!(scope_psub(&s_missing_excl, &g));
        assert!(!scope_sub(&s_missing_excl, &g));

        // 18세 이상(0..18과 서로소)이고 임신 제외도 가지면 `scope_sub` true
        let s_ok = Scope {
            age: (18, None),
            atoms: vec!["특수".into()],
            ex_ages: vec![],
            ex_atoms: vec!["임신".into()],
        };
        assert!(scope_sub(&s_ok, &g));

        // 부분 제외 포함·서로소와 빈 나이 구간 (#771, Lean 예와 같은 값)
        let s_partial = Scope {
            age: (0, Some(15)),
            atoms: vec![],
            ex_ages: vec![(10, Some(15))],
            ex_atoms: vec![],
        };
        let g_partial = Scope {
            age: (0, Some(15)),
            atoms: vec![],
            ex_ages: vec![(10, Some(20))],
            ex_atoms: vec![],
        };
        assert!(scope_sub(&s_partial, &g_partial));
        let a_disj = Scope {
            age: (0, Some(20)),
            atoms: vec![],
            ex_ages: vec![(10, Some(20))],
            ex_atoms: vec![],
        };
        let b_disj = Scope {
            age: (10, Some(30)),
            atoms: vec![],
            ex_ages: vec![],
            ex_atoms: vec![],
        };
        assert!(scope_disj(&a_disj, &b_disj));
        assert!(iv_sub((10, Some(10)), (0, Some(5))));
        // 제외 구간이 많아도 sweep으로 덮음·틈을 가린다 (역순 30개 구간, Lean 예와 같은 값)
        let many: Vec<(i64, Option<i64>)> = (0..30).rev().map(|k| (k, Some(k + 1))).collect();
        assert!(iv_covers(&many, (0, Some(30))));
        assert!(!iv_covers(&many, (0, Some(31))));
        assert!(iv_covers(&[], (10, Some(10))));
        assert!(!iv_covers(&[], (0, None)));
    }

    /// INV-10: `resolve_xml_bytes`는 후보 XML의 SHA-256을 64자 zero-padded 소문자 hex로 계산해
    /// `want_sha`와 대소문자 무시 비교한다. `{b:02x}` → `{b:x}` 뮤턴트면 해시 일치가 깨져
    /// 신원 점수가 높은 decoy가 대신 선택된다.
    #[test]
    fn inv10_resolve_xml_bytes_matches_zero_padded_sha256_before_identity_fallback() {
        let dir = std::env::temp_dir().join(format!("klaw_khours_hex76_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        // "abc" SHA-256 = ba7816bf… — 0x01·0x03·0x00 바이트를 포함한다.
        let p_hash = dir.join("hash-match.xml");
        let p_decoy = dir.join("identity-decoy.xml");
        fs::write(&p_hash, b"abc").unwrap();
        let decoy = r#"<?xml version="1.0" encoding="UTF-8"?>
<법령><기본정보><법령ID>100001</법령ID><법령명_한글>동일법</법령명_한글></기본정보></법령>"#;
        fs::write(&p_decoy, decoy).unwrap();

        let mut paths: HashMap<String, Vec<String>> = HashMap::new();
        paths.insert(
            "same.xml".to_string(),
            vec![
                p_decoy.to_string_lossy().into_owned(),
                p_hash.to_string_lossy().into_owned(),
            ],
        );

        let law_lower = crate::law::law_of(
            r#"{"id":"100001","name":"동일법","kind":"법률","file":"same.xml","sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad","context":false,"articles":[]}"#,
            false,
        );
        assert_eq!(
            resolve_xml_bytes(&law_lower, &paths),
            Some(b"abc".to_vec()),
            "zero-padded want_sha(소문자)와 바이트 동일한 후보가 decoy보다 우선 선택되어야 함"
        );

        let law_upper = crate::law::law_of(
            r#"{"id":"100001","name":"동일법","kind":"법률","file":"same.xml","sha256":"BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD","context":false,"articles":[]}"#,
            false,
        );
        assert_eq!(
            resolve_xml_bytes(&law_upper, &paths),
            Some(b"abc".to_vec()),
            "eq_ignore_ascii_case: 대문자 want_sha도 해시 일치로 선택되어야 함"
        );

        // 해시 불일치 시에는 신원 점수 비교로 폴백한다(양성/음성 대조, INV-10).
        let law_miss = crate::law::law_of(
            r#"{"id":"100001","name":"동일법","kind":"법률","file":"same.xml","sha256":"0000000000000000000000000000000000000000000000000000000000000000","context":false,"articles":[]}"#,
            false,
        );
        assert_eq!(
            resolve_xml_bytes(&law_miss, &paths),
            Some(decoy.as_bytes().to_vec()),
            "해시 불일치 시 신원 점수가 높은 decoy로 폴백해야 함"
        );

        // 64 KiB 경계(65537B) 내용의 다이제스트는 선행 0x00 바이트('008ffc…')로 시작한다.
        let p_boundary = dir.join("boundary.xml");
        fs::write(&p_boundary, vec![b'a'; 65537]).unwrap();
        let mut paths_boundary: HashMap<String, Vec<String>> = HashMap::new();
        paths_boundary.insert(
            "same.xml".to_string(),
            vec![
                p_decoy.to_string_lossy().into_owned(),
                p_boundary.to_string_lossy().into_owned(),
            ],
        );
        let law_boundary = crate::law::law_of(
            r#"{"id":"100001","name":"동일법","kind":"법률","file":"same.xml","sha256":"008ffc88d3c96a9f307524eb361e47c5222a887fc45fa0c1fb8d429c5c23b430","context":false,"articles":[]}"#,
            false,
        );
        assert_eq!(
            resolve_xml_bytes(&law_boundary, &paths_boundary),
            Some(vec![b'a'; 65537]),
            "선행 0x00 바이트를 포함한 65537B 다이제스트도 해시 일치로 선택되어야 함"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
