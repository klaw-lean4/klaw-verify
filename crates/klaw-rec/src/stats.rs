//! `_stats(law, res, lv)` 와 `def_flow(res)`.
//!
//! JSON 형: new_stats() 의 키 순서 그대로. Counter 는 `[[열쇠, 수], …]`(처음 센 순서, 튜플 열쇠는 배열),
//! examples 는 `{사유: [예, …]}` (처음 쓴 순서). compare.py 의 `st_json` 이 파이썬 쪽을 같은 형으로 바꾼다.
//!
//! 열쇠의 같음은 파이썬 dict 를 따른다: `1`·`1.0`·`true` 는 같은 열쇠다(#742).

use crate::rec::Records;
use crate::text::{ksem_label, rx};
use crate::util::*;
use aho_corasick::{AhoCorasick, MatchKind};
use indexmap::IndexMap;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

/// 파이썬 dict 열쇠의 같음: `True`·`1`·`1.0` 은 서로 같다(hash 가 같다). JSON 문자열로 세면 셋이 다른 열쇠가 된다.
/// 목록(튜플) 열쇠는 원소마다 같은 규칙을 쓴다.
fn norm_key(v: &Value) -> Value {
    match v {
        Value::Bool(b) => json!(*b as i64),
        Value::Number(n) => {
            if n.as_i64().is_some() || n.as_u64().is_some() {
                return v.clone();
            }
            match n.as_f64() {
                Some(f) if f.fract() == 0.0 && f >= i64::MIN as f64 && f < i64::MAX as f64 => {
                    json!(f as i64)
                }
                _ => v.clone(),
            }
        }
        Value::Array(a) => Value::Array(a.iter().map(norm_key).collect()),
        _ => v.clone(),
    }
}

#[derive(Default)]
pub struct Counter {
    m: IndexMap<String, (Value, i64)>,
}
impl Counter {
    pub fn add(&mut self, k: Value) {
        self.add_n(k, 1)
    }
    /// n 이 0 이면 아무것도 세지 않는다(처음 나온 순서를 지키면서 빈 칸을 만들지 않는다).
    pub fn add_n(&mut self, k: Value, n: i64) {
        if n == 0 {
            return;
        }
        let k = norm_key(&k);
        let key = k.to_string();
        self.m.entry(key).or_insert((k, 0)).1 += n;
    }
    pub fn to_json(&self) -> Value {
        Value::Array(self.m.values().map(|(k, n)| json!([k, n])).collect())
    }
}

/// `def_flow(res)` → (unused, early)
pub fn def_flow(res: &[Value]) -> R<(i64, i64)> {
    let x = rx();
    let mut terms: HashMap<usize, String> = HashMap::new();
    for (k, r) in res.iter().enumerate() {
        let ir = match r.get("ir") {
            Some(Value::Array(a)) if !a.is_empty() => a,
            _ => continue,
        };
        if truthy(r.get("ok")) && ir[0].get("mod").and_then(|v| v.as_str()) == Some("DEF") {
            if let Some(qt) = x.def_qt.captures(gs(r, "text")?) {
                terms
                    .entry(k)
                    .or_insert_with(|| norm(qt.get(1).unwrap().as_str()));
            }
        }
    }
    if terms.is_empty() {
        return Ok((0, 0));
    }
    // 정규식 `|`.join(길이 내림차순) 의 findall = 가장 왼쪽에서 가장 긴 것 (같은 길이의 서로 다른 글은 한 자리에서 함께 맞지 않는다)
    let uniq: Vec<String> = sorted_set(terms.values().cloned().collect());
    let has_empty = uniq.iter().any(|t| t.is_empty());
    let pats: Vec<&String> = uniq.iter().filter(|t| !t.is_empty()).collect();
    let ac = if pats.is_empty() {
        None
    } else {
        Some(
            AhoCorasick::builder()
                .match_kind(MatchKind::LeftmostLongest)
                .build(&pats)
                .map_err(|e| e.to_string())?,
        )
    };
    let mut uses: HashMap<usize, HashSet<String>> = HashMap::new();
    for (k, r) in res.iter().enumerate() {
        let body = norm(gs(r, "text")?);
        let mut found: HashSet<String> = HashSet::new();
        if let Some(ac) = &ac {
            for m in ac.find_iter(&body) {
                found.insert(body[m.start()..m.end()].to_string());
            }
        }
        if has_empty {
            // 빈 대안은 어느 자리에서든(끝 포함) 맞으므로 늘 나온다
            found.insert(String::new());
        }
        if let Some(t) = terms.get(&k) {
            found.remove(t);
        }
        if !found.is_empty() {
            uses.insert(k, found);
        }
    }
    let mut unused = 0;
    let mut live: HashSet<&String> = HashSet::new();
    for k in (0..res.len()).rev() {
        if let Some(t) = terms.get(&k) {
            if !live.contains(t) {
                unused += 1;
            }
            live.remove(t);
        }
        if let Some(u) = uses.get(&k) {
            live.extend(u.iter());
        }
    }
    let mut early = 0;
    let mut defined: HashSet<&String> = HashSet::new();
    for k in 0..res.len() {
        if let Some(u) = uses.get(&k) {
            for t in u {
                if !defined.contains(t) {
                    early += 1;
                }
            }
        }
        if let Some(t) = terms.get(&k) {
            defined.insert(t);
        }
    }
    Ok((unused, early))
}

/// json.dumps 가 dict 열쇠로 바꾸는 글. 숫자·참거짓은 파이썬 dict 처럼 같은 값이면 같은 글이다.
fn key_str(v: &Value) -> String {
    match norm_key(v) {
        Value::String(s_) => s_,
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

/// `r["readings"]` (기본 1). 정수나 정수값 실수만 받고, 1 미만이면 오류다.
/// 예전에는 `2.0` 이면 법령 전체가 오류가 되고(`as_i`), `0`·음수는 모호성 집계에서 조용히 빠졌다(#742).
fn readings_of(r: &Value) -> R<i64> {
    let v = match r.get("readings") {
        None => return Ok(1),
        Some(v) => v,
    };
    let n = match v {
        Value::Number(x) => {
            if let Some(i) = x.as_i64() {
                i
            } else if let Some(f) = x.as_f64() {
                if f.fract() != 0.0 || !(i64::MIN as f64..=(i64::MAX as f64)).contains(&f) {
                    return Err(format!("readings 가 정수가 아닙니다: {v}"));
                }
                f as i64
            } else {
                return Err(format!("readings 가 정수가 아닙니다: {v}"));
            }
        }
        _ => return Err(format!("readings 가 정수가 아닙니다: {v}")),
    };
    if n < 1 {
        return Err(format!("readings 가 1 미만입니다: {n}"));
    }
    Ok(n)
}

/// `_stats(law, res, lv)`. 만료 통계(`expired`)는 레코드에서 센다(예전에는 늘 빈 배열이었다, #742).
pub fn stats(law: &Value, res: &[Value], lv: i64, recs: &Records) -> R<Value> {
    let qty_drop = recs.qty_dropped;
    let local_reserve = &recs.local_reserve;
    let mut unit = Counter::default();
    let mut level = Counter::default();
    let mut md = Counter::default();
    let mut rule = Counter::default();
    let mut fail = Counter::default();
    let mut tail = Counter::default();
    let mut at = Counter::default();
    let mut tags = Counter::default();
    let (mut ambiguous, mut trunc) = (0i64, 0i64);
    let mut examples: IndexMap<String, Vec<Value>> = IndexMap::new();
    let (unused, early) = def_flow(res)?;
    let name = req(law, "name")?;
    for r in res {
        let ok = truthy(Some(req(r, "ok")?));
        let key = if ok { "ok" } else { "fail" };
        unit.add(json!([req(r, "unit")?, key]));
        level.add(json!([lv, key]));
        if ok {
            let m = match r.get("ir") {
                Some(Value::Array(a)) if !a.is_empty() => {
                    a[0].get("mod").cloned().unwrap_or(json!("?"))
                }
                Some(Value::Array(_)) | Some(Value::Null) | None => json!("?"),
                Some(v) => return Err(format!("ir is not a list: {v}")),
            };
            md.add(m);
            rule.add(r.get("rule").cloned().unwrap_or(json!("?")));
            trunc += truthy(r.get("readings_truncated")) as i64;
            if readings_of(r)? > 1 {
                ambiguous += 1;
                let ex = examples.entry("ambiguous".into()).or_default();
                if ex.len() < 2 {
                    let readings: Vec<Value> = match req(r, "ir")? {
                        Value::Array(a) => a
                            .iter()
                            .map(|x| x.get("subj").cloned().unwrap_or(Value::Null))
                            .collect(),
                        _ => return Err("ir is not a list".into()),
                    };
                    ex.push(json!({"law": name, "art": ksem_label(r)?, "text": prefix(as_s(req(r, "text")?)?, 200),
                                   "readings": readings}));
                }
            }
        } else {
            let reason = r.get("reason").cloned().unwrap_or(json!("?"));
            fail.add(reason.clone());
            if reason.as_str() == Some("unknownPredicate") {
                tail.add(r.get("tail").cloned().unwrap_or(json!("")));
            }
            if reason.as_str() == Some("grammar") {
                at.add(r.get("at").cloned().unwrap_or(json!("")));
                tags.add(json!(gl(r, "tags")?.join(",")));
            }
            let ex = examples.entry(key_str(&reason)).or_default();
            if ex.len() < 2 {
                let at_v = if truthy(r.get("at")) {
                    r.get("at").cloned().unwrap()
                } else {
                    r.get("tail").cloned().unwrap_or(Value::Null)
                };
                ex.push(json!({"law": name, "art": ksem_label(r)?, "text": prefix(as_s(req(r, "text")?)?, 200), "at": at_v}));
            }
        }
    }
    let mut o = Obj::new();
    o.insert("unit".into(), unit.to_json());
    o.insert("level".into(), level.to_json());
    o.insert("mod".into(), md.to_json());
    o.insert("rule".into(), rule.to_json());
    o.insert("fail".into(), fail.to_json());
    o.insert("tail".into(), tail.to_json());
    o.insert("at".into(), at.to_json());
    o.insert("tags".into(), tags.to_json());
    o.insert("ambiguous".into(), json!(ambiguous));
    o.insert("trunc".into(), json!(trunc));
    o.insert("unused_defs".into(), json!(unused));
    o.insert("use_before_def".into(), json!(early));
    o.insert("qty_drop".into(), json!(qty_drop));
    o.insert(
        "local_reserve".into(),
        Value::Object(
            local_reserve
                .iter()
                .map(|(k, &v)| (k.clone(), json!(v)))
                .collect(),
        ),
    );
    // 만료 표지가 붙은 레코드(규범·수치·정의·기한·법률유보). klaw-sem `shard_lines` 의 만료 집계와 같은 이름을 쓴다.
    let mut expired = Counter::default();
    let count = |rows: &[Value]| rows.iter().filter(|x| flag_on(x.get("expired"))).count() as i64;
    for (k, n) in [
        ("norm", count(&recs.norms)),
        ("qty", count(&recs.qtys)),
        ("def", count(&recs.defs)),
        ("deadline", count(&recs.dls)),
        ("typing", count(&recs.typing)),
    ] {
        expired.add_n(json!(k), n);
    }
    o.insert("expired".into(), expired.to_json());
    o.insert(
        "examples".into(),
        Value::Object(
            examples
                .into_iter()
                .map(|(k, v)| (k, Value::Array(v)))
                .collect(),
        ),
    );
    Ok(Value::Object(o))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn law() -> Value {
        json!({"id": "L1", "name": "시험법", "kind": "법률"})
    }

    fn recs() -> Records {
        Records {
            norms: vec![
                json!({"fam": "f", "subj": "s", "act": "a", "expired": [[1000, 0, 0, [2020, 1, 1], true]]}),
            ],
            qtys: vec![json!({"fam": "f", "subj": "s", "act": "a", "kind": "day"})],
            defs: vec![],
            typing: vec![json!({"expired": [[1000, 0, 0, [2020, 1, 1], true]]})],
            dls: vec![],
            qty_dropped: 2,
            local_reserve: indexmap::IndexMap::new(),
        }
    }

    fn row(readings: Value) -> Value {
        json!({"ok": true, "unit": "para", "art": 1000, "para": 1, "item": 0, "sent": 0, "role": "main",
               "text": "신청인은 신청해야 한다.", "refs": [], "readings": readings,
               "ir": [{"mod": "OBL", "subj": "신청인", "act": "신청"}]})
    }

    #[test]
    fn counter_merges_python_equal_keys() {
        // 파이썬 dict 에서 1·1.0·True 는 같은 열쇠다. JSON 문자열로 세면 셋으로 갈라졌다.
        let mut c = Counter::default();
        c.add(json!(1));
        c.add(json!(1.0));
        c.add(json!(true));
        c.add(json!([1, "ok"]));
        c.add(json!([1.0, "ok"]));
        assert_eq!(c.to_json(), json!([[1, 3], [[1, "ok"], 2]]));
    }

    #[test]
    fn readings_accepts_integral_float_and_rejects_one_or_less() {
        let st = stats(&law(), &[row(json!(2.0))], 1, &recs()).unwrap();
        assert_eq!(st["ambiguous"], json!(1));
        assert_eq!(st["qty_drop"], json!(2));
        // 예전에는 `as_i` 가 실수를 거부해 법령 전체가 오류가 됐다
        assert!(stats(&law(), &[row(json!("2"))], 1, &recs()).is_err());
        // 예전에는 0·음수가 모호성 집계에서 조용히 빠졌다
        assert!(stats(&law(), &[row(json!(0))], 1, &recs()).is_err());
        assert!(stats(&law(), &[row(json!(-1))], 1, &recs()).is_err());
        assert!(stats(&law(), &[row(json!(2.5))], 1, &recs()).is_err());
    }

    #[test]
    fn ir_must_be_a_list() {
        // 목록이 아닌 ir 은 `?` 로 세어지며 성공으로 통과했다
        let mut r = row(json!(1));
        r["ir"] = json!({"mod": "OBL"});
        assert!(stats(&law(), &[r], 1, &recs()).is_err());
        // 빈 목록은 규범이 없는 줄이라 그대로 둔다
        let mut r = row(json!(1));
        r["ir"] = json!([]);
        let st = stats(&law(), &[r], 1, &recs()).unwrap();
        assert_eq!(st["mod"], json!([["?", 1]]));
    }

    #[test]
    fn expired_counts_come_from_records() {
        // 예전에는 늘 빈 배열이라 만료 조항이 통계에 나타나지 않았다
        let st = stats(&law(), &[row(json!(1))], 1, &recs()).unwrap();
        assert_eq!(st["expired"], json!([["norm", 1], ["typing", 1]]));
        let none = Records {
            norms: vec![],
            qtys: vec![],
            defs: vec![],
            typing: vec![],
            dls: vec![],
            qty_dropped: 0,
            local_reserve: indexmap::IndexMap::new(),
        };
        assert_eq!(
            stats(&law(), &[row(json!(1))], 1, &none).unwrap()["expired"],
            json!([])
        );
    }

    #[test]
    fn section_labels_render_in_ambiguous_and_failure_examples() {
        let mut amb = row(json!(2));
        amb["art"] = json!(1_800_000_000i64);
        amb["para"] = json!(2);
        let fail = json!({
            "ok": false, "unit": "para", "art": 600_001_002i64, "para": 3, "item": 0,
            "sent": 0, "role": "main", "reason": "unknownPredicate",
            "tail": "하더라도", "text": "별표 기준을 정한다."
        });
        let mut amb_reason = row(json!(2));
        amb_reason["art"] = json!(1_900_000_000i64);
        amb_reason["para"] = json!(1);
        let fail_full = json!({
            "ok": false, "unit": "para", "art": 2_000_000_002i64, "para": 0, "item": 0,
            "sent": 0, "role": "main", "reason": "unknownPredicate",
            "tail": "하더라도", "text": "전문 본문 문장이다."
        });
        let st = stats(&law(), &[amb, fail, amb_reason, fail_full], 4, &recs()).unwrap();
        assert_eq!(
            st["examples"]["ambiguous"][0]["art"],
            json!("판시사항 문단 2")
        );
        assert_eq!(st["examples"]["ambiguous"][1]["art"], json!("이유 문단 1"));
        assert_eq!(
            st["examples"]["unknownPredicate"][0]["art"],
            json!("별표 1의2 문단 3")
        );
        assert_eq!(
            st["examples"]["unknownPredicate"][1]["art"],
            json!("전문 2")
        );
    }
}
