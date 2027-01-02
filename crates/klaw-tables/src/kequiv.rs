//! ksem/kequiv.py 포팅: 명시한 국세·지방세 누진 세율표 짝의 함수 동치 검사.

use crate::frac::{q_int, Q};
use crate::json::J;
use crate::ktax::{lean_row, Row, Table};
use crate::lean::{lean_doc, prune_stale_lean_checked, write_if_changed};
use crate::py::split_ws;
use crate::re::{rx, sub};
use crate::specs::{Key, PAIR_SPECS};
use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{Signed, Zero};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

fn table_key(t: &Table) -> (String, i64, i64, i64, i64) {
    (t.law_name.clone(), t.art, t.para, t.item, t.bx)
}

fn key_owned(k: &Key) -> (String, i64, i64, i64, i64) {
    (k.0.to_string(), k.1, k.2, k.3, k.4 as i64)
}

pub fn normalize_form(text: &str) -> String {
    static R: OnceLock<regex::Regex> = OnceLock::new();
    let r = R.get_or_init(|| rx(r"\s*([()])\s*"));
    let t: String = text.nfkc().collect();
    let t = split_ws(&t).collect::<Vec<_>>().join(" ");
    sub(r, &t, |c| c[1].to_string())
}

fn row_contains(r: &Row, x: &BigInt) -> bool {
    let low = if r.lo_in { *x >= r.rg.lo } else { *x > r.rg.lo };
    let high = match &r.rg.hi {
        None => true,
        Some(h) => {
            if r.hi_in {
                x <= h
            } else {
                x < h
            }
        }
    };
    low && high
}

fn table_value(rows: &[Row], x: &BigInt) -> Option<Q> {
    for r in rows {
        if row_contains(r, x) {
            let d = x - &r.thr;
            let d = if d.is_negative() { BigInt::zero() } else { d };
            return Some(Q::new(&r.base * &r.den + d * &r.num, r.den.clone()));
        }
    }
    None
}

fn row_corresponds(n: &Row, l: &Row, s: &BigInt) -> bool {
    let ten = BigInt::from(10);
    n.rg.lo == s * &l.rg.lo
        && n.rg.hi == l.rg.hi.as_ref().map(|h| s * h)
        && n.lo_in == l.lo_in
        && n.hi_in == l.hi_in
        && n.base == &ten * &l.base
        && n.thr == s * &l.thr
        && s * &n.num * &l.den == &ten * &l.num * &n.den
        && n.den > BigInt::zero()
        && l.den > BigInt::zero()
}

fn candidates(national: &[Row], local: &[Row], s: &BigInt) -> Vec<BigInt> {
    let mut points: BTreeSet<BigInt> = BTreeSet::new();
    points.insert(BigInt::zero());
    for r in local {
        points.insert(r.rg.lo.clone());
        if let Some(h) = &r.rg.hi {
            points.insert(h.clone());
        }
    }
    for r in national {
        for v in [Some(&r.rg.lo), r.rg.hi.as_ref()].into_iter().flatten() {
            points.insert(v.div_floor(s));
        }
    }
    let mut out = BTreeSet::new();
    for x in &points {
        for d in [-1i64, 0, 1] {
            let v = x + d;
            out.insert(if v.is_negative() { BigInt::zero() } else { v });
        }
    }
    out.into_iter().collect()
}

fn frac_json(v: &Option<Q>) -> J {
    match v {
        None => J::Null,
        Some(q) => J::Arr(vec![J::Int(q.numer().clone()), J::Int(q.denom().clone())]),
    }
}

pub struct Result1 {
    pub pair: usize,
    pub status: &'static str,
    pub relation: Option<&'static str>,
    pub cx: Option<BigInt>,
    pub json: J,
}

fn compare_tables(
    n: &Table,
    l: &Table,
    relation: &'static str,
) -> (Vec<(&'static str, J)>, &'static str, Option<BigInt>) {
    let s = BigInt::from(if relation == "R1" { 1 } else { 10 });
    let structural = n.rows.len() == l.rows.len()
        && n.rows
            .iter()
            .zip(&l.rows)
            .all(|(a, b)| row_corresponds(a, b, &s));
    let rows = J::I(l.rows.len() as i64);
    let ten = q_int(BigInt::from(10));
    for x in candidates(&n.rows, &l.rows, &s) {
        let nx = &s * &x;
        let nv = table_value(&n.rows, &nx);
        let lv = table_value(&l.rows, &x);
        let bad = match (&nv, &lv) {
            (None, None) => false,
            (Some(a), Some(b)) => *a != &ten * b,
            _ => true,
        };
        if bad {
            let kv = vec![
                ("status", J::s("counterexample")),
                ("relation", J::s(relation)),
                ("rows", rows),
                ("row_correspondence", J::Bool(structural)),
                (
                    "counterexample",
                    J::Obj(vec![
                        ("x", J::Int(x.clone())),
                        ("national_x", J::Int(nx)),
                        ("national", frac_json(&nv)),
                        ("local", frac_json(&lv)),
                    ]),
                ),
            ];
            return (kv, "counterexample", Some(x));
        }
    }
    if structural {
        return (
            vec![
                ("status", J::s("ok")),
                ("relation", J::s(relation)),
                ("rows", rows),
                ("row_correspondence", J::Bool(true)),
            ],
            "ok",
            None,
        );
    }
    (
        vec![
            ("status", J::s("hold")),
            ("relation", J::s(relation)),
            ("rows", rows),
            ("row_correspondence", J::Bool(false)),
            ("reason", J::s("rowMismatchWithoutBoundaryCounterexample")),
        ],
        "hold",
        None,
    )
}

fn label(k: &Key) -> String {
    format!("{}:{}:{}:{}:t{}", k.0, k.1, k.2, k.3, k.4)
}

pub fn scan(tables: &[Table]) -> Vec<Result1> {
    let mut by: HashMap<(String, i64, i64, i64, i64), Vec<&Table>> = HashMap::new();
    for t in tables {
        by.entry(table_key(t)).or_default().push(t);
    }
    let mut out = Vec::new();
    for (pair, (nk, lk, rel, nf, lf)) in PAIR_SPECS.iter().enumerate() {
        let mut base = vec![
            ("pair", J::I(pair as i64)),
            ("national", J::Str(label(nk))),
            ("local", J::Str(label(lk))),
        ];
        let empty = vec![];
        let ns = by.get(&key_owned(nk)).unwrap_or(&empty);
        let ls = by.get(&key_owned(lk)).unwrap_or(&empty);
        let hold = |mut base: Vec<(&'static str, J)>, why: &str| {
            base.push(("status", J::s("hold")));
            base.push(("reason", J::s(why)));
            Result1 {
                pair,
                status: "hold",
                relation: None,
                cx: None,
                json: J::Obj(base),
            }
        };
        if ns.len() != 1 || ls.len() != 1 {
            out.push(hold(
                base,
                if ns.is_empty() || ls.is_empty() {
                    "tableMissing"
                } else {
                    "tableAmbiguous"
                },
            ));
            continue;
        }
        let (n, l) = (ns[0], ls[0]);
        if !n.failed.is_empty() || !l.failed.is_empty() || n.rows.is_empty() || l.rows.is_empty() {
            out.push(hold(base, "tableUnreadable"));
            continue;
        }
        let form = |t: &Table| (normalize_form(&t.header), normalize_form(&t.lead));
        let exp = |f: &(&str, &str)| (normalize_form(f.0), normalize_form(f.1));
        if (form(n), form(l)) != (exp(nf), exp(lf)) {
            out.push(hold(base, "relationUnclear"));
            continue;
        }
        let relation: &'static str = if *rel == "R1" {
            "R1"
        } else if *rel == "R2" {
            "R2"
        } else {
            panic!("ValueError: {rel}")
        };
        let (kv, status, cx) = compare_tables(n, l, relation);
        base.extend(kv);
        out.push(Result1 {
            pair,
            status,
            relation: Some(relation),
            cx,
            json: J::Obj(base),
        });
    }
    out
}

pub fn emit(results: &[Result1], tables: &[Table], out: &Path) -> Vec<String> {
    let mut by_key: HashMap<(String, i64, i64, i64, i64), &Table> = HashMap::new();
    for t in tables {
        by_key.insert(table_key(t), t);
    }
    let mut mods = Vec::new();
    for r in results {
        if r.status != "ok" && r.status != "counterexample" {
            continue;
        }
        let p = r.pair;
        let (nk, lk, _, _, _) = &PAIR_SPECS[p];
        let (national, local) = (by_key[&key_owned(nk)], by_key[&key_owned(lk)]);
        let relation = r.relation.unwrap();
        let s = if relation == "R1" { 1 } else { 10 };
        let stem = format!("pair_{p}");
        let rows = |t: &Table| t.rows.iter().map(lean_row).collect::<Vec<_>>().join(", ");
        let mut lines: Vec<String> = vec![
            "import KLawC.Core".into(),
            "".into(),
            "/-! 국세·지방세 세율표 함수 동치. 생성됨: 손으로 고치지 말 것. -/".into(),
            "namespace KLawC.Equivs".into(),
            "open KLawC.Bracket KLawC.Equiv".into(),
            "".into(),
            format!("/-- {} -/", lean_doc(&label(nk))),
            format!("def {stem}_national : List Row := [{}]", rows(national)),
            format!("/-- {} -/", lean_doc(&label(lk))),
            format!("def {stem}_local : List Row := [{}]", rows(local)),
            "".into(),
        ];
        if r.status == "ok" {
            let corr = format!("Table.corresponds{relation}");
            let sound = format!("{}_sound", relation.to_lowercase());
            let nx = if s == 1 { "x" } else { "10 * x" };
            lines.push(format!("theorem {stem}_rows : {corr} {stem}_national {stem}_local = true := by decide +kernel"));
            lines.push(format!(
                "/-- 모든 자연수 과세표준에서 {relation} 관계가 성립한다. -/"
            ));
            lines.push(format!(
                "theorem {stem}_all (x : Nat) : related 10 (Table.eval {stem}_national ({nx})) (Table.eval {stem}_local x) :="
            ));
            lines.push(format!(
                "  {sound} {stem}_national {stem}_local {stem}_rows x"
            ));
        } else {
            let x = r.cx.as_ref().unwrap();
            lines.push(format!("theorem {stem}_counterexample : ¬ related 10 (Table.eval {stem}_national ({s} * {x})) (Table.eval {stem}_local {x}) := by decide +kernel"));
            lines.push(format!(
                "/-- x = {x}인 반례 때문에 모든 입력의 함수 동치는 성립하지 않는다. -/"
            ));
            lines.push(format!("theorem {stem}_not_all : ¬ (∀ x, related 10 (Table.eval {stem}_national ({s} * x)) (Table.eval {stem}_local x)) :="));
            lines.push(format!("  counterexample_sound {stem}_national {stem}_local {s} 10 {x} {stem}_counterexample"));
        }
        lines.push("\nend KLawC.Equivs\n".into());
        let m = format!("P{p:02}");
        write_if_changed(
            &out.join("lean/KLawC/Equivs").join(format!("{m}.lean")),
            &lines.join("\n"),
        );
        mods.push(format!("KLawC.Equivs.{m}"));
    }
    let keep: HashSet<String> = mods
        .iter()
        .map(|m| format!("{}.lean", m.rsplit('.').next().unwrap()))
        .collect();
    prune_stale_lean_checked(&out.join("lean/KLawC/Equivs"), &keep);
    mods
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ktax::{Range, Row};

    fn mk_row(lo: i64, hi: Option<i64>, base: i64, thr: i64, num: i64, den: i64) -> Row {
        Row {
            orig_row: 0,
            rg: Range {
                lo: BigInt::from(lo),
                hi: hi.map(BigInt::from),
                lo_kind: (if lo == 0 { "start" } else { "초과" }).to_string(),
                hi_kind: (if hi.is_some() { "이하" } else { "open" }).to_string(),
            },
            lo_in: lo == 0,
            hi_in: hi.is_some(),
            base: BigInt::from(base),
            thr: BigInt::from(thr),
            num: BigInt::from(num),
            den: BigInt::from(den),
            item: None,
            range_text: String::new(),
            formula_text: String::new(),
            rate: None,
        }
    }

    #[test]
    fn candidates_include_non_multiple_scaled_boundaries() {
        // 국세 경계 75는 s=10의 배수가 아니지만 x=7, 8 근처에서 반례를 탐지해야 한다.
        let nat = vec![
            mk_row(0, Some(75), 0, 0, 10, 100),
            mk_row(75, None, 75, 75, 20, 100),
        ];
        let loc = vec![
            mk_row(0, Some(10), 0, 0, 1, 100),
            mk_row(10, None, 10, 10, 2, 100),
        ];
        let s = BigInt::from(10);
        let cands = candidates(&nat, &loc, &s);
        assert!(cands.contains(&BigInt::from(7)));
        assert!(cands.contains(&BigInt::from(8)));
        let ten = q_int(BigInt::from(10));
        let found_cx = cands.iter().any(|x| {
            let nx = &s * x;
            match (table_value(&nat, &nx), table_value(&loc, x)) {
                (Some(a), Some(b)) => a != &ten * b,
                (None, None) => false,
                _ => true,
            }
        });
        assert!(found_cx, "비배수 경계 구간 불일치 반례를 찾아야 함");
    }
}
