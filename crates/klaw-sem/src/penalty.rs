//! `klawc.penalty_targets(sem_dir, laws)` (#141, develop 의 klawc.py).
//!
//! 벌칙·과태료 문장이 `⟦Rk⟧를 위반한 자` 로 가리키는 같은 법의 제N조(제M항)의 모든 단위·모든 읽기에
//! 의무·금지가 없으면 후보. 법령마다 디스크의 sem 줄을 읽는다(문맥 전용 법령과 파일이 없는 법령은 건너뜀).

use crate::pyjson;
use crate::total::Counter;
use klaw_rec::pyre::PyRe;
use klaw_rec::util::{py_int_small, truthy, R};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::sync::OnceLock;

struct Rx {
    viol: PyRe,
    seg: PyRe,
    conn: PyRe,
    tail: PyRe,
}

fn rx() -> &'static Rx {
    static R_: OnceLock<Rx> = OnceLock::new();
    R_.get_or_init(|| Rx {
        viol: PyRe::new(r"⟦R(\d+)⟧(?:의\s*규정)?(?:을|를)\s*위반"),
        // 공백 제거된 lab 앞에서 조·항·호·목 단위 하나를 소비 (최소 하나는 잡혀야 호출부에서 수락)
        seg: PyRe::new(
            r"^(?:제(\d+)조(?:의(\d+))?)?(?:제(\d+)항)?(?:제(\d+)호(?:의(\d+))?)?(?:([가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허])목)?(?:(?:각호|각목)(?:외의부분)?)?(?:본문|단서|전단|후단|전문|후문)?",
        ),
        conn: PyRe::new(r"^(?:(부터|~|～)|(또는|및|·|ㆍ|,|와|과))"),
        tail: PyRe::full(r"(?:의규정|규정)?"),
    })
}

const PEN_MODS: [&str; 2] = ["PENALTY", "SANCTION"];
const NONDUTY: [&str; 14] = [
    "DEF",
    "DELEG",
    "DELEG_PERM",
    "PURPOSE",
    "ENUM",
    "EFFECTIVE",
    "NOAPPLY",
    "DEEM",
    "PRESUME",
    "DECL",
    "PERM",
    "EXEMPT",
    "ESTABLISH",
    "EFFECT",
];

fn artlabel(code: i64) -> String {
    let (n, b) = (code.div_euclid(1000), code.rem_euclid(1000));
    if b != 0 {
        format!("제{n}조의{b}")
    } else {
        format!("제{n}조")
    }
}

fn itemlabel(code: i64) -> String {
    let (n, b) = (code.div_euclid(1000), code.rem_euclid(1000));
    if b != 0 {
        format!("제{n}호의{b}")
    } else {
        format!("제{n}호")
    }
}

/// 목 번호는 28자(가..하, 거..허) 표를 쓴다 (#621).
const GANADA: [char; 28] = [
    '가', '나', '다', '라', '마', '바', '사', '아', '자', '차', '카', '타', '파', '하', '거', '너',
    '더', '러', '머', '버', '서', '어', '저', '처', '커', '터', '퍼', '허',
];

fn mok_no(s: &str) -> Option<i64> {
    let ch = s.chars().next()?;
    GANADA.iter().position(|&c| c == ch).map(|i| (i + 1) as i64)
}

fn moklabel(m: i64) -> String {
    if (1..=GANADA.len() as i64).contains(&m) {
        format!("{}목", GANADA[(m - 1) as usize])
    } else {
        format!("{m}목")
    }
}

/// 공백이 제거된 인용 라벨에서 같은 법 내 대상 `(조, 항, 호, 목)` 목록을 엄격히 해석한다.
/// 타법 인용·수식 꼬리(`에따른명령` 등)가 있으면 `None`(out_of_scope)을 돌려준다.
fn parse_targets(
    lab: &str,
    r_art: i64,
    recs: &[Value],
    x: &Rx,
) -> Option<Vec<(Option<i64>, Option<i64>, Option<i64>, Option<i64>)>> {
    if lab.is_empty()
        || lab.contains('「')
        || lab.contains('」')
        || lab.contains('｢')
        || lab.contains('｣')
    {
        return None;
    }
    for foreign in [
        "다른",
        "관계",
        "같은법",
        "같은영",
        "같은규칙",
        "같은조례",
        "법",
        "영",
        "규칙",
        "조례",
    ] {
        if lab.starts_with(foreign) {
            return None;
        }
    }
    let mut rest = lab;
    let mut cur_art: Option<Option<i64>> = None;
    let mut cur_para: Option<i64> = Some(0);
    let mut cur_item: Option<i64> = Some(0);
    // klaw-resolve의 self_doc_tail_rx와 같은 자기 법령 지시어 집합(최장 일치 순: `이조례`/`이조약`이 `이조`보다 앞).
    const SELF_DOC_PREFIXES: &[&str] = &[
        "이시행규칙",
        "본시행규칙",
        "이시행령",
        "본시행령",
        "이의정서",
        "본의정서",
        "이조례",
        "본조례",
        "이조약",
        "본조약",
        "이규칙",
        "본규칙",
        "이규정",
        "본규정",
        "이규약",
        "본규약",
        "이지침",
        "본지침",
        "이요령",
        "본요령",
        "이세칙",
        "본세칙",
        "이강령",
        "본강령",
        "이학칙",
        "본학칙",
        "이정관",
        "본정관",
        "이훈령",
        "본훈령",
        "이예규",
        "본예규",
        "이고시",
        "본고시",
        "이협약",
        "본협약",
        "이협정",
        "본협정",
        "이헌장",
        "본헌장",
        "이약정",
        "본약정",
        "이법",
        "본법",
        "이영",
        "본영",
    ];
    for p in SELF_DOC_PREFIXES {
        if let Some(s) = rest.strip_prefix(p) {
            rest = s.strip_prefix('의').unwrap_or(s);
            break;
        }
    }
    if let Some(s) = rest
        .strip_prefix("같은조")
        .or_else(|| rest.strip_prefix("이조"))
        .or_else(|| rest.strip_prefix("본조"))
    {
        rest = s.strip_prefix('의').unwrap_or(s);
        cur_art = Some(Some(r_art));
    }

    let mut out: Vec<(Option<i64>, Option<i64>, Option<i64>, Option<i64>)> = Vec::new();
    let mut is_range = false;
    let mut prev: Option<(Option<i64>, Option<i64>, Option<i64>, Option<i64>)> = None;

    loop {
        let m = x.seg.captures(rest)?;
        let full = m.get(0).unwrap().as_str();
        let has_art = m.get(1).is_some();
        let has_para = m.get(3).is_some();
        let has_item = m.get(4).is_some();
        let has_mok = m.get(6).is_some();
        if full.is_empty() || (!has_art && !has_para && !has_item && !has_mok) {
            return None;
        }
        // 명시된 0·가지 넘침은 코드 접힘으로 다른 단위를 가리키면 안 된다 (#19):
        // `제0조`·`제2조의0`·`제2조의1000`(=`제3조`)은 잘못된 인용이다.
        let mut unit_invalid = false;
        if has_art {
            let n = py_int_small(m.get(1).unwrap().as_str());
            let branch = m.get(2).map(|g| py_int_small(g.as_str()));
            if n == Some(0) || matches!(branch, Some(Some(b)) if b == 0 || b >= 1000) {
                unit_invalid = true;
            }
            let b = branch.unwrap_or(Some(0));
            let ta = match (n, b) {
                (Some(n), Some(b)) => n.checked_mul(1000).and_then(|v| v.checked_add(b)),
                _ => None,
            };
            cur_art = Some(ta);
            cur_para = Some(0);
            cur_item = Some(0);
        } else if has_para {
            if cur_art.is_none() {
                cur_art = Some(Some(r_art));
            }
            cur_item = Some(0);
        } else if has_item {
            if cur_art.is_none() {
                // 조·항 문맥 없이 `제1호` 단독이면 범위 밖
                return None;
            }
        } else {
            // 조·호 문맥 없이 `가목` 단독이면 범위 밖
            if cur_art.is_none() || cur_item.unwrap_or(0) == 0 {
                return None;
            }
        }
        let tp = if has_para {
            let p = py_int_small(m.get(3).unwrap().as_str());
            cur_para = p;
            p
        } else {
            cur_para
        };
        let ti = if has_item {
            let n = py_int_small(m.get(4).unwrap().as_str());
            let branch = m.get(5).map(|g| py_int_small(g.as_str()));
            // `제0호의2`·`제1호의0`·`제1호의1000`(=`제2호`)도 같은 접힘이다 (#19).
            if n == Some(0) || matches!(branch, Some(Some(b)) if b == 0 || b >= 1000) {
                unit_invalid = true;
            }
            let b = branch.unwrap_or(Some(0));
            let i = match (n, b) {
                (Some(n), Some(b)) => n.checked_mul(1000).and_then(|v| v.checked_add(b)),
                _ => None,
            };
            cur_item = i;
            i
        } else if has_mok && !has_art && !has_para {
            cur_item
        } else {
            Some(0)
        };
        let tm = if has_mok {
            mok_no(m.get(6).unwrap().as_str())
        } else {
            Some(0)
        };
        let ta = cur_art.unwrap();
        // `제2조제0항`·`제1호의0` 처럼 적힌 0 은 "전체" 와일드카드가 아니라 잘못된 인용이다 (#760, #19)
        if unit_invalid
            || (has_para && tp == Some(0))
            || (has_item && ti == Some(0))
            || (has_mok && tm == Some(0))
        {
            return None;
        }
        let cur = (ta, tp, ti, tm);

        if is_range {
            // 범위의 가운데를 채우지 못하는 인용(역방향·100개 초과·단위 불일치)은 양끝만 검사하지 않고 범위 밖으로 돌린다 (#760)
            let mut span_ok = false;
            if let (
                Some((Some(a1), Some(p1), Some(i1), Some(m1))),
                (Some(a2), Some(p2), Some(i2), Some(m2)),
            ) = (prev, cur)
            {
                if p1 == 0
                    && p2 == 0
                    && i1 == 0
                    && i2 == 0
                    && m1 == 0
                    && m2 == 0
                    && a2 > a1
                    && (a2 - a1) / 1000 <= 100
                {
                    let mut mids: BTreeSet<i64> = recs
                        .iter()
                        .filter_map(|r| r.get("art").and_then(|v| v.as_i64()))
                        .filter(|&c| c > a1 && c < a2)
                        .collect();
                    if mids.is_empty() && a1 % 1000 == 0 && a2 % 1000 == 0 {
                        for n in (a1 / 1000 + 1)..(a2 / 1000) {
                            mids.insert(n * 1000);
                        }
                    }
                    span_ok = true;
                    for c in mids {
                        out.push((Some(c), Some(0), Some(0), Some(0)));
                    }
                } else if a1 == a2
                    && i1 == 0
                    && i2 == 0
                    && m1 == 0
                    && m2 == 0
                    && p1 > 0
                    && p2 > p1
                    && p2 - p1 <= 100
                {
                    span_ok = true;
                    for p in (p1 + 1)..p2 {
                        out.push((Some(a1), Some(p), Some(0), Some(0)));
                    }
                } else if a1 == a2
                    && p1 == p2
                    && m1 == 0
                    && m2 == 0
                    && i1 > 0
                    && i2 > i1
                    && i1 % 1000 == 0
                    && i2 % 1000 == 0
                    && (i2 - i1) / 1000 <= 100
                {
                    span_ok = true;
                    for n in (i1 / 1000 + 1)..(i2 / 1000) {
                        out.push((Some(a1), Some(p1), Some(n * 1000), Some(0)));
                    }
                } else if a1 == a2
                    && p1 == p2
                    && i1 == i2
                    && i1 > 0
                    && m1 > 0
                    && m2 > m1
                    && m2 <= GANADA.len() as i64
                {
                    span_ok = true;
                    for m in (m1 + 1)..m2 {
                        out.push((Some(a1), Some(p1), Some(i1), Some(m)));
                    }
                }
            }
            if !span_ok {
                return None;
            }
        }
        out.push(cur);
        prev = Some(cur);
        rest = &rest[full.len()..];
        if let Some(s) = rest.strip_prefix("까지") {
            rest = s;
        }
        if rest.is_empty() || x.tail.is_match(rest) {
            break;
        }
        let cm = x.conn.captures(rest)?;
        is_range = cm.get(1).is_some();
        rest = &rest[cm.get(0).unwrap().as_str().len()..];
    }

    let mut dedup = Vec::with_capacity(out.len());
    for t in out {
        if !dedup.contains(&t) {
            dedup.push(t);
        }
    }
    Some(dedup)
}

/// 법령 하나: (후보 행, 집계) — 디스크에서 `sem/<id>.jsonl` 을 읽어 `law_targets_from_rows` 로 위임한다.
pub fn law_targets(sem_path: &Path, id: &Value, name: &Value) -> R<(Vec<Value>, Counter)> {
    let f = match std::fs::File::open(sem_path) {
        Ok(f) => {
            crate::sem::record_sem_file_open();
            f
        }
        // sem 파일이 없는 법령을 빈 결과로 성공시키지 않는다(`--sem-dir` 오타가 조용히 지나갔다, #760)
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!("sem 파일이 없습니다: {}", sem_path.display()))
        }
        Err(e) => return Err(e.to_string()),
    };
    let mut recs: Vec<Value> = vec![];
    for line in BufReader::new(f).lines() {
        let line = line.map_err(|e| e.to_string())?;
        let r: Value = serde_json::from_str(&line).map_err(|e| format!("JSONDecodeError: {e}"))?;
        if r.get("_meta").is_none() {
            recs.push(r);
        }
    }
    law_targets_from_rows(&recs, id, name)
}

/// 이미 메모리에 올라온 법령 `sem` 행 목록으로 벌칙·과태료 의무 없음 후보를 계산한다 (#36).
/// 워커 단계에서 호출하면 `run_penalty` 가 `sem/<id>.jsonl` 을 사후 재열람하지 않는다.
pub fn law_targets_from_rows(recs: &[Value], id: &Value, name: &Value) -> R<(Vec<Value>, Counter)> {
    let mut out = vec![];
    let mut st = Counter::default();
    let x = rx();
    for r in recs {
        let m = r.get("mod").and_then(|v| v.as_str());
        // `ok: "false"` 같은 문자열은 참이 아니다 (#760)
        if !m.map(|m| PEN_MODS.contains(&m)).unwrap_or(false)
            || r.get("ok") != Some(&Value::Bool(true))
        {
            continue;
        }
        let mut idxs: BTreeSet<i64> = BTreeSet::new();
        let mut big = false;
        if let Some(Value::Array(irs)) = r.get("ir") {
            for rd in irs {
                let mut flds: Vec<String> = vec![match rd.get("subj") {
                    Some(Value::String(s)) => s.clone(),
                    v if !truthy(v) => String::new(),
                    Some(v) => return Err(format!("TypeError: subj {v}")),
                    None => unreachable!(),
                }];
                if let Some(Value::Array(cs)) = rd.get("conds") {
                    for c in cs {
                        flds.push(match c {
                            Value::String(s) => s.clone(),
                            other => pyjson::std_string(other),
                        });
                    }
                }
                for fld in &flds {
                    for c in x.viol.captures_all(fld) {
                        match py_int_small(c.get(1).unwrap().as_str()) {
                            Some(k) => {
                                idxs.insert(k);
                            }
                            None => big = true,
                        }
                    }
                }
            }
        }
        if big {
            // 64비트를 넘는 번호는 refs 길이보다 커서 늘 범위 밖이다 (조용히 세지 않고 집계, #760)
            st.incr("ref_out_of_range");
        }
        let refs: Vec<&Value> = match r.get("refs") {
            Some(Value::Array(a)) => a.iter().collect(),
            _ => vec![],
        };
        let r_art = r
            .get("art")
            .and_then(|v| v.as_i64())
            .ok_or("KeyError: 'art'")?;
        for k in idxs {
            if k < 0 || k as usize >= refs.len() {
                st.incr("ref_out_of_range");
                continue;
            }
            let lab: String = refs[k as usize]
                .as_str()
                .ok_or("ref is not a str")?
                .split(klaw_xml::py::is_space)
                .collect();
            st.incr("penalty_refs");
            let Some(targets) = parse_targets(&lab, r_art, recs, x) else {
                st.incr("out_of_scope");
                continue;
            };
            for (ta, tp, ti, tm) in targets {
                // 64비트를 넘는 조·항·호·목 번호는 어느 줄과도 같지 않다 (파이썬도 tg 가 빈다)
                let tg: Vec<&Value> = match (ta, tp, ti, tm) {
                    (Some(ta), Some(tp), Some(ti), Some(tm)) => recs
                        .iter()
                        .filter(|x| {
                            x.get("art").and_then(|v| v.as_i64()) == Some(ta)
                                && (tp == 0 || x.get("para").and_then(|v| v.as_i64()) == Some(tp))
                                && (ti == 0 || x.get("item").and_then(|v| v.as_i64()) == Some(ti))
                                && (tm == 0 || x.get("mok").and_then(|v| v.as_i64()) == Some(tm))
                        })
                        .collect(),
                    _ => vec![],
                };
                if tg.is_empty() {
                    st.incr("no_target");
                    continue;
                }
                let (ta, tp, ti, tm) = (ta.unwrap(), tp.unwrap(), ti.unwrap(), tm.unwrap());
                // 대상 행의 `ok` 도 리터럴 `true` 만 받는다 (`ok: "false"` 를 참으로 읽지 않는다, #760)
                if !tg.iter().all(|x| x.get("ok") == Some(&Value::Bool(true))) {
                    st.incr("held_failed");
                    continue;
                }
                // 대상 행의 `ir` 이 배열이 아니면 최상위 `mod` 만으로 판단하지 않고 오류로 돌려준다.
                // `ir` 이 없거나 비어 있으면 그 행의 양상을 모르므로 후보로 세지 않는다 (#760).
                let mut mods: BTreeSet<String> = BTreeSet::new();
                let mut ir_missing = false;
                for t in &tg {
                    match t.get("ir") {
                        Some(Value::Array(irs)) => {
                            if irs.is_empty() {
                                ir_missing = true;
                            }
                            for rd in irs {
                                if truthy(rd.get("mod")) {
                                    mods.insert(
                                        rd["mod"].as_str().ok_or("mod is not a str")?.to_string(),
                                    );
                                }
                            }
                        }
                        Some(other) => {
                            return Err(format!(
                            "TypeError: 대상 행의 ir 이 배열이 아닙니다(art {}, para {}): {other}",
                            t.get("art").and_then(|v| v.as_i64()).unwrap_or(0),
                            t.get("para").and_then(|v| v.as_i64()).unwrap_or(0)
                        ))
                        }
                        None => ir_missing = true,
                    }
                    if truthy(t.get("mod")) {
                        mods.insert(t["mod"].as_str().ok_or("mod is not a str")?.to_string());
                    }
                }
                if ir_missing || mods.is_empty() {
                    st.incr("held_failed");
                    continue;
                }
                if !mods.iter().all(|m| NONDUTY.contains(&m.as_str())) {
                    st.incr("has_duty_or_other");
                    continue;
                }
                st.incr("candidates");
                let mut label = artlabel(ta);
                if tp != 0 {
                    label.push_str(&format!("제{tp}항"));
                }
                if ti != 0 {
                    label.push_str(&itemlabel(ti));
                }
                if tm != 0 {
                    label.push_str(&moklabel(tm));
                }
                let mods: Vec<String> = mods.into_iter().collect();
                let quote: String = r
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .chars()
                    .take(160)
                    .collect();
                let msg = format!(
                    "벌칙 조문이 인용한 {label}의 IR에 의무·금지 양상이 없다 (양상: {})",
                    mods.join(", ")
                );
                let mut o = Map::new();
                o.insert("grade".into(), json!("M"));
                o.insert("kind".into(), json!("penaltyTargetNoDuty"));
                o.insert("law".into(), id.clone());
                o.insert("law_name".into(), name.clone());
                o.insert("art".into(), r["art"].clone());
                o.insert(
                    "para".into(),
                    r.get("para").cloned().ok_or("KeyError: 'para'")?,
                );
                o.insert(
                    "item".into(),
                    r.get("item").cloned().ok_or("KeyError: 'item'")?,
                );
                o.insert("target_art".into(), json!(ta));
                o.insert("target_para".into(), json!(tp));
                if ti != 0 {
                    o.insert("target_item".into(), json!(ti));
                }
                if tm != 0 {
                    o.insert("target_mok".into(), json!(tm));
                }
                o.insert("target_units".into(), json!(tg.len()));
                o.insert("target_mods".into(), json!(mods));
                o.insert("quote".into(), json!(quote));
                o.insert("msg".into(), json!(msg));
                out.push(Value::Object(o));
            }
        }
    }
    Ok((out, st))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "klaw_sem_760_pen_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn count(st: &Counter, k: &str) -> i64 {
        st.m.get(&json!(k).to_string()).map_or(0, |v| v.1)
    }

    /// #760: sem 파일이 없는 법령은 빈 결과로 성공해 `--sem-dir` 오타가 조용히 지나갔다.
    #[test]
    fn issue_760_missing_sem_file_is_error() {
        let d = dir("missing");
        let p = d.join("000001.jsonl");
        let r = law_targets(&p, &json!("000001"), &json!("시험법"));
        assert!(r.is_err(), "sem 파일 부재는 오류여야 함: {:?}", r.err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: `제2조제0항` 처럼 0 인 항·호는 전체 와일드카드로 해석돼 대상이 넓어졌다.
    #[test]
    fn issue_760_zero_para_is_not_wildcard() {
        let d = dir("zero");
        let p = d.join("000001.jsonl");
        let rows = [
            json!({"art": 2000, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "갑은 대상이다."}),
            json!({
                "art": 10000, "para": 1, "item": 0, "ok": true, "mod": "PENALTY",
                "refs": ["제2조제0항"],
                "ir": [{"mod": "PENALTY", "subj": "⟦R0⟧를 위반한 자"}],
                "text": "제2조제0항을 위반한 자는 과태료에 처한다."
            }),
        ];
        std::fs::write(
            &p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let (out, st) = law_targets(&p, &json!("000001"), &json!("시험법")).unwrap();
        assert!(out.is_empty(), "`제0항` 이 전체 대상으로 넓어짐: {out:?}");
        assert_eq!(count(&st, "out_of_scope"), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #19: 명시된 가지 0·0번 조·가지 넘침이 코드 접힘으로 다른 단위 후보가 되면 안 된다.
    /// 음성: `제0조`·`제2조의0`·`제2조의1000`·`제0호의2`·`제1호의0`·`제1호의1000`은 out_of_scope.
    /// 양성: `제2조의1`·`제2조의2`·`제2조의999`·`제2조제1항제1호의1`·`제2조제1항제1호의2`·`제2조제1항제1호의999`는 그대로 후보가 된다 (INV-10).
    #[test]
    fn issue_19_zero_or_overflowing_branch_is_not_folded() {
        let d = dir("zero_branch");
        let p = d.join("000001.jsonl");
        let mut rows = vec![
            json!({"art": 0, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "영조."}),
            json!({"art": 2000, "para": 1, "item": 2, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "이조."}),
            json!({"art": 2000, "para": 1, "item": 1000, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "이조 일호."}),
            json!({"art": 2000, "para": 1, "item": 1001, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "이조 일호의일."}),
            json!({"art": 2000, "para": 1, "item": 1002, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "이조 일호의이."}),
            json!({"art": 2000, "para": 1, "item": 1999, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "이조 일호의구백구십구."}),
            json!({"art": 2000, "para": 1, "item": 2000, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "이조 이호."}),
            json!({"art": 2001, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "이조의일."}),
            json!({"art": 2002, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "이조의이."}),
            json!({"art": 2999, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "이조의구백구십구."}),
            json!({"art": 3000, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "삼조."}),
        ];
        for (i, lab) in [
            "제0조",
            "제2조의0",
            "제2조의1000",
            "제2조제1항제0호의2",
            "제2조제1항제1호의0",
            "제2조제1항제1호의1000",
            "제2조의1",
            "제2조의2",
            "제2조의999",
            "제2조제1항제1호의1",
            "제2조제1항제1호의2",
            "제2조제1항제1호의999",
        ]
        .iter()
        .enumerate()
        {
            rows.push(json!({
                "art": 10000 + (i as i64) * 1000, "para": 1, "item": 0, "ok": true, "mod": "PENALTY",
                "refs": [lab],
                "ir": [{"mod": "PENALTY", "subj": "⟦R0⟧를 위반한 자"}],
                "text": format!("{lab}을 위반한 자는 과태료에 처한다.")
            }));
        }
        std::fs::write(
            &p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let (out, st) = law_targets(&p, &json!("000001"), &json!("시험법")).unwrap();
        assert_eq!(
            count(&st, "out_of_scope"),
            6,
            "0·넘침 가지가 접혀 통과함: {out:?} {:?}",
            st.m
        );
        assert_eq!(out.len(), 6, "정상 가지 인용 6건만 후보여야 함: {out:?}");
        assert!(
            out.iter()
                .any(|o| o["target_art"] == json!(2001) && o.get("target_item").is_none()),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|o| o["target_art"] == json!(2002) && o.get("target_item").is_none()),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|o| o["target_art"] == json!(2999) && o.get("target_item").is_none()),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|o| o["target_art"] == json!(2000) && o["target_item"] == json!(1001)),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|o| o["target_art"] == json!(2000) && o["target_item"] == json!(1002)),
            "{out:?}"
        );
        assert!(
            out.iter()
                .any(|o| o["target_art"] == json!(2000) && o["target_item"] == json!(1999)),
            "{out:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: 역방향 범위 인용은 중간 대상만 빠지고 양끝이 검사됐다.
    #[test]
    fn issue_760_reversed_range_is_out_of_scope() {
        let d = dir("range");
        let p = d.join("000001.jsonl");
        let rows = [
            json!({"art": 5000, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "갑은 대상이다."}),
            json!({"art": 3000, "para": 1, "item": 0, "ok": true, "mod": "PERM", "ir": [{"mod": "PERM"}], "text": "을은 신청할 수 있다."}),
            json!({
                "art": 10000, "para": 1, "item": 0, "ok": true, "mod": "PENALTY",
                "refs": ["제5조부터 제3조까지"],
                "ir": [{"mod": "PENALTY", "subj": "⟦R0⟧를 위반한 자"}],
                "text": "제5조부터 제3조까지를 위반한 자는 과태료에 처한다."
            }),
        ];
        std::fs::write(
            &p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let (out, st) = law_targets(&p, &json!("000001"), &json!("시험법")).unwrap();
        assert!(
            out.is_empty(),
            "역방향 범위의 양끝을 대상으로 썼음: {out:?}"
        );
        assert_eq!(count(&st, "out_of_scope"), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 인접 조문 범위(`제2조부터 제3조까지`)는 중간 조문이 없어도 유효하고, 100조 초과는 범위 밖이다.
    #[test]
    fn issue_760_adjacent_article_range_allowed_and_wide_range_out_of_scope() {
        let d = dir("adj_range");
        let p = d.join("000001.jsonl");
        let rows = [
            json!({"art": 2000, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "갑은 대상이다."}),
            json!({"art": 3000, "para": 1, "item": 0, "ok": true, "mod": "PERM", "ir": [{"mod": "PERM"}], "text": "을은 신청할 수 있다."}),
            json!({"art": 150000, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "병은 대상이다."}),
            json!({
                "art": 200000, "para": 1, "item": 0, "ok": true, "mod": "PENALTY",
                "refs": ["제2조부터 제3조까지", "제2조부터 제150조까지"],
                "ir": [{"mod": "PENALTY", "subj": "⟦R0⟧를 위반하거나 ⟦R1⟧를 위반한 자"}],
                "text": "제2조부터 제3조까지를 위반하거나 제2조부터 제150조까지를 위반한 자는 과태료에 처한다."
            }),
        ];
        std::fs::write(
            &p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let (out, st) = law_targets(&p, &json!("000001"), &json!("시험법")).unwrap();
        assert_eq!(
            out.len(),
            2,
            "인접 조문 범위(제2조~제3조) 2건이 후보여야 함: {out:?}"
        );
        assert_eq!(
            count(&st, "out_of_scope"),
            1,
            "100조 초과 범위는 out_of_scope 여야 함: {:?}",
            st.m
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: `⟦Rk⟧` 의 k 가 refs 범위를 벗어나면 집계 없이 건너뛰었다.
    #[test]
    fn issue_760_ref_index_out_of_range_is_counted() {
        let d = dir("refidx");
        let p = d.join("000001.jsonl");
        let rows = [json!({
            "art": 10000, "para": 1, "item": 0, "ok": true, "mod": "PENALTY",
            "refs": ["제2조"],
            "ir": [{"mod": "PENALTY", "subj": "⟦R3⟧를 위반한 자"}],
            "text": "제2조를 위반한 자는 과태료에 처한다."
        })];
        std::fs::write(
            &p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let (_out, st) = law_targets(&p, &json!("000001"), &json!("시험법")).unwrap();
        assert_eq!(
            count(&st, "ref_out_of_range"),
            1,
            "범위 밖 ref 색인이 집계되지 않음: {:?}",
            st.m
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: `ok: \"false\"` 인 벌칙·대상 행이 참으로 읽혔고, `ir` 이 없는 대상 행이 최상위 `mod` 만으로
    /// 의무 없음 후보가 되었다.
    #[test]
    fn issue_760_string_false_and_irless_rows_are_not_candidates() {
        let d = dir("strict");
        let p = d.join("000001.jsonl");
        let rows = [
            // ok 문자열 false 인 대상 행은 참으로 읽히면 안 된다.
            json!({"art": 2000, "para": 1, "item": 0, "ok": "false", "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "갑은 대상이다."}),
            json!({"art": 3000, "para": 1, "item": 0, "ok": true, "mod": "DECL", "text": "ir 이 없는 행"}),
            json!({
                "art": 10000, "para": 1, "item": 0, "ok": "false", "mod": "PENALTY",
                "refs": [], "ir": [{"mod": "PENALTY", "subj": "아무개"}], "text": "ok 가 거짓인 벌칙 행"
            }),
            json!({
                "art": 10000, "para": 1, "item": 0, "ok": true, "mod": "PENALTY",
                "refs": ["제2조", "제3조"],
                "ir": [{"mod": "PENALTY", "subj": "⟦R0⟧를 위반하거나 ⟦R1⟧를 위반한 자"}],
                "text": "제2조 또는 제3조를 위반한 자는 과태료에 처한다."
            }),
        ];
        std::fs::write(
            &p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let (out, st) = law_targets(&p, &json!("000001"), &json!("시험법")).unwrap();
        assert!(
            out.is_empty(),
            "ok 문자열 false·ir 없는 행이 후보가 됨: {out:?}"
        );
        assert_eq!(count(&st, "held_failed"), 2, "보류 집계가 틀림: {:?}", st.m);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: 대상 행의 `ir` 이 배열이 아니면 무시되고 최상위 `mod` 만으로 후보가 되었다.
    #[test]
    fn issue_760_non_array_ir_is_error() {
        let d = dir("irtype");
        let p = d.join("000001.jsonl");
        let rows = [
            json!({"art": 2000, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": "broken", "text": "을은 대상이다."}),
            json!({
                "art": 10000, "para": 1, "item": 0, "ok": true, "mod": "PENALTY",
                "refs": ["제2조"],
                "ir": [{"mod": "PENALTY", "subj": "⟦R0⟧를 위반한 자"}],
                "text": "제2조를 위반한 자는 과태료에 처한다."
            }),
        ];
        std::fs::write(
            &p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let r = law_targets(&p, &json!("000001"), &json!("시험법"));
        assert!(
            r.is_err(),
            "대상 행의 비배열 `ir` 은 오류여야 함: {:?}",
            r.err()
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn penalty_detects_decl_perm_exempt_and_multi_item_targets() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_sem_penalty_553_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sem_p = dir.join("000001.jsonl");
        let rows = [
            json!({"art": 2000, "para": 1, "item": 1000, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "갑은 신고인이다."}),
            json!({"art": 2000, "para": 1, "item": 2000, "ok": true, "mod": "PERM", "ir": [{"mod": "PERM"}], "text": "갑은 신청할 수 있다."}),
            json!({"art": 3000, "para": 1, "item": 0, "ok": true, "mod": "EXEMPT", "ir": [{"mod": "EXEMPT"}], "text": "그러하지 아니하다."}),
            json!({"art": 4000, "para": 1, "item": 0, "ok": true, "mod": "OBL", "ir": [{"mod": "OBL"}], "text": "신고하여야 한다."}),
            json!({
                "art": 10000,
                "para": 1,
                "item": 0,
                "ok": true,
                "mod": "PENALTY",
                "refs": [
                    "제2조제1항제1호·제2호",
                    "제3조 또는 제4조",
                    "「타법」 제2조",
                    "제2조에 따른 명령"
                ],
                "ir": [{
                    "mod": "PENALTY",
                    "subj": "⟦R0⟧를 위반한 자",
                    "conds": ["⟦R1⟧를 위반한 경우", "⟦R2⟧를 위반한 경우", "⟦R3⟧를 위반한 경우"]
                }],
                "text": "제2조제1항제1호·제2호 또는 제3조를 위반한 자는 과태료에 처한다."
            }),
        ];
        std::fs::write(
            &sem_p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let (out, st) = law_targets(&sem_p, &json!("000001"), &json!("시험법")).unwrap();
        assert_eq!(
            out.len(),
            3,
            "DECL(2조1항1호), PERM(2조1항2호), EXEMPT(3조) 3건 검출: {out:?}"
        );
        assert_eq!(
            st.m.get(&json!("out_of_scope").to_string())
                .map_or(0, |v| v.1),
            2,
            "타법 인용 및 '에 따른 명령'은 out_of_scope"
        );
        assert_eq!(
            st.m.get(&json!("has_duty_or_other").to_string())
                .map_or(0, |v| v.1),
            1,
            "제4조(OBL)는 의무 있음"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn penalty_recognizes_self_doc_prefixes_for_decree_rule_ordinance() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_sem_penalty_601_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sem_p = dir.join("000002.jsonl");
        let rows = [
            json!({"art": 2000, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "갑은 대상이다."}),
            json!({"art": 3000, "para": 1, "item": 0, "ok": true, "mod": "PERM", "ir": [{"mod": "PERM"}], "text": "갑은 신청할 수 있다."}),
            json!({"art": 4000, "para": 1, "item": 0, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "을은 회원이다."}),
            json!({"art": 5000, "para": 1, "item": 0, "ok": true, "mod": "PERM", "ir": [{"mod": "PERM"}], "text": "병은 위탁할 수 있다."}),
            json!({
                "art": 10000,
                "para": 1,
                "item": 0,
                "ok": true,
                "mod": "PENALTY",
                "refs": [
                    "이 영 제2조제1항",
                    "이 규칙 제3조",
                    "이 조례 제4조",
                    "본 규정 제5조",
                    "이 법 시행령 제2조",
                    "법 제2조",
                    "같은 영 제2조"
                ],
                "ir": [{
                    "mod": "PENALTY",
                    "subj": "⟦R0⟧를 위반하거나 ⟦R1⟧을 위반하거나 ⟦R2⟧를 위반하거나 ⟦R3⟧을 위반한 자",
                    "conds": ["⟦R4⟧를 위반한 경우", "⟦R5⟧를 위반한 경우", "⟦R6⟧를 위반한 경우"]
                }],
                "text": "이 영 제2조제1항, 이 규칙 제3조, 이 조례 제4조, 본 규정 제5조를 위반한 자는 과태료에 처한다."
            }),
        ];
        std::fs::write(
            &sem_p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let (out, st) = law_targets(&sem_p, &json!("000002"), &json!("시험시행령")).unwrap();
        let target_arts: Vec<i64> = out
            .iter()
            .filter_map(|v| v["target_art"].as_i64())
            .collect();
        assert_eq!(
            target_arts,
            vec![2000, 3000, 4000, 5000],
            "이 영/이 규칙/이 조례/본 규정 모두 검출: {out:?}"
        );
        assert_eq!(
            st.m.get(&json!("out_of_scope").to_string())
                .map_or(0, |v| v.1),
            3,
            "이 법 시행령/법/같은 영은 상위·타법이므로 out_of_scope 유지"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn penalty_targets_mok_and_28_char_mok_ranges_633() {
        // #633: 목 단위 인용(`가목`·`거목` = 28자 표 15번째)과 목 범위(`가목부터 다목까지`)를 대상으로 잡는다.
        let dir = std::env::temp_dir().join(format!(
            "klaw_sem_penalty_mok_633_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sem_p = dir.join("000003.jsonl");
        let rows = [
            json!({"art": 2000, "para": 1, "item": 1000, "mok": 1, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "가목 선언"}),
            json!({"art": 2000, "para": 1, "item": 1000, "mok": 2, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "나목 선언"}),
            json!({"art": 2000, "para": 1, "item": 1000, "mok": 3, "ok": true, "mod": "DECL", "ir": [{"mod": "DECL"}], "text": "다목 선언"}),
            json!({"art": 2000, "para": 1, "item": 1000, "mok": 15, "ok": true, "mod": "PERM", "ir": [{"mod": "PERM"}], "text": "거목 허용"}),
            json!({
                "art": 20000, "para": 1, "item": 0, "ok": true, "mod": "PENALTY",
                "refs": [
                    "이 영 제2조제1항제1호가목",
                    "이 영 제2조제1항제1호가목부터다목까지"
                ],
                "ir": [{
                    "mod": "PENALTY",
                    "subj": "⟦R0⟧를 위반한 자",
                    "conds": ["⟦R1⟧를 위반한 경우"]
                }],
                "text": "이 영 제2조제1항제1호가목 또는 가목부터 다목까지를 위반한 자는 과태료에 처한다."
            }),
        ];
        std::fs::write(
            &sem_p,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let (out, _st) = law_targets(&sem_p, &json!("000003"), &json!("시험령")).unwrap();
        let moks: BTreeSet<i64> = out
            .iter()
            .filter_map(|v| v["target_mok"].as_i64())
            .collect();
        assert_eq!(
            moks.into_iter().collect::<Vec<_>>(),
            vec![1, 2, 3],
            "가목·나목·다목(범위 전개 포함) 검출: {out:?}"
        );
        assert!(
            out.iter()
                .any(|o| o["msg"].as_str().unwrap_or("").contains("가목")),
            "목 라벨 누락: {out:?}"
        );
        // `거목`(28자 표 15번째)은 단독 지정으로도 해석되어야 한다.
        let single = json!({
            "art": 20000, "para": 1, "item": 0, "ok": true, "mod": "PENALTY",
            "refs": ["이 영 제2조제1항제1호거목"],
            "ir": [{"mod": "PENALTY", "subj": "⟦R0⟧를 위반한 자"}],
            "text": "이 영 제2조제1항제1호거목을 위반한 자는 과태료에 처한다."
        });
        std::fs::write(
            &sem_p,
            format!("{single}\n")
                + &rows[..4]
                    .iter()
                    .map(|r| format!("{r}\n"))
                    .collect::<String>(),
        )
        .unwrap();
        let (out, _st) = law_targets(&sem_p, &json!("000003"), &json!("시험령")).unwrap();
        assert_eq!(
            out.iter()
                .filter_map(|v| v["target_mok"].as_i64())
                .collect::<Vec<_>>(),
            vec![15],
            "거목(15) 누락: {out:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
