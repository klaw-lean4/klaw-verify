//! 파이썬 `json.dumps(obj, ensure_ascii=False)` 와 바이트까지 같은 JSON 쓰기.
//! 객체는 키 순서(파이썬 dict 삽입 순서)를 그대로 지킨다. 정수는 크기 제한이 없다.

use num_bigint::BigInt;

#[derive(Clone, Debug, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    Int(BigInt),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    pub fn i(v: i64) -> J {
        J::Int(BigInt::from(v))
    }
    pub fn s(v: &str) -> J {
        J::Str(v.to_string())
    }
    pub fn obj(kv: Vec<(&str, J)>) -> J {
        J::Obj(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }
    pub fn opt_s(v: Option<&str>) -> J {
        v.map(J::s).unwrap_or(J::Null)
    }
    pub fn dump(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s
    }
    pub fn write(&self, out: &mut String) {
        match self {
            J::Null => out.push_str("null"),
            J::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            J::Int(v) => out.push_str(&v.to_string()),
            J::Str(s) => json_str(out, s),
            J::Arr(xs) => {
                out.push('[');
                for (k, x) in xs.iter().enumerate() {
                    if k > 0 {
                        out.push_str(", ");
                    }
                    x.write(out);
                }
                out.push(']');
            }
            J::Obj(kv) => {
                out.push('{');
                for (k, (key, x)) in kv.iter().enumerate() {
                    if k > 0 {
                        out.push_str(", ");
                    }
                    json_str(out, key);
                    out.push_str(": ");
                    x.write(out);
                }
                out.push('}');
            }
        }
    }
}

/// 파이썬 json 의 문자열 이스케이프 (ensure_ascii=False): `"` `\` `\n` `\r` `\t` `\b` `\f`, 그 밖의 0x20 미만은 `\u00XX`.
pub fn json_str(out: &mut String, s: &str) {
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
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// serde_json 값 → J (입력 인자용). #754: 실수처럼 값 꼴이 아닌 수는 멈추지 않고 오류로 돌려준다.
pub fn from_serde(v: &serde_json::Value) -> Result<J, String> {
    use serde_json::Value as V;
    Ok(match v {
        V::Null => J::Null,
        V::Bool(b) => J::Bool(*b),
        V::Number(n) => {
            // arbitrary_precision: 원문 숫자열 그대로
            let t = n.to_string();
            match t.parse::<BigInt>() {
                Ok(b) => J::Int(b),
                Err(_) => return Err(format!("정수가 아닌 수: {}", t)),
            }
        }
        V::String(s) => J::Str(s.clone()),
        V::Array(xs) => J::Arr(xs.iter().map(from_serde).collect::<Result<_, _>>()?),
        V::Object(m) => J::Obj(
            m.iter()
                .map(|(k, v)| Ok((k.clone(), from_serde(v)?)))
                .collect::<Result<_, String>>()?,
        ),
    })
}
