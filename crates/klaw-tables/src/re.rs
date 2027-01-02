//! 파이썬 re 의 꼴 가운데 regex 크레이트에 없는 것(한 글자 부정 뒤보기·앞보기)을 손으로 옮긴다.
//!
//! `(?<![\d,.])X` 는 "X 가 p 에서 맞고 p 앞 글자가 집합 밖" 이다. 뒤보기가 X 의 모든 갈래 맨 앞에 같은 꼴로
//! 붙어 있으면, p 에서 뒤보기가 실패하면 p 에서 시작하는 어떤 일치도 없다. 그래서 regex 가 찾은
//! 가장 왼쪽 시작 p 의 뒤보기를 확인하고, 실패하면 p 다음 글자부터 다시 찾는다. p 에서 맞으면
//! regex 의 leftmost-first 일치가 파이썬 백트래킹이 고르는 일치와 같다.
//! 패턴은 파이썬 문법(`\s`, `\d`)으로 쓰고 `py::pyre` 로 파이썬 유니코드 표 클래스로 바꾼다.

use crate::py::{char_at, char_before, next_boundary, pyre};
use regex::{Captures, Regex};

pub fn rx(p: &str) -> Regex {
    Regex::new(&pyre(p)).unwrap_or_else(|e| panic!("정규식 {p}: {e}"))
}

pub struct Lb {
    pub re: Regex,
    /// 일치 시작 앞 글자가 이 집합이면 거부 (`(?<![...])`)
    deny_before: Option<fn(char) -> bool>,
    /// 일치 끝 다음 글자가 이 집합이면 거부 (`(?![...])`), 일치 끝이 시작마다 하나로 정해질 때만 쓴다
    deny_after: Option<fn(char) -> bool>,
    /// 일치 끝 다음 글자가 이 집합이어야 함 (`(?=...)`)
    need_after: Option<fn(char) -> bool>,
}

impl Lb {
    pub fn new(p: &str) -> Lb {
        Lb {
            re: rx(p),
            deny_before: None,
            deny_after: None,
            need_after: None,
        }
    }
    pub fn not_after(mut self, f: fn(char) -> bool) -> Lb {
        self.deny_before = Some(f);
        self
    }
    pub fn not_followed(mut self, f: fn(char) -> bool) -> Lb {
        self.deny_after = Some(f);
        self
    }
    pub fn followed(mut self, f: fn(char) -> bool) -> Lb {
        self.need_after = Some(f);
        self
    }
    fn ok(&self, t: &str, s: usize, e: usize) -> bool {
        if let Some(f) = self.deny_before {
            if char_before(t, s).map_or(false, f) {
                return false;
            }
        }
        if let Some(f) = self.deny_after {
            if char_at(t, e).map_or(false, f) {
                return false;
            }
        }
        if let Some(f) = self.need_after {
            if !char_at(t, e).map_or(false, f) {
                return false;
            }
        }
        true
    }
    /// `pattern.search(t, pos)` (pos 는 바이트)
    pub fn search_at<'t>(&self, t: &'t str, mut pos: usize) -> Option<Captures<'t>> {
        while pos <= t.len() {
            let c = self.re.captures_at(t, pos)?;
            let m = c.get(0).unwrap();
            if self.ok(t, m.start(), m.end()) {
                return Some(c);
            }
            if m.start() >= t.len() {
                return None;
            }
            pos = next_boundary(t, m.start());
        }
        None
    }
    pub fn search<'t>(&self, t: &'t str) -> Option<Captures<'t>> {
        self.search_at(t, 0)
    }
    /// `pattern.finditer(t)` (빈 일치가 없는 패턴만)
    pub fn finditer<'t>(&self, t: &'t str) -> Vec<Captures<'t>> {
        let mut out = Vec::new();
        let mut pos = 0;
        while let Some(c) = self.search_at(t, pos) {
            let m = c.get(0).unwrap();
            assert!(m.end() > m.start(), "빈 일치");
            pos = m.end();
            out.push(c);
        }
        out
    }
    /// `pattern.sub(f, t)`
    pub fn sub(&self, t: &str, f: impl Fn(&Captures) -> String) -> String {
        let mut out = String::with_capacity(t.len());
        let mut last = 0;
        for c in self.finditer(t) {
            let m = c.get(0).unwrap();
            out.push_str(&t[last..m.start()]);
            out.push_str(&f(&c));
            last = m.end();
        }
        out.push_str(&t[last..]);
        out
    }
}

/// `re.sub(p, f, t)` (뒤보기 없는 패턴, 빈 일치 없음)
pub fn sub(re: &Regex, t: &str, f: impl Fn(&Captures) -> String) -> String {
    re.replace_all(t, |c: &Captures| f(c)).into_owned()
}
