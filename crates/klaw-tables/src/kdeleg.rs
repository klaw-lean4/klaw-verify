//! 위임 근거 대조 (ksem/kdeleg.py 포팅, #205 · #331).
//!
//! `klaw-tables deleg --laws LAWS.jsonl --out OUT [--date YYYYMMDD] [--no-lean] [--jobs N]`
//! OUT 에 `deleg.jsonl` 과 (--no-lean 이 아니면) `lean/KLawC/Delegs.lean` 을 쓰고,
//! 표준 출력에 `{"mods": [...], "line": "..."}` JSON 한 줄을 낸다.

use crate::json::J;
use crate::law::{truthy, units, valid_ymd8, Article, Law};
use crate::lean::{artlabel, lean_doc, write_if_changed};
use crate::py::is_space;
use crate::re::rx;
use rayon::prelude::*;
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

struct Rx {
    pat: Regex,
    seg_tok: Regex,
    ref_scan: Regex,
    item_del: Regex,
    mok_del: Regex,
    spell: Regex,
}

const MOK_CHARS: &str = "가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허";

fn mok_code(ch: char) -> Option<i64> {
    MOK_CHARS
        .chars()
        .position(|c| c == ch)
        .map(|i| (i + 1) as i64)
}

fn moklabel(n: i64) -> String {
    if n >= 1 {
        if let Some(ch) = MOK_CHARS.chars().nth((n - 1) as usize) {
            return format!("{ch}목");
        }
    }
    format!("{n}목")
}

fn rxs() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| {
        let rank_word = r"(?:대통령령|총리령|[가-힣]*부령)";
        let deleg = format!("{rank_word}(?:으로|이)\\s*정하는");
        let mok_c = r"[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]";
        let tail_part = format!(
            r"(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?(?:\s*{mok_c}목)?"
        );
        let seg = format!(
            r"(?:제\d+조(?:의\d+)?{tail_part}|같은\s*조{tail_part}|제\d+항(?:\s*제\d+호(?:의\d+)?)?(?:\s*{mok_c}목)?|같은\s*항(?:\s*제\d+호(?:의\d+)?)?(?:\s*{mok_c}목)?|전항(?:\s*제\d+호(?:의\d+)?)?(?:\s*{mok_c}목)?|제\d+호(?:의\d+)?(?:\s*{mok_c}목)?|같은\s*호(?:\s*{mok_c}목)?|{mok_c}목)"
        );
        let sep = r"(?:\s*(?:부터|까지|~|～|및|또는|와|과|ㆍ|·|,)\s*)+";
        let chain = format!(r"(?:{seg})(?:{sep}(?:{seg}))*(?:\s*까지)?");
        let abs_head = format!(r"(?P<which>법|영)\s*(?P<chain_abs>제\d+조(?:의\d+)?{tail_part}(?:{sep}(?:{seg}))*(?:\s*까지)?)");
        let rel_law_head = format!(r"(?P<rel_law>같은\s*(?:법|영))\s*(?P<chain_rl>{chain})");
        let rel_only_head = format!(
            r"(?P<chain_ro>(?:같은\s*(?:조|항|호)|전항){tail_part}(?:{sep}(?:{seg}))*(?:\s*까지)?)"
        );
        let excl_part = r"(?:\s*각\s*(?P<excl>호|목)\s*외의\s*부분)?(?:\s*(?:본문|단서|전단|후단))?";
        let pat_s = format!(
            r#"(?:{abs_head}|{rel_law_head}|{rel_only_head}){excl_part}\s*(?:에서|에\s*따른|의\s*규정에\s*따른)\s*["“]\s*(?P<q>{deleg}[^"”]{{0,80}}?)\s*["”]"#
        );
        let seg_tok_s = format!(
            r"(?:(?P<sa>같은\s*조)|제(?P<a>\d+)조(?:의(?P<ab>\d+))?)|(?:(?P<sp>같은\s*항)|(?P<pp>전항)|제(?P<p>\d+)항)|(?:(?P<si>같은\s*호)|제(?P<i>\d+)호(?:의(?P<ib>\d+))?)|(?P<m>{mok_c})목"
        );
        // 직전 모법 인용 추적용 스캐너 (타법 `「...」 제N조`, 모법 `(법|영) 제N조...`, 자기 법령 `제N조`)
        let ref_scan_s = r"(?P<for>「[^」]+」\s*제\d+조(?:의\d+)?)|(?P<pw>법|영)\s*제(?P<pa>\d+)조(?:의(?P<pab>\d+))?(?:\s*제(?P<pp>\d+)항)?(?:\s*제(?P<pi>\d+)호(?:의(?P<pib>\d+))?)?|(?P<self_art>제\d+조(?:의\d+)?)";
        Rx {
            pat: rx(&pat_s),
            seg_tok: rx(&seg_tok_s),
            ref_scan: rx(ref_scan_s),
            item_del: rx(r"^\s*\d+(?:의\d+)?\.\s*삭제\s*(?:<|〈|\[|$)"),
            mok_del: rx(&format!(r"^\s*{mok_c}\.\s*삭제\s*(?:<|〈|\[|$)")),
            spell: rx(r"(?:대통령령|총리령|[가-힣]*부령)(?:으로|이)정하는"),
        }
    })
}

/// 중첩 괄호(`(A(B)C)`)까지 균형 있게 제거한다 (#561).
fn strip_parens(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '(' => depth += 1,
            ')' => {
                if depth > 0 {
                    depth -= 1;
                } else {
                    out.push(c);
                }
            }
            _ => {
                if depth == 0 {
                    out.push(c);
                }
            }
        }
    }
    out
}

const MARKS_0: &[&str] = &[
    "대통령령으로",
    "대통령령이",
    "대통령령(",
    "대통령령또는",
    "대통령령및",
    "대통령령ㆍ",
    "대통령령·",
    "대통령령,",
];
const MARKS_1: &[&str] = &[
    "부령으로",
    "부령이",
    "부령(",
    "부령또는",
    "부령및",
    "부령ㆍ",
    "부령·",
    "부령,",
    "총리령으로",
    "총리령이",
    "총리령(",
    "총리령또는",
    "총리령및",
    "총리령ㆍ",
    "총리령·",
    "총리령,",
];

fn ns(s: &str) -> String {
    s.chars().filter(|&c| !is_space(c)).collect()
}

fn rank_of(q: &str) -> i64 {
    if q.starts_with("대통령령") {
        0
    } else {
        1
    }
}

fn spelling_key(s: &str) -> String {
    rxs()
        .spell
        .replace_all(s, |caps: &regex::Captures| {
            if caps[0].starts_with("대통령령") {
                "<대통령령>"
            } else if caps[0].starts_with("총리령") {
                "<총리령>"
            } else {
                "<부령>"
            }
        })
        .into_owned()
}

fn verdict(rank: i64, phrase: &str, cited: &str, wit: &str) -> &'static str {
    if cited.contains(phrase) {
        return "exact";
    }
    if !phrase.is_empty() && wit.contains(phrase) {
        return "misplaced";
    }
    let marks = if rank == 0 { MARKS_0 } else { MARKS_1 };
    if marks.iter().any(|m| cited.contains(m)) {
        return "drift";
    }
    "noDeleg"
}

fn artnum(no: &str, branch: &str) -> i64 {
    let n: i64 = no.parse().unwrap_or(0);
    let b: i64 = if branch.is_empty() {
        0
    } else {
        branch.parse().unwrap_or(0)
    };
    n * 1000 + b
}

fn itemlabel(n: i64) -> String {
    let (a, b) = (n.div_euclid(1000), n.rem_euclid(1000));
    if b != 0 {
        format!("제{a}호의{b}")
    } else {
        format!("제{a}호")
    }
}

fn parent_names(name: &str) -> Vec<(&'static str, String)> {
    let n = ns(name);
    let mut out = Vec::new();
    if let Some(stem) = n.strip_suffix("시행령") {
        out.push(("법", stem.to_string()));
    }
    // 조례시행규칙의 "조례" 는 kdeleg.py 에서 pop("조례", None) 로 제거됨
    if let Some(stem) = n.strip_suffix("시행규칙") {
        out.push(("영", format!("{stem}시행령")));
        out.push(("법", stem.to_string()));
    }
    out
}

fn art_text(
    art: &Article,
    para: Option<i64>,
    item: Option<i64>,
    mok: Option<i64>,
    excl: Option<&str>,
) -> String {
    let mut out: Vec<&str> = Vec::new();
    if para.is_none() && item.is_none() && mok.is_none() {
        out.push(&art.text);
    }
    for p in &art.paras {
        if let Some(pn) = para {
            if p.no != pn {
                continue;
            }
        }
        if item.is_none() && mok.is_none() {
            out.push(&p.text);
        }
        // `각 호 외의 부분`이면 항 본문만 남기고 호·목 본문은 제외한다 (#561).
        if excl == Some("호") && item.is_none() && mok.is_none() {
            continue;
        }
        for it in &p.items {
            if let Some(ino) = item {
                if it.no != ino {
                    continue;
                }
            } else if truthy(&it.deleted) {
                continue;
            }
            if mok.is_none() {
                out.push(&it.text);
            }
            // `각 목 외의 부분`이면 호 본문만 남기고 목 본문은 제외한다 (#561).
            if excl == Some("목") && mok.is_none() {
                continue;
            }
            for s in &it.subs {
                if let Some(mno) = mok {
                    if s.no != mno {
                        continue;
                    }
                } else if truthy(&s.deleted) {
                    continue;
                }
                out.push(&s.text);
            }
        }
    }
    ns(&out.join(" "))
}

fn parent_units(law: &Law) -> Vec<(String, String, i64)> {
    let mut out = Vec::new();
    for a in &law.articles {
        if !law.art_live(a) {
            continue;
        }
        let lab = artlabel(a.code);
        out.push((lab.clone(), ns(&a.text), a.code));
        for p in &a.paras {
            if !law.para_live(a, p) {
                continue;
            }
            let pl = if p.no != 0 && !p.text.trim().is_empty() {
                format!("{lab}제{}항", p.no)
            } else {
                lab.clone()
            };
            out.push((pl.clone(), ns(&p.text), a.code));
            for it in &p.items {
                if !law.item_live(a, p, it) {
                    continue;
                }
                let mut combined = it.text.clone();
                combined.push(' ');
                let mut first = true;
                for s in &it.subs {
                    if !law.sub_live(a, p, it, s) {
                        continue;
                    }
                    if !first {
                        combined.push(' ');
                    }
                    first = false;
                    combined.push_str(&s.text);
                }
                out.push((format!("{pl}{}", itemlabel(it.no)), ns(&combined), a.code));
            }
        }
    }
    out
}

fn after_date(v: &Value, date: &str) -> bool {
    if !valid_ymd8(date) {
        return false;
    }
    let Some(s) = v.as_str() else { return false };
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    // 없는 날짜(예: 20261301)를 미래 시행으로 읽으면 skew 가 서서
    // noDeleg A등급이 M 으로 강등된다 (lean4#929). 달력 검사를 통과한
    // 날짜만 기준일과 비교한다.
    valid_ymd8(&digits) && digits.as_str() > date
}

/// 시행일 문자열이 달력에 없는 8자리 `YYYYMMDD` 인지 (lean4#929 nb-2).
/// 빈 값·비문자열·8자리 숫자가 아닌 값(예: 7자리 `"2026.13.1"`)은 없는 날짜로 세지 않으며,
/// `why["invalidEffectiveDate"]` 집계 단위는 조문이 아니라 방출 레코드당 최대 1회다 (#141 NB-2).
fn nonexistent_ymd(v: &Value) -> bool {
    let Some(s) = v.as_str() else { return false };
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.len() == 8 && !valid_ymd8(&digits)
}

fn is_blocked_before(c: char) -> bool {
    ('\u{AC00}'..='\u{D7A3}').contains(&c) || c == '」'
}

fn val_to_j(v: &Value) -> J {
    match v {
        Value::String(s) => J::Str(s.clone()),
        Value::Number(n) => J::I(n.as_i64().unwrap_or(0)),
        _ => J::Null,
    }
}

pub struct Rec {
    pub dec: Value,
    pub dec_name: String,
    pub art: i64,
    pub para: i64,
    pub item: i64,
    pub parent: Value,
    pub parent_name: String,
    pub which: String,
    pub loc: String,
    pub quote: String,
    pub rank: i64,
    pub verdict: &'static str,
    pub spelling: bool,
    pub skew: bool,
    pub grade: &'static str,
    pub wit_loc: String,
    pub phrase: String,
    pub cited: String,
    pub wit: String,
}

struct ParentIdx {
    art_by_code: HashMap<i64, usize>,
    /// 삭제되지 않은 조문 코드를 오름차순·중복 제거로 담은 색인 (#70). 조문 범위 전개의 중간 조문 수집을
    /// `articles` 전체 순회 대신 이진 탐색 구간으로 좁힌다(lazy 구축).
    live_codes: OnceLock<Vec<i64>>,
    units: OnceLock<Vec<(String, String, i64)>>,
}

/// 부모 법령의 삭제되지 않은 조문 코드를 정렬·중복 제거해 돌려준다 (#70).
fn live_article_codes(parent: &Law) -> Vec<i64> {
    let mut codes: Vec<i64> = parent
        .articles
        .iter()
        .filter(|a| !truthy(&a.deleted))
        .map(|a| a.code)
        .collect();
    codes.sort_unstable();
    codes.dedup();
    codes
}

#[derive(Clone, Debug)]
struct ParentRef {
    which: &'static str,
    art: i64,
    para: Option<i64>,
    item: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct LocTarget {
    art: i64,
    para: Option<i64>,
    item: Option<i64>,
    mok: Option<i64>,
}

/// `out` 에 같은 `LocTarget` 이 이미 있는지 `HashSet` 으로 O(1) 에 확인하며 순서를 보존해 넣는다 (#70).
fn push_once(out: &mut Vec<LocTarget>, seen: &mut HashSet<LocTarget>, t: LocTarget) {
    if seen.insert(t) {
        out.push(t);
    }
}

/// 조문 범위(`제N조부터 제M조까지`)가 끼워 넣을 수 있는 중간 조문 수 상한 (#70).
/// 항(≤50)·호(≤50)·목(≤28) 전개 상한과 같은 결로, 이를 넘는 범위는 중간 조문을 전개하지 않고
/// 양 끝만 대상으로 남기며 `why` 에 `articleRangeCapped` 로 센다.
const ART_RANGE_MAX: usize = 50;

fn update_last_parent_ref(slice: &str, rx: &Rx, last: &mut Option<ParentRef>) {
    for m in rx.ref_scan.captures_iter(slice) {
        let full = m.get(0).unwrap();
        if m.name("for").is_some() {
            *last = None;
            continue;
        }
        if let Some(pw) = m.name("pw") {
            if let Some(prev) = slice[..full.start()].chars().next_back() {
                if is_blocked_before(prev) {
                    continue;
                }
            }
            let which = if pw.as_str() == "법" { "법" } else { "영" };
            let art = artnum(
                m.name("pa").unwrap().as_str(),
                m.name("pab").map_or("", |x| x.as_str()),
            );
            let para = m.name("pp").and_then(|x| x.as_str().parse::<i64>().ok());
            let item = m
                .name("pi")
                .map(|x| artnum(x.as_str(), m.name("pib").map_or("", |y| y.as_str())));
            *last = Some(ParentRef {
                which,
                art,
                para,
                item,
            });
            continue;
        }
        if m.name("self_art").is_some() {
            let before = slice[..full.start()].trim_end();
            if before.ends_with("같은 법")
                || before.ends_with("같은 영")
                || before.ends_with("같은법")
                || before.ends_with("같은영")
            {
                continue;
            }
            *last = None;
        }
    }
}

/// 위치 체인을 대상 목록으로 펼친다. 결과 순서와 중복 제거는 `HashSet` 로 O(1) 확인하며 `Vec` 순서를 보존한다 (#70).
///
/// 조문 범위(`제N조부터 제M조까지`) 전개는 중간에 끼는 삭제되지 않은 상위 조문 수가 `ART_RANGE_MAX`(50) 이하일 때만
/// 전개하고, 넘으면 전개하지 않고 양 끝만 남기며 `range_capped` 를 올린다. 정상 범위(≤50조)의 결과는 기존과 같고,
/// 비정상적으로 큰 범위는 메모리·시간을 늘리지 않고 호출자가 `why` 의 `articleRangeCapped` 통계로 드러낸다.
/// 중간 조문은 `ParentIdx::live_codes`(삭제되지 않은 조문 코드 정렬·중복 제거 색인)의 이진 탐색 구간에서만 수집해
/// 범위 수 × 조문 수 이차 비용을 없앤다 (#70).
/// 상한을 넘어 전개하지 않을 때 양 끝 조문이 삭제되거나 부재이면 구간 안의 살아 있는 첫·마지막 조문을
/// 그 끝의 대체 경계로 남긴다(살아 있는 대상이 없어 레코드가 통째로 사라지는 회귀 방지).
/// 항(≤50)·호(≤50)·목(≤28) 범위는 기존 상한을 그대로 둔다.
fn parse_loc_chain(
    chain: &str,
    rx: &Rx,
    base: Option<&ParentRef>,
    parent: &Law,
    pidx: &ParentIdx,
    range_capped: &mut i64,
) -> Option<Vec<LocTarget>> {
    // 체인 안의 개별 위치 단위(조/항/호/목)를 왼쪽부터 순서대로 묶고,
    // `부터`/`~`/`～` 로 이어진 인접 쌍을 범위 전개한다.
    let mut toks: Vec<(usize, usize, regex::Captures<'_>)> = Vec::new();
    for c in rx.seg_tok.captures_iter(chain) {
        let m0 = c.get(0).unwrap();
        toks.push((m0.start(), m0.end(), c));
    }
    if toks.is_empty() {
        return None;
    }

    let mut cur_art: Option<i64> = base.map(|b| b.art);
    let mut cur_para: Option<i64> = base.and_then(|b| b.para);
    let mut cur_item: Option<i64> = base.and_then(|b| b.item);
    let mut groups: Vec<(LocTarget, bool)> = Vec::new(); // (target, range_from_prev)

    // 토큰을 공백 외 구분자(`및`, `또는`, `부터`, `,`, `ㆍ`, `·`, `~` 등)로 분할해 각 대상 단위로 조립
    let mut i = 0usize;
    let mut range_next = false;
    while i < toks.len() {
        let mut t_art: Option<i64> = None;
        let mut t_para: Option<i64> = None;
        let mut t_item: Option<i64> = None;
        let mut t_mok: Option<i64> = None;
        let mut reset_below_art = false;
        let mut reset_below_para = false;
        let mut reset_below_item = false;

        let mut j = i;
        while j < toks.len() {
            if j > i {
                let between = &chain[toks[j - 1].1..toks[j].0];
                if !between.trim().is_empty() {
                    break;
                }
            }
            let c = &toks[j].2;
            if c.name("sa").is_some() {
                let a = base.map(|b| b.art).or(cur_art)?;
                t_art = Some(a);
                reset_below_art = true;
            } else if let Some(ma) = c.name("a") {
                let a = artnum(ma.as_str(), c.name("ab").map_or("", |x| x.as_str()));
                t_art = Some(a);
                reset_below_art = true;
            } else if c.name("sp").is_some() {
                let p = base.and_then(|b| b.para).or(cur_para)?;
                t_para = Some(p);
                reset_below_para = true;
            } else if c.name("pp").is_some() {
                let p = base.and_then(|b| b.para).or(cur_para)?;
                if p <= 1 {
                    return None;
                }
                t_para = Some(p - 1);
                reset_below_para = true;
            } else if let Some(mp) = c.name("p") {
                let p: i64 = mp.as_str().parse().ok()?;
                t_para = Some(p);
                reset_below_para = true;
            } else if c.name("si").is_some() {
                let ino = base.and_then(|b| b.item).or(cur_item)?;
                t_item = Some(ino);
                reset_below_item = true;
            } else if let Some(mi) = c.name("i") {
                let ino = artnum(mi.as_str(), c.name("ib").map_or("", |x| x.as_str()));
                t_item = Some(ino);
                reset_below_item = true;
            } else if let Some(mm) = c.name("m") {
                let ch = mm.as_str().chars().next()?;
                t_mok = Some(mok_code(ch)?);
            }
            j += 1;
        }

        let art = match t_art {
            Some(a) => {
                cur_art = Some(a);
                if reset_below_art {
                    cur_para = None;
                    cur_item = None;
                }
                a
            }
            None => cur_art?,
        };
        let para = match t_para {
            Some(p) => {
                cur_para = Some(p);
                if reset_below_para {
                    cur_item = None;
                }
                Some(p)
            }
            None => {
                if reset_below_art {
                    None
                } else {
                    cur_para
                }
            }
        };
        let item = match t_item {
            Some(ino) => {
                cur_item = Some(ino);
                Some(ino)
            }
            None => {
                if reset_below_art || reset_below_para {
                    None
                } else {
                    cur_item
                }
            }
        };
        let mok = if reset_below_art || reset_below_para || reset_below_item {
            t_mok
        } else {
            t_mok
        };

        groups.push((
            LocTarget {
                art,
                para,
                item,
                mok,
            },
            range_next,
        ));
        if j < toks.len() {
            let between = &chain[toks[j - 1].1..toks[j].0];
            range_next =
                between.contains("부터") || between.contains('~') || between.contains('～');
        }
        i = j;
    }

    let mut out: Vec<LocTarget> = Vec::new();
    let mut seen: HashSet<LocTarget> = HashSet::new();
    for (idx, &(tgt, is_range)) in groups.iter().enumerate() {
        if is_range && idx > 0 {
            let prev = groups[idx - 1].0;
            if prev.para.is_none()
                && tgt.para.is_none()
                && prev.item.is_none()
                && tgt.item.is_none()
                && prev.mok.is_none()
                && tgt.mok.is_none()
                && tgt.art > prev.art
            {
                // 부모 조문 전체를 훑지 않고 정렬된 비삭제 조문 코드 색인에서 (prev.art, tgt.art) 구간만 잘라낸다 (#70).
                let codes = pidx.live_codes.get_or_init(|| live_article_codes(parent));
                let lo = codes.partition_point(|&c| c <= prev.art);
                let hi = codes.partition_point(|&c| c < tgt.art);
                let mids = &codes[lo..hi];
                if mids.len() > ART_RANGE_MAX {
                    // 비정상적으로 큰 조문 범위는 전개하지 않고 통계로만 남긴다 (#70).
                    // 다만 양 끝 조문이 삭제·부재면 남는 살아 있는 대상이 없어 레코드가 통째로 사라지므로,
                    // 구간 안의 살아 있는 첫·마지막 조문을 그 끝의 대체 경계로 남겨 레코드 유지를 보장한다.
                    *range_capped += 1;
                    if codes.binary_search(&prev.art).is_err() {
                        if let Some(&first) = mids.first() {
                            push_once(
                                &mut out,
                                &mut seen,
                                LocTarget {
                                    art: first,
                                    para: None,
                                    item: None,
                                    mok: None,
                                },
                            );
                        }
                    }
                    if codes.binary_search(&tgt.art).is_err() {
                        if let Some(&last) = mids.last() {
                            push_once(
                                &mut out,
                                &mut seen,
                                LocTarget {
                                    art: last,
                                    para: None,
                                    item: None,
                                    mok: None,
                                },
                            );
                        }
                    }
                } else {
                    for &mid in mids {
                        push_once(
                            &mut out,
                            &mut seen,
                            LocTarget {
                                art: mid,
                                para: None,
                                item: None,
                                mok: None,
                            },
                        );
                    }
                }
            } else if prev.art == tgt.art
                && prev.item.is_none()
                && tgt.item.is_none()
                && prev.mok.is_none()
                && tgt.mok.is_none()
            {
                if let (Some(p1), Some(p2)) = (prev.para, tgt.para) {
                    if p2 > p1 && p2 - p1 <= 50 {
                        for mid in (p1 + 1)..p2 {
                            push_once(
                                &mut out,
                                &mut seen,
                                LocTarget {
                                    art: prev.art,
                                    para: Some(mid),
                                    item: None,
                                    mok: None,
                                },
                            );
                        }
                    }
                }
            } else if prev.art == tgt.art
                && prev.para == tgt.para
                && prev.mok.is_none()
                && tgt.mok.is_none()
            {
                if let (Some(i1), Some(i2)) = (prev.item, tgt.item) {
                    if i1 % 1000 == 0 && i2 % 1000 == 0 && i2 > i1 && (i2 - i1) / 1000 <= 50 {
                        for mid in ((i1 / 1000) + 1)..(i2 / 1000) {
                            push_once(
                                &mut out,
                                &mut seen,
                                LocTarget {
                                    art: prev.art,
                                    para: prev.para,
                                    item: Some(mid * 1000),
                                    mok: None,
                                },
                            );
                        }
                    }
                }
            } else if prev.art == tgt.art && prev.para == tgt.para && prev.item == tgt.item {
                if let (Some(m1), Some(m2)) = (prev.mok, tgt.mok) {
                    if m2 > m1 && m2 - m1 <= 28 {
                        for mid in (m1 + 1)..m2 {
                            push_once(
                                &mut out,
                                &mut seen,
                                LocTarget {
                                    art: prev.art,
                                    para: prev.para,
                                    item: prev.item,
                                    mok: Some(mid),
                                },
                            );
                        }
                    }
                }
            }
        }
        push_once(&mut out, &mut seen, tgt);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn format_single_loc(t: LocTarget) -> String {
    let mut loc = artlabel(t.art);
    if let Some(pn_no) = t.para {
        if pn_no != 0 {
            loc.push_str(&format!("제{pn_no}항"));
        }
    }
    if let Some(ino_t) = t.item {
        if ino_t != 0 {
            loc.push_str(&itemlabel(ino_t));
        }
    }
    if let Some(mno) = t.mok {
        if mno != 0 {
            loc.push_str(&moklabel(mno));
        }
    }
    loc
}

/// 위임 문구가 인용 조문 본문에 없을 때 상위 법령 전체 unit 에서 그 문구를 찾는 질의 (#70).
struct WitnessQuery {
    parent: usize,
    phrase: String,
    tcode: i64,
}

/// 증인(`wit_loc`·`wit`) 검색을 나중으로 미룬 위임 레코드 초안. 부모별 일괄 스캔이 끝난 뒤 `verdict` 로 마무리한다 (#70).
struct PendingRec {
    dec: Value,
    dec_name: String,
    art: i64,
    para: i64,
    item: i64,
    parent: Value,
    parent_name: String,
    which: String,
    loc: String,
    quote: String,
    rank: i64,
    skew: bool,
    phrase: String,
    cited: String,
    query: Option<usize>,
}

struct LawScan {
    pending: Vec<PendingRec>,
    queries: Vec<WitnessQuery>,
    why: BTreeMap<&'static str, i64>,
}

/// 부모 하나에 모인 질의 문구가 이 값 이하면 문구마다 `contains` 로 훑고(기존과 같은 상수 비용),
/// 넘으면 Aho-Corasick 자동자로 unit 본문을 한 번만 지나간다 (#70).
const WITNESS_BATCH_MIN: usize = 16;

/// 문구 여러 개를 본문 한 번의 좌→우 스캔으로 모두 찾는 Aho-Corasick 자동자 (#70).
/// 새 의존성 없이 표준 라이브러리만 쓴다. 문구는 유니코드 문자 단위로 맞춘다.
struct Ac {
    next: Vec<HashMap<char, usize>>,
    fail: Vec<usize>,
    out: Vec<Vec<usize>>,
}

impl Ac {
    fn new(pats: &[&str]) -> Ac {
        let mut ac = Ac {
            next: vec![HashMap::new()],
            fail: vec![0],
            out: vec![Vec::new()],
        };
        for (pi, p) in pats.iter().enumerate() {
            let mut s = 0usize;
            for ch in p.chars() {
                if let Some(&nx) = ac.next[s].get(&ch) {
                    s = nx;
                    continue;
                }
                let n = ac.next.len();
                ac.next[s].insert(ch, n);
                ac.next.push(HashMap::new());
                ac.fail.push(0);
                ac.out.push(Vec::new());
                s = n;
            }
            ac.out[s].push(pi);
        }
        let mut queue: VecDeque<usize> = VecDeque::new();
        for &u in ac.next[0].values() {
            queue.push_back(u);
        }
        while let Some(v) = queue.pop_front() {
            let children: Vec<(char, usize)> = ac.next[v].iter().map(|(&c, &u)| (c, u)).collect();
            for (ch, u) in children {
                let mut f = ac.fail[v];
                loop {
                    if let Some(&w) = ac.next[f].get(&ch) {
                        ac.fail[u] = w;
                        break;
                    }
                    if f == 0 {
                        ac.fail[u] = 0;
                        break;
                    }
                    f = ac.fail[f];
                }
                let inherited = ac.out[ac.fail[u]].clone();
                ac.out[u].extend(inherited);
                queue.push_back(u);
            }
        }
        ac
    }

    /// `text` 의 각 위치에서 끝나는 문구 번호를 `hit` 으로 부른다. 같은 문구가 한 unit 에서 여러 번 나도 호출된다.
    fn scan(&self, text: &str, mut hit: impl FnMut(usize)) {
        let mut s = 0usize;
        for ch in text.chars() {
            loop {
                if let Some(&u) = self.next[s].get(&ch) {
                    s = u;
                    break;
                }
                if s == 0 {
                    break;
                }
                s = self.fail[s];
            }
            for &p in &self.out[s] {
                hit(p);
            }
        }
    }
}

/// 일치한 unit 들에서 기존 규칙대로 증인 하나를 고른다 (#70).
fn pick_hit_unit(punits: &[(String, String, i64)], hits: &[usize], tcode: i64) -> Option<usize> {
    let mut same: Option<usize> = None;
    let mut same_n = 0usize;
    for &i in hits {
        if punits[i].2 == tcode {
            same = Some(i);
            same_n += 1;
        }
    }
    if same_n == 1 {
        same
    } else if hits.len() == 1 {
        Some(hits[0])
    } else {
        None
    }
}

/// 부모 하나의 unit 들과 그 부모에 대한 질의들을 받아, 질의마다 증인 unit 을 고른다 (#70).
///
/// 기존 구현은 질의(문구)마다 `punits` 전체를 `contains` 로 다시 훑어 O(unit 수 × unit 길이 × 문구 수)였다.
/// 여기서는 같은 문구를 한 번만 찾고, 문구가 많으면 Aho-Corasick 으로 unit 본문을 한 번만 지나가
/// O(unit 전체 길이 + 문구 전체 길이 + 일치 수)로 줄인다. 고르는 규칙은 기존과 같다:
/// 같은 조문(`tcode`)의 일치가 정확히 1개면 그것, 아니면 전체 일치가 정확히 1개일 때 그것, 아니면 없음.
fn resolve_witnesses<'a>(
    punits: &[(String, String, i64)],
    ids: &[usize],
    phrase_tcode: impl Fn(usize) -> (&'a str, i64),
) -> Vec<(usize, Option<(String, String)>)> {
    let mut phrase_ix: HashMap<&'a str, usize> = HashMap::new();
    let mut pats: Vec<&'a str> = Vec::new();
    let mut q_pat: Vec<usize> = Vec::with_capacity(ids.len());
    let mut q_code: Vec<i64> = Vec::with_capacity(ids.len());
    for &id in ids {
        let (phrase, tcode) = phrase_tcode(id);
        let pi = match phrase_ix.get(phrase) {
            Some(&pi) => pi,
            None => {
                let pi = pats.len();
                phrase_ix.insert(phrase, pi);
                pats.push(phrase);
                pi
            }
        };
        q_pat.push(pi);
        q_code.push(tcode);
    }
    let legacy = pats.len() <= WITNESS_BATCH_MIN || pats.iter().any(|p| p.is_empty());
    let mut hits: Vec<Vec<usize>> = vec![Vec::new(); pats.len()];
    if legacy {
        for (pi, pat) in pats.iter().enumerate() {
            hits[pi] = punits
                .iter()
                .enumerate()
                .filter(|(_, (_, t, _))| t.contains(*pat))
                .map(|(i, _)| i)
                .collect();
        }
    } else {
        let ac = Ac::new(&pats);
        let mut last_unit: Vec<usize> = vec![usize::MAX; pats.len()];
        for (ui, (_, text, _)) in punits.iter().enumerate() {
            ac.scan(text, |pi| {
                if last_unit[pi] != ui {
                    last_unit[pi] = ui;
                    hits[pi].push(ui);
                }
            });
        }
    }
    let mut cache: HashMap<(usize, i64), Option<usize>> = HashMap::new();
    ids.iter()
        .enumerate()
        .map(|(k, &id)| {
            let (pi, tcode) = (q_pat[k], q_code[k]);
            let idx = *cache
                .entry((pi, tcode))
                .or_insert_with(|| pick_hit_unit(punits, &hits[pi], tcode));
            (id, idx.map(|i| (punits[i].0.clone(), punits[i].1.clone())))
        })
        .collect()
}

pub fn scan(laws: &[Law], date: &str) -> (Vec<Rec>, BTreeMap<&'static str, i64>) {
    // 비문맥(!context) 대상 법령이 이미 있으면 뒤따르는 문맥(context) 그림자가 덮어쓰지 못하게 한다 (#519).
    let mut by_name: HashMap<String, usize> = HashMap::with_capacity(laws.len());
    for (idx, l) in laws.iter().enumerate() {
        let k = l.lname();
        let keep_existing = by_name
            .get(&k)
            .is_some_and(|&prev| !laws[prev].is_context() && l.is_context());
        if !keep_existing {
            by_name.insert(k, idx);
        }
    }
    // 상위 법령으로 참조될 수 있는 법령의 조문 색인만 미리 준비
    let parent_indices: Vec<ParentIdx> = laws
        .par_iter()
        .map(|l| {
            let mut art_by_code = HashMap::with_capacity(l.articles.len());
            for (ai, a) in l.articles.iter().enumerate() {
                art_by_code.entry(a.code).or_insert(ai);
            }
            ParentIdx {
                art_by_code,
                live_codes: OnceLock::new(),
                units: OnceLock::new(),
            }
        })
        .collect();

    let rx = rxs();
    // 1단계: 자식 법령마다 위임 레코드를 초안으로 모으고, 증인 검색이 필요한 문구는 질의로 남긴다 (#70).
    let per_law: Vec<LawScan> = laws
        .par_iter()
        .map(|dec| {
            let mut pending: Vec<PendingRec> = Vec::new();
            let mut queries: Vec<WitnessQuery> = Vec::new();
            let mut why: BTreeMap<&'static str, i64> = BTreeMap::new();
            let mut range_capped: i64 = 0;
            if dec.is_context() {
                return LawScan {
                    pending,
                    queries,
                    why,
                };
            }
            let parents = parent_names(&dec.name);
            if parents.is_empty() {
                return LawScan {
                    pending,
                    queries,
                    why,
                };
            }
            let mut prev_art_code: Option<i64> = None;
            let mut last_parent_ref: Option<ParentRef> = None;
            for (art_code, pno, ino, text) in units(dec) {
                if prev_art_code != Some(art_code) {
                    prev_art_code = Some(art_code);
                    last_parent_ref = None;
                }
                let mut pos = 0usize;
                while pos < text.len() {
                    let Some(m) = rx.pat.captures_at(&text, pos) else {
                        update_last_parent_ref(&text[pos..], rx, &mut last_parent_ref);
                        break;
                    };
                    let full = m.get(0).unwrap();
                    let start = full.start();
                    if let Some(prev) = text[..start].chars().next_back() {
                        if is_blocked_before(prev) {
                            let step = text[start..].chars().next().map_or(1, |c| c.len_utf8());
                            update_last_parent_ref(
                                &text[pos..start + step],
                                rx,
                                &mut last_parent_ref,
                            );
                            pos = start + step;
                            continue;
                        }
                    }
                    update_last_parent_ref(&text[pos..start], rx, &mut last_parent_ref);
                    pos = full.end();

                    let (which, chain_str, use_base): (&'static str, &str, Option<ParentRef>) =
                        if let Some(wm) = m.name("which") {
                            let w = if wm.as_str() == "법" { "법" } else { "영" };
                            (w, m.name("chain_abs").unwrap().as_str(), None)
                        } else if let Some(rl) = m.name("rel_law") {
                            let w = if rl.as_str().ends_with("법") {
                                "법"
                            } else {
                                "영"
                            };
                            let Some(ref lr) = last_parent_ref else {
                                continue;
                            };
                            if lr.which != w {
                                continue;
                            }
                            (w, m.name("chain_rl").unwrap().as_str(), Some(lr.clone()))
                        } else {
                            let Some(ref lr) = last_parent_ref else {
                                continue;
                            };
                            (
                                lr.which,
                                m.name("chain_ro").unwrap().as_str(),
                                Some(lr.clone()),
                            )
                        };

                    let q = m.name("q").unwrap().as_str();
                    let pn = parents
                        .iter()
                        .rev()
                        .find(|(k, _)| *k == which)
                        .map(|(_, v)| v.as_str());
                    let Some(&pidx) = pn.and_then(|name| by_name.get(name)) else {
                        *why.entry("parentMissing").or_insert(0) += 1;
                        continue;
                    };
                    let parent = &laws[pidx];
                    if parent.is_context() {
                        *why.entry("parentContext").or_insert(0) += 1;
                        continue;
                    }
                    let excl: Option<&str> = m.name("excl").map(|x| x.as_str());
                    let Some(targets) = parse_loc_chain(
                        chain_str,
                        rx,
                        use_base.as_ref(),
                        parent,
                        &parent_indices[pidx],
                        &mut range_capped,
                    ) else {
                        continue;
                    };
                    if let Some(last_t) = targets.last() {
                        last_parent_ref = Some(ParentRef {
                            which,
                            art: last_t.art,
                            para: last_t.para,
                            item: last_t.item,
                        });
                    }

                    let mut cited_parts: Vec<String> = Vec::new();
                    let mut live_arts: Vec<&Article> = Vec::new();
                    let mut first_err: Option<&'static str> = None;
                    for &t in &targets {
                        let Some(&ai) = parent_indices[pidx].art_by_code.get(&t.art) else {
                            first_err.get_or_insert("articleMissing");
                            continue;
                        };
                        let a_ref = &parent.articles[ai];
                        if truthy(&a_ref.deleted) {
                            first_err.get_or_insert("targetDeleted");
                            continue;
                        }
                        if let Some(pn_no) = t.para {
                            let ps: Vec<_> = a_ref.paras.iter().filter(|p| p.no == pn_no).collect();
                            if ps.is_empty() {
                                first_err.get_or_insert("paraMissing");
                                continue;
                            }
                            if truthy(&ps[0].deleted) {
                                first_err.get_or_insert("targetDeleted");
                                continue;
                            }
                        }
                        if let Some(ino_t) = t.item {
                            let its: Vec<_> = a_ref
                                .paras
                                .iter()
                                .filter(|p| t.para.is_none() || Some(p.no) == t.para)
                                .flat_map(|p| p.items.iter().filter(|it| it.no == ino_t))
                                .collect();
                            if its.is_empty() {
                                first_err.get_or_insert("itemMissing");
                                continue;
                            }
                            if its
                                .iter()
                                .all(|it| truthy(&it.deleted) || rx.item_del.is_match(&it.text))
                            {
                                first_err.get_or_insert("targetDeleted");
                                continue;
                            }
                            if let Some(mno_t) = t.mok {
                                let subs: Vec<_> = its
                                    .iter()
                                    .flat_map(|it| it.subs.iter().filter(|s| s.no == mno_t))
                                    .collect();
                                if subs.is_empty() {
                                    first_err.get_or_insert("mokMissing");
                                    continue;
                                }
                                if subs
                                    .iter()
                                    .all(|s| truthy(&s.deleted) || rx.mok_del.is_match(&s.text))
                                {
                                    first_err.get_or_insert("targetDeleted");
                                    continue;
                                }
                            }
                        } else if let Some(mno_t) = t.mok {
                            let subs: Vec<_> = a_ref
                                .paras
                                .iter()
                                .filter(|p| t.para.is_none() || Some(p.no) == t.para)
                                .flat_map(|p| p.items.iter())
                                .flat_map(|it| it.subs.iter().filter(|s| s.no == mno_t))
                                .collect();
                            if subs.is_empty() {
                                first_err.get_or_insert("mokMissing");
                                continue;
                            }
                            if subs
                                .iter()
                                .all(|s| truthy(&s.deleted) || rx.mok_del.is_match(&s.text))
                            {
                                first_err.get_or_insert("targetDeleted");
                                continue;
                            }
                        }
                        cited_parts.push(art_text(a_ref, t.para, t.item, t.mok, excl));
                        live_arts.push(a_ref);
                    }
                    if live_arts.is_empty() {
                        if let Some(err_k) = first_err {
                            *why.entry(err_k).or_insert(0) += 1;
                        }
                        continue;
                    }
                    let mut cited = cited_parts.concat();
                    let phrase = ns(q);
                    let rank = rank_of(q);
                    let bare = strip_parens(&cited);
                    if !cited.contains(&phrase) && bare.contains(&phrase) {
                        cited = bare;
                    }
                    let tcode = targets[0].art;
                    let query = if !cited.contains(&phrase) {
                        let qi = queries.len();
                        queries.push(WitnessQuery {
                            parent: pidx,
                            phrase: phrase.clone(),
                            tcode,
                        });
                        Some(qi)
                    } else {
                        None
                    };
                    let mut skew = after_date(&parent.effective, date);
                    // 달력에 없는 시행일을 건너뛴 사실을 방출 레코드당 1회(`bad_effective` 불리언 합집합) why 에 센다
                    // (한 레코드에서 부모·피인용 조문이 모두 무효여도 1회, 두 레코드가 같은 무효 조문을 인용하면 2회 — lean4#929 nb-2, #141 NB-2).
                    let mut bad_effective = nonexistent_ymd(&parent.effective);
                    for a_ref in &live_arts {
                        skew = skew || after_date(&a_ref.effective, date) || truthy(&a_ref.future);
                        bad_effective = bad_effective || nonexistent_ymd(&a_ref.effective);
                    }
                    if bad_effective && valid_ymd8(date) {
                        *why.entry("invalidEffectiveDate").or_insert(0) += 1;
                    }
                    let loc = if targets.len() == 1 {
                        format_single_loc(targets[0])
                    } else {
                        ns(chain_str)
                    };
                    pending.push(PendingRec {
                        dec: dec.id.clone(),
                        dec_name: dec.name.clone(),
                        art: art_code,
                        para: pno,
                        item: ino,
                        parent: parent.id.clone(),
                        parent_name: parent.name.clone(),
                        which: which.to_string(),
                        loc,
                        quote: q.to_string(),
                        rank,
                        skew,
                        phrase,
                        cited,
                        query,
                    });
                }
            }
            if range_capped > 0 {
                *why.entry("articleRangeCapped").or_insert(0) += range_capped;
            }
            LawScan {
                pending,
                queries,
                why,
            }
        })
        .collect();

    // 2단계: 부모 법령별로 질의를 묶어 unit 본문을 한 번(또는 문구마다 한 번)만 훑어 증인을 정한다 (#70).
    let mut offsets: Vec<usize> = Vec::with_capacity(per_law.len());
    let mut q_parent: Vec<usize> = Vec::new();
    let mut q_phrase: Vec<&str> = Vec::new();
    let mut q_tcode: Vec<i64> = Vec::new();
    for ls in &per_law {
        offsets.push(q_parent.len());
        for q in &ls.queries {
            q_parent.push(q.parent);
            q_phrase.push(q.phrase.as_str());
            q_tcode.push(q.tcode);
        }
    }
    let mut by_parent: HashMap<usize, Vec<usize>> = HashMap::new();
    for (qi, &p) in q_parent.iter().enumerate() {
        by_parent.entry(p).or_default().push(qi);
    }
    let groups: Vec<(usize, Vec<usize>)> = by_parent.into_iter().collect();
    let resolved: Vec<Vec<(usize, Option<(String, String)>)>> = groups
        .into_par_iter()
        .map(|(pidx, ids)| {
            let punits = parent_indices[pidx]
                .units
                .get_or_init(|| parent_units(&laws[pidx]));
            resolve_witnesses(punits, &ids, |qi| (q_phrase[qi], q_tcode[qi]))
        })
        .collect();
    let mut answers: Vec<Option<(String, String)>> = vec![None; q_parent.len()];
    for group in resolved {
        for (qi, pick) in group {
            answers[qi] = pick;
        }
    }

    // 3단계: 초안을 원래 순서 그대로 최종 레코드로 마무리한다.
    let mut all_recs: Vec<Rec> = Vec::new();
    let mut all_why: BTreeMap<&'static str, i64> = BTreeMap::new();
    for (li, ls) in per_law.into_iter().enumerate() {
        let base = offsets[li];
        for p in ls.pending {
            let (wit_loc, wit) = match p.query {
                Some(qi) => answers[base + qi].take().unwrap_or_default(),
                None => (String::new(), String::new()),
            };
            let v = verdict(p.rank, &p.phrase, &p.cited, &wit);
            let spelling =
                v == "drift" && spelling_key(&p.cited).contains(&spelling_key(&p.phrase));
            let grade = if v == "exact" || spelling {
                ""
            } else if v == "noDeleg" && !p.skew {
                "A"
            } else {
                "M"
            };
            all_recs.push(Rec {
                dec: p.dec,
                dec_name: p.dec_name,
                art: p.art,
                para: p.para,
                item: p.item,
                parent: p.parent,
                parent_name: p.parent_name,
                which: p.which,
                loc: p.loc,
                quote: p.quote,
                rank: p.rank,
                verdict: v,
                spelling,
                skew: p.skew,
                grade,
                wit_loc,
                phrase: p.phrase,
                cited: if v != "exact" { p.cited } else { String::new() },
                wit: if v == "misplaced" { wit } else { String::new() },
            });
        }
        for (k, v) in ls.why {
            *all_why.entry(k).or_insert(0) += v;
        }
    }
    (all_recs, all_why)
}

fn nat_list(s: &str) -> String {
    let mut out = String::from("[");
    for (i, c) in s.chars().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&(c as u32).to_string());
    }
    out.push(']');
    out
}

fn kind_of(v: &str) -> &'static str {
    match v {
        "misplaced" => "delegationPhraseMisplaced",
        "drift" => "delegationPhraseDrift",
        _ => "delegationBasisMissing",
    }
}

pub fn emit(recs: &[Rec], out: &Path) -> Vec<&'static str> {
    let dpath = out.join("lean").join("KLawC").join("Delegs.lean");
    let fs: Vec<&Rec> = recs
        .iter()
        .filter(|r| r.verdict != "exact" && !r.spelling)
        .collect();
    if fs.is_empty() {
        crate::lean::remove_stale_lean_file_checked(&dpath);
        return vec![];
    }
    let mut lines: Vec<String> = vec![
        "import KLawC.Core".into(),
        "".into(),
        "/-! 하위 법령이 인용한 위임 근거 대조의 발견 (#205). 생성됨: 손으로 고치지 말 것. -/"
            .into(),
        "namespace KLawC.Delegs".into(),
        "open KLawC.Deleg".into(),
        "".into(),
    ];
    for (k, r) in fs.iter().enumerate() {
        let where_s = if r.verdict == "misplaced" {
            format!(" (증인: {})", r.wit_loc)
        } else {
            String::new()
        };
        let q80: String = r.quote.chars().take(80).collect();
        let skew_s = if r.skew {
            " (시행일이 기준일 뒤)"
        } else {
            ""
        };
        lines.push(format!(
            "/-- [{}·{}] 「{}」 {}: {} {}에서 \"{}\" → 「{}」{}{} -/",
            r.grade,
            kind_of(r.verdict),
            lean_doc(&r.dec_name),
            artlabel(r.art),
            r.which,
            r.loc,
            lean_doc(&q80),
            lean_doc(&r.parent_name),
            where_s,
            skew_s
        ));
        lines.push(format!(
            "def d{k} : Item := ⟨{}, {}, {}, {}⟩",
            r.rank,
            nat_list(&r.phrase),
            nat_list(&r.cited),
            nat_list(&r.wit)
        ));
        lines.push(format!(
            "theorem v{k} : d{k}.verdict = .{} := by decide +kernel",
            r.verdict
        ));
        let thm = match r.verdict {
            "misplaced" => "misplaced_sound",
            "drift" => "drift_sound",
            _ => "noDeleg_sound",
        };
        lines.push(format!("example := {thm} d{k} v{k}\n"));
    }
    lines.push("end KLawC.Delegs\n".into());
    write_if_changed(
        &out.join("lean").join("KLawC").join("Delegs.lean"),
        &lines.join("\n"),
    );
    vec!["KLawC.Delegs"]
}

pub fn summary(recs: &[Rec], why: &BTreeMap<&'static str, i64>) -> String {
    let (mut exact, mut misplaced, mut drift, mut no_deleg, mut sp, mut a) = (0i64, 0, 0, 0, 0, 0);
    for r in recs {
        match r.verdict {
            "exact" => exact += 1,
            "misplaced" => misplaced += 1,
            "drift" => drift += 1,
            "noDeleg" => no_deleg += 1,
            _ => {}
        }
        if r.spelling {
            sp += 1;
        }
        if !r.spelling && r.grade == "A" {
            a += 1;
        }
    }
    let tail = if why.is_empty() {
        String::new()
    } else {
        let parts: Vec<String> = why.iter().map(|(k, v)| format!("{k} {v}")).collect();
        format!(" (대조 못 함: {})", parts.join(", "))
    };
    format!(
        "[4c deleg] 따옴표 위임 문구 {}건 대조: 일치 {exact}, 다른 위치 {misplaced}, 문언 차이 {} (표기 차이 {sp} 따로), 위임 문언 없음 {no_deleg} (A {a}){tail}",
        recs.len(), drift - sp
    )
}

pub fn write_jsonl(recs: &[Rec], out: &Path) {
    let mut f =
        BufWriter::new(File::create(out.join("deleg.jsonl")).expect("deleg.jsonl 을 열지 못함"));
    let mut line = String::new();
    for r in recs {
        line.clear();
        J::Obj(vec![
            ("dec", val_to_j(&r.dec)),
            ("dec_name", J::s(&r.dec_name)),
            ("art", J::I(r.art)),
            ("para", J::I(r.para)),
            ("item", J::I(r.item)),
            ("parent", val_to_j(&r.parent)),
            ("parent_name", J::s(&r.parent_name)),
            ("which", J::s(&r.which)),
            ("loc", J::s(&r.loc)),
            ("quote", J::s(&r.quote)),
            ("rank", J::I(r.rank)),
            ("verdict", J::s(r.verdict)),
            ("spelling", J::Bool(r.spelling)),
            ("skew", J::Bool(r.skew)),
            ("grade", J::s(r.grade)),
            ("wit_loc", J::s(&r.wit_loc)),
        ])
        .write(&mut line);
        line.push('\n');
        f.write_all(line.as_bytes()).unwrap();
    }
    f.flush().unwrap();
}

pub fn run(laws: &[Law], out: &Path, date: &str, no_lean: bool) -> J {
    let (recs, why) = scan(laws, date);
    write_jsonl(&recs, out);
    let mods = if no_lean { vec![] } else { emit(&recs, out) };
    let line = summary(&recs, &why);
    J::Obj(vec![
        ("mods", J::Arr(mods.into_iter().map(J::s).collect())),
        ("line", J::Str(line)),
    ])
}

pub fn main(args: &[String]) {
    use crate::cli;
    let (mut laws_path, mut out, mut date, mut jobs) = (
        None::<String>,
        None::<PathBuf>,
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
                cli::set_once(&mut out, "--out", PathBuf::from(v));
            }
            "--date" => {
                let v = cli::value(args, &mut i, "--date");
                cli::set_once(&mut date, "--date", cli::date(&v, "--date"));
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
    let date = date.unwrap_or_default();
    cli::init_pool(jobs.unwrap_or(0));
    std::fs::create_dir_all(&out).unwrap_or_else(|e| {
        crate::die_msg(&format!("{} 를 만들지 못했습니다: {e}", out.display()))
    });
    let (laws, _input) =
        crate::law::read_laws_compact(&laws_path).unwrap_or_else(|e| crate::die_msg(&e));
    let out_j = run(&laws, &out, &date, no_lean);
    crate::print_summary(&out_j);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write as _;

    #[test]
    fn after_date_rejects_nonexistent_calendar_dates() {
        // lean4#929: 없는 날짜가 문자열 비교로 미래 시행(skew)이 되면
        // noDeleg A등급이 M 으로 강등된다.
        let v = |s: &str| Value::String(s.to_string());
        assert!(
            after_date(&v("20270101"), "20261229"),
            "유효한 미래 날짜는 skew"
        );
        assert!(
            after_date(&v("2027-01-01"), "20261229"),
            "구분자 있는 유효 날짜도 skew"
        );
        assert!(
            !after_date(&v("20261229"), "20261229"),
            "기준일 당일은 skew 아님"
        );
        assert!(
            !after_date(&v("20260101"), "20261229"),
            "과거 날짜는 skew 아님"
        );
        for bad in [
            "20261301", "20260230", "20270229", "99999999", "00000000", "20260010", "20260100",
        ] {
            assert!(
                !after_date(&v(bad), "20261229"),
                "없는 날짜 {bad} 는 skew 가 아니다"
            );
        }
        assert!(
            after_date(&v("20280229"), "20261229"),
            "윤년 2월 29일은 유효한 미래 날짜"
        );
        assert!(
            !after_date(&v("20270101"), "20261301"),
            "기준일 자체가 없는 날짜면 비교하지 않는다"
        );
        assert!(!after_date(&v("20270101"), ""), "기준일 없음은 skew 아님");
    }

    #[test]
    fn scan_counts_nonexistent_effective_dates_in_why() {
        // lean4#929 nb-2: 달력에 없는 시행일을 건너뛴 사실을 why 카운터로 드러낸다.
        let pair = |effective: &str| {
            let parent = crate::law::law_of(
                &format!(
                    r#"{{"id":"P","name":"시험위임법","kind":"법률","context":false,"effective":"{effective}","articles":[{{"code":2000,"text":"제2조(위임) 세부 기준은 대통령령으로 정하는 기준에 따른다.","paras":[]}}]}}"#
                ),
                false,
            );
            let dec = crate::law::law_of(
                r#"{"id":"D","name":"시험위임법 시행령","kind":"대통령령","context":false,"articles":[{"code":2000,"text":"제2조(기준) 법 제2조에 따른 “대통령령으로 정하는 기준”은 다음과 같다.","paras":[]}]}"#,
                false,
            );
            (parent, dec)
        };
        // 음성: 없는 시행일 2026. 13. 1. 은 skew 가 아니고 카운터에 1 로 남는다.
        let (parent, dec) = pair("20261301");
        let (recs, why) = scan(&[parent, dec], "20261229");
        assert_eq!(recs.len(), 1, "레코드 자체는 그대로 나와야 한다: {why:?}");
        assert!(!recs[0].skew, "없는 시행일은 skew 가 아니다");
        assert_eq!(
            why.get("invalidEffectiveDate"),
            Some(&1),
            "없는 시행일을 건너뛴 레코드를 센다: {why:?}"
        );
        // 양성 대조: 유효한 미래 시행일은 skew 이고 건너뜀 카운터가 없다.
        let (parent, dec) = pair("20270101");
        let (recs_ok, why_ok) = scan(&[parent, dec], "20261229");
        assert!(recs_ok[0].skew, "유효한 미래 시행일은 skew");
        assert_eq!(
            why_ok.get("invalidEffectiveDate"),
            None,
            "건너뛴 날짜가 없으면 카운터가 없다: {why_ok:?}"
        );
        // 빈 시행일도 건너뜀으로 세지 않는다.
        let (parent, dec) = pair("");
        let (_recs_empty, why_empty) = scan(&[parent, dec], "20261229");
        assert_eq!(why_empty.get("invalidEffectiveDate"), None, "{why_empty:?}");
        // 기준일이 달력에 없으면 비교 자체가 없으므로 세지 않는다.
        let (parent, dec) = pair("20261301");
        let (_recs_baddate, why_baddate) = scan(&[parent, dec], "20261301");
        assert_eq!(
            why_baddate.get("invalidEffectiveDate"),
            None,
            "{why_baddate:?}"
        );

        // 조문 단위(a_ref.effective): 법령 헤더 시행일은 비어 있고 피인용 조문만 없는 날짜인 경우 (verify#135 nb-1).
        let art_pair = |art_eff: &str| {
            let parent = crate::law::law_of(
                &format!(
                    r#"{{"id":"P","name":"시험위임법","kind":"법률","context":false,"effective":"","articles":[{{"code":2000,"effective":"{art_eff}","text":"제2조(위임) 세부 기준은 대통령령으로 정하는 기준에 따른다.","paras":[]}}]}}"#
                ),
                false,
            );
            let dec = crate::law::law_of(
                r#"{"id":"D","name":"시험위임법 시행령","kind":"대통령령","context":false,"articles":[{"code":2000,"text":"제2조(기준) 법 제2조에 따른 “대통령령으로 정하는 기준”은 다음과 같다.","paras":[]}]}"#,
                false,
            );
            (parent, dec)
        };
        let (p_art_bad, d_art_bad) = art_pair("20261301");
        let (recs_art_bad, why_art_bad) = scan(&[p_art_bad, d_art_bad], "20261229");
        assert_eq!(recs_art_bad.len(), 1);
        assert!(
            !recs_art_bad[0].skew,
            "조문 시행일이 없는 날짜면 skew 가 아니다"
        );
        assert_eq!(
            why_art_bad.get("invalidEffectiveDate"),
            Some(&1),
            "피인용 조문의 없는 시행일도 why 에 1건으로 세어야 한다: {why_art_bad:?}"
        );
        let (p_art_ok, d_art_ok) = art_pair("20270101");
        let (recs_art_ok, why_art_ok) = scan(&[p_art_ok, d_art_ok], "20261229");
        assert!(recs_art_ok[0].skew, "유효한 미래 조문 시행일은 skew");
        assert_eq!(
            why_art_ok.get("invalidEffectiveDate"),
            None,
            "{why_art_ok:?}"
        );

        // #141 NB-2 단위 고정: 한 방출 레코드 안에서 부모 법령과 피인용 조문 시행일이 모두 무효여도 레코드당 1회만 집계된다.
        let p_both_bad = crate::law::law_of(
            r#"{"id":"P","name":"시험위임법","kind":"법률","context":false,"effective":"20261301","articles":[{"code":2000,"effective":"20260230","text":"제2조(위임) 세부 기준은 대통령령으로 정하는 기준에 따른다.","paras":[]}]}"#,
            false,
        );
        let d_two_recs = crate::law::law_of(
            r#"{"id":"D","name":"시험위임법 시행령","kind":"대통령령","context":false,"articles":[{"code":2000,"text":"제2조(기준) 법 제2조에 따른 “대통령령으로 정하는 기준”은 갑이다.","paras":[]},{"code":3000,"text":"제3조(보충) 법 제2조에 따른 “대통령령으로 정하는 기준”의 세부 절차는 을이다.","paras":[]}]}"#,
            false,
        );
        let (_, d_one_rec) = art_pair("20270101");
        let (recs_both, why_both) = scan(&[p_both_bad.clone(), d_one_rec], "20261229");
        assert_eq!(recs_both.len(), 1);
        assert_eq!(
            why_both.get("invalidEffectiveDate"),
            Some(&1),
            "부모와 피인용 조문이 모두 무효여도 단일 방출 레코드에서는 1회만 집계되어야 한다: {why_both:?}"
        );
        // 같은 무효 조문을 서로 다른 두 레코드가 각각 인용하면 방출 레코드 수대로 2회 집계된다.
        let (recs_two, why_two) = scan(&[p_both_bad, d_two_recs], "20261229");
        assert_eq!(recs_two.len(), 2);
        assert_eq!(
            why_two.get("invalidEffectiveDate"),
            Some(&2),
            "두 방출 레코드가 무효 시행일 조문을 인용하면 레코드당 1회씩 2로 집계되어야 한다: {why_two:?}"
        );
        // 7자리 구분자 문자열("2026.13.1")은 미집계, 8자리("2026.13.01")는 집계된다.
        let (p_7digit, d_7digit) = pair("2026.13.1");
        assert_eq!(
            scan(&[p_7digit, d_7digit], "20261229")
                .1
                .get("invalidEffectiveDate"),
            None
        );
        let (p_8digit, d_8digit) = pair("2026.13.01");
        assert_eq!(
            scan(&[p_8digit, d_8digit], "20261229")
                .1
                .get("invalidEffectiveDate"),
            Some(&1)
        );
    }
    use std::time::Instant;

    /// 조문 범위 `ranges` 개를 `및` 으로 이은 체인과 조문 `51*ranges+1` 개짜리 부모 법령을 만든다.
    /// 범위마다 49개 중간 조문이 전개된다(상한 50 이내).
    fn range_chain_parent(ranges: usize) -> (Law, String) {
        let maxa = 51 * ranges + 1;
        let mut s = String::with_capacity(maxa * 110);
        s.push_str("{\"id\":\"P_RANGE\",\"name\":\"시험위임법\",\"kind\":\"법률\",\"context\":false,\"articles\":[");
        for n in 1..=maxa {
            if n > 1 {
                s.push(',');
            }
            write!(
                s,
                "{{\"code\":{},\"text\":\"제{n}조(내용) 가나다\",\"deleted\":false,\"paras\":[]}}",
                n * 1000
            )
            .unwrap();
        }
        s.push_str("]}");
        let mut chain = String::new();
        for k in 0..ranges {
            if k > 0 {
                chain.push_str(" 및 ");
            }
            let a = 51 * k + 1;
            let b = 51 * k + 51;
            write!(chain, "제{a}조부터 제{b}조까지").unwrap();
        }
        (crate::law::law_of(&s, false), chain)
    }

    #[test]
    fn scan_preserves_non_context_parent_over_later_context_shadow() {
        let parent_raw = crate::law::law_of(
            r#"{"id":"ACT_RAW","name":"시험위임법","kind":"법률","context":false,"articles":[{"code":2000,"text":"제2조(위임) 세부 기준은 대통령령으로 정하는 기준에 따른다.","paras":[]}]}"#,
            false,
        );
        let dec_raw = crate::law::law_of(
            r#"{"id":"DEC_RAW","name":"시험위임법 시행령","kind":"대통령령","context":false,"articles":[{"code":2000,"text":"제2조(기준) 법 제2조에 따른 “대통령령으로 정하는 기준”은 다음과 같다.","paras":[]}]}"#,
            false,
        );
        let parent_ctx = crate::law::law_of(
            r#"{"id":"ACT_CTX","name":"시험위임법","kind":"법률","context":true,"articles":[{"code":2000,"text":"","paras":[]}]}"#,
            false,
        );
        let (recs, why) = scan(&[parent_raw, dec_raw, parent_ctx], "");
        assert_eq!(
            recs.len(),
            1,
            "trailing context parent skeleton must not shadow raw parent"
        );
        assert_eq!(recs[0].verdict, "exact");
        assert_eq!(why.get("parentContext"), None);
    }

    #[test]
    fn emit_removes_stale_delegs_lean_when_findings_become_empty() {
        let dir = std::env::temp_dir().join(format!("klaw_kdeleg_stale_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lean_dir = dir.join("lean").join("KLawC");
        std::fs::create_dir_all(&lean_dir).unwrap();
        let dpath = lean_dir.join("Delegs.lean");
        std::fs::write(&dpath, "-- stale").unwrap();
        let mods = emit(&[], &dir);
        assert!(mods.is_empty());
        assert!(
            !dpath.exists(),
            "0건 전이 시 기존 Delegs.lean 이 삭제되어야 함"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strip_nested_parens_and_excl_items_work() {
        use crate::law::{Flag, Item, Para, Sub};
        assert_eq!(strip_parens("가(부속(배관)포함)나"), "가나");
        let art = Article {
            code: 1000,
            title: None,
            text: String::new(),
            deleted: Flag(false),
            effective: Value::Null,
            future: Flag(false),
            no_sem: Flag(false),
            own_name: None,
            paras: vec![Para {
                no: 1,
                text: "다음 각 호의 기준은 대통령령으로 정한다.".into(),
                deleted: Flag(false),
                items: vec![Item {
                    no: 1000,
                    text: "총리령으로 정하는 사항".into(),
                    subs: vec![Sub {
                        no: 1,
                        text: "부령으로 정하는 세부사항".into(),
                        deleted: Flag(false),
                    }],
                    deleted: Flag(false),
                }],
            }],
        };
        let excl_ho = art_text(&art, Some(1), None, None, Some("호"));
        assert!(excl_ho.contains("대통령령으로정한다"));
        assert!(
            !excl_ho.contains("총리령"),
            "각 호 외의 부분은 호 본문을 제외해야 함 (#561)"
        );
        let excl_mok = art_text(&art, Some(1), Some(1000), None, Some("목"));
        assert!(excl_mok.contains("총리령으로정하는사항"));
        assert!(
            !excl_mok.contains("부령"),
            "각 목 외의 부분은 목 본문을 제외해야 함 (#561)"
        );
    }

    #[test]
    fn scan_handles_mok_parallel_range_relative_and_prime_minister_vs_ministry_drift() {
        let parent = crate::law::law_of(
            r#"{"id":"P609","name":"시험위임법","kind":"법률","context":false,"articles":[
                {"code":2000,"text":"","paras":[
                    {"no":1,"text":"① 기준은 다음 각 호와 같다.","items":[
                        {"no":1000,"text":"1. 목별 기준","subs":[
                            {"no":1,"text":"가. 대통령령으로 정하는 목기준"},
                            {"no":2,"text":"나. 대통령령으로 정하는 나기준"}
                        ]}
                    ]},
                    {"no":2,"text":"② 대통령령으로 정하는 상대항기준에 따른다.","items":[]},
                    {"no":3,"text":"③ 대통령령으로 정하는 범위항기준에 따른다.","items":[]}
                ]},
                {"code":3000,"text":"제3조(위임) 총리령으로 정하는 세부기준에 따른다.","paras":[]}
            ]}"#,
            false,
        );
        let dec = crate::law::law_of(
            r#"{"id":"D609","name":"시험위임법 시행령","kind":"대통령령","context":false,"articles":[
                {"code":2000,"text":"","paras":[
                    {"no":1,"text":"① 법 제2조제1항제1호가목에서 “대통령령으로 정하는 목기준”이란 갑을 말한다.","items":[]},
                    {"no":2,"text":"② 법 제2조제1항 및 제2항에서 “대통령령으로 정하는 상대항기준”이란 을을 말한다.","items":[]},
                    {"no":3,"text":"③ 법 제2조제1항부터 제3항까지에서 “대통령령으로 정하는 범위항기준”이란 병을 말한다.","items":[]},
                    {"no":4,"text":"④ 법 제2조제1항에 따라 적용한다. 같은 조 제2항에서 “대통령령으로 정하는 상대항기준”이란 정을 말한다.","items":[]}
                ]}
            ]}"#,
            false,
        );
        let rule = crate::law::law_of(
            r#"{"id":"R609","name":"시험위임법 시행규칙","kind":"부령","context":false,"articles":[
                {"code":2000,"text":"제2조(세부기준) 법 제3조에 따른 “국토교통부령으로 정하는 세부기준”은 다음과 같다.","paras":[]}
            ]}"#,
            false,
        );

        let (recs, why) = scan(&[parent, dec, rule], "");
        assert_eq!(
            recs.len(),
            5,
            "목·병렬·범위·상대항 4건 + 총리령↔부령 1건 모두 대조: {why:?}"
        );
        for r in &recs[..4] {
            assert_eq!(
                r.verdict, "exact",
                "목/병렬/범위/상대항 인용은 exact여야 함: {}",
                r.loc
            );
        }
        let drift = &recs[4];
        assert_eq!(drift.verdict, "drift");
        assert!(
            !drift.spelling,
            "총리령↔부령 차이는 표기 차이(spelling=true)로 숨겨지면 안 됨"
        );
        assert_eq!(drift.grade, "M");
    }

    #[test]
    fn parse_loc_chain_range_collection_scales_linearly_70() {
        // 수정 전: 조문 범위마다 부모 `articles` 전체를 훑어 범위 수·조문 수가 함께 커지면 이차가 됐다
        // (리뷰 실측 300범위·15,301조 0.049s → 600범위·30,601조 0.161s, 3.25배).
        // 정렬된 비삭제 조문 코드 색인에서 이진 탐색 구간만 수집하면 선형(약 2배)이다 (#70).
        let rx = rxs();
        let measure = |ranges: usize| -> (f64, usize) {
            let (parent, chain) = range_chain_parent(ranges);
            // 호출마다 새 ParentIdx 로 lazy 색인 구축 비용까지 함께 잰다.
            let mut best = f64::MAX;
            let mut n_targets = 0usize;
            for _ in 0..5 {
                let pidx = ParentIdx {
                    art_by_code: HashMap::new(),
                    live_codes: OnceLock::new(),
                    units: OnceLock::new(),
                };
                let t0 = Instant::now();
                let mut capped = 0i64;
                let out = parse_loc_chain(&chain, rx, None, &parent, &pidx, &mut capped)
                    .expect("범위 체인");
                let dt = t0.elapsed().as_secs_f64();
                assert_eq!(capped, 0, "범위 {ranges}: 상한 이내여야 함");
                assert_eq!(out.len(), 51 * ranges, "범위마다 양 끝+중간 49개 전개");
                n_targets = out.len();
                best = best.min(dt);
            }
            (best, n_targets)
        };
        let (t1, n1) = measure(300);
        let (t2, n2) = measure(600);
        assert_eq!((n1, n2), (15_300, 30_600));
        let ratio = t2 / t1;
        eprintln!("parse_loc_chain ranges 300={t1:.6}s 600={t2:.6}s ratio={ratio:.2}");
        assert!(
            ratio < 2.8,
            "범위 2배에 수집 시간이 {ratio:.2}배({t1:.6}s → {t2:.6}s): 선형이면 약 2배여야 함 (#70)"
        );
    }
}
