//! 워크스페이스 공용 정규화 토큰 소스 해시 헬퍼 (#38).
//! `//` 줄 주석, 중첩 `/* */` 블록 주석, 비유의미 공백(CRLF/LF 포함), `#[cfg(test)]` 꼬리를 제거해
//! 의미 토큰 기준으로만 해시한다.

use std::fs;
use std::path::Path;

#[allow(dead_code)]
pub fn hash_str(s: &str, prefix: &str) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x1000_0000_01b3_1991;
    for b in s.as_bytes() {
        h1 ^= u64::from(*b);
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 ^= u64::from(*b).rotate_left(17);
        h2 = h2.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    format!("{prefix}_{h1:016x}{h2:016x}")
}

pub fn hash_files(base: &Path, files: &[&str], prefix: &str) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x1000_0000_01b3_1991;
    for rel in files {
        let p = base.join(rel);
        println!("cargo:rerun-if-changed={}", p.display());
        let src = fs::read_to_string(&p).unwrap_or_default();
        let norm = strip_rust_for_hash(&src);
        for b in rel.as_bytes() {
            h1 ^= u64::from(*b);
            h1 = h1.wrapping_mul(0x0100_0000_01b3);
            h2 ^= u64::from(*b);
            h2 = h2.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
        h1 ^= 0u64;
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        for b in norm.as_bytes() {
            h1 ^= u64::from(*b);
            h1 = h1.wrapping_mul(0x0100_0000_01b3);
            h2 ^= u64::from(*b).rotate_left(17);
            h2 = h2.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
    }
    format!("{prefix}_{h1:016x}{h2:016x}")
}

pub fn strip_rust_for_hash(src: &str) -> String {
    let code = src.split_once("#[cfg(test)]").map(|(a, _)| a).unwrap_or(src);
    let bytes = code.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut i = 0usize;
    let mut prev_ws = false;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
                let b = bytes[i];
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&code[start..i]);
            prev_ws = false;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            prev_ws = true;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1i32;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            prev_ws = true;
            continue;
        }
        let ch = code[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            prev_ws = true;
        } else {
            let is_ident = |c: char| c.is_alphanumeric() || c == '_';
            if prev_ws && out.chars().last().is_some_and(is_ident) && is_ident(ch) {
                out.push(' ');
            }
            out.push(ch);
            prev_ws = false;
        }
        i += ch.len_utf8();
    }
    out
}
