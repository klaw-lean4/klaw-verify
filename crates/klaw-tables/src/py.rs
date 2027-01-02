//! 파이썬 str·re 의미를 옮긴 작은 도구들 (klaw-xml/src/py.rs 에서 필요한 것만 복사하고 더함).
//!
//! 파이썬 `\s`, `\d`, `\b`, `str.strip()`, `str.split()` 은 유니코드 기준이고 Rust 표준·regex 의
//! 판정과 몇 글자가 다르다(U+001C~U+001F 는 파이썬에서 공백, 파이썬 단어 글자는 isalnum 기준).
//! 그래서 파이썬이 만든 표(`pytables.rs`)로 판정하고, 정규식에도 그 표로 만든 클래스를 넣는다.

use crate::pytables::{DECIMAL, SPACE, WORD};

fn in_ranges(c: char, rs: &[(u32, u32)]) -> bool {
    let u = c as u32;
    let i = rs.partition_point(|&(_, hi)| hi < u);
    i < rs.len() && rs[i].0 <= u
}

/// `str.isspace()` 한 글자 (정규식 `\s`).
pub fn is_space(c: char) -> bool {
    if c.is_ascii() {
        return matches!(
            c,
            '\t' | '\n' | '\x0b' | '\x0c' | '\r' | '\x1c'..='\x1f' | ' '
        );
    }
    in_ranges(c, SPACE)
}

/// `str.isdecimal()` 한 글자 (정규식 `\d`) 와 그 값.
pub fn decimal_value(c: char) -> Option<u32> {
    if c.is_ascii_digit() {
        return Some(c as u32 - '0' as u32);
    }
    let u = c as u32;
    let i = DECIMAL.partition_point(|&(_, hi, _)| hi < u);
    if i < DECIMAL.len() {
        let (lo, _hi, v) = DECIMAL[i];
        if lo <= u {
            return Some(v + (u - lo));
        }
    }
    None
}

pub fn is_decimal(c: char) -> bool {
    decimal_value(c).is_some()
}

/// 정규식 단어 글자 (`\w`, `\b`): isalnum() 또는 '_'.
pub fn is_word(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || c == '_';
    }
    in_ranges(c, WORD)
}

/// `str.strip()` (인자 없음).
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `str.split()` (인자 없음).
pub fn split_ws(s: &str) -> impl Iterator<Item = &str> {
    s.split(is_space).filter(|t| !t.is_empty())
}

fn class_body(rs: &[(u32, u32)]) -> String {
    let mut out = String::new();
    for &(lo, hi) in rs {
        if lo == hi {
            out.push_str(&format!("\\x{{{:X}}}", lo));
        } else {
            out.push_str(&format!("\\x{{{:X}}}-\\x{{{:X}}}", lo, hi));
        }
    }
    out
}

/// 파이썬 `\s` 클래스 본문 (`[...]` 안에 넣는다).
pub fn space_class() -> String {
    class_body(SPACE)
}

/// 파이썬 `\d` 클래스 본문.
pub fn decimal_class() -> String {
    let rs: Vec<(u32, u32)> = DECIMAL.iter().map(|&(lo, hi, _)| (lo, hi)).collect();
    class_body(&rs)
}

/// 파이썬 문법으로 쓴 패턴의 `\s`, `\d` 를 파이썬 표 클래스로 바꾼다.
/// 클래스 안(`[\d,.]`)이면 본문만, 밖이면 `[...]` 로 감싼다. 다른 이스케이프는 그대로 둔다.
pub fn pyre(p: &str) -> String {
    let (s, d) = (space_class(), decimal_class());
    let mut out = String::with_capacity(p.len() * 4);
    let mut in_class = false;
    let mut it = p.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\\' => {
                let n = it.next().expect("패턴 끝의 \\");
                let body = match n {
                    's' => Some(&s),
                    'd' => Some(&d),
                    _ => None,
                };
                match body {
                    Some(b) if in_class => out.push_str(b),
                    Some(b) => {
                        out.push('[');
                        out.push_str(b);
                        out.push(']');
                    }
                    None => {
                        out.push('\\');
                        out.push(n);
                    }
                }
            }
            '[' if !in_class => {
                in_class = true;
                out.push('[');
                // '[^]' 나 '[]' 처럼 첫 글자 ']' 는 쓰지 않는다
                if it.peek() == Some(&'^') {
                    out.push(it.next().unwrap());
                }
            }
            ']' if in_class => {
                in_class = false;
                out.push(']');
            }
            _ => out.push(c),
        }
    }
    out
}

/// `s[:n]` (글자 단위).
pub fn prefix_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// 바이트 위치 b 앞의 글자 (없으면 None).
pub fn char_before(s: &str, b: usize) -> Option<char> {
    s[..b].chars().next_back()
}

/// 바이트 위치 b 의 글자 (없으면 None).
pub fn char_at(s: &str, b: usize) -> Option<char> {
    s[b..].chars().next()
}

/// 바이트 위치 b 다음 글자 경계.
pub fn next_boundary(s: &str, b: usize) -> usize {
    b + s[b..].chars().next().map(|c| c.len_utf8()).unwrap_or(1)
}

/// 파이썬 int() 의 10진 문자열 변환 한도 (sys.get_int_max_str_digits 기본값).
pub const INT_MAX_STR_DIGITS: usize = 4300;
