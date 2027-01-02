//! 파이썬이 쓰는 JSON 바이트 꼴.
//!
//! - `Orjson`: `orjson.dumps(obj)` (빈칸 없는 구분자). orjson 이 있으면 `_dumps_bytes_line`·`_dumps_line` 이 이 꼴.
//! - `Std`: `json.dumps(obj, ensure_ascii=False)` (구분자 `, `·`: `). orjson 이 없을 때(`python3 -I`)의 sem·샤드 꼴이고,
//!   `dump_jsonl`(typing.jsonl, penalty_targets.jsonl)과 `penalty_targets` 의 `json.dumps(c)` 는 늘 이 꼴.
//! - `indent1`: `json.dump(rep, indent=1, ensure_ascii=False)` (coverage.json).
//!
//! 글 이스케이프는 셋 다 같다: `"`·`\`·제어 문자(< 0x20)만, `\b\f\n\r\t` 는 짧은 꼴, 나머지는 `\u00xx`(소문자).
//! serde_json 의 이스케이프가 이와 같다.

use serde::Serialize;
use serde_json::ser::{Formatter, PrettyFormatter, Serializer};
use serde_json::Value;
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Orjson,
    Std,
}

struct StdFmt;

impl Formatter for StdFmt {
    fn begin_array_value<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            w.write_all(b", ")
        }
    }
    fn begin_object_key<W: ?Sized + io::Write>(
        &mut self,
        w: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            w.write_all(b", ")
        }
    }
    fn begin_object_value<W: ?Sized + io::Write>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }
}

/// 값 하나를 꼴에 맞춰 덧붙인다(줄바꿈 없음).
pub fn write(buf: &mut Vec<u8>, v: &Value, style: Style) {
    match style {
        Style::Orjson => serde_json::to_writer(&mut *buf, v).expect("json"),
        Style::Std => {
            let mut ser = Serializer::with_formatter(&mut *buf, StdFmt);
            v.serialize(&mut ser).expect("json");
        }
    }
}

/// `_dumps_bytes_line(obj)` / `json.dumps(obj, ensure_ascii=False) + "\n"`
pub fn line(v: &Value, style: Style) -> Vec<u8> {
    let mut b = Vec::with_capacity(256);
    write(&mut b, v, style);
    b.push(b'\n');
    b
}

/// `json.dumps(v, ensure_ascii=False)` 글
pub fn std_string(v: &Value) -> String {
    let mut b = Vec::new();
    write(&mut b, v, Style::Std);
    String::from_utf8(b).expect("utf8")
}

fn sort_value(v: &Value) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.iter().map(sort_value).collect()),
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let mut out = serde_json::Map::with_capacity(m.len());
            for k in keys {
                out.insert(k.clone(), sort_value(&m[k]));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `json.dumps(v, sort_keys=True, ensure_ascii=False)` 바이트
pub fn sorted_std_bytes(v: &Value) -> Vec<u8> {
    let sv = sort_value(v);
    let mut b = Vec::new();
    write(&mut b, &sv, Style::Std);
    b
}

/// `json.dump(v, f, ensure_ascii=False, indent=1)` (끝 줄바꿈 없음)
pub fn indent1(v: &Value) -> Vec<u8> {
    let mut b = Vec::new();
    let mut ser = Serializer::with_formatter(&mut b, PrettyFormatter::with_indent(b" "));
    v.serialize(&mut ser).expect("json");
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn styles() {
        let v = json!({"a": [1, "가\n\u{1c}\"", {}], "b": [], "c": {"d": null, "e": true}});
        assert_eq!(
            String::from_utf8(line(&v, Style::Orjson)).unwrap(),
            "{\"a\":[1,\"가\\n\\u001c\\\"\",{}],\"b\":[],\"c\":{\"d\":null,\"e\":true}}\n"
        );
        assert_eq!(
            std_string(&v),
            "{\"a\": [1, \"가\\n\\u001c\\\"\", {}], \"b\": [], \"c\": {\"d\": null, \"e\": true}}"
        );
        assert_eq!(
            String::from_utf8(indent1(&json!({"a": [1, 2], "b": {}, "c": []}))).unwrap(),
            "{\n \"a\": [\n  1,\n  2\n ],\n \"b\": {},\n \"c\": []\n}"
        );
    }
}
