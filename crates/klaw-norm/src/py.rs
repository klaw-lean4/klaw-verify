//! 파이썬 의미를 맞추는 도구: 공백·십진 숫자 판정, 정규식 글자 묶음, `json.dumps(ensure_ascii=False)` 직렬화, 참거짓.
use crate::pytables::{PY_DEC_ZERO, PY_SPACE};
use num_bigint::BigInt;
use serde_json::Value;
use std::fmt::Write as _;

/// `str.isspace()`
pub fn is_space(c: char) -> bool {
    PY_SPACE.binary_search(&(c as u32)).is_ok()
}

/// 십진 숫자(`str.isdecimal()`, 파이썬 정규식 `\d`)의 값
pub fn dec_value(c: char) -> Option<u32> {
    let cp = c as u32;
    let i = match PY_DEC_ZERO.binary_search(&cp) {
        Ok(i) => i,
        Err(0) => return None,
        Err(i) => i - 1,
    };
    let d = cp - PY_DEC_ZERO[i];
    if d < 10 {
        Some(d)
    } else {
        None
    }
}

fn class_char(out: &mut String, cp: u32) {
    let _ = write!(out, "\\x{{{:X}}}", cp);
}

/// 파이썬 `\s` 와 같은 글자 묶음의 안쪽(대괄호 없이)
pub fn space_class_body() -> String {
    let mut s = String::new();
    let mut i = 0;
    while i < PY_SPACE.len() {
        let lo = PY_SPACE[i];
        let mut hi = lo;
        while i + 1 < PY_SPACE.len() && PY_SPACE[i + 1] == hi + 1 {
            i += 1;
            hi = PY_SPACE[i];
        }
        class_char(&mut s, lo);
        if hi != lo {
            s.push('-');
            class_char(&mut s, hi);
        }
        i += 1;
    }
    s
}

/// 파이썬 `\d` 와 같은 글자 묶음의 안쪽(대괄호 없이)
pub fn dec_class_body() -> String {
    let mut s = String::new();
    for &z in PY_DEC_ZERO {
        class_char(&mut s, z);
        s.push('-');
        class_char(&mut s, z + 9);
    }
    s
}

/// 정규식 원문에서 `\s`, `\d` 를 파이썬 판정 묶음으로 바꾼다. 대괄호 안(`[\d,.]`)에서는 묶음 안쪽만 넣는다.
/// 원문에 다른 역슬래시 표기는 `\.`, `\(`, `\)` 만 쓴다고 가정한다.
pub fn pyre(src: &str) -> regex::Regex {
    let sp = space_class_body();
    let dg = dec_class_body();
    let mut out = String::new();
    let mut in_class = false;
    let mut it = src.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' => {
                let n = it.next().expect("끝의 역슬래시");
                match n {
                    's' => {
                        if in_class {
                            out.push_str(&sp)
                        } else {
                            out.push('[');
                            out.push_str(&sp);
                            out.push(']')
                        }
                    }
                    'd' => {
                        if in_class {
                            out.push_str(&dg)
                        } else {
                            out.push('[');
                            out.push_str(&dg);
                            out.push(']')
                        }
                    }
                    _ => {
                        out.push('\\');
                        out.push(n);
                    }
                }
            }
            '[' if !in_class => {
                in_class = true;
                out.push(c);
            }
            ']' if in_class => {
                in_class = false;
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    regex::Regex::new(&out).unwrap_or_else(|e| panic!("정규식 {src}: {e}"))
}

/// `"".join(s.split())`
pub fn strip_all_ws(s: &str) -> String {
    s.chars().filter(|&c| !is_space(c)).collect()
}

/// `s.strip()`
pub fn py_strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `int(s)` (s 는 십진 숫자만)
pub fn py_int(s: &str) -> BigInt {
    let digits: Vec<u8> = s
        .chars()
        .map(|c| dec_value(c).expect("십진 숫자") as u8)
        .collect();
    BigInt::from_radix_be(num_bigint::Sign::Plus, &digits, 10).unwrap_or_default()
}

/// 파이썬 참거짓 (`bool(x)`, 없는 키는 None)
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => {
            // 파이썬 float 로 읽은 값 기준: 1e-999 는 0.0 이라 거짓, 1e999 는 inf 라 참 (#758)
            let s = n.to_string();
            match s.parse::<f64>() {
                Ok(f) => f != 0.0,
                Err(_) => s.chars().any(|c| ('1'..='9').contains(&c)),
            }
        }
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

// ---------------------------------------------------------------- json.dumps(ensure_ascii=False)

pub fn dump_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn js(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    dump_str(&mut o, s);
    o
}

/// 파이썬 float repr
pub fn py_float(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    if f == 0.0 {
        return if f.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    let e = format!("{:e}", f); // 가장 짧은 왕복 숫자열: "-1.234e5"
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let neg = mant.starts_with('-');
    let digits: String = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut s = String::new();
    if neg {
        s.push('-');
    }
    if (-4..16).contains(&exp) {
        let point = exp + 1; // 소수점 앞 자릿수
        if point <= 0 {
            s.push_str("0.");
            for _ in 0..(-point) {
                s.push('0');
            }
            s.push_str(&digits);
        } else if (point as usize) >= digits.len() {
            s.push_str(&digits);
            for _ in 0..(point as usize - digits.len()) {
                s.push('0');
            }
            s.push_str(".0");
        } else {
            s.push_str(&digits[..point as usize]);
            s.push('.');
            s.push_str(&digits[point as usize..]);
        }
    } else {
        s.push_str(&digits[..1]);
        if digits.len() > 1 {
            s.push('.');
            s.push_str(&digits[1..]);
        }
        let _ = write!(s, "e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
    }
    s
}

/// 숫자 토큰의 유효숫자 개수: 지수부와 부호·소수점, 앞뒤 0 패딩을 제외한다 (#886).
fn significant_digits(s: &str) -> usize {
    let mant = s.split(['e', 'E']).next().unwrap_or(s);
    let ds: Vec<char> = mant.chars().filter(|c| c.is_ascii_digit()).collect();
    let start = ds.iter().position(|&c| c != '0');
    let end = ds.iter().rposition(|&c| c != '0');
    match (start, end) {
        (Some(a), Some(b)) => b - a + 1,
        _ => 0,
    }
}

pub fn dump_num(out: &mut String, n: &serde_json::Number) {
    let s = n.to_string();
    if s.contains(['.', 'e', 'E']) {
        let f: f64 = s.parse().unwrap();
        // f64 범위를 벗어나거나 유효숫자가 길면 원문 숫자를 그대로 낸다.
        // Infinity 같은 읽을 수 없는 JSON 이나 긴 소수의 침묵 절삭을 막는다 (#758, #886).
        let sig = significant_digits(&s);
        // 언더플로(0 이 아닌 토큰이 f64 에서 0.0)로 값이 변조되면 원문을 보존한다 (#886).
        if f.is_finite() && sig <= 17 && !(sig >= 1 && f == 0.0) {
            out.push_str(&py_float(f));
        } else {
            out.push_str(&s);
        }
    } else {
        out.push_str(&s);
    }
}

pub fn dump(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => dump_num(out, n),
        Value::String(s) => dump_str(out, s),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dump(out, x);
            }
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dump_str(out, k);
                out.push_str(": ");
                dump(out, x);
            }
            out.push('}');
        }
    }
}

pub fn dumps(v: &Value) -> String {
    let mut s = String::new();
    dump(&mut s, v);
    s
}

/// 키 순서를 지키는 객체 쓰개: 값은 이미 직렬화한 문자열
pub struct Obj(String, bool);
impl Obj {
    pub fn new() -> Self {
        Obj(String::from("{"), false)
    }
    pub fn raw(mut self, k: &str, v: &str) -> Self {
        if self.1 {
            self.0.push_str(", ");
        }
        self.1 = true;
        dump_str(&mut self.0, k);
        self.0.push_str(": ");
        self.0.push_str(v);
        self
    }
    pub fn s(self, k: &str, v: &str) -> Self {
        let j = js(v);
        self.raw(k, &j)
    }
    pub fn b(self, k: &str, v: bool) -> Self {
        self.raw(k, if v { "true" } else { "false" })
    }
    pub fn n<T: std::fmt::Display>(self, k: &str, v: T) -> Self {
        let j = v.to_string();
        self.raw(k, &j)
    }
    pub fn end(mut self) -> String {
        self.0.push('}');
        self.0
    }
}

/// 직렬화한 값들의 배열
pub fn arr<I: IntoIterator<Item = S>, S: AsRef<str>>(it: I) -> String {
    let mut s = String::from("[");
    for (i, x) in it.into_iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str(x.as_ref());
    }
    s.push(']');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn floats() {
        assert_eq!(py_float(1e16), "1e+16");
        assert_eq!(py_float(1.5), "1.5");
        assert_eq!(py_float(1e-5), "1e-05");
        assert_eq!(py_float(0.0001), "0.0001");
        assert_eq!(py_float(123456789012345.0), "123456789012345.0");
        assert_eq!(py_float(2.5e-7), "2.5e-07");
    }
    #[test]
    fn number_serialization_ignores_zero_padding_and_exponent_digits() {
        let d = |tok: &str| dumps(&serde_json::from_str::<Value>(tok).unwrap());
        assert_eq!(d("1.000000000000000000"), "1.0");
        assert_eq!(d("1.00000000000000e100"), "1e+100");
        assert_eq!(d("0.000000000000000001"), "1e-18");
        assert_eq!(d("1.2345678901234567890"), "1.2345678901234567890");
        // 파이썬 json 왕복과 동일하게 유효숫자 17자리까지는 f64 repr, 18자리 이상과 비유한 범위는 원문 보존
        assert_eq!(d("12345678901234567.0"), "1.2345678901234568e+16");
        assert_eq!(d("123456789012345678.0"), "123456789012345678.0");
        assert_eq!(d("1e400"), "1e+400");
        // f64 언더플로로 0.0 이 되는 0 아닌 토큰은 원문 보존 (#886)
        assert_eq!(d("1e-400"), "1e-400");
        assert_eq!(d("-1e-400"), "-1e-400");
        assert_eq!(
            d(&format!("0.{}1", "0".repeat(330))),
            format!("0.{}1", "0".repeat(330))
        );
        assert_eq!(d("0.0"), "0.0");
        assert_eq!(significant_digits("1.2300e5"), 3);
        assert_eq!(significant_digits("0.000"), 0);
    }
    #[test]
    fn digits() {
        assert_eq!(dec_value('7'), Some(7));
        assert_eq!(dec_value('٣'), Some(3));
        assert_eq!(dec_value('a'), None);
        assert_eq!(dec_value('①'), None);
        assert!(is_space('\u{1c}'));
        assert!(!is_space('\u{180e}'));
    }
}
