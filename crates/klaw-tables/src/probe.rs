//! `klaw-tables probe`: 함수 하나씩 파이썬과 견주는 시험 입구 (compare.py --probe 가 쓴다).
//! 한 줄에 {"f": 이름, "a": [인자...]} 를 받아 결과 JSON 한 줄을 낸다. ValueError 는 "ValueError".
//!
//! 줄 단위 규약 (#765): 모르는 함수, 깨진 JSON·빈 줄, 인자 누락·타입 오류, 계산 중 패닉은
//! 프로세스를 죽이지 않고 그 줄만 `"ValueError"` 로 돌려준다. 다음 줄은 그대로 처리한다.
//! `probe` 뒤의 여분 인자는 받지 않고, 인자 배열의 여분 원소와 객체의 여분 칸도 무시하지 않는다 (#822).
//! 표준 입력이 UTF-8 이 아니거나 표준 출력 쓰기·flush 가 실패하면 2 로 끝난다 (#822).

use crate::frac::{q_int, Q};
use crate::json::J;
use crate::{kmirror, ktax};
use num_bigint::BigInt;
use serde_json::Value;
use std::io::{BufRead, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};

const VE: &str = "ValueError";
const USAGE: &str =
    "쓰임: klaw-tables probe   (표준 입력: 한 줄에 {\"f\": 이름, \"a\": [인자...]})";

fn sarg<'a>(a: &'a [Value], k: usize) -> Option<&'a str> {
    a.get(k)?.as_str()
}

fn big(v: &Value) -> Option<BigInt> {
    match v {
        Value::String(t) => t.parse().ok(),
        Value::Number(n) => n.to_string().parse().ok(),
        _ => None,
    }
}

/// 한 줄의 결과. `None` 은 규약 위반(모르는 함수·인자 누락·타입 오류)이라 `"ValueError"` 로 낸다.
fn one(f: &str, a: &[Value]) -> Option<J> {
    Some(match f {
        "krw" => ktax::krw(sarg(a, 0)?).map_or(J::s(VE), J::Int),
        "norm_formula" => J::Str(ktax::norm_formula(sarg(a, 0)?)),
        "parse_range" => match ktax::parse_range(sarg(a, 0)?) {
            Err(_) => J::s(VE),
            Ok(None) => J::Null,
            Ok(Some(r)) => J::Obj(vec![
                ("lo", J::Int(r.lo)),
                ("lo_kind", J::Str(r.lo_kind)),
                ("hi", r.hi.map_or(J::Null, J::Int)),
                ("hi_kind", J::Str(r.hi_kind)),
            ]),
        },
        "parse_formula" => match ktax::parse_formula(sarg(a, 0)?, sarg(a, 1)?, &big(a.get(2)?)?) {
            Err(_) => J::s(VE),
            Ok(Err(why)) => J::s(why),
            Ok(Ok((b, t, n, d))) => J::Arr(vec![J::Int(b), J::Int(t), J::Int(n), J::Int(d)]),
        },
        "read_table" => match ktax::read_table(sarg(a, 0)?) {
            Err(_) => J::s(VE),
            Ok(None) => J::Null,
            Ok(Some((h, rows, failed))) => {
                let faults = if !rows.is_empty() && !failed.iter().any(|f| f.row < 0) {
                    let n_data = rows.len() + failed.iter().filter(|f| f.row >= 0).count();
                    ktax::check(&rows, false, n_data)
                        .iter()
                        .map(|f| J::Arr(vec![J::s(f.kind), J::I(f.row as i64), J::s(&f.msg)]))
                        .collect()
                } else {
                    vec![]
                };
                J::Obj(vec![
                    ("header", J::Str(h)),
                    ("rows", J::Arr(rows.iter().map(ktax::row_json).collect())),
                    (
                        "failed",
                        J::Arr(
                            failed
                                .iter()
                                .map(|f| J::Arr(vec![J::I(f.row), J::s(&f.reason), J::s(&f.text)]))
                                .collect(),
                        ),
                    ),
                    ("faults", J::Arr(faults)),
                ])
            }
        },
        "lead" => J::Str(ktax::lead(sarg(a, 0)?)),
        "boxes" => J::Arr(ktax::boxes(sarg(a, 0)?).into_iter().map(J::s).collect()),
        "extract" => match kmirror::extract_numbers(1, 0, 0, 0, sarg(a, 0)?, true) {
            Err(_) => J::s(VE),
            Ok(ns) => J::Arr(
                ns.iter()
                    .map(|n| {
                        J::Arr(vec![
                            J::s(n.unit),
                            J::Arr(vec![
                                J::Int(n.val.numer().clone()),
                                J::Int(n.val.denom().clone()),
                            ]),
                            J::s(n.role),
                            J::s(&n.text),
                            J::I(n.ordinal as i64),
                            J::I(n.role_count as i64),
                        ])
                    })
                    .collect(),
            ),
        },
        "title_key" => J::Str(kmirror::title_key(&Some(sarg(a, 0)?.to_string()))),
        "context_key" => J::Str(kmirror::context_key(sarg(a, 0)?)),
        "fmt_tax" => {
            let (n, d) = (big(a.get(0)?)?, big(a.get(1)?)?);
            if d == BigInt::from(0) {
                return None; // 분모 0 은 파이썬 ZeroDivisionError 자리다 (예전에는 패닉)
            }
            J::Str(ktax::fmt(&Q::new(n, d)))
        }
        "fmt_g" => {
            let (n, d) = (big(a.get(0)?)?, big(a.get(1)?)?);
            if d == BigInt::from(0) {
                return None;
            }
            // 2진 부동소수로 표시할 수 없는 큰 비는 `inf` 가 아니라 규약대로 `"ValueError"` 다 (#822).
            let v = crate::frac::q_f64(&(Q::new(n, d) * q_int(BigInt::from(100))))?;
            J::Str(crate::frac::f64_g(v))
        }
        "normalize_form" => J::Str(crate::kequiv::normalize_form(sarg(a, 0)?)),
        _ => return None,
    })
}

fn eval_line(line: &str) -> J {
    let v: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("probe: JSON 이 아닌 줄을 건너뜁니다: {e}");
            return J::s(VE);
        }
    };
    // 객체의 여분 키를 무시하지 않는다(#822). 흔한 오타(`args` 대신 `a`)가 조용히 다른 결과를 내는 것을 막는다.
    if let Value::Object(o) = &v {
        if let Some(k) = o.keys().find(|k| *k != "f" && *k != "a") {
            eprintln!("probe: 모르는 칸입니다 ({k})");
            return J::s(VE);
        }
    } else {
        eprintln!("probe: 객체가 아닌 줄입니다");
        return J::s(VE);
    }
    let Some(f) = v.get("f").and_then(|x| x.as_str()) else {
        eprintln!("probe: \"f\" 가 없는 줄을 건너뜁니다");
        return J::s(VE);
    };
    let Some(a) = v.get("a").and_then(|x| x.as_array()) else {
        eprintln!("probe: \"a\" 가 없는 줄을 건너뜁니다 ({f})");
        return J::s(VE);
    };
    // 인자 배열의 여분 원소도 무시하지 않는다 (#822).
    match arity(f) {
        None => {
            eprintln!("probe: 모르는 함수입니다 ({f})");
            return J::s(VE);
        }
        Some(n) if a.len() != n => {
            eprintln!(
                "probe: 인자 수가 맞지 않습니다 (f={f}, {n}개여야 하는데 {}개)",
                a.len()
            );
            return J::s(VE);
        }
        Some(_) => {}
    }
    // 남은 패닉(예: 아주 큰 수 계산)도 그 줄만 실패로 돌린다.
    match catch_unwind(AssertUnwindSafe(|| one(f, a))) {
        Ok(Some(j)) => j,
        Ok(None) => {
            eprintln!("probe: 처리할 수 없는 줄입니다 (f={f}, 인자 {}개)", a.len());
            J::s(VE)
        }
        Err(_) => {
            eprintln!("probe: 계산 중 실패한 줄입니다 (f={f})");
            J::s(VE)
        }
    }
}

/// 함수별 인자 수. 모르는 함수는 `None` (#822).
fn arity(f: &str) -> Option<usize> {
    Some(match f {
        "krw" | "norm_formula" | "parse_range" | "read_table" | "lead" | "boxes" | "extract"
        | "title_key" | "context_key" | "normalize_form" => 1,
        "fmt_tax" | "fmt_g" => 2,
        "parse_formula" => 3,
        _ => return None,
    })
}

pub fn run(args: &[String]) {
    if !args.is_empty() {
        eprintln!(
            "klaw-tables: probe 는 인자를 받지 않습니다: {}",
            args.join(" ")
        );
        eprintln!("{USAGE}");
        std::process::exit(2);
    }
    // 줄 하나의 실패가 표준오류를 패닉 역추적으로 어지럽히지 않게 한다.
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let stdin = std::io::stdin();
    let mut out = std::io::BufWriter::new(std::io::stdout());
    let mut failed: Option<String> = None;
    for line in stdin.lock().lines() {
        let r = match line {
            Ok(l) => eval_line(&l),
            Err(e) => {
                failed = Some(format!("표준 입력을 읽지 못했습니다: {e}"));
                break;
            }
        };
        if let Err(e) = writeln!(out, "{}", r.dumps()) {
            failed = Some(format!("표준 출력에 쓰지 못했습니다: {e}"));
            break;
        }
    }
    // 마지막 flush 의 실패도 삼키지 않는다 (#822).
    if let Err(e) = out.flush() {
        if failed.is_none() {
            failed = Some(format!("표준 출력을 비우지 못했습니다: {e}"));
        }
    }
    std::panic::set_hook(prev);
    if let Some(m) = failed {
        eprintln!("probe: {m}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_rejects_missing_and_mistyped_arguments() {
        assert!(one("krw", &[]).is_none());
        assert!(one("krw", &[Value::from(5)]).is_none());
        assert!(one(
            "parse_formula",
            &[Value::from("x"), Value::from("y"), Value::from(1.5)]
        )
        .is_none());
        assert!(one("nope", &[]).is_none());
        assert!(one("fmt_tax", &[Value::from("1"), Value::from("0")]).is_none());
    }

    #[test]
    fn eval_line_returns_value_error_instead_of_panicking() {
        for body in [
            "",
            "not json",
            "{\"f\":\"krw\"}",
            "{\"f\":\"nope\",\"a\":[]}",
        ] {
            assert_eq!(eval_line(body).dumps(), "\"ValueError\"", "{body}");
        }
        assert_eq!(
            eval_line("{\"f\":\"norm_formula\",\"a\":[\"1+2\"]}").dumps(),
            "\"1+2\""
        );
    }
}
