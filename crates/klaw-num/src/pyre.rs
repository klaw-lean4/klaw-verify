//! 파이썬 `re` 의미를 fancy-regex 위에 옮긴 얇은 층.
//!
//! - 패턴은 파이썬 원문을 그대로 받아 옮긴다(`tr`). `\s`·`\d` 는 파이썬 판정(`str.isspace`, `isdecimal`)의 표로,
//!   MULTILINE 없는 `$` 는 "끝 또는 끝의 줄바꿈 바로 앞"(`(?=\n?\z)`)으로, 문자 클래스 안의 `[` 는 글자로 바꾼다.
//! - 위치는 바이트 단위다. 파이썬의 글자 단위 위치가 결과에 나가는 곳만 따로 바꾼다(`char_idx`).
//! - `re.match(s, pos)` 는 `&s[pos..]` 에 `^(?:…)` 를 건다. 뒤보기가 없는 패턴에만 쓴다(뒤보기는 pos 앞을 봐야 하므로).

use fancy_regex::{Regex, RegexBuilder};
use klaw_xml::py::{decimal_class, is_space, space_class};
use std::sync::OnceLock;

fn classes() -> &'static (String, String) {
    static C: OnceLock<(String, String)> = OnceLock::new();
    C.get_or_init(|| (space_class(), decimal_class()))
}

/// 파이썬 정규식 → fancy-regex 정규식.
pub fn tr(p: &str) -> String {
    let (sp, dc) = classes();
    let cs: Vec<char> = p.chars().collect();
    let mut out = String::with_capacity(p.len() * 2);
    let mut in_class = false;
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c == '\\' && i + 1 < cs.len() {
            let n = cs[i + 1];
            i += 2;
            match (n, in_class) {
                ('s', false) => out.push_str(&format!("[{}]", sp)),
                ('S', false) => out.push_str(&format!("[^{}]", sp)),
                ('d', false) => out.push_str(&format!("[{}]", dc)),
                ('D', false) => out.push_str(&format!("[^{}]", dc)),
                ('s', true) => out.push_str(sp),
                ('d', true) => out.push_str(dc),
                ('S', true) | ('D', true) | ('w', _) | ('W', _) | ('b', _) | ('B', _) => {
                    panic!("옮기지 않은 이스케이프 \\{} : {}", n, p)
                }
                ('"', _) => out.push('"'),
                _ => {
                    out.push('\\');
                    out.push(n);
                }
            }
            continue;
        }
        if in_class {
            match c {
                ']' => {
                    in_class = false;
                    out.push(']');
                }
                '[' => out.push_str("\\["),
                '&' | '~' | '-' if i + 1 < cs.len() && cs[i + 1] == c => {
                    out.push('\\');
                    out.push(c);
                }
                _ => out.push(c),
            }
            i += 1;
            continue;
        }
        match c {
            '[' => {
                in_class = true;
                out.push('[');
                i += 1;
                if i < cs.len() && cs[i] == '^' {
                    out.push('^');
                    i += 1;
                }
                // 파이썬: 클래스 첫 글자의 ']' 는 글자다
                if i < cs.len() && cs[i] == ']' {
                    out.push_str("\\]");
                    i += 1;
                }
                continue;
            }
            '$' => out.push_str("(?=\\n?\\z)"),
            _ => out.push(c),
        }
        i += 1;
    }
    out
}

/// 역추적 상한. 예전에는 `usize::MAX` 라 병적인 입력에서 사실상 끝나지 않았다(#817).
/// 넘으면 fancy-regex 가 오류를 내고 부르는 쪽이 멈춘다(조용히 다른 값으로 접지 않는다).
const BACKTRACK_LIMIT: usize = 10_000_000;

fn build(p: &str) -> Regex {
    RegexBuilder::new(p)
        .backtrack_limit(BACKTRACK_LIMIT)
        .build()
        .unwrap_or_else(|e| panic!("정규식 {}: {}", p, e))
}

/// 잡힌 그룹들. 위치는 원문(`text`) 기준 바이트.
#[derive(Clone, Debug)]
pub struct Caps<'t> {
    pub text: &'t str,
    pub pos: Vec<Option<(usize, usize)>>,
}

impl<'t> Caps<'t> {
    pub fn g(&self, i: usize) -> Option<&'t str> {
        self.pos
            .get(i)
            .copied()
            .flatten()
            .map(|(a, b)| &self.text[a..b])
    }
    /// 그룹이 없으면 "" (파이썬 findall 의 빈 그룹, `m.group(i) or ""`).
    pub fn gs(&self, i: usize) -> &'t str {
        self.g(i).unwrap_or("")
    }
    pub fn s(&self, i: usize) -> usize {
        self.pos[i].unwrap().0
    }
    pub fn e(&self, i: usize) -> usize {
        self.pos[i].unwrap().1
    }
    pub fn start(&self) -> usize {
        self.s(0)
    }
    pub fn end(&self) -> usize {
        self.e(0)
    }
    pub fn all(&self) -> &'t str {
        self.g(0).unwrap()
    }
}

pub struct Re {
    pub src: String,
    r: Regex,
    anch: OnceLock<Regex>,
    full: OnceLock<Regex>,
    names: Vec<Option<String>>,
}

impl Re {
    pub fn new(py: &str) -> Re {
        let t = tr(py);
        let r = build(&t);
        let names = r
            .capture_names()
            .map(|n| n.map(|s| s.to_string()))
            .collect();
        Re {
            src: t,
            r,
            anch: OnceLock::new(),
            full: OnceLock::new(),
            names,
        }
    }
    pub fn idx(&self, name: &str) -> usize {
        self.names
            .iter()
            .position(|n| n.as_deref() == Some(name))
            .expect("그룹 이름")
    }
    fn caps<'t>(c: fancy_regex::Captures<'t, str>, text: &'t str, base: usize) -> Caps<'t> {
        let pos = (0..c.len())
            .map(|i| c.get(i).map(|m| (m.start() + base, m.end() + base)))
            .collect();
        Caps { text, pos }
    }
    /// `re.search`
    pub fn search<'t>(&self, s: &'t str) -> Option<Caps<'t>> {
        self.r.captures(s).unwrap().map(|c| Self::caps(c, s, 0))
    }
    pub fn is_search(&self, s: &str) -> bool {
        self.r.is_match(s).unwrap()
    }
    /// `re.match(s, pos)` (뒤보기 없는 패턴만)
    pub fn match_at<'t>(&self, s: &'t str, pos: usize) -> Option<Caps<'t>> {
        let a = self
            .anch
            .get_or_init(|| build(&format!("^(?:{})", self.src)));
        a.captures(&s[pos..])
            .unwrap()
            .map(|c| Self::caps(c, s, pos))
    }
    pub fn is_match(&self, s: &str) -> bool {
        self.match_at(s, 0).is_some()
    }
    /// `re.fullmatch`
    pub fn fullmatch<'t>(&self, s: &'t str) -> Option<Caps<'t>> {
        let a = self
            .full
            .get_or_init(|| build(&format!("^(?:{})\\z", self.src)));
        a.captures(s).unwrap().map(|c| Self::caps(c, s, 0))
    }
    pub fn is_full(&self, s: &str) -> bool {
        self.fullmatch(s).is_some()
    }
    /// `re.finditer`
    pub fn finditer<'t>(&self, s: &'t str) -> Vec<Caps<'t>> {
        self.r
            .captures_iter(s)
            .map(|c| Self::caps(c.unwrap(), s, 0))
            .collect()
    }
    /// 일치 (시작, 끝) 만
    pub fn spans(&self, s: &str) -> Vec<(usize, usize)> {
        self.r
            .find_iter(s)
            .map(|m| {
                let m = m.unwrap();
                (m.start(), m.end())
            })
            .collect()
    }
    /// `re.sub(p, lit, s)`: 바꿀 글은 글자 그대로(역참조 없음)
    pub fn sub(&self, s: &str, lit: &str) -> String {
        let sp = self.spans(s);
        if sp.is_empty() {
            return s.to_string();
        }
        let mut out = String::with_capacity(s.len());
        let mut last = 0;
        for (a, b) in sp {
            out.push_str(&s[last..a]);
            out.push_str(lit);
            last = b;
        }
        out.push_str(&s[last..]);
        out
    }
    /// `re.sub(p, lit, s, count=1)`
    pub fn sub1(&self, s: &str, lit: &str) -> String {
        match self.r.find(s).unwrap() {
            Some(m) => format!("{}{}{}", &s[..m.start()], lit, &s[m.end()..]),
            None => s.to_string(),
        }
    }
    /// `re.split` (잡는 그룹 없는 패턴, 폭 있는 일치만)
    pub fn split<'t>(&self, s: &'t str) -> Vec<&'t str> {
        let mut out = Vec::new();
        let mut last = 0;
        for (a, b) in self.spans(s) {
            debug_assert!(b > a);
            out.push(&s[last..a]);
            last = b;
        }
        out.push(&s[last..]);
        out
    }
    pub fn count(&self, s: &str) -> usize {
        // #817: find_iter 는 오류 항목(역추백 상한 초과)을 내고 그 자리에서 멈추지 않을 수 있으므로
        // 성공한 일치만, 첫 오류 앞까지만 센다.
        self.r.find_iter(s).take_while(|m| m.is_ok()).count()
    }
}

#[macro_export]
macro_rules! re {
    ($name:ident, $p:expr) => {
        pub fn $name() -> &'static $crate::pyre::Re {
            static R: std::sync::OnceLock<$crate::pyre::Re> = std::sync::OnceLock::new();
            R.get_or_init(|| $crate::pyre::Re::new(&$p))
        }
    };
}

// ------------------------------------------------------------ 파이썬 str 도구

/// `str.strip()`
pub fn strip(s: &str) -> &str {
    s.trim_matches(is_space)
}
pub fn rstrip(s: &str) -> &str {
    s.trim_end_matches(is_space)
}
/// `str.split()` (인자 없음)
pub fn split_ws(s: &str) -> Vec<&str> {
    s.split(is_space).filter(|x| !x.is_empty()).collect()
}
/// `re.sub(r"\s+", "", s)`
pub fn rm_ws(s: &str) -> String {
    s.chars().filter(|&c| !is_space(c)).collect()
}
/// `re.sub(r"\s+", " ", s)`
pub fn ws1(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut sp = false;
    for c in s.chars() {
        if is_space(c) {
            if !sp {
                out.push(' ');
            }
            sp = true;
        } else {
            out.push(c);
            sp = false;
        }
    }
    out
}
pub fn nchars(s: &str) -> usize {
    s.chars().count()
}
/// 바이트 위치 b 에서 글자 n 개 앞(0 에서 멈춤) = 파이썬 `max(0, i - n)`
pub fn back(s: &str, b: usize, n: usize) -> usize {
    let mut p = b;
    for _ in 0..n {
        if p == 0 {
            break;
        }
        p -= 1;
        while !s.is_char_boundary(p) {
            p -= 1;
        }
    }
    p
}
/// 바이트 위치 b 에서 글자 n 개 뒤(끝에서 멈춤) = 파이썬 `s[i:i+n]` 의 끝
pub fn fwd(s: &str, b: usize, n: usize) -> usize {
    let mut p = b;
    for _ in 0..n {
        if p >= s.len() {
            break;
        }
        p += 1;
        while p < s.len() && !s.is_char_boundary(p) {
            p += 1;
        }
    }
    p
}
/// `s[:n]` (글자)
pub fn head(s: &str, n: usize) -> &str {
    &s[..fwd(s, 0, n)]
}
/// `s[-n:]` (글자)
pub fn tail(s: &str, n: usize) -> &str {
    &s[back(s, s.len(), n)..]
}
/// 바이트 위치 → 글자 위치
pub fn char_idx(s: &str, b: usize) -> usize {
    s[..b].chars().count()
}
/// 글자 위치 → 바이트 위치 (넘치면 끝)
pub fn byte_idx(s: &str, c: usize) -> usize {
    fwd(s, 0, c)
}
/// 파이썬 슬라이스 `s[a:b]` (바이트 위치, a > b 면 "")
pub fn sl(s: &str, a: usize, b: usize) -> &str {
    if a >= b {
        ""
    } else {
        &s[a..b]
    }
}

/// 10진 숫자열(유니코드 Nd) → i64. 숫자가 아닌 글자·빈 문자열·i64 밖 번호는 `None`.
///
/// #817: 예전에는 숫자가 아닌 글자를 건너뛰고(`1a2`→12, `-5`→5, `""`→0) 넘침을 `i64::MAX` 로
/// 포화시켜 서로 다른 거대 번호가 같은 값이 됐다. 이제 읽지 못한 번호는 `None` 이고, 부르는 쪽이
/// 표현할 수 없는 위치로 표시한다.
pub fn int_sat(s: &str) -> Option<i64> {
    if s.is_empty() {
        return None;
    }
    let mut v: i64 = 0;
    for c in s.chars() {
        let d = klaw_xml::py::decimal_value(c)?;
        v = v.checked_mul(10)?.checked_add(d as i64)?;
    }
    Some(v)
}

/// `(?<!C)BODY` / `(?<=C)BODY` 꼴(C 는 글자 하나짜리 클래스, BODY 에 둘러보기 없음)을 선형으로 찾는다.
/// fancy-regex 는 이 꼴을 통째로 역추적해서, `AMT = SEG(\s*SEG)*` 처럼 겹친 반복이 개정 날짜 목록
/// ('1994.12.23, 1994.12.31, …')을 만나면 지수 시간이 든다(파이썬 re 도 같다).
/// 여기서는 자리마다 뒤보기를 손으로 보고 BODY 를 그 자리에 고정해 regex 크레이트(선형, 왼쪽 우선 = 역추적과 같은 그룹)로 맞춘다.
pub struct LbRe {
    neg: bool,
    class: regex::Regex,
    body: regex::Regex,
}

impl LbRe {
    pub fn new(class_py: &str, neg: bool, body_py: &str) -> LbRe {
        let c = tr(class_py);
        let b = tr(body_py);
        LbRe {
            neg,
            class: regex::Regex::new(&format!("^(?:{})$", c)).unwrap(),
            // #910: 자리마다 `^(?:BODY)` 로 맞추면 맞지 않을 때마다 접미사 전체를 다시 훑어 이차가 된다.
            // 앞에 고정하지 않은 검색으로 다음 후보 자리를 한 번에 찾고, 그 자리에서만 뒤보기를 본다.
            body: regex::Regex::new(&format!("(?:{})", b))
                .unwrap_or_else(|e| panic!("{}: {}", b, e)),
        }
    }
    fn lb_ok(&self, s: &str, p: usize) -> bool {
        let hit = match s[..p].chars().next_back() {
            None => false,
            Some(c) => self.class.is_match(c.encode_utf8(&mut [0; 4])),
        };
        hit != self.neg
    }
    fn caps_at<'t>(&self, c: regex::Captures<'t>, s: &'t str, base: usize) -> Caps<'t> {
        let pos = (0..c.len())
            .map(|i| c.get(i).map(|m| (m.start() + base, m.end() + base)))
            .collect();
        Caps { text: s, pos }
    }
    /// `from` 이상에서 뒤보기를 통과할 수 있는 첫 자리. 뒤보기 판정은 바로 앞 글자만으로
    /// 정해지므로, 통과할 수 없는 자리는 일치 시작이 될 수 없어 건너뛰어도 결과가 같다.
    /// 긴 숫자열처럼 통과 불가 자리가 이어지면 한 글자씩 접미사를 다시 훑지 않는다.
    fn next_candidate(&self, s: &str, from: usize) -> Option<usize> {
        let mut q = from;
        loop {
            if q > s.len() {
                return None;
            }
            if self.lb_ok(s, q) {
                return Some(q);
            }
            if q >= s.len() {
                return None;
            }
            q = fwd(s, q, 1);
        }
    }
    pub fn finditer<'t>(&self, s: &'t str) -> Vec<Caps<'t>> {
        let mut out = Vec::new();
        let mut p = 0usize;
        while p <= s.len() {
            let Some(c) = self.body.captures(&s[p..]) else {
                break;
            };
            let m0 = c.get(0).unwrap();
            let start = p + m0.start();
            if self.lb_ok(s, start) {
                let caps = self.caps_at(c, s, p);
                let e = caps.end();
                out.push(caps);
                // 빈 일치(e == start)는 한 글자 전진해야 같은 자리를 다시 내지 않는다.
                // p 가 아니라 start 기준이다: 검색이 건너뛴 자리 뒤의 빈 일치도 마찬가지다.
                if e > start {
                    p = e;
                    continue;
                }
            }
            if start >= s.len() {
                break;
            }
            let Some(q) = self.next_candidate(s, fwd(s, start, 1)) else {
                break;
            };
            p = q;
        }
        out
    }
    pub fn search<'t>(&self, s: &'t str) -> Option<Caps<'t>> {
        let mut p = 0usize;
        while p <= s.len() {
            let c = self.body.captures(&s[p..])?;
            let start = p + c.get(0).unwrap().start();
            if self.lb_ok(s, start) {
                return Some(self.caps_at(c, s, p));
            }
            if start >= s.len() {
                return None;
            }
            p = self.next_candidate(s, fwd(s, start, 1))?;
        }
        None
    }
}
