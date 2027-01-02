//! 파이썬 `re` 의미를 맞춘 정규식 포장.
//!
//! - `\s` 는 `str.isspace()`(U+001C~U+001F 포함), `\d` 는 `str.isdecimal()` 의 글자 집합으로 바꾼다.
//!   집합은 klaw-xml 의 파이썬 표로 판정해 시작할 때 한 번 만든다.
//! - MULTILINE 없는 `$` 는 "끝 또는 끝의 줄바꿈 바로 앞"이다. 줄바꿈으로 끝나는 글에만 `(?=\n?\z)` 판을 쓰고,
//!   그 밖에는 `\z` 판(앞보기 없음 → regex 엔진)을 쓴다.
//! - `re.match` 는 `\A(?:…)`, `re.fullmatch` 는 `\A(?:…)\z` 로 감싼다.
//! - 앞보기·뒤보기가 있는 식은 fancy-regex 가 되짚기로 돈다(파이썬과 같은 되짚기 순서).
//!   없는 식은 regex 크레이트의 leftmost-first 로 돌고, 이는 되짚기 엔진의 결과(잡힘 묶음 포함)와 같다.

use fancy_regex::{Captures, Regex, RegexBuilder};
use klaw_xml::py::{is_decimal, is_space};
use std::sync::OnceLock;

fn ranges(pred: fn(char) -> bool) -> String {
    let mut out = String::new();
    let mut start: Option<char> = None;
    let mut prev = '\0';
    let push = |out: &mut String, a: char, b: char| {
        out.push(a);
        if b != a {
            out.push('-');
            out.push(b);
        }
    };
    for u in 0u32..=0x10FFFF {
        let Some(c) = char::from_u32(u) else { continue };
        if pred(c) {
            match start {
                Some(_) if prev as u32 + 1 == u => {}
                Some(s) => {
                    push(&mut out, s, prev);
                    start = Some(c);
                }
                None => start = Some(c),
            }
            prev = c;
        }
    }
    if let Some(s) = start {
        push(&mut out, s, prev);
    }
    out
}

fn space_body() -> &'static str {
    static S: OnceLock<String> = OnceLock::new();
    // 클래스 안에 날글자로 넣는다. 공백 글자 가운데 정규식 메타 문자는 없다.
    S.get_or_init(|| ranges(is_space))
}

fn decimal_body() -> &'static str {
    static S: OnceLock<String> = OnceLock::new();
    S.get_or_init(|| ranges(is_decimal))
}

/// 파이썬 패턴 → Rust 패턴. `dollar` 는 `$` 자리에 넣을 식.
fn translate(p: &str, dollar: &str) -> String {
    let mut out = String::new();
    let cs: Vec<char> = p.chars().collect();
    let mut i = 0;
    let mut in_class = false;
    while i < cs.len() {
        let c = cs[i];
        if c == '\\' && i + 1 < cs.len() {
            let n = cs[i + 1];
            match n {
                's' => {
                    if in_class {
                        out.push_str(space_body());
                    } else {
                        out.push('[');
                        out.push_str(space_body());
                        out.push(']');
                    }
                }
                'd' => {
                    if in_class {
                        out.push_str(decimal_body());
                    } else {
                        out.push('[');
                        out.push_str(decimal_body());
                        out.push(']');
                    }
                }
                _ => {
                    out.push('\\');
                    out.push(n);
                }
            }
            i += 2;
            continue;
        }
        if in_class {
            if c == ']' {
                in_class = false;
            }
            out.push(c);
        } else if c == '[' {
            in_class = true;
            out.push(c);
            // `[^` 와 맨 앞 `]` 는 이 모듈의 식에 없다
        } else if c == '$' {
            out.push_str(dollar);
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

pub struct PyRe {
    plain: Regex,
    nl: Option<Regex>,
}

/// 역추적 상한(#910). 다른 크레이트처럼 유한으로 둔다. 넘으면 fancy-regex 가 오류를 내고
/// 부르는 쪽이 멈춘다(조용히 다른 값으로 접지 않는다).
const BACKTRACK_LIMIT: usize = 10_000_000;

fn build(p: &str) -> Regex {
    RegexBuilder::new(p)
        .backtrack_limit(BACKTRACK_LIMIT)
        .build()
        .unwrap_or_else(|e| panic!("bad regex {p:?}: {e}"))
}

impl PyRe {
    fn mk(p: &str, wrap: fn(&str) -> String) -> PyRe {
        let plain = build(&wrap(&translate(p, r"\z")));
        let nl = if p.contains('$') {
            Some(build(&wrap(&translate(p, r"(?=\n?\z)"))))
        } else {
            None
        };
        PyRe { plain, nl }
    }
    /// `re.compile(p)` 의 search·finditer·sub 용
    pub fn new(p: &str) -> PyRe {
        PyRe::mk(p, |s| s.to_string())
    }
    /// `re.match`
    pub fn anchored(p: &str) -> PyRe {
        PyRe::mk(p, |s| format!(r"\A(?:{s})"))
    }
    /// `re.fullmatch`
    pub fn full(p: &str) -> PyRe {
        PyRe::mk(p, |s| format!(r"\A(?:{s})\z"))
    }
    fn pick(&self, h: &str) -> &Regex {
        match &self.nl {
            Some(r) if h.ends_with('\n') => r,
            _ => &self.plain,
        }
    }
    pub fn is_match(&self, h: &str) -> bool {
        self.pick(h).is_match(h).expect("regex")
    }
    /// 줄바꿈 꼬리 판(`(?=\n?\z)`)을 고르지 않고 `\z` 판으로만 본다 (#910).
    /// 끝의 `$` 를 줄바꿈 직전에 맞추려면 부르는 쪽이 끝 줄바꿈 하나를 떼고 이 판을 쓴다.
    pub fn is_match_plain(&self, h: &str) -> bool {
        self.plain.is_match(h).expect("regex")
    }
    pub fn captures<'h>(&self, h: &'h str) -> Option<Captures<'h, str>> {
        self.pick(h).captures(h).expect("regex")
    }
    /// finditer (빈 일치가 없는 식에만 쓴다)
    pub fn captures_all<'h>(&self, h: &'h str) -> Vec<Captures<'h, str>> {
        self.pick(h)
            .captures_iter(h)
            .map(|c| c.expect("regex"))
            .collect()
    }
    pub fn count(&self, h: &str) -> usize {
        self.pick(h).find_iter(h).count()
    }
    /// `re.sub(p, f, h)` (빈 일치가 없는 식에만 쓴다)
    pub fn sub_with(&self, h: &str, mut f: impl FnMut(&Captures<'_, str>) -> String) -> String {
        let mut out = String::new();
        let mut last = 0;
        for c in self.pick(h).captures_iter(h) {
            let c = c.expect("regex");
            let m = c.get(0).unwrap();
            out.push_str(&h[last..m.start()]);
            out.push_str(&f(&c));
            last = m.end();
        }
        out.push_str(&h[last..]);
        out
    }
    /// `re.sub(p, rep, h)` (rep 에 묶음 참조 없음). 잡힘 묶음이 필요 없으므로 find_iter(DFA)로 돈다.
    pub fn sub(&self, h: &str, rep: &str) -> String {
        let mut out = String::new();
        let mut last = 0;
        for m in self.pick(h).find_iter(h) {
            let m = m.expect("regex");
            out.push_str(&h[last..m.start()]);
            out.push_str(rep);
            last = m.end();
        }
        if last == 0 && out.is_empty() {
            return h.to_string();
        }
        out.push_str(&h[last..]);
        out
    }
}
