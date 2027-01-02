//! 파이썬 값 다루기: dict.get, 참거짓, 글자 단위 자르기, 공백 split.

use klaw_xml::py::{decimal_value, is_space};
use num_bigint::BigInt;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

pub type Obj = Map<String, Value>;

/// sem 캐시 본문 행들의 내용 해시(`_meta.rows_sha256`, #19).
/// 행 수(`rows`)만 대조하면 같은 행 수로 교체된 다른 법령 행·복제 행이 그대로
/// 수용되므로, 생산자가 쓴 행 줄 바이트(개행 포함)를 길이 프레임으로 해시해
/// 메타에 싣고 소비자가 다시 계산해 대조한다. 도메인 분리·행 수까지 포함한다.
pub struct SemRowsSha256 {
    h: Sha256,
    n: u64,
}

impl Default for SemRowsSha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl SemRowsSha256 {
    pub fn new() -> Self {
        let mut h = Sha256::new();
        h.update(b"klaw.sem.rows.v1\0");
        Self { h, n: 0 }
    }

    /// 행 줄 하나(개행 포함 원문 바이트)를 넣는다.
    pub fn update_line(&mut self, line: &[u8]) {
        self.h.update((line.len() as u64).to_le_bytes());
        self.h.update(line);
        self.n += 1;
    }

    pub fn finish_hex(mut self) -> String {
        self.h.update(self.n.to_le_bytes());
        self.h
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// 행 줄 바이트 목록의 `rows_sha256` 을 한 번에 계산한다 (시험·생산자 공용).
pub fn sem_rows_sha256<'a>(lines: impl IntoIterator<Item = &'a [u8]>) -> String {
    let mut h = SemRowsSha256::new();
    for line in lines {
        h.update_line(line);
    }
    h.finish_hex()
}
pub type R<T> = Result<T, String>;

/// 파이썬 참거짓
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|x| x != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// 표지 칸(`deleted`·`future`·`expired`·`no_sem`·`context` 등)의 참 판정.
/// 생산자는 불리언이나 날짜 배열을 쓰므로 거짓 표기 문자열을 참으로 읽으면
/// 삭제·만료가 뒤집힌다 (#760, #19). 공백·대소문자 변이와 `no`·`off`·수치 0
/// 문자열까지 거짓으로 본다. 그 외 비어 있지 않은 문자열(참 표기·날짜 문자열 등)은
/// 기존대로 참이다.
pub fn flag_on(v: Option<&Value>) -> bool {
    match v {
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                return false;
            }
            if t.eq_ignore_ascii_case("false")
                || t.eq_ignore_ascii_case("no")
                || t.eq_ignore_ascii_case("off")
                || t.eq_ignore_ascii_case("null")
                || t.eq_ignore_ascii_case("none")
            {
                return false;
            }
            // "0"·"0.0" 같은 수치 0 문자열은 거짓, "1" 등은 참.
            if let Ok(n) = t.parse::<f64>() {
                return n != 0.0;
            }
            true
        }
        other => truthy(other),
    }
}

/// 단위(조·항·호·목) 하나의 미래 시행 여부. 거짓 표기 문자열은 `flag_on` 기준을 따른다.
pub fn unit_future(v: &Value) -> bool {
    flag_on(v.get("future"))
}

/// 조 또는 그 하위 단위(항·호·목) 중 하나라도 미래 시행인지 (#19).
/// 조 단위 `future`만 보면 하위 단위 미래 규범이 분석 행으로 새고
/// `volatile` 판정에서도 빠져 캐시에 굳는다. 모양이 깨진 하위 목록은
/// 분석 단계의 형검증이 오류로 드러내므로 여기서는 배열만 순회한다.
pub fn art_has_future(art: &Value) -> bool {
    if unit_future(art) {
        return true;
    }
    let Some(paras) = art.get("paras").and_then(|v| v.as_array()) else {
        return false;
    };
    paras.iter().any(|para| {
        unit_future(para)
            || para
                .get("items")
                .and_then(|v| v.as_array())
                .is_some_and(|items| {
                    items.iter().any(|it| {
                        unit_future(it)
                            || it
                                .get("subs")
                                .and_then(|v| v.as_array())
                                .is_some_and(|subs| subs.iter().any(unit_future))
                    })
                })
    })
}

/// 법령 안에 미래 시행 단위(조·항·호·목)가 하나라도 있는지 (#19).
pub fn law_has_future(law: &Value) -> bool {
    law.get("articles")
        .and_then(|a| a.as_array())
        .is_some_and(|arts| arts.iter().any(art_has_future))
}

/// `d[k]` (KeyError)
pub fn req<'a>(d: &'a Value, k: &str) -> R<&'a Value> {
    d.get(k).ok_or_else(|| format!("KeyError: '{k}'"))
}

pub fn as_i(v: &Value) -> R<i64> {
    match v {
        Value::Number(n) => n.as_i64().ok_or_else(|| format!("not an int: {n}")),
        Value::Bool(b) => Ok(*b as i64),
        _ => Err(format!("not an int: {v}")),
    }
}

pub fn as_s(v: &Value) -> R<&str> {
    v.as_str()
        .ok_or_else(|| format!("TypeError: expected str, got {v}"))
}

/// `d[k]` 정수
pub fn gi(d: &Value, k: &str) -> R<i64> {
    as_i(req(d, k)?)
}

/// `d.get(k, default)` 정수
pub fn gi_or(d: &Value, k: &str, default: i64) -> R<i64> {
    match d.get(k) {
        None => Ok(default),
        Some(v) => as_i(v),
    }
}

/// `d.get(k, "")` 글 (있는데 글이 아니면 오류)
pub fn gs<'a>(d: &'a Value, k: &str) -> R<&'a str> {
    match d.get(k) {
        None => Ok(""),
        Some(v) => as_s(v),
    }
}

/// `d.get(k) or ""`
pub fn gs_or<'a>(d: &'a Value, k: &str) -> R<&'a str> {
    match d.get(k) {
        None => Ok(""),
        Some(v) if !truthy(Some(v)) => Ok(""),
        Some(v) => as_s(v),
    }
}

/// `d.get(k, [])` 의 글 목록
pub fn gl<'a>(d: &'a Value, k: &str) -> R<Vec<&'a str>> {
    match d.get(k) {
        None => Ok(vec![]),
        Some(Value::Array(a)) => a.iter().map(as_s).collect(),
        Some(v) => Err(format!("TypeError: expected list, got {v}")),
    }
}

/// 값의 타입 이름만 (오류 메시지에 거대한 값을 통째로 넣지 않는다)
pub fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "object",
    }
}

/// `d.get(k, [])` 목록 (없으면 빈 목록, 있는데 목록이 아니면 오류)
pub fn ga<'a>(d: &'a Value, k: &str) -> R<&'a [Value]> {
    match d.get(k) {
        None => Ok(&[]),
        Some(Value::Array(a)) => Ok(a),
        Some(v) => Err(format!(
            "TypeError: '{k}' expected list, got {}",
            type_name(v)
        )),
    }
}

/// `d.get(k, [])` 를 값 그대로
pub fn gv_list(d: &Value, k: &str) -> Value {
    d.get(k).cloned().unwrap_or(Value::Array(vec![]))
}

/// `s[:n]` (글자 단위)
pub fn prefix(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// `s.split()`
pub fn split_ws(s: &str) -> Vec<&str> {
    s.split(is_space).filter(|x| !x.is_empty()).collect()
}

/// `"".join(s.split())`
pub fn norm(s: &str) -> String {
    s.chars().filter(|&c| !is_space(c)).collect()
}

/// `s.strip()`
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `int(s)` (s 는 `\d+` 로 잡힌 글)
pub fn py_int(s: &str) -> BigInt {
    let mut v = BigInt::from(0);
    for c in s.chars() {
        v = v * 10 + decimal_value(c).expect("decimal");
    }
    v
}

/// `int(s)` 가 i64 에 들면 그 값
pub fn py_int_small(s: &str) -> Option<i64> {
    let mut v: i64 = 0;
    for c in s.chars() {
        v = v.checked_mul(10)?.checked_add(decimal_value(c)? as i64)?;
    }
    Some(v)
}

pub fn s(x: &str) -> Value {
    Value::String(x.to_string())
}

/// 정렬하고 중복을 뺀 글 목록 (`sorted(set(xs))`). 코드포인트 순 = UTF-8 바이트 순.
pub fn sorted_set(mut xs: Vec<String>) -> Vec<String> {
    xs.sort();
    xs.dedup();
    xs
}

pub fn str_arr(xs: &[String]) -> Value {
    Value::Array(xs.iter().map(|x| s(x)).collect())
}

fn sort_value(v: &Value) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.iter().map(sort_value).collect()),
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = Map::with_capacity(m.len());
            for k in keys {
                out.insert(k.clone(), sort_value(&m[k]));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `json.dumps(v, sort_keys=True, ensure_ascii=False)` 글 (구분자 `, `·`: `).
/// klaw-sem `pyjson::sorted_std_bytes` 와 같은 바이트를 낸다.
fn write_std(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(x) => out.push_str(&serde_json::to_string(x).expect("json")),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_std(x, out);
            }
            out.push(']');
        }
        Value::Object(m) => {
            out.push('{');
            for (i, (k, x)) in m.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(&serde_json::to_string(k).expect("json"));
                out.push_str(": ");
                write_std(x, out);
            }
            out.push('}');
        }
    }
}

pub fn sorted_std_bytes(v: &Value) -> Vec<u8> {
    let mut out = String::new();
    write_std(&sort_value(v), &mut out);
    out.into_bytes()
}

/// `ksemcheck.law_input_sig(law)`: `file`·`expired` 를 뺀 법령 AST 의 sha256 앞 16자 (#300).
/// klaw-sem `sem::law_input_sig` 과 같은 서명을 내야 sem 캐시의 `ast` 대조가 경로마다 같아진다.
pub fn law_input_sig(law: &Value) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let b = match law.as_object() {
        Some(o) => {
            let mut m = Map::new();
            for (k, v) in o {
                if k != "file" && k != "expired" {
                    m.insert(k.clone(), v.clone());
                }
            }
            sorted_std_bytes(&Value::Object(m))
        }
        None => {
            let mut b = b"non-object:".to_vec();
            b.extend(sorted_std_bytes(law));
            b
        }
    };
    let d = Sha256::digest(&b);
    let mut hex = String::with_capacity(16);
    for byte in &d[..8] {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// #19 후속(NB-3b): `flag_on` 의 거짓 표기 분기(`false`·`no`·`off`·`null`·`none`·
    /// 수치 0)가 모두 거짓이어야 한다. 분기 하나를 지우면(`"no"` 제외 등) 여기서 죽는다.
    #[test]
    fn issue_19_flag_on_false_spelling_words_and_zero_are_off() {
        for v in [
            "false", "False", "FALSE", " false ", "no", "No", "NO", " no ", "off", "OFF", " off ",
            "null", "NULL", "Null", "none", "NONE", "None", "0", "0.0", "-0", "", "   ",
        ] {
            assert!(!flag_on(Some(&json!(v))), "flag_on({v:?}) 는 거짓이어야 함");
        }
        assert!(!flag_on(Some(&json!(false))));
        assert!(!flag_on(Some(&json!(0))));
        assert!(!flag_on(Some(&json!(0.0))));
        assert!(!flag_on(Some(&Value::Null)));
        assert!(!flag_on(None));
        // 양성 대조: 참 표기·날짜 문자열·배열은 그대로 참.
        for v in ["true", "True", "TRUE", "1", "yes", "Yes", "2020-01-01"] {
            assert!(flag_on(Some(&json!(v))), "flag_on({v:?}) 는 참이어야 함");
        }
        assert!(flag_on(Some(&json!([2020, 1, 1]))));
    }

    /// #19 후속(NB-3b): `unit_future`·`art_has_future`·`law_has_future` 가
    /// `flag_on` 거짓 단어 표기를 하위 단위(항·호·목)와 조 단위 모두에서 거짓으로 본다.
    #[test]
    fn issue_19_future_false_spelling_words_are_not_volatile() {
        for word in ["no", "off", "null", "none", "false", "0"] {
            let law = json!({
                "articles": [{"code": 1000, "future": word, "paras": [
                    {"no": 1, "future": word, "items": [
                        {"no": 1, "future": word, "subs": [
                            {"no": 1, "future": word}
                        ]}
                    ]}
                ]}]
            });
            assert!(
                !law_has_future(&law),
                "future: {word:?} 법령은 volatile 이 아니어야 함"
            );
            let hit = json!({"no": 1, "future": word});
            assert!(!unit_future(&hit), "unit_future({word:?})");
        }
        let true_law = json!({"articles": [{"code": 1000, "paras": [
            {"no": 1, "items": [{"no": 1, "subs": [{"no": 1, "future": "no"}, {"no": 2, "future": "yes"}]}]}
        ]}]});
        assert!(law_has_future(&true_law), "참 표기 future 는 volatile");
    }
}
