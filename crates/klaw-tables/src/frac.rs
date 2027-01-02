//! 파이썬 `fractions.Fraction` 과 int 의 필요한 부분. 파이썬 int 는 크기 제한이 없으므로 BigInt 를 쓴다.

use crate::py::{decimal_value, INT_MAX_STR_DIGITS};
use num_bigint::{BigInt, Sign};
use num_integer::Integer;
type BigRational = num_rational::Ratio<BigInt>;
use num_traits::{One, Signed, ToPrimitive, Zero};

pub type Q = BigRational;

/// 파이썬에서 ValueError 가 날 자리. 메시지는 진단용이다.
#[derive(Debug, Clone)]
pub struct ValueError(pub String);

pub fn int(v: i64) -> BigInt {
    BigInt::from(v)
}

pub fn q_int(v: BigInt) -> Q {
    Q::from_integer(v)
}

/// 유니코드 10진 숫자열 → 정수 (`int(s)`; s 는 비어 있지 않은 isdecimal 문자열).
pub fn dec_int(s: &str) -> Result<BigInt, ValueError> {
    let mut digits = Vec::with_capacity(s.len());
    for c in s.chars() {
        match decimal_value(c) {
            Some(v) => digits.push(b'0' + v as u8),
            None => return Err(ValueError(format!("int({s:?})"))),
        }
    }
    if digits.is_empty() {
        return Err(ValueError("int('')".into()));
    }
    if digits.len() > INT_MAX_STR_DIGITS {
        return Err(ValueError(
            "Exceeds the limit (4300) for integer string conversion".into(),
        ));
    }
    Ok(BigInt::parse_bytes(&digits, 10).unwrap())
}

/// `Fraction(s)` 중 이 파이프라인에 들어오는 꼴: 부호·공백·지수·밑줄·'/' 없는 `\d*(\.\d*)?` (앞에 `\d` 또는 `.\d`).
/// 다른 글자가 있으면 파이썬처럼 ValueError. 음수 금액(`-1.5`)은 이 단계의 입력 꼴이 아니다(구간은 0 이상의 금액이다).
pub fn fraction_str(s: &str) -> Result<Q, ValueError> {
    let err = || ValueError(format!("Invalid literal for Fraction: {s:?}"));
    let (num, dec) = match s.find('.') {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    };
    let ok_digits = |t: &str| t.chars().all(|c| decimal_value(c).is_some());
    if !ok_digits(num) || !dec.map_or(true, ok_digits) {
        return Err(err());
    }
    // (?=\d|\.\d)
    if num.is_empty() && dec.map_or(true, |d| d.is_empty()) {
        return Err(err());
    }
    let mut n = if num.is_empty() {
        BigInt::zero()
    } else {
        dec_int(num)?
    };
    let mut den = BigInt::one();
    if let Some(d) = dec {
        if !d.is_empty() {
            let scale = num_traits::pow(BigInt::from(10), d.chars().count());
            n = n * &scale + dec_int(d)?;
            den = scale;
        }
    }
    Ok(Q::new(n, den))
}

/// `str(Fraction)`: 'n' 또는 'n/d'.
pub fn q_str(q: &Q) -> String {
    if q.denom().is_one() {
        q.numer().to_string()
    } else {
        format!("{}/{}", q.numer(), q.denom())
    }
}

/// `float(Fraction)` = `n / d` (파이썬 int 나눗셈, 올바른 반올림).
///
/// 파이썬 `float(Fraction)` 은 `|x| > 1.8e308` 에서 `OverflowError` 다. 여기서는 그 자리를 `None` 으로
/// 돌려준다. 예전에는 `inf` 를 돌려주어 `fmt`·`fmt_g` 출력이 침묵으로 `inf` 가 됐다 (#822).
pub fn q_f64(q: &Q) -> Option<f64> {
    let (n, d) = (q.numer(), q.denom());
    let lim = BigInt::from(1u64 << 53);
    if n.abs() <= lim && d <= &lim {
        let v = n.to_f64()? / d.to_f64()?;
        return v.is_finite().then_some(v);
    }
    let neg = n.sign() == Sign::Minus;
    let a = n.abs();
    let b = d.clone();
    // 몫이 55~56 비트가 되게 민다
    let shift: i64 = 55 - (a.bits() as i64 - b.bits() as i64);
    let (num, den) = if shift >= 0 {
        (a << shift as usize, b)
    } else {
        (a, b << (-shift) as usize)
    };
    let (mut qq, r) = num.div_rem(&den);
    let sticky = !r.is_zero();
    // qq 를 53 비트로 반올림 (짝수로)
    let extra = qq.bits() as i64 - 53;
    let mut e = -shift;
    if extra > 0 {
        let mask = (BigInt::one() << extra as usize) - 1u32;
        let low = &qq & &mask;
        qq >>= extra as usize;
        e += extra;
        let half = BigInt::one() << (extra as usize - 1);
        let up = low > half || (low == half && (sticky || qq.is_odd()));
        if up {
            qq += 1u32;
        }
    }
    let m = qq.to_f64()?;
    let v = m * 2f64.powi(e as i32);
    if !v.is_finite() {
        return None;
    }
    Some(if neg { -v } else { v })
}

/// 정수에 천 단위 쉼표 (`f"{n:,}"`).
pub fn commas(n: &BigInt) -> String {
    let s = n.abs().to_string();
    let mut out = String::new();
    let b = s.as_bytes();
    for (i, c) in b.iter().enumerate() {
        if i > 0 && (b.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(*c as char);
    }
    if n.is_negative() {
        format!("-{out}")
    } else {
        out
    }
}

/// `f"{x:,.2f}"`.
pub fn f64_commas_2f(x: f64) -> String {
    let s = format!("{:.2}", x.abs());
    let (ip, fp) = s.split_once('.').unwrap();
    let mut out = String::new();
    let b = ip.as_bytes();
    for (i, c) in b.iter().enumerate() {
        if i > 0 && (b.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(*c as char);
    }
    let sign = if x.is_sign_negative() { "-" } else { "" };
    format!("{sign}{out}.{fp}")
}

/// `f"{x:g}"` (정밀도 6).
pub fn f64_g(x: f64) -> String {
    if x == 0.0 {
        return if x.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    if !x.is_finite() {
        return if x.is_nan() {
            "nan".into()
        } else if x > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        };
    }
    let s = format!("{:.5e}", x.abs());
    let (mant, exp) = s.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let digits: String = mant.chars().filter(|c| *c != '.').collect(); // 6자리
    let sign = if x < 0.0 { "-" } else { "" };
    if (-4..6).contains(&exp) {
        let body = if exp >= 0 {
            let k = (exp + 1) as usize;
            format!("{}.{}", &digits[..k], &digits[k..])
        } else {
            format!("0.{}{}", "0".repeat((-exp - 1) as usize), digits)
        };
        let body = if body.contains('.') {
            body.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            body
        };
        format!("{sign}{body}")
    } else {
        let m = format!("{}.{}", &digits[..1], &digits[1..]);
        let m = m.trim_end_matches('0').trim_end_matches('.').to_string();
        let es = if exp < 0 {
            format!("-{:02}", -exp)
        } else {
            format!("+{:02}", exp)
        };
        format!("{sign}{m}e{es}")
    }
}
