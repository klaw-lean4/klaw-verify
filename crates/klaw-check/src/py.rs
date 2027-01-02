//! 파이썬 의미를 그대로 옮긴 도구: json.dumps(ensure_ascii=False) 출력, repr(str), 참거짓, 정수(조문 번호).
//!
//! 공백·숫자 판정(`str.isspace`, `\d` = isdecimal, `int()`)은 klaw-xml 의 `py` 모듈(파이썬이 만든 표)을 쓴다.

use crate::nonprint::NONPRINT;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt::Write as _;

pub use klaw_xml::py::{
    decimal_class, decimal_value, is_decimal, is_space, norm, prefix_chars, space_class, strip,
};

// ------------------------------------------------------------ 정수

/// 파이썬 int. 조문·항·호 번호는 원문 자릿수만큼 커질 수 있으므로 i64 를 넘으면 10진 문자열로 든다.
/// 생성자는 정규형(i64 에 들면 S, 앞자리 0 없음)을 만들며, 비정규 B 도 정규화해 순서·같음·해시·부호가 파이썬 int 와 같다.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Code {
    S(i64),
    B(Box<str>),
}

// 순서·같음·해시는 파생 구현을 쓰지 않는다. 파생 Ord 는 변형 순서(S < B)와
// B 문자열 사전순이라, 자릿수가 다른 큰 수(예: 2*10^19 와 10^20)나 음수 큰 수가
// 숫자 순서와 어긋나 범위 전개(`lo < c < hi`)에서 중간 조가 탈락한다 (#24).
// 정규형(부호, 앞자리 0 없는 자릿수)으로 숫자 비교를 직접 구현한다.
struct U64Dec {
    buf: [u8; 20],
    start: u8,
}

impl U64Dec {
    #[inline]
    fn new(mut n: u64) -> Self {
        let mut buf = [0u8; 20];
        let mut i = 20usize;
        loop {
            i -= 1;
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        Self {
            buf,
            start: i as u8,
        }
    }

    #[inline]
    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[self.start as usize..]).expect("ascii digits")
    }
}

enum NormDigits<'a> {
    Stack(U64Dec),
    Borrowed(&'a str),
}

impl std::ops::Deref for NormDigits<'_> {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        match self {
            NormDigits::Stack(d) => d.as_str(),
            NormDigits::Borrowed(s) => s,
        }
    }
}

impl Code {
    #[inline]
    fn normalized(&self) -> (bool, NormDigits<'_>) {
        match self {
            Code::S(v) => (*v < 0, NormDigits::Stack(U64Dec::new(v.unsigned_abs()))),
            Code::B(s) => {
                let (neg, rest) = match s.strip_prefix('-') {
                    Some(r) => (true, r),
                    None => (false, &**s),
                };
                if rest.is_empty() {
                    (neg, NormDigits::Borrowed(""))
                } else {
                    let digits = rest.trim_start_matches('0');
                    if digits.is_empty() {
                        (false, NormDigits::Borrowed("0"))
                    } else {
                        (neg, NormDigits::Borrowed(digits))
                    }
                }
            }
        }
    }
}

impl PartialEq for Code {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == std::cmp::Ordering::Equal
    }
}
impl Eq for Code {}
impl std::hash::Hash for Code {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let (neg, digits) = self.normalized();
        let digits: &str = &digits;
        (neg && digits != "0").hash(state);
        digits.hash(state);
    }
}
impl PartialOrd for Code {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Code {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        let (an, ad) = self.normalized();
        let (bn, bd) = other.normalized();
        let (ad, bd): (&str, &str) = (&ad, &bd);
        let sign = |neg: bool, d: &str| {
            if d == "0" {
                0
            } else if neg {
                -1
            } else {
                1
            }
        };
        match sign(an, ad).cmp(&sign(bn, bd)) {
            Ordering::Equal => {}
            o => return o,
        }
        if ad == "0" {
            return Ordering::Equal;
        }
        let mag = ad.len().cmp(&bd.len()).then_with(|| ad.cmp(bd));
        if an {
            mag.reverse()
        } else {
            mag
        }
    }
}

impl Code {
    pub const ZERO: Code = Code::S(0);

    /// 파이썬 참거짓 (0 이면 거짓; 비정규 `B("0")`·`B("-0")` 도 정규화 `Ord`/`Eq` 와 일치, 힙 할당 없음)
    #[inline]
    pub fn nz(&self) -> bool {
        match self {
            Code::S(v) => *v != 0,
            Code::B(_) => self.cmp(&Code::ZERO) != std::cmp::Ordering::Equal,
        }
    }

    /// 10진 문자열에서 정규형 Code 를 만든다 (i64::MIN 까지 S 로 유지).
    pub fn from_dec(s: &str) -> Code {
        let (neg, rest) = match s.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, s),
        };
        let body = rest.trim_start_matches('0');
        if body.is_empty() {
            return Code::S(0);
        }
        if neg && body == "9223372036854775808" {
            return Code::S(i64::MIN);
        }
        match body.parse::<i64>() {
            Ok(v) => Code::S(if neg { -v } else { v }),
            Err(_) => Code::B(format!("{}{}", if neg { "-" } else { "" }, body).into()),
        }
    }

    pub fn from_int(i: &klaw_xml::py::Int) -> Code {
        let mut s = String::new();
        i.write(&mut s);
        Code::from_dec(&s)
    }

    /// JSON 숫자 → 정수. 정수가 아닌 값(실수·문자열·참거짓)과 음수는 오류 (#766).
    /// 참거짓을 0/1 로 읽으면 `dst_art: true` 가 `제0조의1` 이 되고 `code: -1000` 이
    /// `제-1조` 로 표시되므로, 경계에서 명시 오류로 거부한다.
    pub fn from_value(v: &Value) -> Result<Code, String> {
        match v {
            Value::Number(n) => {
                let c = if let Some(i) = n.as_i64() {
                    Code::S(i)
                } else {
                    let s = n.to_string();
                    let digits = s.strip_prefix('-').unwrap_or(&s);
                    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                        Code::from_dec(&s)
                    } else {
                        return Err(format!("정수가 아닌 번호: {s}"));
                    }
                };
                if c.is_negative() {
                    return Err(format!("음수 번호: {c}"));
                }
                Ok(c)
            }
            Value::Bool(_) => Err(format!("참거짓은 번호가 아니다(정수를 써야 한다): {v}")),
            _ => Err(format!("정수가 아닌 번호: {v}")),
        }
    }

    /// 0 보다 작은가 (비정규 `B("-0")` 등은 0 이므로 거짓, 힙 할당 없음)
    #[inline]
    pub fn is_negative(&self) -> bool {
        match self {
            Code::S(v) => *v < 0,
            Code::B(_) => self.cmp(&Code::ZERO) == std::cmp::Ordering::Less,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Code::S(v) => Value::from(*v),
            Code::B(s) => serde_json::from_str(s).expect("big int"),
        }
    }

    /// `divmod(code, 1000)` (파이썬 내림 나눗셈). 큰 수는 음수가 아니라고 본다.
    pub fn divmod1000(&self) -> (String, i64) {
        match self {
            Code::S(v) => (v.div_euclid(1000).to_string(), v.rem_euclid(1000)),
            Code::B(s) => {
                assert!(!s.starts_with('-'), "음수 큰 번호");
                let (hi, lo) = s.split_at(s.len() - 3);
                (hi.to_string(), lo.parse().unwrap())
            }
        }
    }

    /// 1..=14 범위 등에서 쓰는 작은 값
    pub fn small(&self) -> Option<i64> {
        match self {
            Code::S(v) => Some(*v),
            _ => None,
        }
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Code::S(v) => write!(f, "{v}"),
            Code::B(s) => f.write_str(s),
        }
    }
}

/// `artnum(no, branch)`: 두 문자열은 정규식 `\d+` 가 잡은 것(또는 빈 문자열)이라 int() 가 늘 성공한다.
pub fn artnum(no: &str, branch: &str) -> Result<Code, String> {
    use klaw_xml::py::{isdigit, mul1000_add, py_int, Int};
    let n = if isdigit(no) {
        py_int(no)?
    } else {
        Int::Small(0)
    };
    let b = if isdigit(branch) {
        py_int(branch)?
    } else {
        Int::Small(0)
    };
    Ok(Code::from_int(&mul1000_add(&n, &b)))
}

pub fn artlabel(code: &Code) -> String {
    let (n, b) = code.divmod1000();
    if b != 0 {
        format!("제{n}조의{b}")
    } else {
        format!("제{n}조")
    }
}

pub fn itemlabel(code: &Code) -> String {
    let (n, b) = code.divmod1000();
    if b != 0 {
        format!("제{n}호의{b}")
    } else {
        format!("제{n}호")
    }
}

/// `int(s)` 의 값 (s 는 보통 `\d{1,2}` 처럼 짧은 10진 글자열).
/// 주문 항 번호처럼 자릿수 상한이 없는 입력이 섞여도 넘쳐 패닉하거나
/// 감긴 값으로 실제 번호와 비교되지 않게 포화시킨다 (#24).
pub fn small_int(s: &str) -> i64 {
    s.chars().fold(0i64, |acc, c| {
        acc.saturating_mul(10)
            .saturating_add(decimal_value(c).expect("decimal") as i64)
    })
}

/// `re.sub(r"\D", "", s)` (유니코드 십진 숫자는 ASCII `'0'..'9'` 로 정규화)
pub fn digits_only(s: &str) -> String {
    s.chars()
        .filter_map(|c| decimal_value(c).and_then(|d| char::from_digit(d, 10)))
        .collect()
}

/// 글자 수 (`len(str)`)
pub fn clen(s: &str) -> usize {
    s.chars().count()
}

/// 파이썬 정규식 원문의 `\s`, `\d` 를 파이썬과 같은 글자 클래스로 바꾼다. 원문에서 `\s`·`\d` 는 클래스 밖에만 쓴다.
pub fn pyre(pat: &str) -> String {
    let sp = format!("[{}]", space_class());
    let dc = format!("[{}]", decimal_class());
    let mut out = String::with_capacity(pat.len() * 2);
    let mut it = pat.chars().peekable();
    let mut in_class = false;
    while let Some(c) = it.next() {
        if c == '\\' {
            let n = it.next().expect("dangling backslash");
            match (n, in_class) {
                ('s', false) => out.push_str(&sp),
                ('d', false) => out.push_str(&dc),
                ('s' | 'd', true) => panic!("클래스 안의 \\s·\\d 는 지원하지 않는다: {pat}"),
                _ => {
                    out.push('\\');
                    out.push(n);
                }
            }
            continue;
        }
        if c == '[' && !in_class {
            in_class = true;
        } else if c == ']' && in_class {
            in_class = false;
        }
        out.push(c);
    }
    out
}

// ------------------------------------------------------------ 참거짓, str()

pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i != 0
            } else if let Some(f) = n.as_f64() {
                f != 0.0
            } else {
                true
            }
        }
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// f-string 의 `{v}` (str(v)). 문자열·정수·None·참거짓만.
/// 목록·객체처럼 str() 의 모양을 옮기지 않은 값은 패닉 대신 명시 오류로 돌려준다 (#766).
pub fn py_str(v: &Value) -> Result<String, String> {
    match v {
        Value::Null => Ok("None".into()),
        Value::Bool(true) => Ok("True".into()),
        Value::Bool(false) => Ok("False".into()),
        Value::Number(n) => Ok(n.to_string()),
        Value::String(s) => Ok(s.clone()),
        other => Err(format!(
            "문자열이어야 하는 칸의 값이 문자열이 아니다(str() 로 옮기지 않는 모양): {other}"
        )),
    }
}

// ------------------------------------------------------------ repr(str)

fn printable(c: char) -> bool {
    let u = c as u32;
    let i = NONPRINT.partition_point(|&(_, hi)| hi < u);
    !(i < NONPRINT.len() && NONPRINT[i].0 <= u)
}

/// 파이썬 `repr(str)`
pub fn py_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c if printable(c) => out.push(c),
            c => {
                let u = c as u32;
                if u <= 0xff {
                    let _ = write!(out, "\\x{u:02x}");
                } else if u <= 0xffff {
                    let _ = write!(out, "\\u{u:04x}");
                } else {
                    let _ = write!(out, "\\U{u:08x}");
                }
            }
        }
    }
    out.push(q);
    out
}

/// 파이썬 `repr(list_of_str)`
pub fn py_repr_list<'a>(xs: impl IntoIterator<Item = &'a String>) -> String {
    let v: Vec<String> = xs.into_iter().map(|s| py_repr(s)).collect();
    format!("[{}]", v.join(", "))
}

// ------------------------------------------------------------ json.dumps(ensure_ascii=False)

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
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `json.dumps(v, ensure_ascii=False)` 와 같은 바이트(구분자 ", " 와 ": ").
/// 숫자는 받은 글자 그대로 쓴다(arbitrary_precision): 파이썬이 쓴 입력이면 repr 과 같다.
pub fn dumps(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => {
            let _ = write!(out, "{n}");
        }
        Value::String(s) => json_str(out, s),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dumps(out, x);
            }
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                json_str(out, k);
                out.push_str(": ");
                dumps(out, x);
            }
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repr_basic() {
        assert_eq!(py_repr("a'b"), "\"a'b\"");
        assert_eq!(py_repr("a'b\""), "'a\\'b\"'");
        assert_eq!(py_repr("x\u{3000}y\n"), "'x\\u3000y\\n'");
        assert_eq!(py_repr("가"), "'가'");
    }
    #[test]
    fn code_bigint_numeric_order() {
        // 양성 대조: 자릿수가 다른 큰 수도 숫자 순서 (범위 전개 중간 조 유지)
        let lo = Code::from_dec("10000000000000000000"); // 10^19
        let mid = Code::from_dec("20000000000000000000"); // 2*10^19
        let hi = Code::from_dec("100000000000000000000"); // 10^20
        assert!(lo < mid && mid < hi);
        assert_eq!(
            [&lo, &mid, &hi]
                .iter()
                .filter(|c| ***c > lo && ***c < hi)
                .count(),
            1
        );
        let mut v = vec![hi.clone(), lo.clone(), mid.clone()];
        v.sort();
        assert_eq!(v, vec![lo, mid, hi]);
        // 큰 수는 i64 경계 밖: 양수는 MAX 보다 크고 음수는 MIN 보다 작다
        assert!(Code::from_dec("9223372036854775808") > Code::S(i64::MAX));
        assert!(Code::from_dec("-9223372036854775809") < Code::S(i64::MIN));
        // 음성 대조: 음수 큰 수는 절댓값이 클수록 작다 (사전순이면 반대)
        assert!(Code::from_dec("-100000000000000000000") < Code::from_dec("-20000000000000000000"));
        assert!(Code::from_dec("-20000000000000000000") < Code::from_dec("-10000000000000000000"));
        // 같은 자릿수·작은 수는 기존 순서 유지
        assert!(Code::S(2) < Code::S(10) && Code::S(-1) < Code::S(0));
        assert!(Code::from_dec("10000000000000000001") > Code::from_dec("10000000000000000000"));
        // 같음·해시 일관성: 비정규형 B 도 같은 숫자와 같고 해시가 같다
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let h = |c: &Code| {
            let mut x = DefaultHasher::new();
            c.hash(&mut x);
            x.finish()
        };
        assert_eq!(Code::B("5".into()), Code::S(5));
        assert_eq!(h(&Code::B("5".into())), h(&Code::S(5)));
        assert_eq!(Code::B("-0".into()), Code::S(0));
        assert_eq!(h(&Code::B("-0".into())), h(&Code::S(0)));
        // 앞자리 0 정규화 대조 (#170 NB-1): 단일·다중 앞자리 0 양·음수 동등·해시·순서 및 불일치 음성 대조
        assert_eq!(Code::B("05".into()), Code::S(5));
        assert_eq!(h(&Code::B("05".into())), h(&Code::S(5)));
        assert_ne!(Code::B("05".into()), Code::S(6));
        assert_ne!(Code::B("-05".into()), Code::S(5));
        assert_eq!(Code::B("-005".into()), Code::S(-5));
        assert_eq!(h(&Code::B("-005".into())), h(&Code::S(-5)));
        assert_eq!(Code::B("00123".into()), Code::S(123));
        assert_eq!(h(&Code::B("00123".into())), h(&Code::S(123)));
        assert!(Code::B("99".into()) < Code::B("00123".into()));
        assert!(Code::B("00123".into()) < Code::B("200".into()));
        assert_eq!(Code::B("-00".into()), Code::S(0));
        assert_eq!(h(&Code::B("-00".into())), h(&Code::S(0)));
        assert_eq!(
            Code::B("0009223372036854775808".into()),
            Code::from_dec("9223372036854775808")
        );
        assert_eq!(
            h(&Code::B("0009223372036854775808".into())),
            h(&Code::from_dec("9223372036854775808"))
        );
        // 스택 10진 버퍼(U64Dec) 전 자릿수·i64 경계 동등·해시 대조 (#173 NB-1)
        for (sv, bs) in [
            (0i64, "000"),
            (9, "09"),
            (10, "010"),
            (1234567890, "01234567890"),
            (-1234567890, "-01234567890"),
            (i64::MAX, "009223372036854775807"),
            (i64::MIN, "-009223372036854775808"),
        ] {
            let lhs = Code::S(sv);
            let rhs = Code::B(bs.into());
            assert_eq!(lhs, rhs, "stack U64Dec eq mismatch: {sv} vs {bs}");
            assert_eq!(h(&lhs), h(&rhs), "stack U64Dec hash mismatch: {sv} vs {bs}");
        }
        // nz() / is_negative() 정규화 의미 통일 대조 (#170 NB-2, #173 NB-1/NB-2): cmp(&Code::ZERO) 기준
        for z in [
            Code::ZERO,
            Code::B("0".into()),
            Code::B("00".into()),
            Code::B("-0".into()),
            Code::B("-00".into()),
        ] {
            assert_eq!(z, Code::ZERO);
            assert_eq!(h(&z), h(&Code::ZERO));
            assert!(!z.nz(), "zero form must be falsy: {z:?}");
            assert!(!z.is_negative(), "zero form must not be negative: {z:?}");
        }
        // 자릿수가 전혀 없는 비정규 B("")·B("-")는 0형이 아니다 (#173 NB-2 음성 대조)
        let empty_b = Code::B("".into());
        let minus_b = Code::B("-".into());
        assert_ne!(empty_b, Code::ZERO);
        assert_ne!(minus_b, Code::ZERO);
        assert_ne!(empty_b, minus_b);
        assert!(empty_b.nz() && !empty_b.is_negative());
        assert!(minus_b.nz() && minus_b.is_negative());
        for pos in [
            Code::S(1),
            Code::S(i64::MAX),
            Code::B("05".into()),
            Code::from_dec("9223372036854775808"),
        ] {
            assert!(pos.nz(), "positive must be truthy: {pos:?}");
            assert!(!pos.is_negative(), "positive must not be negative: {pos:?}");
        }
        for neg in [
            Code::S(-1),
            Code::S(i64::MIN),
            Code::B("-05".into()),
            Code::from_dec("-9223372036854775809"),
        ] {
            assert!(neg.nz(), "negative must be truthy: {neg:?}");
            assert!(neg.is_negative(), "negative must be negative: {neg:?}");
        }
        // 쌍대 일관성 오라클: 정규형·비정규형 전 표본에서 Eq/Ord/Hash/nz/is_negative 모순 0건
        let samples = [
            Code::ZERO,
            Code::S(1),
            Code::S(-1),
            Code::S(5),
            Code::S(-5),
            Code::S(i64::MAX),
            Code::S(i64::MIN),
            Code::B("0".into()),
            Code::B("00".into()),
            Code::B("-0".into()),
            Code::B("-00".into()),
            Code::B("05".into()),
            Code::B("-005".into()),
            Code::B("".into()),
            Code::B("-".into()),
            Code::B("--5".into()),
            Code::B("+5".into()),
            Code::from_dec("9223372036854775808"),
            Code::from_dec("-9223372036854775809"),
        ];
        for a in &samples {
            assert_eq!(
                a.nz(),
                a.cmp(&Code::ZERO) != std::cmp::Ordering::Equal,
                "nz oracle: {a:?}"
            );
            assert_eq!(
                a.is_negative(),
                a.cmp(&Code::ZERO) == std::cmp::Ordering::Less,
                "is_negative oracle: {a:?}"
            );
            for b in &samples {
                assert_eq!(
                    a == b,
                    a.cmp(b) == std::cmp::Ordering::Equal,
                    "eq oracle: {a:?} vs {b:?}"
                );
                if a == b {
                    assert_eq!(h(a), h(b), "hash oracle: {a:?} vs {b:?}");
                }
                for c in &samples {
                    if a.cmp(b) != std::cmp::Ordering::Greater
                        && b.cmp(c) != std::cmp::Ordering::Greater
                    {
                        assert!(
                            a.cmp(c) != std::cmp::Ordering::Greater,
                            "transitivity: {a:?}, {b:?}, {c:?}"
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn code_div() {
        assert_eq!(artlabel(&Code::S(3002)), "제3조의2");
        assert_eq!(
            artlabel(&Code::from_dec("123456789012345678901234")),
            "제123456789012345678901조의234"
        );
        assert_eq!(Code::from_dec("-9223372036854775808"), Code::S(i64::MIN));
    }
}
