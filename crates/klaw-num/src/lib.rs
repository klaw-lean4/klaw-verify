//! klaw-num: ksem 의 수치·과태료 추출(karith, kfine, kcap)을 Rust 로 옮긴 것 (#180).
//! 파이썬과 같은 입력에서 같은 값(키, 키 순서, 형, 원소 순서)을 낸다. 결정적 코드만 쓴다.

pub mod calls;
pub mod frac;
pub mod json;
pub mod karith;
pub mod kcap;
pub mod kfine;
pub mod laws;
pub mod pyre;

use std::collections::HashMap;
use std::io::BufRead;

/// 법령 JSONL 읽기: 한 줄에 법령 dict 하나, 또는 klaw-xml 출력 꼴 `{"file", "law", "err"}` (law 가 null 이면 건너뜀).
///
/// #754: 래퍼의 `err` 를 보지 않으면 깨진 XML 이 빈 법령으로 성공 처리된다. `err` 가 채워진 줄은
/// 법령으로 쓰지 않고 사유를 표준오류에 남긴다. 같은 `id` 가 두 번 나오면 조용히 두 벌 내지 않고 멈춘다.
pub fn read_laws(path: &str) -> Vec<laws::Law> {
    let rd: Box<dyn BufRead> = if path == "-" {
        Box::new(std::io::BufReader::new(std::io::stdin()))
    } else {
        Box::new(std::io::BufReader::with_capacity(
            1 << 20,
            std::fs::File::open(path).unwrap_or_else(|e| panic!("{}: {}", path, e)),
        ))
    };
    let mut out: Vec<laws::Law> = Vec::new();
    let mut seen_id: HashMap<String, (usize, String)> = HashMap::new();
    let mut seen_name: HashMap<String, (String, usize)> = HashMap::new();
    for (n, line) in rd.lines().enumerate() {
        let line = line.unwrap();
        if line.trim().is_empty() {
            continue;
        }
        let at = format!("{}:{}번째 줄", path, n + 1);
        let v: serde_json::Value =
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("{}: JSON: {}", at, e));
        // 래퍼인지는 `id` 의 유무로 가른다(법령 dict 에는 늘 `id` 가 있다).
        // `articles` 키의 유무로 가르면 `articles` 가 없는 법령 dict 를 래퍼로 오인하고,
        // `file` 키로 가르면 법령 dict 자신의 `file`(원문 파일 이름) 때문에 법령을 래퍼로 오인한다(#754).
        // #897: `id` 도 `law` 도 없고 `err` 가 null 인 법령 dict 를 래퍼로 오인해 건너뛰지 않는다.
        // 래퍼는 `id` 가 없으면서 `law` 키가 있거나 문자열 `err` 를 가진 줄이다.
        let wrapped = v.get("id").is_none()
            && (v.get("law").is_some()
                || matches!(v.get("err"), Some(serde_json::Value::String(_))));
        let law_v = if wrapped {
            // #817: `err` 는 null 또는 문자열이어야 한다. 문자열이면 빈 문자열·공백뿐이어도 오류다(성공은 null 뿐).
            // #867: `err` 는 래퍼일 때만 오류로 본다. 법령 dict(`id` 있음)의 `err` 는 부가 메타데이터다.
            let err_msg: Option<String> = match v.get("err") {
                None | Some(serde_json::Value::Null) => None,
                Some(serde_json::Value::String(s)) => Some(s.clone()),
                Some(other) => panic!("{}: 래퍼 err 가 문자열 또는 null 이 아니다: {}", at, other),
            };
            if let Some(msg) = err_msg {
                let file = v.get("file").and_then(|f| f.as_str()).unwrap_or("");
                let shown = if msg.trim().is_empty() {
                    "(빈 메시지)".to_string()
                } else {
                    msg.trim().to_string()
                };
                eprintln!("{}: err 가 있는 줄을 건너뜀: {} {}", at, file, shown);
                continue;
            }
            match v.get("law") {
                Some(x) => x,
                None => {
                    eprintln!("{}: 래퍼에 law 키가 없다", at);
                    continue;
                }
            }
        } else {
            &v
        };
        if law_v.is_null() {
            // #817: 사유 없이 사라지지 않게 알린다.
            let file = v.get("file").and_then(|f| f.as_str()).unwrap_or("");
            eprintln!("{}: law 가 null 인 줄을 건너뜀: {}", at, file);
            continue;
        }
        let law = laws::Law::from_value(law_v);
        let record_id = law.record_id().0;
        if let Some((prev_line, prev_record_id)) =
            seen_id.insert(law.id.clone(), (n + 1, record_id.clone()))
        {
            panic!(
                "{}: 법령 id 가 중복된다: {} record_id={} (앞선 {}번째 줄 record_id={} 와 같은 id)",
                at, law.id, record_id, prev_line, prev_record_id
            );
        }
        // 같은 이름의 법령이 둘이면 이름으로 찾는 쪽(`kfine::Ctx`, `kcap::scan`)이 마지막 것을 쓴다.
        // 문맥 전용 법령이 원본을 가리는 것은 의도된 예외(#576)이므로 그 경우는 알리지 않는다.
        // #817: 문맥 법령은 기록에 넣지 않고, 문맥 법령이 중간에 끼어도 비문맥 중복은 계속 알아챈다.
        if !law.context {
            let key = crate::pyre::rm_ws(&law.name);
            if let Some((prev_id, prev_line)) = seen_name.get(&key) {
                eprintln!(
                    "{}: 법령 이름이 중복된다: {:?} (앞선 {} {}번째 줄과 같은 이름, 이 줄의 id {})",
                    at, law.name, prev_id, prev_line, law.id
                );
            } else {
                seen_name.insert(key, (law.id.clone(), n + 1));
            }
        }
        out.push(law);
    }
    out
}
