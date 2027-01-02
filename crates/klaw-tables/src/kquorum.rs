//! 특칙과 원칙의 결의·보유 비율 요건 대조 (ksem/kquorum.py 포팅, #331).
//!
//! `klaw-tables quorum --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]`
//! OUT 에 `quorum.jsonl` 과 (--no-lean 이 아니면) `lean/KLawC/Quorums.lean` 을 쓰고,
//! 표준 출력에 `{"mods": [...], "line": "..."}` JSON 한 줄을 낸다.

use crate::json::J;
use crate::law::Law;
use crate::lean::{lean_doc, write_if_changed};
use crate::py::{is_decimal, is_space};
use crate::re::rx;
use num_bigint::BigInt;
use num_integer::Integer;
use num_rational::Ratio;
use num_traits::{One, Signed, ToPrimitive, Zero};
use rayon::prelude::*;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const NV: usize = 12;
const M: usize = 0;
const A: usize = 1;
const Y: usize = 2;
const R: usize = 3;
const T: usize = 4;
const V: usize = 5;
const H: usize = 6;
const HV: usize = 7;
const N: usize = 8;
const Z: usize = 9;
const C: usize = 10;
const S: usize = 11;

const VAR_NAMES: [&str; NV] = [
    "재적",
    "출석",
    "찬성",
    "요구",
    "발행주식총수",
    "의결권주식총수",
    "보유",
    "보유의결권주식",
    "신주",
    "자기주식",
    "동의주주",
    "총주주",
];

type Lin = ([i64; NV], i64);
type Cond = Vec<Lin>;
type Req = Vec<Cond>;

fn lin(coef: &[(usize, i64)], b: i64) -> Lin {
    let mut a = [0i64; NV];
    for &(i, c) in coef {
        a[i] += c;
    }
    (a, b)
}

fn w_cond() -> &'static [Lin] {
    static W: OnceLock<Vec<Lin>> = OnceLock::new();
    W.get_or_init(|| {
        vec![
            lin(&[(Y, -1)], 0),
            lin(&[(Y, 1), (A, -1)], 0),
            lin(&[(A, 1), (M, -1)], 0),
            lin(&[(M, -1)], -1),
            lin(&[(R, -1)], 0),
            lin(&[(R, 1), (M, -1)], 0),
            lin(&[(A, 1), (V, -1)], 0),
            lin(&[(V, 1), (T, -1)], 0),
            lin(&[(V, -1)], -1),
            lin(&[(HV, -1)], 0),
            lin(&[(HV, 1), (H, -1)], 0),
            lin(&[(HV, 1), (V, -1)], 0),
            lin(&[(H, 1), (HV, -1), (T, -1), (V, 1)], 0),
            lin(&[(N, -1)], 0),
            lin(&[(Z, -1)], 0),
            lin(&[(C, -1)], 0),
            lin(&[(C, 1), (S, -1)], 0),
            lin(&[(S, -1)], -1),
        ]
    })
}

struct Rx {
    frac: Regex,
    cmps: Vec<(Regex, &'static str)>,
    member: Regex,
    vote_total_tail: Regex,
    present: Regex,
    share_v: Regex,
    share_t: Regex,
    act_present: Regex,
    act_request: Regex,
    act_vote: Regex,
    act_hold: Regex,
    all_of: Regex,
    new_sh: Regex,
    unanimous: Regex,
    clean_tag: Regex,
    clean_share: Regex,
    paren_ratio: Regex,
    or_pat: Regex,
    lt_split: Regex,
    ws: Regex,
    att: Regex,
    yes: Regex,
    bul: Regex,
    bul_range: Regex,
    qvoc: Regex,
}

fn rxs() -> &'static Rx {
    static RX: OnceLock<Rx> = OnceLock::new();
    RX.get_or_init(|| {
        let heads = "대의원|위원|의원|이사|조합원|사원|회원|구성원|주주|수익자|사채권자";
        let cmps_raw = [
            (r"^\s*이상", "ge"),
            (r"^\s*을\s*초과하지\s*아니하", "le"),
            (r"^\s*를\s*초과하지\s*아니하", "le"),
            (r"^\s*을\s*넘지\s*아니하", "le"),
            (r"^\s*을\s*초과", "gt"),
            (r"^\s*를\s*초과", "gt"),
            (r"^\s*초과", "gt"),
            (r"^\s*이하", "le"),
            (r"^\s*이내", "le"),
            (r"^\s*의\s*범위", "le"),
            (r"^\s*미만", "lt"),
            (r"^\s*에\s*미달", "lt"),
        ];
        Rx {
            frac: rx(r"과반수|(\d[\d,]*(?:\.\d+)?)\s*분\s*의\s*(\d+(?:\.\d+)?)"),
            cmps: cmps_raw.iter().map(|&(p, c)| (rx(p), c)).collect(),
            member: rx(&format!(r"(재적|총|전체)?\s*({heads})\s*(정수|총수|전원)?\s*(?:의)?\s*$")),
            vote_total_tail: rx(r"^\s*의결권\s*의?\s*$"),
            present: rx(r"출석"),
            share_v: rx(r"의결권(?:이)?\s*있는\s*(?:발행)?\s*주식|의결권(?:이)?\s*없는\s*주식을\s*제외한\s*발행주식|중\s*의결권(?:이)?\s*있는\s*주식"),
            share_t: rx(r"발행주식\s*(?:의\s*)?총수"),
            act_present: rx(r"^\s*(?:의|가|이)?\s*출석|^\s*에\s*해당하는\s*[가-힣]+(?:가|이)\s*출석"),
            act_request: rx(r"^\s*(?:의|에\s*해당하는\s*[가-힣]+의)?\s*(?:요구|연서|청구)"),
            act_vote: rx(r"^\s*(?:의|에\s*해당하는)?\s*(?:찬성|결의|동의|의결|수로|다수로|로써|으로써|로\s|으로\s)"),
            act_hold: rx(r"^[^.]{0,30}?(?:보유|소유|가진|가지는|가지고|가질)"),
            all_of: rx(&format!(r"({heads})\s*전원\s*의\s*(출석|찬성|동의)")),
            new_sh: rx(r"신주\s*(?:및\s*이전하는\s*자기주식)?\s*의\s*총수\s*가\s*[^.]{0,30}$"),
            unanimous: rx(r"총주주의\s*동의가\s*있거나"),
            clean_tag: rx(r"<[^<>]*>"),
            clean_share: rx(r"발행주식\s*총수\s*\(\s*의결권(?:이)?\s*없는\s*주식[^()]*제외[^()]*\)"),
            paren_ratio: rx(r"\([^()]*(과반수|분\s*의\s*\d)[^()]*\)"),
            or_pat: rx(r"또는|거나"),
            lt_split: rx(r"(?:과|와|및|하고|하며|이며|이고|고,|,|에서|불구하고)\s"),
            ws: rx(r"\s+"),
            att: rx(r"출석"),
            yes: rx(r"찬성|동의"),
            bul: rx(concat!(
                r"(?:「(?P<g1>[^」]+)」\s*)?",
                r"(?P<core>제(?P<g2>\d+)조(?:의(?P<g3>\d+))?(?:\s*제(?P<g4>\d+)항)?|\s*제(?P<p2>\d+)항)",
                r"(?:\s*제(?P<g6>\d+)호(?:의(?P<g7>\d+))?)?",
                r"(?:\s*(?P<g8>[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허])목)?",
                r"(?P<tail>[^「」.]{0,30}?)(?:에도|의\s*규정에|규정에도)\s*불구하고"
            )),
            bul_range: rx(r"부터|까지|각\s*호|및|ㆍ|,"),
            qvoc: rx(r"출석|찬성|의결|결의|동의|요구|연서|발행주식|주식을|보유|소유"),
        }
    })
}

fn clean(t: &str) -> String {
    let r = rxs();
    let s = r.clean_tag.replace_all(t, " ");
    r.clean_share
        .replace_all(&s, "의결권 있는 발행주식총수")
        .into_owned()
}

fn strip_paren(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut d = 0usize;
    for ch in t.chars() {
        if ch == '(' {
            d += 1;
        } else if ch == ')' {
            d = d.saturating_sub(1);
        } else if d == 0 {
            out.push(ch);
        }
    }
    out
}

/// `re.split(r"(?<=다)\.\s|(?<=다)\.$", t)` 동치 구현
fn split_da_sentences(t: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let bytes = t.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'.' && t[..i].ends_with('다') {
            if i + 1 == bytes.len() {
                out.push(&t[start..i]);
                start = i + 1;
                out.push(&t[start..]);
                return out;
            } else if let Some(next_ch) = t[i + 1..].chars().next() {
                if is_space(next_ch) {
                    out.push(&t[start..i]);
                    i = i + 1 + next_ch.len_utf8();
                    start = i;
                    continue;
                }
            }
        }
        i += 1;
    }
    out.push(&t[start..]);
    out
}

/// `(?<!출석한)(?<!출석)\s*의결권\s*의?\s*$` 동치 구현
fn vote_total_search(lt: &str) -> bool {
    let tail = &rxs().vote_total_tail;
    for (idx, _) in lt.char_indices() {
        let prefix = &lt[..idx];
        if !prefix.ends_with("출석한") && !prefix.ends_with("출석") && tail.is_match(&lt[idx..])
        {
            return true;
        }
    }
    false
}

fn parse_dec_ratio(s: &str) -> Result<Ratio<BigInt>, &'static str> {
    let clean: String = s.chars().filter(|&c| c != ',').collect();
    if let Some((a, b)) = clean.split_once('.') {
        let digits = format!("{a}{b}");
        let n: BigInt = digits.parse().map_err(|_| "badFrac")?;
        let p10 = BigInt::from(10u32).pow(b.len() as u32);
        Ok(Ratio::new(n, p10))
    } else {
        let n: BigInt = clean.parse().map_err(|_| "badFrac")?;
        Ok(Ratio::from_integer(n))
    }
}

fn parse_frac(den_s: &str, num_s: &str) -> Result<(i64, i64), &'static str> {
    let den_r = parse_dec_ratio(den_s)?;
    if den_r.is_zero() {
        return Err("zeroDenom");
    }
    let num_r = parse_dec_ratio(num_s)?;
    let q = num_r / den_r;
    let num = q.numer().to_i64().ok_or("badFrac")?;
    let den = q.denom().to_i64().ok_or("badFrac")?;
    Ok((num, den))
}

fn atom(act: &[(usize, i64)], base: usize, num: i64, den: i64, cmp: &str) -> Lin {
    let mut coef: Vec<(usize, i64)> = Vec::new();
    if cmp == "ge" || cmp == "gt" {
        coef.push((base, num));
        for &(i, c) in act {
            coef.push((i, -(den * c)));
        }
        lin(&coef, if cmp == "ge" { 0 } else { -1 })
    } else {
        for &(i, c) in act {
            coef.push((i, den * c));
        }
        coef.push((base, -num));
        lin(&coef, if cmp == "le" { 0 } else { -1 })
    }
}

fn neg(c: Lin) -> Lin {
    let mut a = [0i64; NV];
    for i in 0..NV {
        a[i] = -c.0[i];
    }
    (a, -c.1 - 1)
}

fn char_window(s: &str, byte_start: usize, before: usize, byte_end: usize, after: usize) -> &str {
    let s_idx = s[..byte_start]
        .char_indices()
        .rev()
        .nth(before.saturating_sub(1))
        .map_or(0, |(i, _)| i);
    let e_idx = if after == 0 {
        byte_end
    } else {
        s[byte_end..]
            .char_indices()
            .nth(after)
            .map_or(s.len(), |(i, _)| byte_end + i)
    };
    &s[s_idx..e_idx]
}

fn tail_chars(s: &str, max_chars: usize) -> &str {
    if let Some((idx, _)) = s.char_indices().rev().nth(max_chars.saturating_sub(1)) {
        &s[idx..]
    } else {
        s
    }
}

fn atoms(text: &str) -> Result<(Req, BTreeSet<String>), &'static str> {
    let r = rxs();
    let t = clean(text);
    if r.paren_ratio.is_match(&t) {
        return Err("paren");
    }
    let t = strip_paren(&t);
    let fr: Vec<_> = r.frac.captures_iter(&t).collect();
    if fr.is_empty() {
        return Err("noRatio");
    }
    let n_sents = split_da_sentences(&t)
        .into_iter()
        .filter(|s| r.frac.is_match(s))
        .count();
    if n_sents > 1 {
        return Err("multiSentence");
    }
    let unanimous = r.unanimous.is_match(&t);
    let t_or = r.unanimous.replace_all(&t, " ");
    let fr_or: Vec<_> = r.frac.find_iter(&t_or).collect();
    let span = if let (Some(first), Some(last)) = (fr_or.first(), fr_or.last()) {
        char_window(&t_or, first.start(), 20, last.end(), 30)
    } else {
        ""
    };
    if r.or_pat.is_match(span) {
        return Err("or");
    }
    let mut branches: Req = if unanimous {
        vec![vec![atom(&[(C, 1)], S, 1, 1, "ge")], vec![]]
    } else {
        vec![vec![]]
    };
    let mut heads: BTreeSet<String> = BTreeSet::new();
    {
        let conj = branches.last_mut().unwrap();
        for m in r.all_of.captures_iter(&t) {
            let act_v = if &m[2] == "출석" { A } else { Y };
            conj.push(atom(&[(act_v, 1)], M, 1, 1, "ge"));
            heads.insert(m[1].to_string());
        }
        let mut prev = 0usize;
        for m in &fr {
            let full = m.get(0).unwrap();
            let left = &t[prev..full.start()];
            prev = full.end();
            let (num, den) = if full.as_str() == "과반수" {
                (1, 2)
            } else {
                parse_frac(&m[1], &m[2])?
            };
            let rest = &t[full.end()..];
            let mut cmp: Option<&'static str> = None;
            let mut clen = 0usize;
            for (rx_c, c) in &r.cmps {
                if let Some(mm) = rx_c.find(rest) {
                    cmp = Some(*c);
                    clen = mm.end();
                    break;
                }
            }
            if full.as_str() == "과반수" {
                match cmp {
                    None => {
                        cmp = Some("gt");
                        clen = 0;
                    }
                    Some("ge") => {
                        // "과반수 이상"은 관용적으로 반 초과(> 1/2)를 뜻한다.
                        cmp = Some("gt");
                    }
                    Some("lt") => {
                        // "과반수 미만"은 과반수(> 1/2)의 부정(<= 1/2, 정수 2x <= M).
                        cmp = Some("le");
                    }
                    Some(_) => {}
                }
            }
            let Some(cmp) = cmp else {
                return Err("noCmp");
            };
            let right = &rest[clen..];
            let mut lt_src = r.ws.replace_all(tail_chars(left, 60), " ").into_owned();
            lt_src.push(' ');
            let lt = r.lt_split.split(&lt_src).last().unwrap_or("");
            let base = if r.present.is_match(lt) {
                A
            } else if r.share_v.is_match(lt) {
                V
            } else if r.share_t.is_match(lt) {
                T
            } else if vote_total_search(lt) {
                heads.insert("의결권".to_string());
                M
            } else if let Some(mm) = r.member.captures(lt) {
                heads.insert(mm[2].to_string());
                M
            } else {
                return Err("base");
            };
            let act_v = if base == A {
                if r.act_present.is_match(right) {
                    return Err("act");
                }
                Y
            } else if base == T || base == V {
                if r.act_hold.is_match(right) {
                    if base == V {
                        HV
                    } else {
                        H
                    }
                } else if r.new_sh.is_match(left) {
                    N
                } else if r.act_vote.is_match(right) {
                    Y
                } else {
                    return Err("act");
                }
            } else if r.act_present.is_match(right) {
                A
            } else if r.act_request.is_match(right) {
                R
            } else if r.act_vote.is_match(right) {
                Y
            } else {
                return Err("act");
            };
            if act_v == N && left.contains("자기주식") {
                conj.push(atom(&[(N, 1), (Z, 1)], base, num, den, cmp));
            } else {
                conj.push(atom(&[(act_v, 1)], base, num, den, cmp));
            }
        }
    }
    let n_att = r.att.find_iter(&t).count();
    let used_att: usize = branches
        .iter()
        .flat_map(|b| b.iter())
        .filter(|(a, _)| a[A] != 0)
        .count();
    let n_yes = r.yes.find_iter(&t).count();
    let used_yes: usize = branches
        .iter()
        .flat_map(|b| b.iter())
        .filter(|(a, _)| a[Y] != 0 || a[C] != 0)
        .count();
    if n_att > used_att || n_yes > used_yes {
        return Err("unaccounted");
    }
    Ok((branches, heads))
}

type Q = Ratio<BigInt>;

fn q_from(v: i64) -> Q {
    Ratio::from_integer(BigInt::from(v))
}

fn fourier_motzkin(cons: &[Lin]) -> Option<Vec<BigInt>> {
    let m = cons.len();
    let mut rows: Vec<([Q; NV], Q, Vec<Q>)> = Vec::with_capacity(m);
    for (i, &(a, b)) in cons.iter().enumerate() {
        let mut qa: [Q; NV] = std::array::from_fn(|j| q_from(a[j]));
        let mut lam = vec![Q::zero(); m];
        lam[i] = Q::one();
        // 불필요한 경고를 피하려고 그대로 둠
        let _ = &mut qa;
        rows.push((qa, q_from(b), lam));
    }
    for v in 0..NV {
        let mut pos = Vec::new();
        let mut neg_ = Vec::new();
        let mut rest = Vec::new();
        for row in rows {
            if row.0[v].is_positive() {
                pos.push(row);
            } else if row.0[v].is_negative() {
                neg_.push(row);
            } else {
                rest.push(row);
            }
        }
        for (ap, bp, lp) in &pos {
            for (an, bn, ln) in &neg_ {
                let cp = -&an[v];
                let cn = &ap[v];
                let na: [Q; NV] = std::array::from_fn(|j| &cp * &ap[j] + cn * &an[j]);
                let nb = &cp * bp + cn * bn;
                let nlam: Vec<Q> = lp
                    .iter()
                    .zip(ln.iter())
                    .map(|(x, y)| &cp * x + cn * y)
                    .collect();
                rest.push((na, nb, nlam));
            }
        }
        rows = rest;
    }
    for (a, b, lam) in rows {
        if a.iter().all(|x| x.is_zero()) && b.is_negative() {
            let mut den = BigInt::one();
            for x in &lam {
                den = den.lcm(x.denom());
            }
            let den_q = Ratio::from_integer(den);
            return Some(lam.into_iter().map(|x| (x * &den_q).to_integer()).collect());
        }
    }
    None
}

fn farkas_ok(cons: &[Lin], lam: &[BigInt]) -> bool {
    if lam.len() != cons.len() || lam.iter().any(|x| x.is_negative()) {
        return false;
    }
    for j in 0..NV {
        let mut s = BigInt::zero();
        for (l, (a, _)) in lam.iter().zip(cons.iter()) {
            if a[j] != 0 {
                s += l * a[j];
            }
        }
        if !s.is_zero() {
            return false;
        }
    }
    let mut sb = BigInt::zero();
    for (l, (_, b)) in lam.iter().zip(cons.iter()) {
        if *b != 0 {
            sb += l * b;
        }
    }
    sb.is_negative()
}

fn feasible_point(cons: &[Lin]) -> Option<Vec<BigInt>> {
    let mut rows: Vec<([Q; NV], Q)> = cons
        .iter()
        .map(|&(a, b)| (std::array::from_fn(|j| q_from(a[j])), q_from(b)))
        .collect();
    let mut stages: Vec<Vec<([Q; NV], Q)>> = Vec::with_capacity(NV);
    for v in 0..NV {
        stages.push(rows.clone());
        let mut pos = Vec::new();
        let mut neg_ = Vec::new();
        let mut rest = Vec::new();
        for row in rows {
            if row.0[v].is_positive() {
                pos.push(row);
            } else if row.0[v].is_negative() {
                neg_.push(row);
            } else {
                rest.push(row);
            }
        }
        for (ap, bp) in &pos {
            for (an, bn) in &neg_ {
                let cp = -&an[v];
                let cn = &ap[v];
                let na: [Q; NV] = std::array::from_fn(|j| &cp * &ap[j] + cn * &an[j]);
                let nb = &cp * bp + cn * bn;
                rest.push((na, nb));
            }
        }
        rows = rest;
    }
    if rows
        .iter()
        .any(|(a, b)| a.iter().all(|x| x.is_zero()) && b.is_negative())
    {
        return None;
    }
    let mut x: [Q; NV] = std::array::from_fn(|_| Q::zero());
    for v in (0..NV).rev() {
        let mut lo: Option<Q> = None;
        let mut hi: Option<Q> = None;
        for (a, b) in &stages[v] {
            if a[v].is_zero() {
                continue;
            }
            let mut sum = Q::zero();
            for j in (v + 1)..NV {
                if !a[j].is_zero() && !x[j].is_zero() {
                    sum += &a[j] * &x[j];
                }
            }
            let r = (b - sum) / &a[v];
            if a[v].is_positive() {
                hi = Some(match hi {
                    Some(h) if h <= r => h,
                    _ => r,
                });
            } else {
                lo = Some(match lo {
                    Some(l) if l >= r => l,
                    _ => r,
                });
            }
        }
        let mut c = Q::zero();
        if let Some(l) = lo {
            if c < l {
                c = l;
            }
        }
        if let Some(h) = hi {
            if c > h {
                c = h;
            }
        }
        x[v] = c;
    }
    let mut k = BigInt::one();
    for q in &x {
        k = k.lcm(q.denom());
    }
    let kq = Ratio::from_integer(k);
    let xi: Vec<BigInt> = x.iter().map(|q| (q * &kq).to_integer()).collect();
    assert!(holds(&xi, cons));
    Some(xi)
}

fn holds(x: &[BigInt], c: &[Lin]) -> bool {
    c.iter().all(|(a, b)| {
        let mut s = BigInt::zero();
        for j in 0..NV {
            if a[j] != 0 {
                s += &x[j] * a[j];
            }
        }
        s <= BigInt::from(*b)
    })
}

fn entail(g: &[Lin], a: Lin) -> Option<Vec<BigInt>> {
    let mut cons = Vec::with_capacity(w_cond().len() + g.len() + 1);
    cons.extend_from_slice(w_cond());
    cons.extend_from_slice(g);
    cons.push(neg(a));
    let lam = fourier_motzkin(&cons)?;
    assert!(farkas_ok(&cons, &lam));
    Some(lam)
}

type Steps = Vec<(usize, Vec<Vec<BigInt>>)>;

fn implies(g_req: &Req, s_req: &Req) -> (Option<Steps>, Option<Vec<BigInt>>) {
    let mut steps = Vec::with_capacity(g_req.len());
    for g in g_req {
        let mut found = None;
        for (j, s) in s_req.iter().enumerate() {
            let mut ks = Vec::with_capacity(s.len());
            let mut ok = true;
            for &a in s {
                if let Some(k) = entail(g, a) {
                    ks.push(k);
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                found = Some((j, ks));
                break;
            }
        }
        if let Some(f) = found {
            steps.push(f);
        } else {
            // itertools.product(*[range(len(s)) for s in S_])
            let lens: Vec<usize> = s_req.iter().map(|s| s.len()).collect();
            if lens.iter().all(|&l| l > 0) {
                let mut pick = vec![0usize; lens.len()];
                loop {
                    let mut cons = Vec::with_capacity(w_cond().len() + g.len() + s_req.len());
                    cons.extend_from_slice(w_cond());
                    cons.extend_from_slice(g);
                    for (s, &i) in s_req.iter().zip(pick.iter()) {
                        cons.push(neg(s[i]));
                    }
                    if let Some(x) = feasible_point(&cons) {
                        return (None, Some(x));
                    }
                    // next cartesian product tuple
                    let mut pos = lens.len();
                    while pos > 0 {
                        pos -= 1;
                        pick[pos] += 1;
                        if pick[pos] < lens[pos] {
                            break;
                        }
                        pick[pos] = 0;
                        if pos == 0 {
                            return (None, None);
                        }
                    }
                    if lens.is_empty() {
                        break;
                    }
                }
            }
            return (None, None);
        }
    }
    (Some(steps), None)
}

pub struct Cert {
    rel: &'static str,
    g_to_s: Option<Steps>,
    s_to_g: Option<Steps>,
    wit_g_not_s: Option<Vec<BigInt>>,
    wit_s_not_g: Option<Vec<BigInt>>,
}

fn relation(g_req: &Req, s_req: &Req) -> Result<Cert, &'static str> {
    let (gs, wg) = implies(g_req, s_req);
    let (sg, ws) = implies(s_req, g_req);
    if (gs.is_none() && wg.is_none()) || (sg.is_none() && ws.is_none()) {
        return Err("split");
    }
    let rel = match (gs.is_some(), sg.is_some()) {
        (true, true) => "same",
        (true, false) => "wider",
        (false, true) => "narrower",
        (false, false) => "apart",
    };
    if let Some(ref x) = wg {
        assert!(holds(x, w_cond()));
        assert!(g_req.iter().any(|g| holds(x, g)) && !s_req.iter().any(|s| holds(x, s)));
    }
    if let Some(ref x) = ws {
        assert!(holds(x, w_cond()));
        assert!(s_req.iter().any(|s| holds(x, s)) && !g_req.iter().any(|g| holds(x, g)));
    }
    Ok(Cert {
        rel,
        g_to_s: gs,
        s_to_g: sg,
        wit_g_not_s: wg,
        wit_s_not_g: ws,
    })
}

struct BulMatch<'a> {
    g1: Option<&'a str>,
    g2: Option<&'a str>,
    g3: Option<&'a str>,
    g4: Option<&'a str>,
    p2: Option<&'a str>,
    g6: Option<&'a str>,
    g7: Option<&'a str>,
    g8: Option<&'a str>,
    tail: &'a str,
}

const MOK_CHARS: &str = "가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허";

fn mok_code(s: Option<&str>) -> i64 {
    s.and_then(|x| x.chars().next())
        .and_then(|ch| MOK_CHARS.chars().position(|c| c == ch))
        .map_or(0, |i| (i + 1) as i64)
}

/// 조·항·호·목을 분리한 단위 목록 (art_code, para_no, item_no, mok_no, text).
fn quorum_units(law: &Law) -> Vec<(i64, i64, i64, i64, String)> {
    let mut out = Vec::new();
    for a in &law.articles {
        if !law.art_live(a) {
            continue;
        }
        if !a.text.is_empty() {
            out.push((a.code, 0, 0, 0, a.text.clone()));
        }
        for p in &a.paras {
            if !law.para_live(a, p) {
                continue;
            }
            if !p.text.is_empty() {
                out.push((a.code, p.no, 0, 0, p.text.clone()));
            }
            for it in &p.items {
                if !law.item_live(a, p, it) {
                    continue;
                }
                if !it.text.is_empty() {
                    out.push((a.code, p.no, it.no, 0, it.text.clone()));
                }
                for sb in &it.subs {
                    if !law.sub_live(a, p, it, sb) {
                        continue;
                    }
                    if !sb.text.is_empty() {
                        out.push((a.code, p.no, it.no, sb.no, sb.text.clone()));
                    }
                }
            }
        }
    }
    out
}

fn is_bul_blocked(c: char) -> bool {
    c == '조' || c == '의' || is_decimal(c) || is_space(c)
}

fn find_buls<'a>(text: &'a str) -> Vec<BulMatch<'a>> {
    let r = &rxs().bul;
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(m) = r.captures_at(text, pos) else {
            break;
        };
        let full = m.get(0).unwrap();
        let g2 = m.name("g2").map(|x| x.as_str());
        let core = m.name("core").unwrap();
        if g2.is_none() {
            if let Some(prev) = text[..core.start()].chars().next_back() {
                if is_bul_blocked(prev) {
                    let step = text[full.start()..]
                        .chars()
                        .next()
                        .map_or(1, |c| c.len_utf8());
                    pos = full.start() + step;
                    continue;
                }
            }
        }
        pos = full.end();
        out.push(BulMatch {
            g1: m.name("g1").map(|x| x.as_str()),
            g2,
            g3: m.name("g3").map(|x| x.as_str()),
            g4: m.name("g4").map(|x| x.as_str()),
            p2: m.name("p2").map(|x| x.as_str()),
            g6: m.name("g6").map(|x| x.as_str()),
            g7: m.name("g7").map(|x| x.as_str()),
            g8: m.name("g8").map(|x| x.as_str()),
            tail: m.name("tail").map_or("", |x| x.as_str()),
        });
    }
    out
}

pub struct Pair {
    pub law: Value,
    pub law_name: String,
    pub art: i64,
    pub para: i64,
    pub item: i64,
    pub gen_law: Value,
    pub gen_name: String,
    pub gen_art: i64,
    pub gen_para: i64,
    pub gen_item: i64,
    pub special: Req,
    pub general: Req,
    pub cert: Cert,
    pub special_text: String,
    pub general_text: String,
}

fn val_to_j(v: &Value) -> J {
    match v {
        Value::String(s) => J::Str(s.clone()),
        Value::Number(n) => J::I(n.as_i64().unwrap_or(0)),
        _ => J::Null,
    }
}

fn scan(laws: &[Law]) -> (Vec<Pair>, BTreeMap<String, i64>) {
    // 비문맥(!context) 대상 법령이 이미 있으면 뒤따르는 문맥(context) 그림자가 덮어쓰지 못하게 한다 (#547).
    let mut by: HashMap<&str, usize> = HashMap::with_capacity(laws.len());
    for (idx, l) in laws.iter().enumerate() {
        by.entry(&l.name)
            .and_modify(|prev| {
                if laws[*prev].is_context() || !l.is_context() {
                    *prev = idx;
                }
            })
            .or_insert(idx);
    }
    // 각 법령의 units 를 한 번씩만 지연 계산
    let unit_cache: Vec<OnceLock<Vec<(i64, i64, i64, i64, String)>>> =
        (0..laws.len()).map(|_| OnceLock::new()).collect();
    let get_units = |idx: usize| -> &[(i64, i64, i64, i64, String)] {
        unit_cache[idx].get_or_init(|| quorum_units(&laws[idx]))
    };

    let r = rxs();
    let per_law: Vec<(Vec<Pair>, BTreeMap<String, i64>)> = laws
        .par_iter()
        .enumerate()
        .map(|(li, l)| {
            let mut pairs = Vec::new();
            let mut why: BTreeMap<String, i64> = BTreeMap::new();
            if l.is_context() {
                return (pairs, why);
            }
            for &(art, para, item, _mok, ref text) in get_units(li) {
                if !text.contains("불구하고") || !r.frac.is_match(text) {
                    continue;
                }
                if !r.qvoc.is_match(text) {
                    *why.entry("outOfScope".to_string()).or_insert(0) += 1;
                    continue;
                }
                let ms = find_buls(text);
                if ms.len() != 1 {
                    let k = if ms.is_empty() {
                        "bulShape"
                    } else {
                        "bulCount"
                    };
                    *why.entry(k.to_string()).or_insert(0) += 1;
                    continue;
                }
                let m = &ms[0];
                if r.bul_range.is_match(m.tail) {
                    *why.entry("bulRange".to_string()).or_insert(0) += 1;
                    continue;
                }
                if m.g2.is_none() && m.g1.is_some() {
                    *why.entry("bulShape".to_string()).or_insert(0) += 1;
                    continue;
                }
                let ln = m.g1.unwrap_or(l.name.as_str());
                let tidx = if let Some(g1) = m.g1 {
                    let Some(&idx) = by.get(g1) else {
                        *why.entry("noLaw".to_string()).or_insert(0) += 1;
                        continue;
                    };
                    idx
                } else {
                    li
                };
                let ta = if let Some(g2) = m.g2 {
                    g2.parse::<i64>().unwrap() * 1000
                        + m.g3.map_or(0, |s| s.parse::<i64>().unwrap())
                } else {
                    art
                };
                let tp = m.g4.or(m.p2).map_or(0, |s| s.parse::<i64>().unwrap());
                let ti = m.g6.map_or(0, |s| s.parse::<i64>().unwrap()) * 1000
                    + m.g7.map_or(0, |s| s.parse::<i64>().unwrap());
                let tm = mok_code(m.g8);
                let mut tgt: Vec<&(i64, i64, i64, i64, String)> = get_units(tidx)
                    .iter()
                    .filter(|u| {
                        u.0 == ta
                            && (tp == 0 || u.1 == tp)
                            && (ti == 0 || u.2 == ti)
                            && (tm == 0 || u.3 == tm)
                            && r.frac.is_match(&u.4)
                    })
                    .collect();
                if tgt.is_empty() {
                    *why.entry("targetNoRatio".to_string()).or_insert(0) += 1;
                    continue;
                }
                if ti == 0 && tm == 0 {
                    let top: Vec<_> = tgt
                        .iter()
                        .copied()
                        .filter(|u| u.2 == 0 && u.3 == 0)
                        .collect();
                    if !top.is_empty() {
                        tgt = top;
                    }
                } else if ti != 0 && tm == 0 {
                    let top: Vec<_> = tgt.iter().copied().filter(|u| u.3 == 0).collect();
                    if !top.is_empty() {
                        tgt = top;
                    }
                }
                if tgt.len() != 1 {
                    *why.entry("targetMany".to_string()).or_insert(0) += 1;
                    continue;
                }
                let (sb, hs) = match atoms(text) {
                    Ok(v) => v,
                    Err(e) => {
                        *why.entry(format!("special:{e}")).or_insert(0) += 1;
                        continue;
                    }
                };
                let (gb, hg) = match atoms(&tgt[0].4) {
                    Ok(v) => v,
                    Err(e) => {
                        *why.entry(format!("general:{e}")).or_insert(0) += 1;
                        continue;
                    }
                };
                if hs != hg && !hs.is_empty() && !hg.is_empty() {
                    *why.entry("headDiffers".to_string()).or_insert(0) += 1;
                    continue;
                }
                let cert = match relation(&gb, &sb) {
                    Ok(c) => c,
                    Err(e) => {
                        *why.entry(e.to_string()).or_insert(0) += 1;
                        continue;
                    }
                };
                let st: String = r.ws.replace_all(text, " ").chars().take(300).collect();
                let gt: String = r.ws.replace_all(&tgt[0].4, " ").chars().take(300).collect();
                pairs.push(Pair {
                    law: l.id.clone(),
                    law_name: l.name.clone(),
                    art,
                    para,
                    item,
                    gen_law: laws[tidx].id.clone(),
                    gen_name: ln.to_string(),
                    gen_art: tgt[0].0,
                    gen_para: tgt[0].1,
                    gen_item: tgt[0].2,
                    special: sb,
                    general: gb,
                    cert,
                    special_text: st,
                    general_text: gt,
                });
            }
            (pairs, why)
        })
        .collect();

    let mut all_pairs = Vec::new();
    let mut all_why: BTreeMap<String, i64> = BTreeMap::new();
    for (ps, ws) in per_law {
        all_pairs.extend(ps);
        for (k, v) in ws {
            *all_why.entry(k).or_insert(0) += v;
        }
    }
    (all_pairs, all_why)
}

fn lin_lean(c: &Lin) -> String {
    let mut end = NV;
    while end > 0 && c.0[end - 1] == 0 {
        end -= 1;
    }
    let coeffs: Vec<String> = c.0[..end].iter().map(|x| x.to_string()).collect();
    format!("⟨[{}], {}⟩", coeffs.join(", "), c.1)
}

fn cond_lean(c: &[Lin]) -> String {
    let items: Vec<String> = c.iter().map(lin_lean).collect();
    format!("[{}]", items.join(", "))
}

fn req_lean(r: &Req) -> String {
    let items: Vec<String> = r.iter().map(|c| cond_lean(c)).collect();
    format!("[{}]", items.join(", "))
}

fn steps_lean(st: &Steps) -> String {
    let items: Vec<String> = st
        .iter()
        .map(|(j, ks)| {
            let kss: Vec<String> = ks
                .iter()
                .map(|k| {
                    let nums: Vec<String> = k.iter().map(|x| x.to_string()).collect();
                    format!("[{}]", nums.join(", "))
                })
                .collect();
            format!("({j}, [{}])", kss.join(", "))
        })
        .collect();
    format!("[{}]", items.join(", "))
}

fn locstr(a: i64, p: i64, i: i64) -> String {
    let mut s = format!("제{}조", a.div_euclid(1000));
    let b = a.rem_euclid(1000);
    if b != 0 {
        s.push_str(&format!("의{b}"));
    }
    if p != 0 {
        s.push_str(&format!("제{p}항"));
    }
    if i != 0 {
        s.push_str(&format!("제{}호", i.div_euclid(1000)));
    }
    s
}

fn lean_pair(k: usize, p: &Pair) -> String {
    let mut out = vec![
        format!(
            "/-- [{}] {} {} (특칙) ↔ {} {} (원칙) -/",
            p.cert.rel,
            lean_doc(&p.law_name),
            locstr(p.art, p.para, p.item),
            lean_doc(&p.gen_name),
            locstr(p.gen_art, p.gen_para, p.gen_item)
        ),
        format!("def s{k} : Req := {}", req_lean(&p.special)),
        format!("def g{k} : Req := {}", req_lean(&p.general)),
    ];
    if let Some(ref st) = p.cert.g_to_s {
        out.push(format!(
            "/-- 원칙을 채우면 특칙도 채운다. -/\ntheorem p{k}_g_to_s : ∀ x, holds x W → holdsR x g{k} → holdsR x s{k} :=\n  covers_sound W s{k} g{k} {} (by decide +kernel)",
            steps_lean(st)
        ));
    }
    if let Some(ref st) = p.cert.s_to_g {
        out.push(format!(
            "/-- 특칙을 채우면 원칙도 채운다. -/\ntheorem p{k}_s_to_g : ∀ x, holds x W → holdsR x s{k} → holdsR x g{k} :=\n  covers_sound W g{k} s{k} {} (by decide +kernel)",
            steps_lean(st)
        ));
    }
    for (wit, a, b, what) in [
        (
            &p.cert.wit_g_not_s,
            "g",
            "s",
            "원칙은 채우고 특칙은 채우지 않는",
        ),
        (
            &p.cert.wit_s_not_g,
            "s",
            "g",
            "특칙은 채우고 원칙은 채우지 않는",
        ),
    ] {
        if let Some(ref x) = wit {
            let xs: Vec<String> = x.iter().map(|v| v.to_string()).collect();
            out.push(format!(
                "/-- {what} 배정 -/\ntheorem p{k}_{a}_not_{b} : holds (env [{}]) W ∧ holdsR (env [{}]) {a}{k} ∧ ¬ holdsR (env [{}]) {b}{k} := by decide +kernel",
                xs.join(", "), xs.join(", "), xs.join(", ")
            ));
        }
    }
    format!("{}\n", out.join("\n"))
}

fn emit(pairs: &[Pair], out: &Path) -> Vec<&'static str> {
    let qpath = out.join("lean").join("KLawC").join("Quorums.lean");
    if pairs.is_empty() {
        crate::lean::remove_stale_lean_file_checked(&qpath);
        return vec![];
    }
    let var_desc: Vec<String> = VAR_NAMES
        .iter()
        .enumerate()
        .map(|(i, n)| format!("{i} {n}"))
        .collect();
    let mut body = vec![
        "import KLawC.Core".into(),
        "".into(),
        "/-! 특칙(…에도 불구하고)과 인용한 원칙의 결의·보유 비율 요건 대조. 생성됨: 손으로 고치지 말 것.".into(),
        format!("변수: {} -/", var_desc.join(", ")),
        "namespace KLawC.Quorums".into(),
        "open KLawC.Quorum KLawC.Farkas".into(),
        "".into(),
        "/-- 변수 사이의 기본 관계 -/".into(),
        format!("def W : Cond := {}", cond_lean(w_cond())),
        "".into(),
    ];
    for (k, p) in pairs.iter().enumerate() {
        body.push(lean_pair(k, p));
    }
    body.push("end KLawC.Quorums\n".into());
    write_if_changed(
        &out.join("lean").join("KLawC").join("Quorums.lean"),
        &body.join("\n"),
    );
    vec!["KLawC.Quorums"]
}

fn req_to_j(r: &Req) -> J {
    J::Arr(
        r.iter()
            .map(|cond| {
                J::Arr(
                    cond.iter()
                        .map(|(a, b)| {
                            J::Arr(vec![J::Arr(a.iter().map(|&v| J::I(v)).collect()), J::I(*b)])
                        })
                        .collect(),
                )
            })
            .collect(),
    )
}

fn steps_to_j(st: &Option<Steps>) -> J {
    match st {
        None => J::Null,
        Some(v) => J::Arr(
            v.iter()
                .map(|(j, ks)| {
                    J::Arr(vec![
                        J::I(*j as i64),
                        J::Arr(
                            ks.iter()
                                .map(|k| J::Arr(k.iter().map(|x| J::Int(x.clone())).collect()))
                                .collect(),
                        ),
                    ])
                })
                .collect(),
        ),
    }
}

fn wit_to_j(w: &Option<Vec<BigInt>>) -> J {
    match w {
        None => J::Null,
        Some(v) => J::Arr(v.iter().map(|x| J::Int(x.clone())).collect()),
    }
}

fn write_jsonl(pairs: &[Pair], out: &Path) {
    let mut f =
        BufWriter::new(File::create(out.join("quorum.jsonl")).expect("quorum.jsonl 을 열지 못함"));
    let mut line = String::new();
    for p in pairs {
        line.clear();
        J::Obj(vec![
            ("law", val_to_j(&p.law)),
            ("law_name", J::s(&p.law_name)),
            ("art", J::I(p.art)),
            ("para", J::I(p.para)),
            ("item", J::I(p.item)),
            ("gen_law", val_to_j(&p.gen_law)),
            ("gen_name", J::s(&p.gen_name)),
            ("gen_art", J::I(p.gen_art)),
            ("gen_para", J::I(p.gen_para)),
            ("gen_item", J::I(p.gen_item)),
            ("special", req_to_j(&p.special)),
            ("general", req_to_j(&p.general)),
            ("relation", J::s(p.cert.rel)),
            ("g_to_s", steps_to_j(&p.cert.g_to_s)),
            ("s_to_g", steps_to_j(&p.cert.s_to_g)),
            ("wit_g_not_s", wit_to_j(&p.cert.wit_g_not_s)),
            ("wit_s_not_g", wit_to_j(&p.cert.wit_s_not_g)),
            ("special_text", J::s(&p.special_text)),
            ("general_text", J::s(&p.general_text)),
        ])
        .write(&mut line);
        line.push('\n');
        f.write_all(line.as_bytes()).unwrap();
    }
    f.flush().unwrap();
}

fn summary(pairs: &[Pair], why: &BTreeMap<String, i64>) -> String {
    let (mut same, mut wider, mut narrower, mut apart) = (0i64, 0, 0, 0);
    for p in pairs {
        match p.cert.rel {
            "same" => same += 1,
            "wider" => wider += 1,
            "narrower" => narrower += 1,
            "apart" => apart += 1,
            _ => {}
        }
    }
    let tail = if why.is_empty() {
        String::new()
    } else {
        let parts: Vec<String> = why
            .iter()
            .filter(|(k, _)| k.as_str() != "outOfScope")
            .map(|(k, v)| format!("{k} {v}"))
            .collect();
        let oos = why.get("outOfScope").copied().unwrap_or(0);
        format!(" (읽지 못함: {}; 범위 밖 {oos})", parts.join(", "))
    };
    format!(
        "[4e quorum] 특칙·원칙 비율 요건 {}짝 대조: same {same}, wider {wider}, narrower {narrower}, apart {apart}{tail}",
        pairs.len()
    )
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
    let out = out.unwrap_or_else(|| cli::usage("--out 이 없습니다"));
    let laws_path = laws_path.unwrap_or_else(|| cli::usage("--laws 가 없습니다"));
    cli::init_pool(jobs.unwrap_or(0));
    std::fs::create_dir_all(&out).unwrap_or_else(|e| {
        crate::die_msg(&format!("{} 를 만들지 못했습니다: {e}", out.display()))
    });
    let (laws, _input) =
        crate::law::read_laws_compact(&laws_path).unwrap_or_else(|e| crate::die_msg(&e));
    let out_j = run(&laws, &out, no_lean);
    crate::print_summary(&out_j);
}

pub fn run(laws: &[Law], out: &Path, no_lean: bool) -> J {
    let (pairs, why) = scan(laws);
    write_jsonl(&pairs, out);
    let mods = if no_lean { vec![] } else { emit(&pairs, out) };
    let line = summary(&pairs, &why);
    J::Obj(vec![
        ("mods", J::Arr(mods.into_iter().map(J::s).collect())),
        ("line", J::Str(line)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn law(raw: &str) -> Law {
        crate::law::law_of(raw, false)
    }

    #[test]
    fn scan_preserves_non_context_law_over_later_context_shadow() {
        let raw = law(
            r#"{"id":"RAW","name":"시험정족수법","kind":"법률","context":false,"articles":[{"code":1000,"text":"제1조(위원회의 의결)","paras":[{"no":1,"text":"① 위원회의 회의는 재적위원 과반수의 출석과 출석위원 과반수의 찬성으로 의결한다.","items":[]},{"no":2,"text":"② 제1항에도 불구하고 해산에 관한 사항은 재적위원 과반수의 출석과 출석위원 3분의 2 이상의 찬성으로 의결한다.","items":[]}]}]}"#,
        );
        let context = law(
            r#"{"id":"CTX","name":"시험정족수법","kind":"법률","context":true,"articles":[{"code":1000,"text":"","paras":[]}]}"#,
        );
        let (pairs, why) = scan(&[raw, context]);
        assert_eq!(
            pairs.len(),
            1,
            "trailing context shadow must not erase quorum pair: {why:?}"
        );
        assert_eq!(pairs[0].law, Value::String("RAW".to_string()));
        assert_eq!(pairs[0].gen_law, Value::String("RAW".to_string()));
        assert_eq!(pairs[0].cert.rel, "narrower");
    }

    #[test]
    fn scan_resolves_cross_law_target_to_non_context_law_over_context_shadow() {
        let target = law(
            r#"{"id":"TARGET_RAW","name":"시험정족수법","kind":"법률","context":false,"articles":[{"code":1000,"text":"제1조(위원회의 의결) 위원회의 회의는 재적위원 과반수의 출석과 출석위원 과반수의 찬성으로 의결한다.","paras":[]}]}"#,
        );
        let special = law(
            r#"{"id":"SPECIAL","name":"시험정족수특례법","kind":"법률","context":false,"articles":[{"code":1000,"text":"제1조(해산의 특례) 「시험정족수법」 제1조에도 불구하고 해산에 관한 사항은 재적위원 과반수의 출석과 출석위원 3분의 2 이상의 찬성으로 의결한다.","paras":[]}]}"#,
        );
        let context = law(
            r#"{"id":"TARGET_CTX","name":"시험정족수법","kind":"법률","context":true,"articles":[{"code":1000,"text":"","paras":[]}]}"#,
        );
        let (pairs, why) = scan(&[target, special, context]);
        assert_eq!(
            pairs.len(),
            1,
            "cross-law target must not resolve to context shadow: {why:?}"
        );
        assert_eq!(pairs[0].law, Value::String("SPECIAL".to_string()));
        assert_eq!(pairs[0].gen_law, Value::String("TARGET_RAW".to_string()));
        assert_eq!(pairs[0].cert.rel, "narrower");
    }

    #[test]
    fn scan_uses_non_context_law_after_earlier_context_shadow() {
        let context = law(
            r#"{"id":"CTX","name":"시험정족수법","kind":"법률","context":true,"articles":[{"code":1000,"text":"","paras":[]}]}"#,
        );
        let raw = law(
            r#"{"id":"RAW","name":"시험정족수법","kind":"법률","context":false,"articles":[{"code":1000,"text":"제1조(위원회의 의결)","paras":[{"no":1,"text":"① 위원회의 회의는 재적위원 과반수의 출석과 출석위원 과반수의 찬성으로 의결한다.","items":[]},{"no":2,"text":"② 제1항에도 불구하고 해산에 관한 사항은 재적위원 과반수의 출석과 출석위원 3분의 2 이상의 찬성으로 의결한다.","items":[]}]}]}"#,
        );
        let (pairs, why) = scan(&[context, raw]);
        assert_eq!(
            pairs.len(),
            1,
            "earlier context shadow must not hide later raw law: {why:?}"
        );
        assert_eq!(pairs[0].law, Value::String("RAW".to_string()));
        assert_eq!(pairs[0].gen_law, Value::String("RAW".to_string()));
    }

    #[test]
    fn quorum_handles_branch_item_mok_share_particle_majority_lt_and_decimal_denom() {
        // 1) 제2호의2·목 지정, 2) 의결권이 있는, 3) 과반수 미만(<=1/2 vs >1/2 -> apart), 4) 2.5분의 1
        let doc = law(
            r#"{"id":"Q609","name":"시험정족수특례법","kind":"법률","context":false,"articles":[
                {"code":1000,"text":"","paras":[
                    {"no":1,"text":"① 다음 각 호의 구분에 따른다.","items":[
                        {"no":2000,"text":"2. 재적위원 3분의 1 이상의 출석으로 의결한다.","subs":[]},
                        {"no":2002,"text":"2의2. 다음 각 목의 구분에 따른다.","subs":[
                            {"no":1,"text":"가. 의결권이 있는 발행주식 총수의 2.5분의 1 이상을 보유한 주주가 청구한다."},
                            {"no":2,"text":"나. 재적위원 과반수의 출석과 출석위원 과반수의 찬성으로 의결한다."}
                        ]}
                    ]},
                    {"no":2,"text":"② 제1항제2호의2가목에도 불구하고 의결권이 있는 발행주식 총수의 2분의 1 이상을 보유한 주주가 청구한다.","items":[]},
                    {"no":3,"text":"③ 제1항제2호의2나목에도 불구하고 재적위원 과반수의 출석과 출석위원 과반수 미만의 찬성으로 의결한다.","items":[]}
                ]}
            ]}"#,
        );
        let (pairs, why) = scan(&[doc]);
        assert_eq!(
            pairs.len(),
            2,
            "호의2·목·소수분모·의결권이·과반수미만 2쌍이 잡혀야 함: {why:?}"
        );
        // 2.5분의 1 = 2/5 (40%) vs 1/2 (50%) -> 1/2 이상이 2/5 이상보다 narrower
        let p_share = pairs.iter().find(|p| p.para == 2).expect("2항 쌍");
        assert_eq!(p_share.gen_item, 2002);
        assert_eq!(p_share.cert.rel, "narrower");
        assert_eq!(p_share.general[0][0].0[V], 2); // 2/5 의 분자 2 * V
        assert_eq!(p_share.general[0][0].0[HV], -5); // 2/5 의 분모 -5 * HV
        assert_eq!(p_share.general[0][0].1, 0); // ge (2V - 5HV <= 0)

        // 과반수 찬성 (> 1/2) vs 과반수 미만 찬성 (<= 1/2) -> apart!
        let p_lt = pairs.iter().find(|p| p.para == 3).expect("3항 쌍");
        assert_eq!(p_lt.gen_item, 2002);
        assert_eq!(p_lt.cert.rel, "apart");
    }

    #[test]
    fn scan_resolves_self_reference_to_own_law_when_duplicate_non_context_names_exist() {
        let ord_a = law(
            r#"{"id":"ORD_A","name":"시험위원회 운영 조례","kind":"조례","context":false,"articles":[{"code":1000,"text":"제1조(의결)","paras":[{"no":1,"text":"① 위원회의 회의는 재적위원 과반수의 출석과 출석위원 과반수의 찬성으로 의결한다.","items":[]},{"no":2,"text":"② 제1항에도 불구하고 해산에 관한 사항은 재적위원 과반수의 출석과 출석위원 3분의 2 이상의 찬성으로 의결한다.","items":[]}]}]}"#,
        );
        let ord_b = law(
            r#"{"id":"ORD_B","name":"시험위원회 운영 조례","kind":"조례","context":false,"articles":[{"code":1000,"text":"제1조(의결)","paras":[{"no":1,"text":"① 위원회의 회의는 재적위원 3분의 2 이상의 출석과 출석위원 3분의 2 이상의 찬성으로 의결한다.","items":[]}]}]}"#,
        );
        let (pairs, why) = scan(&[ord_a, ord_b]);
        assert_eq!(
            pairs.len(),
            1,
            "동명 비문맥 법령이 있어도 자기 인용은 자기 법령(ORD_A)으로 풀려야 함: {why:?}"
        );
        assert_eq!(pairs[0].law, Value::String("ORD_A".to_string()));
        assert_eq!(pairs[0].gen_law, Value::String("ORD_A".to_string()));
        assert_eq!(pairs[0].cert.rel, "narrower");
    }
}
