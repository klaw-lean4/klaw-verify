//! 파이썬 값 다루기: dict.get, 참거짓, 글자 단위 자르기, 공백 split.

use klaw_xml::py::{decimal_value, is_space};
use num_bigint::BigInt;
use serde_json::{Map, Value};

pub type Obj = Map<String, Value>;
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
    v.as_str().ok_or_else(|| format!("TypeError: expected str, got {v}"))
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
