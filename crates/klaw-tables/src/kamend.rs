//! ksem/kamend_impact.py 와 그것이 쓰는 ksem/kamend.py 일부(parse_amendments_detailed, _location, _number,
//! numeric_replacements) 포팅: 최근 국세 개정문의 숫자 치환이 대응 지방세 값에 반영됐는지 검사한다.
//! 짝·값 관계는 kmirror(src/kmirror.rs)의 title_key, CITE, law_numbers, comparison_candidates, corr 를 그대로 쓴다.
//!
//! klaw-tables amend --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]
//!   OUT 에 amend_impact.jsonl 과 (--no-lean 이 아니면) lean/KLawC/AmendImpact.lean 을 쓰고,
//!   표준 출력에 {"ais": 항목 수, "ast": stats, "amods": [...]} 한 줄.

use crate::frac::{dec_int, ValueError, Q};
use crate::json::J;
use crate::kmirror::{comparison_candidates, corr, law_numbers, title_key, Num};
use crate::ktax::{note_bad_number, rate, NUMK};
use crate::law::{truthy, units, Law};
use crate::lean::write_if_changed;
use crate::py::{is_decimal, is_space, strip};
use crate::re::rx;
use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::Zero;
use rayon::prelude::*;
use regex::Regex;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;
use std::sync::OnceLock;

const NATIONAL_BASE: [&str; 5] = [
    "소득세법",
    "법인세법",
    "조세특례제한법",
    "상속세및증여세법",
    "부가가치세법",
];
const LOCAL: [&str; 2] = ["지방세법", "지방세특례제한법"];
const MOK: &str = "가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허";
const WINDOW: usize = 256;

pub fn is_national(name: &str) -> bool {
    NATIONAL_BASE
        .iter()
        .any(|b| name == *b || name == format!("{b}시행령"))
}

struct Rx {
    op: Regex,
    chain_after_comma: Regex,
    chain_after_verb: Regex,
    quoted: Regex,
    abs_head: Regex,
    same_jo: Regex,
    same_hang: Regex,
    same_ho: Regex,
    p: Regex,
    i: Regex,
    mk: Regex,
    prefix: Regex,
    money_full: Regex,
    rate_full: Regex,
    cite: Regex,
}

fn rxs() -> &'static Rx {
    static R: OnceLock<Rx> = OnceLock::new();
    R.get_or_init(|| {
        let part = r"(?:전단|후단|본문|단서)";
        let mok_loc = format!("[{MOK}]목");
        let abs_loc = format!(r"제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?(?:\s*{mok_loc})?");
        let rel_loc = format!(
            r"같은\s*조(?:\s*같은\s*항)?(?:\s*제\d+항)?(?:\s*제\d+호(?:의\d+)?)?(?:\s*{mok_loc})?|같은\s*항(?:\s*제\d+호(?:의\d+)?)?(?:\s*{mok_loc})?|같은\s*호(?:\s*{mok_loc})?"
        );
        let loc = format!(r"(?P<loc>{abs_loc}|{rel_loc})(?:\s*(?P<part>{part}))?");
        let op = format!(
            r#"{loc}\s*(?:중\s*)?(?:["“](?P<old>[^"”]+)["”](?:을|를)\s*["“](?P<new>[^"”]+)["”](?:으로|로)(?:\s*(?:각각\s*)?(?P<replace_end>하고|하며|한다)|(?P<comma_cont>\s*,))|(?:을|를)\s*(?P<delete>삭제)(?:하고|하며|한다)|(?:을|를)\s*다음과\s*같이\s*(?P<insert>신설)(?:하고|하며|한다))"#
        );
        let chain_body = r#"["“](?P<old>[^"”]+)["”](?:을|를)\s*["“](?P<new>[^"”]+)["”](?:으로|로)(?:\s*(?:각각\s*)?(?P<replace_end>하고|하며|한다)|(?P<comma_cont>\s*,))"#;
        let nat_alts = NATIONAL_BASE
            .iter()
            .flat_map(|b| {
                let spaced = if *b == "상속세및증여세법" {
                    r"상속세\s*및\s*증여세법".to_string()
                } else {
                    (*b).to_string()
                };
                [spaced.clone(), format!(r"{spaced}\s*시행령")]
            })
            .collect::<Vec<_>>()
            .join("|");
        Rx {
            op: rx(&op),
            chain_after_comma: rx(&format!(r"\A\s*{chain_body}")),
            chain_after_verb: rx(&format!(r"\A\s*,\s*{chain_body}")),
            quoted: rx(r#"["“](?P<old>[^"”]+)["”](?:을|를)\s*["“](?P<new>[^"”]+)["”](?:으로|로)\s*(?:각각\s*)?(?:하고|하며|한다)"#),
            abs_head: rx(r"\A제(\d+)조(?:의(\d+))?"),
            same_jo: rx(r"\A같은\s*조"),
            same_hang: rx(r"같은\s*항"),
            same_ho: rx(r"\A같은\s*호"),
            p: rx(r"제(\d+)항"),
            i: rx(r"제(\d+)호(?:의(\d+))?"),
            mk: rx(&format!("([{MOK}])목")),
            prefix: rx(r"제\d+조|같은\s*(?:조|항|호)"),
            // MONEY.fullmatch / RATE.fullmatch: 뒤보기는 0 위치라 늘 통과한다
            money_full: rx(&format!(r"\A(?:({NUMK})원)\z")),
            rate_full: rx(r"\A(?:(\d[\d,]*\s*[십백천만]?|[십백천만])\s*분\s*의\s*(\d+(?:\.\d+)?)|(\d+(?:\.\d+)?)\s*(?:퍼센트|%|％))\z"),
            cite: rx(&format!(r"「({nat_alts})」\s*제(\d+)조(?:의(\d+))?")),
        }
    })
}

/// (조, 항, 호, 목, 문장부분). 파이썬 int 는 크기 제한이 없어 BigInt.
#[derive(Clone, Debug)]
struct Pos {
    art: BigInt,
    para: BigInt,
    item: BigInt,
    mok: BigInt,
    part: String,
}

fn artnum(n: &str, branch: Option<&str>) -> Result<BigInt, ValueError> {
    Ok(dec_int(n)? * 1000 + branch.map_or(Ok(BigInt::zero()), dec_int)?)
}

fn location(loc: &str, part: &str, previous: Option<&Pos>) -> Result<Option<Pos>, ValueError> {
    let r = rxs();
    let (art, mut para, mut item, mut mok);
    if loc.starts_with('제') {
        let Some(m) = r.abs_head.captures(loc) else {
            return Ok(None);
        };
        art = artnum(&m[1], m.get(2).map(|x| x.as_str()))?;
        para = BigInt::zero();
        item = BigInt::zero();
        mok = BigInt::zero();
    } else if let Some(pv) = previous {
        if r.same_jo.is_match(loc) {
            art = pv.art.clone();
            para = BigInt::zero();
            if r.same_hang.is_match(loc) {
                para = pv.para.clone();
            }
            item = BigInt::zero();
            mok = BigInt::zero();
        } else if r.same_hang.find(loc).map_or(false, |m| m.start() == 0) {
            // re.match(r"같은\s*항", loc): 맨 앞에서만
            art = pv.art.clone();
            para = pv.para.clone();
            item = BigInt::zero();
            mok = BigInt::zero();
        } else if r.same_ho.is_match(loc) {
            art = pv.art.clone();
            para = pv.para.clone();
            item = pv.item.clone();
            mok = BigInt::zero();
        } else {
            return Ok(None);
        }
    } else {
        return Ok(None);
    }
    if let Some(p) = r.p.captures(loc) {
        para = dec_int(&p[1])?;
        item = BigInt::zero();
        mok = BigInt::zero();
    }
    if let Some(i) = r.i.captures(loc) {
        item = artnum(&i[1], i.get(2).map(|x| x.as_str()))?;
        mok = BigInt::zero();
    }
    if let Some(mk) = r.mk.captures(loc) {
        let ch = mk[1].chars().next().unwrap();
        mok = BigInt::from(MOK.chars().position(|c| c == ch).unwrap() + 1);
    }
    Ok(Some(Pos {
        art,
        para,
        item,
        mok,
        part: part.to_string(),
    }))
}

struct Op {
    position: Pos,
    kind: &'static str,
    old: String,
    new: String,
}

struct Detail {
    ops: Vec<Op>,
    /// (start 바이트, reason)
    unparsed: Vec<(usize, &'static str)>,
}

fn parse_amendments_detailed(text: &str) -> Result<Detail, ValueError> {
    let r = rxs();
    let (mut ops, mut unparsed, mut spans) = (Vec::new(), Vec::new(), Vec::new());
    let mut previous: Option<Pos> = None;
    let mut pending_verbless: Vec<(usize, usize, Pos, Vec<(String, String)>)> = Vec::new();
    let mut cursor = 0usize;
    while let Some(m) = r.op.captures_at(text, cursor) {
        let m0 = m.get(0).unwrap();
        if !pending_verbless.is_empty() && !text[cursor..m0.start()].trim().is_empty() {
            for (p_start, p_end, _, _) in pending_verbless.drain(..) {
                unparsed.push((p_start, "missing_verb"));
                spans.push((p_start, p_end));
            }
        }
        let part = m.name("part").map_or("", |x| x.as_str());
        let ctx_pos = pending_verbless.last().map(|x| &x.2).or(previous.as_ref());
        let Some(position) = location(&m["loc"], part, ctx_pos)? else {
            for (p_start, p_end, _, _) in pending_verbless.drain(..) {
                unparsed.push((p_start, "missing_verb"));
                spans.push((p_start, p_end));
            }
            unparsed.push((m0.start(), "missing_context"));
            cursor = m0.end();
            continue;
        };
        if let Some(o) = m.name("old") {
            let mut batch: Vec<(String, String)> =
                vec![(o.as_str().to_string(), m["new"].to_string())];
            let mut chain_end = m0.end();
            let mut need_comma_next = m.name("comma_cont").is_some();
            let mut saw_verb = m.name("replace_end").is_some();
            let mut can_chain_after_verb = matches!(
                m.name("replace_end").map(|x| x.as_str()),
                Some("하고" | "하며")
            );

            loop {
                let tail = &text[chain_end..];
                let next = if need_comma_next {
                    r.chain_after_comma.captures(tail)
                } else if can_chain_after_verb {
                    r.chain_after_verb.captures(tail)
                } else {
                    None
                };
                let Some(cm) = next else { break };
                let cm0 = cm.get(0).unwrap();
                batch.push((cm["old"].to_string(), cm["new"].to_string()));
                chain_end += cm0.end();
                if let Some(vend) = cm.name("replace_end") {
                    saw_verb = true;
                    need_comma_next = false;
                    can_chain_after_verb = matches!(vend.as_str(), "하고" | "하며");
                } else {
                    need_comma_next = cm.name("comma_cont").is_some();
                    can_chain_after_verb = false;
                }
            }

            if !saw_verb {
                let continues_to_next_replace = need_comma_next
                    && r.op.captures_at(text, chain_end).is_some_and(|nm| {
                        let nm0 = nm.get(0).unwrap();
                        nm.name("old").is_some() && text[chain_end..nm0.start()].trim().is_empty()
                    });
                if continues_to_next_replace {
                    pending_verbless.push((m0.start(), chain_end, position, batch));
                } else {
                    for (p_start, p_end, _, _) in pending_verbless.drain(..) {
                        unparsed.push((p_start, "missing_verb"));
                        spans.push((p_start, p_end));
                    }
                    unparsed.push((m0.start(), "missing_verb"));
                    spans.push((m0.start(), chain_end));
                }
                cursor = chain_end;
                continue;
            }
            for (p_start, p_end, p_pos, p_batch) in pending_verbless.drain(..) {
                for (old, new) in p_batch {
                    ops.push(Op {
                        position: p_pos.clone(),
                        kind: "replace",
                        old,
                        new,
                    });
                }
                spans.push((p_start, p_end));
            }
            previous = Some(position.clone());
            for (old, new) in batch {
                ops.push(Op {
                    position: position.clone(),
                    kind: "replace",
                    old,
                    new,
                });
            }
            spans.push((m0.start(), chain_end));
            cursor = chain_end;
        } else {
            for (p_start, p_end, _, _) in pending_verbless.drain(..) {
                unparsed.push((p_start, "missing_verb"));
                spans.push((p_start, p_end));
            }
            previous = Some(position.clone());
            let kind = if m.name("delete").is_some() {
                "delete"
            } else {
                "insert"
            };
            ops.push(Op {
                position,
                kind,
                old: String::new(),
                new: String::new(),
            });
            spans.push((m0.start(), m0.end()));
            cursor = m0.end();
        }
    }
    for (p_start, p_end, _, _) in pending_verbless.drain(..) {
        unparsed.push((p_start, "missing_verb"));
        spans.push((p_start, p_end));
    }
    for m in r.quoted.find_iter(text) {
        if !spans.iter().any(|&(a, b)| a <= m.start() && m.end() <= b) {
            // text.rfind(".", 0, start) + 1 (없으면 -1 + 1 = 0)
            let from = text[..m.start()].rfind('.').map_or(0, |i| i + 1);
            let prefix = &text[from..m.start()];
            let reason = if r.prefix.is_match(prefix) {
                "unsupported_location_syntax"
            } else {
                "missing_location"
            };
            unparsed.push((m.start(), reason));
        }
    }
    // ops 는 이미 start 순서. unparsed 는 안정 정렬
    unparsed.sort_by_key(|x| x.0);
    Ok(Detail { ops, unparsed })
}

/// kamend._number: 문자열 전체가 나타내는 금액·비율 하나
fn number(text: &str) -> Result<Option<(&'static str, Q)>, ValueError> {
    let r = rxs();
    let s = strip(text);
    if let Some(m) = r.money_full.captures(s) {
        // 잘못된 쉼표 금액도 비율과 마찬가지로 값을 만들지 않되 경고·통계에
        // 남긴다. 예전에는 금액만 `.ok()` 로 침묵 흡수돼 bad_numbers 집계에서
        // 빠졌다 (#105 NB-1). 부르는 쪽이 `numeric_value_not_scalar` 로 남긴다.
        return Ok(match crate::ktax::krw(&m[1]) {
            Ok(v) => Some(("won", Q::from_integer(v))),
            Err(e) => {
                note_bad_number(&e);
                None
            }
        });
    }
    if let Some(m) = r.rate_full.captures(s) {
        // 잘못된 쉼표 비율은 금액과 마찬가지로 값을 만들지 않는다. 예전에는
        // 비율만 `?` 로 전파돼 개정문 하나의 오타가 전체를 실패시켰다 (#105).
        // 부르는 쪽이 `numeric_value_not_scalar` 사유로 남긴다.
        return Ok(match rate(&m) {
            Ok(v) => v.map(|(n, d)| ("rate", Q::new(n, d))),
            Err(e) => {
                note_bad_number(&e);
                None
            }
        });
    }
    Ok(None)
}

struct Change<'a> {
    op: &'a Op,
    unit: Option<&'static str>,
    old_value: Option<Q>,
    new_value: Option<Q>,
    numeric_reason: Option<&'static str>,
}

fn numeric_replacements(d: &Detail) -> Result<Vec<Change<'_>>, ValueError> {
    let mut out = Vec::new();
    for op in &d.ops {
        if op.kind != "replace" {
            continue;
        }
        let (old, new) = (number(&op.old)?, number(&op.new)?);
        match (old, new) {
            (Some(o), Some(n)) if o.0 == n.0 => out.push(Change {
                op,
                unit: Some(o.0),
                old_value: Some(o.1),
                new_value: Some(n.1),
                numeric_reason: None,
            }),
            _ => {
                if op.old.chars().any(is_decimal) && op.new.chars().any(is_decimal) {
                    out.push(Change {
                        op,
                        unit: None,
                        old_value: None,
                        new_value: None,
                        numeric_reason: Some("numeric_value_not_scalar"),
                    });
                }
            }
        }
    }
    Ok(out)
}

// ---- 입력 ----

pub fn is_kept_law(l: &Law) -> bool {
    if l.is_context() {
        return false;
    }
    let ln = l.lname();
    is_national(&ln) || LOCAL.contains(&ln.as_str())
}

/// 한 줄을 읽은 결과. 깨진 줄·`err` 래퍼를 비대상 법령과 구분 없이 버리지 않는다(#904).
enum Kept {
    Law(Law),
    Skip,
    ErrLine { file: String, err: String },
}

/// `Law::read_line(line, true)` 로 스키마·래퍼 키(`err`·`law`)·참거짓 칸(`context` 등)을
/// 다른 하위 명령과 같은 규칙으로 검증한 뒤 국세·지방세 대상만 남긴다(#904).
fn read_kept(line: &str, linen: usize) -> Result<Kept, String> {
    match Law::read_line(line, true).map_err(|e| format!("입력 {linen}번째 줄: {e}"))? {
        crate::law::Line::Law(l) => {
            if is_kept_law(&l) {
                Ok(Kept::Law(*l))
            } else {
                Ok(Kept::Skip)
            }
        }
        crate::law::Line::ErrLine { file, err } => Ok(Kept::ErrLine { file, err }),
    }
}

fn id_json(l: &Law) -> J {
    l.id_json()
}

/// 파이썬 dict 열쇠로서의 id (1 과 "1" 은 다르다)
fn id_key(l: &Law) -> String {
    l.id.to_string()
}

fn frac_j(q: &Option<Q>) -> J {
    match q {
        None => J::Null,
        Some(q) => J::Arr(vec![J::Int(q.numer().clone()), J::Int(q.denom().clone())]),
    }
}

fn pos_j(p: &Pos) -> J {
    J::Arr(vec![
        J::Int(p.art.clone()),
        J::Int(p.para.clone()),
        J::Int(p.item.clone()),
        J::Int(p.mok.clone()),
        J::s(&p.part),
    ])
}

/// 순서를 지키는 Counter
#[derive(Default)]
struct Counter(Vec<(String, i64)>);
impl Counter {
    fn add(&mut self, k: &str, n: i64) {
        match self.0.iter_mut().find(|x| x.0 == k) {
            Some(x) => x.1 += n,
            None => self.0.push((k.to_string(), n)),
        }
    }
    fn json(&self) -> J {
        J::Obj(self.0.iter().map(|(k, v)| (leak(k), J::I(*v))).collect())
    }
}

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

struct LeanBad {
    local_value: Q,
    new_value: Q,
    role: &'static str,
    local_position: [BigInt; 4],
    national_position: [BigInt; 4],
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
            a => cli::usage(&format!("모르는 인자 {a}")),
        }
        i += 1;
    }
    let out = out.unwrap_or_else(|| cli::usage("--out 이 없습니다"));
    let laws_path = laws_path.unwrap_or_else(|| cli::usage("--laws 가 없습니다"));
    cli::init_pool(jobs.unwrap_or(0));
    let input: Box<dyn BufRead> = if laws_path == "-" {
        Box::new(BufReader::new(std::io::stdin()))
    } else {
        let f = File::open(&laws_path).unwrap_or_else(|e| {
            crate::die_msg(&format!("--laws {laws_path} 를 열지 못했습니다: {e}"))
        });
        Box::new(BufReader::with_capacity(1 << 20, f))
    };
    // 국세·지방세 법령만 입력 순서대로 남긴다
    let mut kept: Vec<Law> = Vec::new();
    let mut lines = input.lines();
    let mut phys_lineno = 0usize;
    let mut total_lines = 0usize;
    let mut read_laws = 0usize;
    let mut err_lines = 0usize;
    let mut err_printed = 0usize;
    const ERR_PRINT_LIMIT: usize = 20;
    loop {
        let mut win: Vec<(usize, String)> = Vec::with_capacity(WINDOW);
        for l in lines.by_ref() {
            let l = l.unwrap_or_else(|e| {
                crate::die_msg(&format!("--laws {laws_path} 를 읽지 못했습니다: {e}"))
            });
            phys_lineno += 1;
            if l.trim().is_empty() {
                continue;
            }
            win.push((phys_lineno, l));
            if win.len() == WINDOW {
                break;
            }
        }
        if win.is_empty() {
            break;
        }
        let res: Vec<Result<Kept, String>> =
            win.par_iter().map(|(n, l)| read_kept(l, *n)).collect();
        // 병렬 처리 중에 프로세스를 죽이지 않고 입력 차례대로 첫 실패에서 멈춘다.
        for r in res {
            match r {
                Err(e) => crate::die_msg(&e),
                Ok(Kept::Law(l)) => {
                    total_lines += 1;
                    read_laws += 1;
                    kept.push(l);
                }
                Ok(Kept::Skip) => {
                    total_lines += 1;
                    read_laws += 1;
                }
                Ok(Kept::ErrLine { file, err }) => {
                    total_lines += 1;
                    err_lines += 1;
                    err_printed += 1;
                    if err_printed <= ERR_PRINT_LIMIT {
                        let where_ = if file.is_empty() {
                            format!("klaw-xml 이 남긴 err: {err}")
                        } else {
                            format!("klaw-xml 이 남긴 err ({file}): {err}")
                        };
                        eprintln!("경고: {where_} (이 법령은 개정 영향에서 빠집니다)");
                    }
                }
            }
        }
    }
    if err_printed > ERR_PRINT_LIMIT {
        eprintln!(
            "경고: klaw-xml 이 남긴 err 가 더 있습니다 (앞 {ERR_PRINT_LIMIT}개만 알렸습니다, 모두 {err_lines}건)"
        );
    }
    if kept.is_empty() {
        crate::die_msg(&format!(
            "입력에 국세·지방세 대상 법령이 없습니다: {laws_path} (줄 {total_lines}건 가운데 err {err_lines}건, 읽은 법령 {read_laws}건, 대상 법령 0건)"
        ));
    }
    std::fs::create_dir_all(&out).unwrap_or_else(|e| {
        crate::die_msg(&format!("{} 를 만들지 못했습니다: {e}", out.display()))
    });
    let stage = crate::Stage::new(&out);
    let summary = run_with_kept(&kept, &stage.dir, no_lean).unwrap_or_else(|e| crate::die(e));
    stage.commit(&out);
    if no_lean {
        // --no-lean 재실행에서 옛 AmendImpact 모듈이 낡은 채 남지 않게 치운다 (#904).
        let stale = out.join("lean").join("KLawC").join("AmendImpact.lean");
        match std::fs::remove_file(&stale) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => crate::die_msg(&format!("{} 를 지우지 못했습니다: {e}", stale.display())),
        }
    }
    crate::print_summary(&summary);
}

pub fn run_with_kept(kept: &[Law], out: &Path, no_lean: bool) -> Result<J, ValueError> {
    let (items, bad, stats, bad_numbers) = scan(kept)?;
    {
        let f = File::create(out.join("amend_impact.jsonl"))
            .map_err(|e| ValueError(format!("amend_impact.jsonl 생성 실패: {e}")))?;
        let mut f = BufWriter::new(f);
        for it in &items {
            f.write_all((it.dumps() + "\n").as_bytes())
                .map_err(|e| ValueError(format!("amend_impact.jsonl 쓰기 실패: {e}")))?;
        }
        f.flush()
            .map_err(|e| ValueError(format!("amend_impact.jsonl flush 실패: {e}")))?;
    }
    let mods = if no_lean { vec![] } else { emit(&bad, out) };
    Ok(J::Obj(vec![
        ("ais", J::I(items.len() as i64)),
        ("ast", stats),
        ("amods", J::Arr(mods.iter().map(|s| J::s(s)).collect())),
        // 개정문 숫자 치환에서 건너뛴 잘못된 표기 수 (#105 validNB-3).
        ("bad_numbers", J::I(bad_numbers)),
    ]))
}

fn scan(laws: &[Law]) -> Result<(Vec<J>, Vec<LeanBad>, J, i64), ValueError> {
    let national: Vec<&Law> = laws.iter().filter(|l| is_national(&l.lname())).collect();
    let local_laws: Vec<&Law> = laws
        .iter()
        .filter(|l| LOCAL.contains(&l.lname().as_str()))
        .collect();
    // number_rows = {l["id"]: law_numbers(l) for l in national + local_laws}: 같은 id 면 뒤의 것
    let all: Vec<&Law> = national.iter().chain(local_laws.iter()).copied().collect();
    let mut owner: HashMap<String, usize> = HashMap::new();
    for (k, l) in all.iter().enumerate() {
        owner.insert(id_key(l), k);
    }
    // 파이썬은 가려지는 법령의 숫자도 계산하므로(오류가 나면 멈춤) 모두 계산한다
    let numbers: Vec<Vec<Num>> = all
        .par_iter()
        .map(|l| law_numbers(l, true))
        .collect::<Result<_, _>>()?;
    let rows_of = |l: &Law| &numbers[owner[&id_key(l)]];
    // 지방 법령의 조문 본문 (_article_text: units 에서 같은 조코드 글을 이어 붙임)
    let local_text: Vec<HashMap<i64, String>> = local_laws
        .iter()
        .map(|l| {
            let mut m: HashMap<i64, Vec<String>> = HashMap::new();
            for (c, _, _, t) in units(l) {
                m.entry(c).or_default().push(t);
            }
            m.into_iter().map(|(k, v)| (k, v.join(" "))).collect()
        })
        .collect();
    let details: Vec<Detail> = national
        .par_iter()
        .map(|l| parse_amendments_detailed(&l.amendment))
        .collect::<Result<_, _>>()?;

    // 개정문 숫자 치환(`numeric_replacements` -> `number`)에서 건너뛴 표기만 센다.
    // 위 `law_numbers` 재추출이 본문·표 표기를 다시 세더라도 개정문 몫에는 넣지 않는다 (#105 validNB-3).
    let bad_before = crate::ktax::bad_number_count();

    let mut items: Vec<J> = Vec::new();
    let mut bad: Vec<LeanBad> = Vec::new();
    let mut statuses: Vec<&'static str> = Vec::new();
    let mut reasons = Counter::default();
    let mut per_law: Vec<(String, Counter)> = Vec::new();
    let r = rxs();
    for (law, detail) in national.iter().zip(details.iter()) {
        let ln = law.lname();
        let changes = numeric_replacements(detail)?;
        let lst = match per_law.iter_mut().find(|x| x.0 == ln) {
            Some(x) => &mut x.1,
            None => {
                per_law.push((ln.clone(), Counter::default()));
                &mut per_law.last_mut().unwrap().1
            }
        };
        lst.add("numeric_replacements", changes.len() as i64);
        lst.add("parsed_ops", detail.ops.len() as i64);
        for (_, why) in &detail.unparsed {
            lst.add(&format!("unparsed_{why}"), 1);
        }
        for ch in &changes {
            let p = &ch.op.position;
            let mut base: Vec<(&'static str, J)> = vec![
                ("national_law", J::s(&ln)),
                ("national_law_id", id_json(law)),
                ("national_position", pos_j(p)),
                ("old_text", J::s(&ch.op.old)),
                ("new_text", J::s(&ch.op.new)),
                ("unit", ch.unit.map_or(J::Null, J::s)),
                ("old_value", frac_j(&ch.old_value)),
                ("new_value", frac_j(&ch.new_value)),
            ];
            let mut push = |status: &'static str,
                            reason: &str,
                            extra: Vec<(&'static str, J)>,
                            base: &mut Vec<(&'static str, J)>| {
                let mut kv = std::mem::take(base);
                kv.push(("status", J::s(status)));
                kv.push(("reason", J::s(reason)));
                kv.extend(extra);
                items.push(J::Obj(kv));
                statuses.push(status);
            };
            if let Some(reason) = ch.numeric_reason {
                push("hold", reason, vec![("local_value", J::Null)], &mut base);
                reasons.add(reason, 1);
                continue;
            }
            let (unit, new_value) = (ch.unit.unwrap(), ch.new_value.as_ref().unwrap());
            let current: Vec<&Num> = rows_of(law)
                .iter()
                .filter(|x| {
                    BigInt::from(x.art) == p.art
                        && (if p.para.is_zero() {
                            x.para == 0 || x.para == 1
                        } else {
                            BigInt::from(x.para) == p.para
                        })
                        && BigInt::from(x.item) == p.item
                        && BigInt::from(x.mok) == p.mok
                        && x.unit == unit
                        && &x.val == new_value
                })
                .collect();
            if current.len() != 1 {
                let reason = "national_value_not_unique";
                push("hold", reason, vec![("local_value", J::Null)], &mut base);
                reasons.add(reason, 1);
                continue;
            }
            let natrow = current[0];
            // _local_articles
            let mut pairs: Vec<(usize, usize)> = Vec::new(); // (지방 법령 순번, 조문 순번)
            if let Some(nat) = law
                .articles
                .iter()
                .find(|a| BigInt::from(a.code) == p.art && !truthy(&a.deleted))
            {
                let key = title_key(&nat.title);
                if !key.is_empty() {
                    for (li, l) in local_laws.iter().enumerate() {
                        for (ai, a) in l.articles.iter().enumerate() {
                            if !truthy(&a.deleted) && title_key(&a.title) == key {
                                pairs.push((li, ai));
                            }
                        }
                    }
                }
                if pairs.is_empty() {
                    let (tq, tr) = p.art.div_mod_floor(&BigInt::from(1000));
                    for (li, l) in local_laws.iter().enumerate() {
                        for (ai, a) in l.articles.iter().enumerate() {
                            if truthy(&a.deleted) {
                                continue;
                            }
                            let t = local_text[li].get(&a.code).map_or("", |s| s.as_str());
                            for m in r.cite.captures_iter(t) {
                                let cited: String =
                                    m[1].chars().filter(|&c| !is_space(c)).collect();
                                if cited != *ln {
                                    continue;
                                }
                                let g2 = dec_int(&m[2])?;
                                let g3 = m
                                    .get(3)
                                    .map_or(Ok(BigInt::zero()), |g| dec_int(g.as_str()))?;
                                if g2 == tq && g3 == tr {
                                    pairs.push((li, ai));
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            if pairs.is_empty() {
                push(
                    "no_pair",
                    "local_article_missing",
                    vec![("local_value", J::Null)],
                    &mut base,
                );
                reasons.add("local_article_missing", 1);
                continue;
            }
            if pairs.len() != 1 {
                let reason = "local_article_not_unique";
                push("hold", reason, vec![("local_value", J::Null)], &mut base);
                reasons.add(reason, 1);
                continue;
            }
            let (li, ai) = pairs[0];
            let (local_law, local_art) = (local_laws[li], &local_laws[li].articles[ai]);
            let candidates: Vec<&Num> = rows_of(local_law)
                .iter()
                .filter(|x| x.art == local_art.code)
                .collect();
            let (peers, how) = comparison_candidates(natrow, &candidates, "title");
            let lln = local_law.lname();
            if peers.is_empty() {
                push(
                    "no_pair",
                    "local_position_missing",
                    vec![
                        ("local_law", J::s(&lln)),
                        ("local_position", J::Null),
                        ("local_value", J::Null),
                        ("pair_how", J::s(how)),
                    ],
                    &mut base,
                );
                reasons.add("local_position_missing", 1);
                continue;
            }
            if peers.len() != 1 {
                let reason = "local_value_not_unique";
                push(
                    "hold",
                    reason,
                    vec![
                        ("local_law", J::s(&lln)),
                        ("local_position", J::Null),
                        ("local_value", J::Null),
                        ("pair_how", J::s(how)),
                    ],
                    &mut base,
                );
                reasons.add(reason, 1);
                continue;
            }
            let peer = peers[0];
            let old_ok = corr(&peer.val, ch.old_value.as_ref().unwrap());
            let new_ok = corr(&peer.val, new_value);
            let status = if new_ok {
                "follows"
            } else if old_ok {
                "stale"
            } else {
                "mismatch_other"
            };
            let lpos = [
                BigInt::from(local_art.code),
                BigInt::from(peer.para),
                BigInt::from(peer.item),
                BigInt::from(peer.mok),
            ];
            push(
                status,
                "",
                vec![
                    ("role", J::s(natrow.role)),
                    ("local_law", J::s(&lln)),
                    (
                        "local_position",
                        J::Arr(lpos.iter().map(|v| J::Int(v.clone())).collect()),
                    ),
                    ("local_value", frac_j(&Some(peer.val.clone()))),
                    ("pair_how", J::s(how)),
                ],
                &mut base,
            );
            if status != "follows" {
                bad.push(LeanBad {
                    local_value: peer.val.clone(),
                    new_value: new_value.clone(),
                    role: natrow.role,
                    local_position: lpos,
                    national_position: [
                        p.art.clone(),
                        p.para.clone(),
                        p.item.clone(),
                        p.mok.clone(),
                    ],
                });
            }
        }
    }
    let mut classes = Counter::default();
    for s in &statuses {
        classes.add(s, 1);
    }
    let bad_numbers = crate::ktax::bad_number_count() - bad_before;
    let stats = J::Obj(vec![
        ("classifications", classes.json()),
        ("reasons", reasons.json()),
        (
            "laws",
            J::Obj(
                per_law
                    .into_iter()
                    .map(|(k, v)| (leak(&k), v.json()))
                    .collect(),
            ),
        ),
        ("numeric_replacements", J::I(items.len() as i64)),
    ]);
    Ok((items, bad, stats, bad_numbers))
}

fn lean_pos(p: &[BigInt; 4]) -> String {
    format!("⟨{}, {}, {}, {}⟩", p[0], p[1], p[2], p[3])
}

fn emit(bad: &[LeanBad], out: &Path) -> Vec<String> {
    let mut lines: Vec<String> = vec![
        "import KLawC.Core".into(),
        "".into(),
        "/-! 국세 개정의 지방세 반영 검사. 생성됨: 손으로 고치지 말 것. -/".into(),
        "namespace KLawC.AmendImpact".into(),
        "open KLawC.Mirror".into(),
        "".into(),
    ];
    for (k, x) in bad.iter().enumerate() {
        let (lv, nv) = (&x.local_value, &x.new_value);
        lines.push(format!(
            "def impact_{k} : Item := ⟨{}, {}, [({}, {})], .{}, {}, [{}], true⟩",
            lv.numer(),
            lv.denom(),
            nv.numer(),
            nv.denom(),
            x.role,
            lean_pos(&x.local_position),
            lean_pos(&x.national_position)
        ));
        lines.push(format!(
            "theorem new_relation_unmatched_{k} : ∀ y ∈ impact_{k}.xs, impact_{k}.vn * y.2 ≠ y.1 * impact_{k}.vd ∧ 10 * impact_{k}.vn * y.2 ≠ y.1 * impact_{k}.vd := by"
        ));
        lines.push(format!("  exact local_unmatched impact_{k} (by decide +kernel) (by decide +kernel) (by decide +kernel)\n"));
    }
    let names: Vec<String> = (0..bad.len()).map(|k| format!("impact_{k}")).collect();
    lines.push(format!(
        "def mismatches : List Item := [{}]",
        names.join(", ")
    ));
    lines.push("theorem mismatches_wf : mismatches.all Item.wf = true := by decide +kernel".into());
    lines.push("\nend KLawC.AmendImpact\n".into());
    write_if_changed(
        &out.join("lean").join("KLawC").join("AmendImpact.lean"),
        &lines.join("\n"),
    );
    vec!["KLawC.AmendImpact".into()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chained_replacements_and_stops_at_new_location() {
        let d1 = parse_amendments_detailed(
            r#"제4조 중 "100만원"을 "200만원"으로, "300만원"을 "400만원"으로 한다."#,
        )
        .unwrap();
        assert_eq!(d1.ops.len(), 2);
        assert!(d1.unparsed.is_empty());
        assert_eq!(d1.ops[0].position.art, BigInt::from(4000));
        assert_eq!(d1.ops[1].position.art, BigInt::from(4000));
        assert_eq!(d1.ops[1].old, "300만원");
        assert_eq!(d1.ops[1].new, "400만원");

        let d2 = parse_amendments_detailed(
            r#"제4조 중 "100만원"을 "200만원"으로 하고, "300만원"을 "400만원"으로 한다."#,
        )
        .unwrap();
        assert_eq!(d2.ops.len(), 2);
        assert!(d2.unparsed.is_empty());
        assert_eq!(d2.ops[1].position.art, BigInt::from(4000));

        let d3 = parse_amendments_detailed(
            r#"제4조 중 "100만원"을 "200만원"으로 하고, 제5조 중 "300만원"을 "400만원"으로 한다."#,
        )
        .unwrap();
        assert_eq!(d3.ops.len(), 2);
        assert!(d3.unparsed.is_empty());
        assert_eq!(d3.ops[0].position.art, BigInt::from(4000));
        assert_eq!(d3.ops[1].position.art, BigInt::from(5000));

        // 동사 없이 쉼표로 이어진 다중 위치 치환 연쇄도 앞 쌍을 소실하지 않고 모두 수집한다 (#708)
        let d4 = parse_amendments_detailed(
            r#"제4조 중 "100만원"을 "200만원"으로, 제5조 중 "300만원"을 "400만원"으로 한다."#,
        )
        .unwrap();
        assert_eq!(d4.ops.len(), 2);
        assert!(d4.unparsed.is_empty());
        assert_eq!(d4.ops[0].position.art, BigInt::from(4000));
        assert_eq!(d4.ops[0].old, "100만원");
        assert_eq!(d4.ops[0].new, "200만원");
        assert_eq!(d4.ops[1].position.art, BigInt::from(5000));
        assert_eq!(d4.ops[1].old, "300만원");

        // 종결 치환 동사 없이 끊긴 불완전 연쇄는 unparsed에 기록해 침묵 소실을 막는다 (#708)
        let d5 =
            parse_amendments_detailed(r#"제4조 중 "100만원"을 "200만원"으로, 제5조를 삭제한다."#)
                .unwrap();
        assert_eq!(d5.ops.len(), 1);
        assert_eq!(d5.ops[0].kind, "delete");
        assert_eq!(d5.unparsed, vec![(0, "missing_verb")]);
    }

    #[test]
    fn parses_korean_unit_denominator_rates_and_extended_mok() {
        assert_eq!(
            number("백분의 20").unwrap(),
            Some(("rate", Q::new(BigInt::from(1), BigInt::from(5))))
        );
        assert_eq!(
            number("천분의 5").unwrap(),
            Some(("rate", Q::new(BigInt::from(1), BigInt::from(200))))
        );
        assert_eq!(
            number("만분의 2").unwrap(),
            Some(("rate", Q::new(BigInt::from(1), BigInt::from(5000))))
        );

        let d = parse_amendments_detailed(
            r#"제10조 제1항 제2호 거목 중 "백분의 10"을 "백분의 20"으로 한다."#,
        )
        .unwrap();
        assert_eq!(d.ops.len(), 1);
        assert_eq!(d.ops[0].position.mok, BigInt::from(15));
        let ch = numeric_replacements(&d).unwrap();
        assert_eq!(ch.len(), 1);
        assert_eq!(ch[0].unit, Some("rate"));
    }

    #[test]
    fn cite_regex_matches_all_national_laws_and_decrees() {
        let r = rxs();
        for txt in [
            "「법인세법」 제55조",
            "「부가가치세법」 제30조",
            "「상속세 및 증여세법」 제26조",
            "「소득세법 시행령」 제10조의2",
        ] {
            assert!(r.cite.is_match(txt), "should match {txt}");
        }
    }
}
