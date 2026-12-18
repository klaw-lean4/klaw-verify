//! 샤드 레코드에서 값을 꺼내는 도구와 ksem_label.
use crate::py::{dumps, truthy};
use num_integer::Integer;
use serde_json::Value;

pub fn field<'a>(v: &'a Value, k: &str) -> &'a Value {
    v.get(k)
        .unwrap_or_else(|| panic!("레코드에 키 {k:?} 가 없다 (파이썬 KeyError)"))
}

pub fn as_str<'a>(v: &'a Value, what: &str) -> &'a str {
    v.as_str()
        .unwrap_or_else(|| panic!("{what} 가 문자열이 아니다: {v}"))
}

pub fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    as_str(field(v, k), k)
}

pub fn int_of(v: &Value, what: &str) -> i128 {
    // 참거짓을 정수 1/0 으로 접지 않는다. 타입 혼동이 같은 위치 건너뜀을 우회하지 않게 한다 (#886).
    match v {
        Value::Number(n) => n
            .to_string()
            .parse::<i128>()
            .unwrap_or_else(|_| panic!("{what} 가 정수가 아니다: {n}")),
        _ => panic!("{what} 가 정수가 아니다: {v}"),
    }
}

pub fn i(v: &Value, k: &str) -> i128 {
    int_of(field(v, k), k)
}

/// 호 없음: 키 누락과 null 을 모두 0 으로 본다 (파이썬 원본 계약, #886).
pub fn item_of(v: &Value) -> i128 {
    let item = match v.get("item") {
        None | Some(Value::Null) => 0,
        Some(it) => int_of(it, "item"),
    };
    assert!(item >= 0, "item 이 음수다: {item}");
    item
}

/// n.get(k, []) 의 문자열 목록
pub fn str_list(v: &Value, k: &str) -> Vec<String> {
    match v.get(k) {
        None => Vec::new(),
        Some(Value::Null) => panic!("{k} 가 null 이다 (목록이어야 한다)"),
        Some(Value::Array(a)) => a.iter().map(|x| as_str(x, k).to_string()).collect(),
        Some(x) => panic!("{k} 가 목록이 아니다: {x}"),
    }
}

/// json.dumps(n.get(k, default))
pub fn dumps_get(v: &Value, k: &str, default: &str) -> String {
    v.get(k).map(dumps).unwrap_or_else(|| default.to_string())
}

pub fn get_truthy(v: &Value, k: &str) -> bool {
    truthy(v.get(k))
}

/// ksem_label(r): r['art'], r.get('para'), r.get('item')
pub fn ksem_label(v: &Value) -> String {
    let art = i(v, "art");
    assert!(art >= 0, "art 가 음수다: {art}");
    // 키가 존재하면 거짓값이나 섹션 분기라도 정수 타입과 음수 여부를 검증한다 (#886).
    let para = v.get("para").map_or(0, |p| int_of(p, "para"));
    assert!(para >= 0, "para 가 음수다: {para}");
    let item = item_of(v);
    if art >= 100_000_000 {
        let k = art / 100_000_000;
        let sec = match k {
            1 => "주문",
            2 => "판결요지",
            3 => "결정요지",
            4 => "재결요지",
            5 => "회답",
            6 => "별표",
            7 => "서식",
            8 => "부록",
            _ => "",
        };
        if !sec.is_empty() {
            let n = art % 100_000_000;
            let mut out = if n != 0 {
                let (q, r) = n.div_mod_floor(&1000);
                if r != 0 {
                    format!("{sec} {q}의{r}")
                } else {
                    format!("{sec} {q}")
                }
            } else {
                sec.to_string()
            };
            if para > 0 {
                out.push_str(&format!(" 문단 {para}"));
            }
            return out;
        }
    }
    let (q, r) = art.div_mod_floor(&1000);
    let mut out = format!("제{q}조");
    if r != 0 {
        out.push_str(&format!("의{r}"));
    }
    if para > 0 {
        out.push_str(&format!(" 제{para}항"));
    }
    if item > 0 {
        let (q, r) = item.div_mod_floor(&1000);
        if r != 0 {
            out.push_str(&format!(" 제{q}호의{r}"));
        } else {
            out.push_str(&format!(" 제{q}호"));
        }
    }
    out
}

pub fn label_art(art: i128) -> String {
    assert!(art >= 0, "art 가 음수다: {art}");
    // 별표·서식 등 큰 조 코드는 ksem_label 과 같은 표기를 쓴다 (#758)
    if art >= 100_000_000 {
        let sec = match art / 100_000_000 {
            1 => "주문",
            2 => "판결요지",
            3 => "결정요지",
            4 => "재결요지",
            5 => "회답",
            6 => "별표",
            7 => "서식",
            8 => "부록",
            _ => "",
        };
        if !sec.is_empty() {
            let n = art % 100_000_000;
            if n == 0 {
                return sec.to_string();
            }
            let (q, r) = n.div_mod_floor(&1000);
            return if r != 0 {
                format!("{sec} {q}의{r}")
            } else {
                format!("{sec} {q}")
            };
        }
    }
    let (q, r) = art.div_mod_floor(&1000);
    if r != 0 {
        format!("제{q}조의{r}")
    } else {
        format!("제{q}조")
    }
}

/// 참거짓 칸은 bool 이어야 한다. 문자열 "false" 같은 값이 참으로 접히지 않게 한다 (#758).
pub fn bool_field(v: &Value, k: &str) -> bool {
    match v.get(k) {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(x) => panic!("{k} 가 참거짓이 아니다: {x}"),
    }
}

/// text[:n] (코드포인트 단위)
pub fn head_chars(s: &str, n: usize) -> &str {
    match s.char_indices().nth(n) {
        Some((b, _)) => &s[..b],
        None => s,
    }
}
