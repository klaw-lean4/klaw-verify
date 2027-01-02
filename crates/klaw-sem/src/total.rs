//! `run_sem.absorb` 의 통계 합치기(`total`)와 `coverage(total, errors)`.
//!
//! 법령별 통계(klaw-rec `stats` 의 꼴: Counter 는 `[[열쇠, 수], …]`, 처음 센 순서)를 법령 순서대로 더한다.
//! 파이썬 `Counter.update` 는 없는 열쇠를 끝에 붙이므로 삽입 순서 표로 같은 순서가 나온다.

use indexmap::IndexMap;
use klaw_rec::util::R;
use serde_json::{json, Map, Number, Value};

#[derive(Debug, Default, Clone)]
pub struct Counter {
    /// 열쇠의 JSON 글 → (열쇠 값, 수)
    pub m: IndexMap<String, (Value, i64)>,
}

impl Counter {
    pub fn add(&mut self, k: &Value, n: i64) {
        self.m
            .entry(k.to_string())
            .or_insert_with(|| (k.clone(), 0))
            .1 += n;
    }
    pub fn incr(&mut self, k: &str) {
        self.add(&Value::String(k.into()), 1);
    }
    /// `Counter.update(pairs)`. 쌍은 `[열쇠, 수]` 두 원소여야 하고 수는 0 이상의 정수여야 한다:
    /// 여분 원소는 무시되고 음수는 합산되어 비율이 1을 넘거나 음수가 될 수 있었다 (#760).
    pub fn update(&mut self, pairs: &Value) -> R<()> {
        // 전부 검증한 뒤에 반영한다: 중간 오류에서 앞부분만 더해지면 재시도가 이중 집계가 된다 (#760 리뷰)
        let mut checked: Vec<(&Value, i64)> = vec![];
        for p in pairs.as_array().ok_or("counter is not a list")? {
            let a = p
                .as_array()
                .ok_or_else(|| format!("counter 쌍이 목록이 아닙니다: {p}"))?;
            if a.len() != 2 {
                return Err(format!("counter 쌍은 원소 2개여야 합니다: {p}"));
            }
            let n = a[1]
                .as_i64()
                .ok_or_else(|| format!("counter 수가 정수가 아닙니다: {p}"))?;
            if n < 0 {
                return Err(format!("counter 수가 음수입니다: {p}"));
            }
            checked.push((&a[0], n));
        }
        for (k, n) in checked {
            self.add(k, n);
        }
        Ok(())
    }
    /// `most_common(n)`: 수 내림차순, 같은 수는 삽입 순서(파이썬 sorted·heapq.nlargest 는 안정적)
    pub fn most_common(&self, n: Option<usize>) -> Vec<(&Value, i64)> {
        let mut v: Vec<(&Value, i64)> = self.m.values().map(|(k, c)| (k, *c)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        if let Some(n) = n {
            v.truncate(n);
        }
        v
    }
}

/// json.dumps 가 dict 열쇠로 바꾸는 글 (None → "null", True → "true")
pub fn key_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        other => other.to_string(),
    }
}

const CKEYS: [&str; 8] = ["unit", "level", "mod", "rule", "fail", "tail", "at", "tags"];

/// 생산자(`klaw_rec::stats`)가 내는 `st` 칸 전부. 여기 없는 칸은 absorb 가
/// 침묵으로 버리지 않고 오류로 낸다: 새 지표가 실려도 coverage 에서 조용히
/// 사라지던 문제 (#19). `expired` 는 별도 채널(`WorkOut.expired`·segpack
/// `expired_counts`)로 세므로 absorb 가 더하지 않지만, 모양 검증과 별도
/// 채널과의 대조(`check_st_expired`)는 한다.
const ST_KEYS: [&str; 16] = [
    "unit",
    "level",
    "mod",
    "rule",
    "fail",
    "tail",
    "at",
    "tags",
    "ambiguous",
    "trunc",
    "unused_defs",
    "use_before_def",
    "qty_drop",
    "local_reserve",
    "expired",
    "examples",
];

/// `st.expired`·`WorkOut.expired`·segpack `expired_counts` 의 공통 순서.
pub const EXP_KEYS: [&str; 5] = ["norm", "qty", "def", "deadline", "typing"];

/// `st.expired`(`[[이름, 수], …]`, 0인 칸은 생산자가 생략)를 순서 고정 배열로 읽는다.
/// 칸이 없으면 `None`(옛 모양 st: 별도 채널 값만으로 센다). 모양이 깨졌거나
/// 모르는 이름·중복 이름·음수면 오류다.
pub fn st_expired_counts(st: &Value) -> R<Option<[i64; 5]>> {
    let Some(v) = st.get("expired") else {
        return Ok(None);
    };
    let pairs = v
        .as_array()
        .ok_or_else(|| format!("st.expired 는 목록이어야 합니다: {v}"))?;
    let mut out = [0i64; 5];
    let mut seen = [false; 5];
    for p in pairs {
        let a = p
            .as_array()
            .ok_or_else(|| format!("st.expired 쌍이 목록이 아닙니다: {p}"))?;
        if a.len() != 2 {
            return Err(format!("st.expired 쌍은 원소 2개여야 합니다: {p}"));
        }
        let name = a[0]
            .as_str()
            .ok_or_else(|| format!("st.expired 이름이 문자열이 아닙니다: {p}"))?;
        let i = EXP_KEYS
            .iter()
            .position(|k| *k == name)
            .ok_or_else(|| format!("st.expired 에 모르는 이름이 있습니다: {name}"))?;
        if seen[i] {
            return Err(format!("st.expired 이름이 중복됩니다: {name}"));
        }
        seen[i] = true;
        let n = a[1]
            .as_i64()
            .ok_or_else(|| format!("st.expired.{name} 는 정수여야 합니다: {p}"))?;
        if n < 0 {
            return Err(format!("st.expired.{name} 는 음수일 수 없습니다: {p}"));
        }
        out[i] = n;
    }
    Ok(Some(out))
}

/// 별도 채널로 셀 만료 집계(`expected`)가 `st.expired` 와 어긋나면 오류다.
/// 같은 수를 두 곳에서 세는 구조라, 한쪽만 바뀌거나 캐시가 섞이면 침묵으로
/// 갈라진다 (#19). `st.expired` 가 없는 옛 모양은 대조를 건너뛰되,
/// 별도 채널의 음수는 어느 경우든 오류다.
pub fn check_st_expired(st: &Value, expected: &[i64; 5]) -> R<()> {
    for (k, &n) in EXP_KEYS.iter().zip(expected.iter()) {
        if n < 0 {
            return Err(format!("expired 집계 {k} 가 음수입니다: {n}"));
        }
    }
    if let Some(got) = st_expired_counts(st)? {
        if got != *expected {
            return Err(format!(
                "st.expired {got:?} 가 별도 만료 집계 {expected:?} 와 어긋납니다 (순서: {})",
                EXP_KEYS.join(",")
            ));
        }
    }
    Ok(())
}

#[derive(Default, Clone)]
pub struct Total {
    pub c: [Counter; 8],
    pub ambiguous: i64,
    pub trunc: i64,
    pub unused_defs: i64,
    pub use_before_def: i64,
    pub qty_drop: i64,
    pub local_reserve: std::collections::BTreeMap<String, i64>,
    pub expired: std::collections::BTreeMap<String, i64>,
    pub examples: IndexMap<String, Vec<Value>>,
}

impl Total {
    fn ci(&self, k: &str) -> &Counter {
        &self.c[CKEYS.iter().position(|x| *x == k).unwrap()]
    }
    /// absorb 의 통계 부분. 복사본에 반영해 성공할 때만 바꾼다: 중간 오류의 부분 반영을 막는다 (#760 리뷰).
    pub fn absorb(&mut self, st: &Value) -> R<()> {
        let mut tmp = self.clone();
        tmp.absorb_inner(st)?;
        *self = tmp;
        Ok(())
    }

    fn absorb_inner(&mut self, st: &Value) -> R<()> {
        let obj = st
            .as_object()
            .ok_or_else(|| format!("st 는 객체여야 합니다: {st}"))?;
        // 모르는 칸을 침묵으로 버리면 새 지표가 coverage 에서 조용히 사라진다 (#19).
        let mut unknown: Vec<&str> = obj
            .keys()
            .map(String::as_str)
            .filter(|k| !ST_KEYS.contains(k))
            .collect();
        if !unknown.is_empty() {
            unknown.sort_unstable();
            return Err(format!("st 에 모르는 칸이 있습니다: {}", unknown.join(",")));
        }
        // expired 는 별도 채널로 세므로 여기서 더하지 않는다(이중 계수 방지).
        // 모양만 검증하고, 별도 채널과의 대조는 호출부가 check_st_expired 로 한다.
        st_expired_counts(st)?;
        for (i, k) in CKEYS.iter().enumerate() {
            self.c[i].update(st.get(*k).ok_or("st key")?)?;
        }
        // 정수 아닌 집계값·객체 아닌 칸을 0/무시로 넘기지 않는다 (#760)
        // 없어진 스칼라·객체를 0·건너뜀으로 접지 않는다: 옛 모양 st 가 섞이면 해당 집계가 조용히 사라진다 (#22).
        let gi = |k: &str| -> R<i64> {
            match st.get(k) {
                None => Err(format!("st 에 {k} 칸이 없습니다")),
                Some(v) => {
                    let n = v
                        .as_i64()
                        .ok_or_else(|| format!("st.{k} 는 정수여야 합니다: {v}"))?;
                    if n < 0 {
                        return Err(format!("st.{k} 는 음수일 수 없습니다: {v}"));
                    }
                    Ok(n)
                }
            }
        };
        self.ambiguous += gi("ambiguous")?;
        self.trunc += gi("trunc")?;
        self.unused_defs += gi("unused_defs")?;
        self.use_before_def += gi("use_before_def")?;
        self.qty_drop += gi("qty_drop")?;
        match st.get("local_reserve") {
            None => return Err("st 에 local_reserve 칸이 없습니다".into()),
            Some(Value::Object(lr)) => {
                for (k, v) in lr {
                    let n = v
                        .as_i64()
                        .ok_or_else(|| format!("st.local_reserve.{k} 는 정수여야 합니다: {v}"))?;
                    if n < 0 {
                        return Err(format!("st.local_reserve.{k} 는 음수일 수 없습니다: {v}"));
                    }
                    *self.local_reserve.entry(k.clone()).or_insert(0) += n;
                }
            }
            Some(v) => return Err(format!("st.local_reserve 는 객체여야 합니다: {v}")),
        }
        match st.get("examples") {
            None => return Err("st 에 examples 칸이 없습니다".into()),
            Some(Value::Object(ex)) => {
                for (k, v) in ex {
                    let a = v
                        .as_array()
                        .ok_or_else(|| format!("st.examples.{k} 는 목록이어야 합니다: {v}"))?;
                    let e = self.examples.entry(k.clone()).or_default();
                    // 상한은 확장한 뒤에 적용한다(39건에 100건이 붙어 139건이 되던 문제, #760)
                    e.extend(a.iter().cloned());
                    e.truncate(40);
                }
            }
            Some(v) => return Err(format!("st.examples 는 객체여야 합니다: {v}")),
        }
        Ok(())
    }
}

/// 파이썬 `round(x, 4)` 의 결과를 담은 float. 10진 4자리로 정확히 반올림(같은 거리는 짝수 쪽, Rust 의 `{:.4}` 와 같음)한 뒤
/// 다시 읽는다. JSON 에는 가장 짧은 표현(repr 과 같음: 1.0, 0.9876)으로 나간다.
pub fn round4(x: f64) -> Value {
    let s = format!("{x:.4}");
    let y: f64 = s.parse().unwrap();
    Value::Number(Number::from_f64(y).unwrap())
}

fn ok_fail_map(it: Vec<(String, i64, i64)>) -> Value {
    let mut m: IndexMap<String, (i64, i64)> = IndexMap::new();
    for (k, ok, fail) in it {
        let e = m.entry(k).or_insert((0, 0));
        e.0 += ok;
        e.1 += fail;
    }
    let mut o = Map::new();
    for (k, (ok, fail)) in m {
        let rate = if ok + fail != 0 {
            round4(ok as f64 / (ok + fail) as f64)
        } else {
            json!(0)
        };
        o.insert(k, json!({"ok": ok, "fail": fail, "rate": rate}));
    }
    Value::Object(o)
}

fn split_key<'a>(kind: &str, k: &'a Value) -> R<(&'a Value, bool)> {
    let a = k
        .as_array()
        .ok_or_else(|| format!("{kind} key is not a pair"))?;
    // 여분 원소를 무시하면 모양이 깨진 unit/level 키가 정상 집계로 접힌다 (#19).
    if a.len() != 2 {
        return Err(format!("{kind} key is not a pair: {k}"));
    }
    let ok = match a.get(1).and_then(|x| x.as_str()) {
        Some("ok") => true,
        Some("fail") => false,
        _ => return Err(format!("{kind} key: ok/fail")),
    };
    Ok((&a[0], ok))
}

/// 열쇠를 글로 바꿔 센다. `1` 과 `"1"` 처럼 글이 같아지는 열쇠는 덮어쓰지 않고 합산한다 (#760).
fn mc_dict(c: &Counter) -> Value {
    let mut o = Map::new();
    for (k, n) in c.most_common(None) {
        let key = key_str(k);
        match o.get_mut(&key) {
            Some(Value::Number(x)) => {
                let sum = x.as_i64().unwrap_or(0) + n;
                *x = Number::from(sum);
            }
            Some(_) => {}
            None => {
                o.insert(key, json!(n));
            }
        }
    }
    Value::Object(o)
}

fn mc_list(c: &Counter, n: usize) -> Value {
    Value::Array(
        c.most_common(Some(n))
            .into_iter()
            .map(|(k, n)| json!([k, n]))
            .collect(),
    )
}

/// `coverage(total, errors)`. `errors` 는 법령 순서의 (id, 메시지).
pub fn coverage(
    t: &Total,
    errors: &IndexMap<String, String>,
    version: &str,
    np_layer: bool,
) -> R<Value> {
    let mut unit = vec![];
    for (k, n) in t.ci("unit").m.values() {
        let (u, ok) = split_key("unit", k)?;
        let u = u.as_str().ok_or("unit is not a str")?.to_string();
        unit.push(if ok { (u, *n, 0) } else { (u, 0, *n) });
    }
    let mut level = vec![];
    for (k, n) in t.ci("level").m.values() {
        let (lv, ok) = split_key("level", k)?;
        let lv = klaw_rec::text::py_str(lv);
        level.push(if ok { (lv, *n, 0) } else { (lv, 0, *n) });
    }
    let unit = ok_fail_map(unit);
    let level = ok_fail_map(level);
    let (mut ok, mut fail) = (0i64, 0i64);
    for d in unit.as_object().unwrap().values() {
        ok += d["ok"].as_i64().unwrap();
        fail += d["fail"].as_i64().unwrap();
    }
    let tot = ok + fail;
    let mut o = Map::new();
    o.insert("grammar_version".into(), json!(version));
    o.insert("units".into(), json!(tot));
    o.insert("parsed".into(), json!(ok));
    // 단위가 0이면 비율을 정의할 수 없다: 0 으로 적으면 '측정했는데 0' 과 구별되지 않는다 (#760)
    let defined = tot != 0;
    o.insert(
        "coverage".into(),
        if defined {
            round4(ok as f64 / tot as f64)
        } else {
            Value::Null
        },
    );
    o.insert("coverage_defined".into(), json!(defined));
    o.insert("by_unit".into(), unit);
    o.insert("by_level".into(), level);
    o.insert("by_mod".into(), mc_dict(t.ci("mod")));
    o.insert("by_rule".into(), mc_dict(t.ci("rule")));
    o.insert("ambiguous".into(), json!(t.ambiguous));
    o.insert("readings_truncated".into(), json!(t.trunc));
    o.insert("unused_definitions".into(), json!(t.unused_defs));
    o.insert("use_before_definition".into(), json!(t.use_before_def));
    o.insert("qty_intervals_dropped".into(), json!(t.qty_drop));
    o.insert(
        "local_reserve".into(),
        Value::Object(
            t.local_reserve
                .iter()
                .map(|(k, &v)| (k.clone(), json!(v)))
                .collect(),
        ),
    );
    o.insert(
        "expired_records".into(),
        Value::Object(
            t.expired
                .iter()
                .map(|(k, &v)| (k.clone(), json!(v)))
                .collect(),
        ),
    );
    o.insert("np_layer".into(), json!(np_layer));
    o.insert("fail_reason".into(), mc_dict(t.ci("fail")));
    o.insert(
        "next_grammar_work".into(),
        json!({"unknown_predicate_tails": mc_list(t.ci("tail"), 60), "grammar_stuck_words": mc_list(t.ci("at"), 60),
               "grammar_stuck_tags": mc_list(t.ci("tags"), 30)}),
    );
    o.insert(
        "law_errors".into(),
        Value::Object(errors.iter().map(|(k, v)| (k.clone(), json!(v))).collect()),
    );
    o.insert(
        "examples".into(),
        Value::Object(
            t.examples
                .iter()
                .map(|(k, v)| (k.clone(), Value::Array(v.clone())))
                .collect(),
        ),
    );
    Ok(Value::Object(o))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #760: Counter 쌍의 여분 원소는 무시되고 음수 개수가 그대로 합산됐다.
    #[test]
    fn issue_760_counter_pair_shape_and_negative_counts_rejected() {
        let mut c = Counter::default();
        assert!(
            c.update(&json!([["a", 1, 9]])).is_err(),
            "원소 3개짜리 쌍은 오류여야 함"
        );
        assert!(
            c.update(&json!([["a", -3]])).is_err(),
            "음수 개수는 오류여야 함"
        );
        assert!(
            c.update(&json!([["a"]])).is_err(),
            "원소 1개짜리 쌍은 오류여야 함"
        );
        assert!(
            c.update(&json!([["a", "1"]])).is_err(),
            "정수가 아닌 개수는 오류여야 함"
        );
        assert!(c.update(&json!([["a", 2]])).is_ok());
    }

    /// #760: absorb 는 정수 아닌 집계값을 0으로, 객체 아닌 local_reserve·examples 를 무시로 침묵 처리했다.
    #[test]
    fn issue_760_absorb_rejects_non_integer_and_non_object() {
        let mut t = Total::default();
        let base = json!({
            "unit": [], "level": [], "mod": [], "rule": [], "fail": [], "tail": [], "at": [], "tags": [],
            "ambiguous": 0, "trunc": 0, "unused_defs": 0, "use_before_def": 0, "qty_drop": 0,
            "local_reserve": {}, "examples": {}
        });
        assert!(t.absorb(&base).is_ok());
        let mut bad = base.clone();
        bad["ambiguous"] = json!("3");
        assert!(t.absorb(&bad).is_err(), "정수 아닌 집계값은 오류여야 함");
        let mut bad2 = base.clone();
        bad2["local_reserve"] = json!([["thing", 1]]);
        assert!(
            t.absorb(&bad2).is_err(),
            "객체 아닌 local_reserve 는 오류여야 함"
        );
        let mut bad3 = base.clone();
        bad3["examples"] = json!("x");
        assert!(
            t.absorb(&bad3).is_err(),
            "객체 아닌 examples 는 오류여야 함"
        );
        let mut bad4 = base.clone();
        bad4["examples"] = json!({"k": "x"});
        assert!(
            t.absorb(&bad4).is_err(),
            "목록 아닌 examples 값은 오류여야 함"
        );
    }

    /// #760: examples 상한 검사가 확장 전이라 39건에 100건이 붙어 139건이 될 수 있었다.
    #[test]
    fn issue_760_examples_cap_applies_after_extension() {
        let mut t = Total::default();
        let st = json!({
            "unit": [], "level": [], "mod": [], "rule": [], "fail": [], "tail": [], "at": [], "tags": [],
            "ambiguous": 0, "trunc": 0, "unused_defs": 0, "use_before_def": 0, "qty_drop": 0,
            "local_reserve": {},
            "examples": {"k": (0..100).map(|i| json!(i)).collect::<Vec<_>>()}
        });
        let mut small = st.clone();
        small["examples"] = json!({"k": (0..39).map(|i| json!(i)).collect::<Vec<_>>()});
        t.absorb(&small).unwrap();
        t.absorb(&st).unwrap();
        assert_eq!(
            t.examples.get("k").map(|v| v.len()),
            Some(40),
            "examples 는 열쇠마다 40건을 넘지 않아야 함"
        );
    }

    /// #760: mc_dict 의 열쇠 문자열화가 `1`/`"1"` 을 같은 열쇠로 만들어 앞 개수가 덮어써졌다.
    #[test]
    fn issue_760_mc_dict_sums_colliding_keys() {
        let mut c = Counter::default();
        c.add(&json!(1), 3);
        c.add(&json!("1"), 4);
        let v = mc_dict(&c);
        let o = v.as_object().unwrap();
        assert_eq!(o.len(), 1);
        assert_eq!(
            o.get("1"),
            Some(&json!(7)),
            "충돌한 열쇠는 덮어쓰지 말고 합산해야 함: {v}"
        );
    }

    /// #760: 단위 합계가 0이면 coverage 가 0으로 나가 측정 없음과 구분되지 않았다.
    #[test]
    fn issue_760_coverage_of_zero_units_is_undefined() {
        let t = Total::default();
        let c = coverage(&t, &IndexMap::new(), "v", false).unwrap();
        assert_eq!(
            c["coverage"],
            Value::Null,
            "단위가 0이면 coverage 는 null 이어야 함: {c}"
        );
        assert_eq!(c["coverage_defined"], json!(false));
        let mut t2 = Total::default();
        t2.c[0].update(&json!([[["article", "ok"], 2]])).unwrap();
        let c2 = coverage(&t2, &IndexMap::new(), "v", false).unwrap();
        assert_eq!(c2["coverage_defined"], json!(true));
        assert_eq!(c2["coverage"], json!(1.0));
    }

    /// #760 리뷰: update·absorb 가 오류 전까지의 부분값을 반영하고 음수 집계를 허용했다.
    #[test]
    fn issue_760_update_and_absorb_are_atomic_and_reject_negatives() {
        let mut c = Counter::default();
        c.update(&json!([["a", 1]])).unwrap();
        assert!(c.update(&json!([["b", 2], ["c", -1]])).is_err());
        assert_eq!(c.m.len(), 1, "오류 시 앞부분만 반영되면 안 됨: {:?}", c.m);
        let mut t = Total::default();
        let base = json!({
            "unit": [[["article", "ok"], 3]], "level": [], "mod": [], "rule": [], "fail": [], "tail": [], "at": [], "tags": [],
            "ambiguous": 1, "trunc": 0, "unused_defs": 0, "use_before_def": 0, "qty_drop": 0,
            "local_reserve": {"x": 2}, "examples": {}
        });
        t.absorb(&base).unwrap();
        let mut bad = base.clone();
        bad["ambiguous"] = json!(-5);
        assert!(t.absorb(&bad).is_err(), "음수 집계는 오류여야 함");
        assert_eq!(t.ambiguous, 1, "오류 시 부분 반영되면 안 됨");
        assert_eq!(
            t.c[0].m.values().next().map(|(_, n)| *n),
            Some(3),
            "오류 시 counter 가 이중 집계되면 안 됨"
        );
        let mut bad2 = base.clone();
        bad2["local_reserve"] = json!({"x": -1});
        assert!(
            t.absorb(&bad2).is_err(),
            "음수 local_reserve 는 오류여야 함"
        );
        assert_eq!(t.local_reserve.get("x"), Some(&2));
    }

    /// #22: absorb 는 없어진 스칼라·local_reserve·examples 칸을 0·건너뜀으로 접지 않고 오류로 낸다.
    #[test]
    fn issue_22_absorb_requires_scalar_and_object_fields() {
        let mut t = Total::default();
        let base = json!({
            "unit": [], "level": [], "mod": [], "rule": [], "fail": [], "tail": [], "at": [], "tags": [],
            "ambiguous": 0, "trunc": 0, "unused_defs": 0, "use_before_def": 0, "qty_drop": 2,
            "local_reserve": {"x": 1}, "examples": {}
        });
        assert!(t.absorb(&base).is_ok());
        assert_eq!(t.qty_drop, 2);
        for key in [
            "ambiguous",
            "trunc",
            "unused_defs",
            "use_before_def",
            "qty_drop",
            "local_reserve",
            "examples",
        ] {
            let mut bad = base.clone();
            bad.as_object_mut().unwrap().remove(key);
            assert!(t.absorb(&bad).is_err(), "{key} 가 없는 st 는 오류여야 함");
        }
        assert_eq!(t.qty_drop, 2, "오류 시 이전 값이 바뀌면 안 됨");
    }

    /// #19: split_key 는 원소가 3개 이상인 unit/level 키의 여분 원소를 침묵으로 무시했다.
    #[test]
    fn issue_19_split_key_rejects_extra_elements() {
        // Positive: 원소 2개짜리 unit/level 키는 정상 집계된다.
        let mut t = Total::default();
        t.c[0]
            .update(&json!([[["article", "ok"], 2], [["article", "fail"], 1]]))
            .unwrap();
        t.c[1].update(&json!([[["law", "ok"], 3]])).unwrap();
        let c = coverage(&t, &IndexMap::new(), "v", false).unwrap();
        assert_eq!(
            c["by_unit"]["article"],
            json!({"ok": 2, "fail": 1, "rate": 0.6667})
        );
        assert_eq!(
            c["by_level"]["law"],
            json!({"ok": 3, "fail": 0, "rate": 1.0})
        );
        // Negative: 여분 원소가 붙은 unit 키는 오류여야 한다. 문구에는 키 종류와 키 echo(`: {k}`)가 들어간다.
        let mut bad_unit = Total::default();
        bad_unit.c[0]
            .update(&json!([[["article", "ok", "extra"], 2]]))
            .unwrap();
        let e = coverage(&bad_unit, &IndexMap::new(), "v", false).unwrap_err();
        assert_eq!(
            e, "unit key is not a pair: [\"article\",\"ok\",\"extra\"]",
            "unit 키 오류 문구와 키 echo 여야 함: {e}"
        );
        // Negative: 여분 원소가 붙은 level 키도 오류여야 한다. 문구에는 키 종류와 키 echo(`: {k}`)가 들어간다.
        let mut bad_level = Total::default();
        bad_level.c[1]
            .update(&json!([[["law", "fail", 0], 1]]))
            .unwrap();
        let e = coverage(&bad_level, &IndexMap::new(), "v", false).unwrap_err();
        assert_eq!(
            e, "level key is not a pair: [\"law\",\"fail\",0]",
            "level 키 오류 문구와 키 echo 여야 함: {e}"
        );
    }

    /// #19: split_key 는 원소 0·1개 키, 배열이 아닌 unit/level 키, 잘못된 ok/fail 태그를
    /// 키 종류(unit/level)를 밝힌 오류로 낸다.
    #[test]
    fn issue_19_split_key_rejects_short_nonarray_and_bad_tag_with_kind() {
        // Negative: 원소 0·1개인 unit/level 키도 쌍 모양 오류여야 한다(없는 원소를 ok/fail 오류로 접지 않는다).
        // 오류 문구는 키 종류와 키 echo(`: {k}`)까지 정확히 일치해야 한다.
        for (i, kind, key) in [
            (0, "unit", json!([])),
            (0, "unit", json!(["article"])),
            (1, "level", json!([])),
            (1, "level", json!(["law"])),
        ] {
            let expect = format!("{kind} key is not a pair: {key}");
            let mut t = Total::default();
            t.c[i].update(&json!([[key, 1]])).unwrap();
            let e = coverage(&t, &IndexMap::new(), "v", false).unwrap_err();
            assert_eq!(e, expect, "{kind} 0/1원소 키 오류 문구여야 함: {e}");
        }
        // Negative: 배열이 아닌 unit 키의 오류 문구는 unit 을 밝혀야 한다.
        let mut bad_unit = Total::default();
        bad_unit.c[0].update(&json!([["article", 1]])).unwrap();
        let e = coverage(&bad_unit, &IndexMap::new(), "v", false).unwrap_err();
        assert_eq!(e, "unit key is not a pair");
        // Negative: 배열이 아닌 level 키의 오류 문구는 level 을 밝혀야 한다(unit 으로 오표기 금지).
        let mut bad_level = Total::default();
        bad_level.c[1].update(&json!([["law", 1]])).unwrap();
        let e = coverage(&bad_level, &IndexMap::new(), "v", false).unwrap_err();
        assert_eq!(e, "level key is not a pair");
        // Negative: unit 키의 잘못된 ok/fail 태그 오류 문구는 unit 을 밝혀야 한다.
        let mut bad_unit_tag = Total::default();
        bad_unit_tag.c[0]
            .update(&json!([[["article", "OK"], 1]]))
            .unwrap();
        let e = coverage(&bad_unit_tag, &IndexMap::new(), "v", false).unwrap_err();
        assert_eq!(e, "unit key: ok/fail");
        // Negative: level 키의 잘못된 ok/fail 태그 오류 문구도 level 을 밝혀야 한다.
        let mut bad_tag = Total::default();
        bad_tag.c[1].update(&json!([[["law", "OK"], 1]])).unwrap();
        let e = coverage(&bad_tag, &IndexMap::new(), "v", false).unwrap_err();
        assert_eq!(e, "level key: ok/fail");
    }

    /// #19: absorb 는 모르는 통계 키를 침묵으로 버렸다. 새 지표가 st 에 실려도
    /// coverage 에 나타나지 않고 경고도 없었다.
    #[test]
    fn issue_19_absorb_rejects_unknown_stat_keys() {
        let mut t = Total::default();
        let base = json!({
            "unit": [], "level": [], "mod": [], "rule": [], "fail": [], "tail": [], "at": [], "tags": [],
            "ambiguous": 1, "trunc": 0, "unused_defs": 0, "use_before_def": 0, "qty_drop": 0,
            "local_reserve": {}, "examples": {}
        });
        t.absorb(&base).unwrap();
        let mut bad = base.clone();
        bad["new_metric"] = json!(3);
        let e = t.absorb(&bad).unwrap_err();
        assert!(
            e.contains("new_metric"),
            "오류는 모르는 키를 밝혀야 함: {e}"
        );
        assert_eq!(t.ambiguous, 1, "오류 시 부분 반영되면 안 됨");
        // 모르는 칸이 여럿이면 정렬해 전부 밝힌다(결정론).
        let mut bad2 = base.clone();
        bad2["zeta"] = json!(1);
        bad2["alpha"] = json!(2);
        let e = t.absorb(&bad2).unwrap_err();
        assert!(
            e.contains("alpha,zeta"),
            "모르는 칸은 정렬해 밝혀야 함: {e}"
        );
        // 객체 아닌 st 는 칸 없음으로 접지 않는다.
        assert!(t.absorb(&json!([1, 2])).is_err(), "목록 st 는 오류여야 함");
        assert!(t.absorb(&Value::Null).is_err(), "null st 는 오류여야 함");
    }

    /// #19: `st.expired` 는 별도 채널로 세므로 absorb 가 더하면 이중 계수다.
    /// 모양 검증과 별도 채널 대조만 하고, 어긋나면 오류로 낸다.
    #[test]
    fn issue_19_absorb_validates_expired_without_double_counting() {
        let mut t = Total::default();
        let base = json!({
            "unit": [], "level": [], "mod": [], "rule": [], "fail": [], "tail": [], "at": [], "tags": [],
            "ambiguous": 0, "trunc": 0, "unused_defs": 0, "use_before_def": 0, "qty_drop": 0,
            "local_reserve": {}, "examples": {},
            "expired": [["norm", 2], ["typing", 1]]
        });
        // Positive: 모양이 맞으면 통과하고, expired 는 absorb 가 세지 않는다.
        t.absorb(&base).unwrap();
        assert!(
            t.expired.is_empty(),
            "absorb 가 expired 를 더하면 이중 계수: {:?}",
            t.expired
        );
        assert_eq!(st_expired_counts(&base).unwrap(), Some([2, 0, 0, 0, 1]));
        assert!(check_st_expired(&base, &[2, 0, 0, 0, 1]).is_ok());
        // Negative: 별도 채널과 어긋나면 오류다.
        assert!(
            check_st_expired(&base, &[2, 0, 0, 0, 0]).is_err(),
            "어긋난 만료 집계는 오류여야 함"
        );
        assert!(
            check_st_expired(&base, &[-1, 0, 0, 0, 1]).is_err(),
            "음수 별도 집계는 오류여야 함"
        );
        // Negative: 모양 오류는 absorb 에서도 오류다.
        for bad_exp in [
            json!([["bogus", 1]]),
            json!([["norm", 1], ["norm", 2]]),
            json!([["norm", -1]]),
            json!([["norm", "1"]]),
            json!([["norm"]]),
            json!([[1, 1]]),
            json!({"norm": 1}),
        ] {
            let mut bad = base.clone();
            bad["expired"] = bad_exp.clone();
            assert!(
                t.absorb(&bad).is_err(),
                "깨진 expired {bad_exp} 는 오류여야 함"
            );
        }
        // expired 칸이 없는 옛 모양 st 는 대조를 건너뛴다(별도 채널만으로 센다).
        let mut old = base.clone();
        old.as_object_mut().unwrap().remove("expired");
        assert_eq!(st_expired_counts(&old).unwrap(), None);
        assert!(check_st_expired(&old, &[3, 0, 0, 0, 0]).is_ok());
        assert!(
            check_st_expired(&old, &[-3, 0, 0, 0, 0]).is_err(),
            "옛 모양이어도 음수 별도 집계는 오류여야 함"
        );
    }

    #[test]
    fn round_like_python() {
        // round(1/32, 4) == 0.0312 (같은 거리는 짝수), round(2/3, 4) == 0.6667, round(1.0, 4) == 1.0
        assert_eq!(round4(1.0 / 32.0).to_string(), "0.0312");
        assert_eq!(round4(3.0 / 32.0).to_string(), "0.0938");
        assert_eq!(round4(2.0 / 3.0).to_string(), "0.6667");
        assert_eq!(round4(1.0).to_string(), "1.0");
        assert_eq!(round4(0.0).to_string(), "0.0");
        assert_eq!(round4(1.0 / 8000.0).to_string(), "0.0001");
    }
}
