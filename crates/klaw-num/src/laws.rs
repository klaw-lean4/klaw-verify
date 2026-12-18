//! 법령 dict (klawc.parse_law_xml / skeleton 의 결과) 가운데 kfine·kcap 이 읽는 부분만 담는다.
//! 그리고 `klawc.units`, `ksemcheck.level_of`.

use crate::pyre::Re;
use crate::re;
use serde_json::Value;
use std::collections::HashSet;

#[derive(Debug, Default)]
pub struct Sub {
    pub text: String,
    pub deleted: bool,
}

#[derive(Debug, Default)]
pub struct Item {
    pub no: i64,
    pub text: String,
    pub deleted: bool,
    pub subs: Vec<Sub>,
}

#[derive(Debug, Default)]
pub struct Para {
    pub no: i64,
    pub text: String,
    pub deleted: bool,
    pub items: Vec<Item>,
}

#[derive(Debug, Default)]
pub struct Article {
    pub code: i64,
    pub title: String,
    /// `a.get("text")` (없으면 None)
    pub text: Option<String>,
    pub deleted: bool,
    pub paras: Vec<Para>,
    /// skeleton 이 남긴 과태료 조 본문: (all, [(항, 본문)])
    pub fine_text: Option<(String, Vec<(i64, String)>)>,
    /// 삭제된 항 번호. 문맥 골격에서 빈 항 트리를 버릴 때도 `fine_text.paras` 로
    /// 삭제된 항의 본문이 되살아나지 않게 남겨 둔다(#817).
    pub deleted_paras: Vec<i64>,
}

#[derive(Debug, Default)]
pub struct Annex {
    pub kind: i64,
    pub code: i64,
    pub title: String,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Law {
    pub id: String,
    pub name: String,
    pub kind: Option<String>,
    pub context: bool,
    pub articles: Vec<Article>,
    pub annexes: Vec<Annex>,
    /// sorted({a["code"] for a in articles if not a["deleted"]})
    pub codes_sorted: Vec<i64>,
    /// 같은 번호로 두 번 이상 나온 조 코드 (법령 전체 실행을 멈추지 않고 인용 모호성으로 남긴다, #817).
    pub dup_articles: HashSet<i64>,
    /// 같은 번호로 두 번 이상 나온 (조 코드, 항 번호) (#817).
    pub dup_paras: HashSet<(i64, i64)>,
    /// 같은 항 안에서 같은 번호로 두 번 이상 나온 (조 코드, 항 번호, 호 번호) (#867).
    pub dup_items: HashSet<(i64, i64, i64)>,
}

/// 문자열 칸. 없거나 null 이면 빈 문자열, 그 밖의 형이면 멈춘다(#754).
/// 손상된 입력을 빈 문자열로 바꾸면 빈 법령·빈 조가 성공 처리되어 과태료·한도 검사가 통째로 빠진다.
fn s_of(v: Option<&Value>, what: &str) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => panic!("{} 이(가) 문자열이 아니다: {}", what, other),
    }
}

fn i_of(v: Option<&Value>, what: &str) -> i64 {
    match v {
        Some(Value::Number(n)) => n
            .to_string()
            .parse::<i64>()
            .unwrap_or_else(|_| panic!("{} 이(가) i64 밖: {}", what, n)),
        // #817: 참거짓을 1/0 으로 읽지 않는다(조 코드 `true` 가 1 이 되던 자리).
        other => panic!("{} 이(가) 정수가 아니다: {:?}", what, other),
    }
}

/// 파이썬 truthiness. 숫자는 0 만 거짓이다(#754).
/// 예전에는 글자에서 `-`·`0`·`.` 만 지워 참거짓을 봐서 `0e10`·`0.0e5` 가 참이 됐다.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// 배열 칸. 없거나 null 이면 빈 목록, 배열이 아니면 멈춘다(#754).
fn arr<'a>(v: Option<&'a Value>, what: &str) -> &'a [Value] {
    match v {
        None | Some(Value::Null) => &[],
        Some(Value::Array(a)) => a,
        Some(other) => panic!("{} 이(가) 배열이 아니다: {}", what, other),
    }
}

fn para_array_has_text(ps: &[Value]) -> bool {
    // #867: 형이 틀린 본문을 빈 본문으로 보아 문맥 골격에서 조를 통째로 빠뜨리지 않게, 형 검사를 먼저 한다.
    let has = |v: Option<&Value>, what: &str| -> bool {
        match v {
            None | Some(Value::Null) => false,
            Some(Value::String(s)) => !s.is_empty(),
            Some(other) => panic!("{} 이(가) 문자열이 아니다: {}", what, other),
        }
    };
    ps.iter().any(|p| {
        has(p.get("text"), "항 text")
            || arr(p.get("items"), "항 items").iter().any(|it| {
                has(it.get("text"), "호 text")
                    || arr(it.get("subs"), "호 subs")
                        .iter()
                        .any(|s| has(s.get("text"), "목 text"))
            })
    })
}

impl Law {
    pub fn from_value(v: &Value) -> Law {
        // #817: 없는 id·name·articles·annexes 를 빈 값으로 받아 빈 법령을 성공 처리하지 않는다.
        let id = match v.get("id") {
            Some(Value::String(s)) if !s.trim().is_empty() => s.clone(),
            other => panic!("id 가 비어 있거나 문자열이 아니다: {:?}", other),
        };
        let name = match v.get("name") {
            Some(Value::String(s)) if !s.trim().is_empty() => s.clone(),
            other => panic!("법령 name 이 없거나 비었거나 문자열이 아니다: {:?}", other),
        };
        let context = truthy(v.get("context"));
        let raw_articles: &[Value] = match v.get("articles") {
            Some(Value::Array(a)) => a,
            other => panic!("articles 가 없거나 배열이 아니다: {:?}", other),
        };
        let raw_annexes: &[Value] = match v.get("annexes") {
            Some(Value::Array(a)) => a,
            other => panic!("annexes 가 없거나 배열이 아니다: {:?}", other),
        };
        let mut articles = Vec::new();
        let mut codes_sorted = Vec::new();
        let mut seen_codes: HashSet<i64> = HashSet::new();
        let mut dup_articles: HashSet<i64> = HashSet::new();
        let mut dup_paras: HashSet<(i64, i64)> = HashSet::new();
        let mut dup_items: HashSet<(i64, i64, i64)> = HashSet::new();
        for a in raw_articles {
            let code = i_of(a.get("code"), "조 번호");
            // 실전 행정규칙·자치법규의 비표준 조 코드(code < 1000)는 패닉하지 않고 경고 후 건너뛴다.
            if code < 1000 {
                eprintln!(
                    "경고: 법령 {} ({:?}) 의 비표준 조 코드를 건너뜁니다: {}",
                    id, name, code
                );
                continue;
            }
            let deleted = truthy(a.get("deleted"));
            // #817: 삭제된 조의 코드는 범위 전개에 쓰지 않는다.
            if !deleted {
                codes_sorted.push(code);
            }
            let raw_paras = arr(a.get("paras"), "조 paras");
            let fine_text = match a.get("fine_text") {
                Some(Value::Object(ft)) => {
                    // #897: `all` 이 없으면 조 단위 조회에서 본문이 사라지고 항 지정 조회에서만 잡힌다.
                    // 빈 객체(`{}`)도 `all` 이 없는 fine_text 이므로 같은 검사를 거친다.
                    let all = match ft.get("all") {
                        Some(Value::String(s)) if !s.trim().is_empty() => s.clone(),
                        other => panic!("fine_text.all 이 없거나 빈 문자열이 아니다: {:?}", other),
                    };
                    // klaw-xml 의 의사 항(no 0)이 있는 조에서만 항 번호 0 을 허용한다.
                    let has_pseudo = raw_paras.iter().any(|p| {
                        i_of(p.get("no"), "항 번호") == 0
                            && s_of(p.get("text"), "항 text").is_empty()
                            && !arr(p.get("items"), "항 items").is_empty()
                    });
                    let mut seen_ft: HashSet<i64> = HashSet::new();
                    let ps = arr(ft.get("paras"), "fine_text.paras")
                        .iter()
                        .filter_map(|p| {
                            let p = p.as_array().expect("fine_text.paras 는 [항, 본문]");
                            // #897: 여분 원소를 조용히 버리지 않는다.
                            if p.len() != 2 {
                                panic!("fine_text.paras 항목은 [항, 본문] 두 원소여야 한다: {}", Value::Array(p.clone()));
                            }
                            let no = i_of(p.first(), "fine_text 항");
                            if no < 0 || (no == 0 && !has_pseudo) {
                                eprintln!(
                                    "경고: 법령 {} ({:?}) 조 {} 의 비표준 fine_text 항 번호를 건너뜁니다: {}",
                                    id, name, code, no
                                );
                                return None;
                            }
                            if !seen_ft.insert(no) {
                                eprintln!("경고: 법령 {} ({:?}) 조 {} 의 fine_text 항 번호가 중복된다: {}", id, name, code, no);
                            }
                            Some((no, s_of(p.get(1), "fine_text 본문")))
                        })
                        .collect();
                    Some((all, ps))
                }
                None | Some(Value::Null) => None,
                Some(other) => panic!("fine_text 이(가) 객체가 아니다: {}", other),
            };
            let text = match a.get("text") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(other) => panic!("조 text 이(가) 문자열이 아니다: {}", other),
            };
            // 문맥 골격에서 본문이 비고 `fine_text` 도 없으면 아래에서 적재 자체가 생략된다.
            let skeleton_skip = context
                && text.as_deref().unwrap_or("").is_empty()
                && !para_array_has_text(raw_paras)
                && fine_text.is_none();
            // #817: 실제 원문에도 같은 조 코드가 존재하므로 패닉으로 멈추지 않고 경고를 남기며
            // `dup_articles` 에 기록해 모호한 상한/한도로 처리한다.
            // #828 재리뷰: 삭제된 사본·적재가 생략되는 조는 상한 계산에 들어가지 않으므로 중복으로 세지 않는다.
            if !deleted && !skeleton_skip && !seen_codes.insert(code) && dup_articles.insert(code) {
                eprintln!("경고: 법령 {} ({:?}) 의 조 코드가 중복된다: {}", id, name, code);
            }
            // #817: 실제 법령 XML 에도 원문자 중복으로 같은 항 번호가 있으므로 패닉 대신 경고하고
            // `dup_paras` 에 기록하며, 삭제되지 않은 사본이 하나라도 있으면 삭제된 항으로 치지 않는다.
            // #828 재리뷰: 중복 판정은 삭제되지 않은 항 사본끼리만 센다(삭제+현행 공존은 모호하지 않다).
            let mut seen_paras: HashSet<i64> = HashSet::new();
            let mut non_deleted_paras: HashSet<i64> = HashSet::new();
            let mut cand_deleted_paras: Vec<i64> = Vec::new();
            for p in raw_paras {
                let no = i_of(p.get("no"), "항 번호");
                if !deleted
                    && !skeleton_skip
                    && !truthy(p.get("deleted"))
                    && !seen_paras.insert(no)
                    && dup_paras.insert((code, no))
                {
                    eprintln!("경고: 법령 {} ({:?}) 조 {} 의 항 번호가 중복된다: {}", id, name, code, no);
                }
                if truthy(p.get("deleted")) {
                    if !cand_deleted_paras.contains(&no) {
                        cand_deleted_paras.push(no);
                    }
                } else {
                    non_deleted_paras.insert(no);
                }
            }
            let deleted_paras: Vec<i64> = cand_deleted_paras
                .into_iter()
                .filter(|no| !non_deleted_paras.contains(no))
                .collect();
            // 문맥 골격(`context: true`)에서 조·항·호·목 본문이 모두 비어 있으면
            // `codes_sorted` 와 `fine_text` 만 보존하고 빈 `Para`/`Item` 트리는 적재하지 않는다 (#576).
            if context && text.as_deref().unwrap_or("").is_empty() && !para_array_has_text(raw_paras) {
                if fine_text.is_some() {
                    articles.push(Article {
                        code,
                        title: String::new(),
                        text: Some(String::new()),
                        deleted,
                        paras: Vec::new(),
                        fine_text,
                        deleted_paras,
                    });
                }
                continue;
            }
            let mut paras = Vec::new();
            for p in raw_paras {
                let pno = i_of(p.get("no"), "항 번호");
                let ptext = s_of(p.get("text"), "항 text");
                let pdel = truthy(p.get("deleted"));
                let mut items = Vec::new();
                let mut skipped_empty_header = 0usize;
                let mut seen_items: HashSet<i64> = HashSet::new();
                for (idx, it) in arr(p.get("items"), "항 items").iter().enumerate() {
                    let ino = i_of(it.get("no"), "호 번호");
                    let itext = s_of(it.get("text"), "호 text");
                    let isubs: Vec<Sub> = arr(it.get("subs"), "호 subs")
                        .iter()
                        .map(|s| Sub {
                            text: s_of(s.get("text"), "목 text"),
                            deleted: truthy(s.get("deleted")),
                        })
                        .collect();
                    let idel = truthy(it.get("deleted"));
                    // #964: 행정규칙 조문 본문을 줄머리 번호로 나눌 때 첫 호 앞 머리말 조각이
                    // `no: 0`, 빈 text·subs 인 호로 들어온다. 이는 호가 아니라 머리말 자리이므로
                    // 첫 자리에서만 건너뛴다. 첫 자리가 아니거나 삭제 표시가 있는 빈 `no: 0` 호와
                    // 글이 있는 `no < 1000` 호는 #867 대로 거부한다.
                    if idx == 0 && ino == 0 && itext.is_empty() && isubs.is_empty() && !idel {
                        skipped_empty_header += 1;
                        continue;
                    }
                    // 실전 행정규칙·자치법규의 비표준 호 번호(no < 1000)는 패닉하지 않고 경고 후 건너뛴다.
                    if ino < 1000 {
                        eprintln!(
                            "경고: 법령 {} ({:?}) 조 {} 항 {} 의 비표준 호 번호를 건너뜁니다: {}",
                            id, name, code, pno, ino
                        );
                        continue;
                    }
                    if !deleted
                        && !skeleton_skip
                        && !pdel
                        && !idel
                        && !seen_items.insert(ino)
                        && dup_items.insert((code, pno, ino))
                    {
                        eprintln!(
                            "경고: 법령 {} ({:?}) 조 {} 항 {} 의 호 번호가 중복된다: {}",
                            id, name, code, pno, ino
                        );
                    }
                    items.push(Item {
                        no: ino,
                        text: itext,
                        deleted: idel,
                        subs: isubs,
                    });
                }
                // #964: 무항 조문의 의사 항에 빈 머리말 호만 있어 건너뛴 뒤 항이 비면
                // 호 없는 무항 조문과 같으므로 항 자체를 건너뛴다. 처음부터 비어
                // 들어온 의사 항은 아래에서 기존대로 거부한다.
                if pno == 0 && ptext.is_empty() && items.is_empty() && skipped_empty_header > 0 {
                    continue;
                }
                // 실전 행정규칙·자치법규의 비표준 항 번호는 패닉하지 않고 경고 후 건너뛴다.
                if pno < 0 || (pno == 0 && !(ptext.is_empty() && !items.is_empty())) {
                    eprintln!(
                        "경고: 법령 {} ({:?}) 조 {} 의 비표준 항 번호를 건너뜁니다: {}",
                        id, name, code, pno
                    );
                    continue;
                }
                paras.push(Para { no: pno, text: ptext, deleted: pdel, items });
            }
            articles.push(Article {
                code,
                title: s_of(a.get("title"), "조 title"),
                text,
                deleted,
                paras,
                fine_text,
                deleted_paras,
            });
        }
        // `kcap` 은 별표를 읽지 않고 `kfine::law_fines` 는 `l.context` 이면 즉시 반환하므로 문맥 법령의 빈 별표는 생략한다 (#576).
        let annexes = if context {
            Vec::new()
        } else {
            let mut seen_annex: HashSet<(i64, i64)> = HashSet::new();
            let mut warned_annex: HashSet<(i64, i64)> = HashSet::new();
            raw_annexes
                .iter()
                .filter_map(|x| {
                    let kind = i_of(x.get("kind"), "별표 구분");
                    let code = i_of(x.get("code"), "별표 번호");
                    // 실전 행정규칙·자치법규의 무번호 별표(code=0) 또는 비표준 구분은 패닉하지 않고 경고 후 건너뛴다.
                    if !(1..=2).contains(&kind) || code < 1000 {
                        eprintln!(
                            "경고: 법령 {} ({:?}) 의 비표준 별표를 건너뜁니다: kind {} code {}",
                            id, name, kind, code
                        );
                        return None;
                    }
                    // #817: 실제 자치법규·행정규칙에는 같은 번호의 별표·별지 서식이 여럿 공존하므로 패닉하지 않고
                    // 경고를 남기며, `kfine` 의 `annex-duplicate-number` 모호성 표지로 이어지게 한다.
                    if !seen_annex.insert((kind, code)) && warned_annex.insert((kind, code)) {
                        eprintln!("경고: 법령 {} ({:?}) 의 별표 번호가 중복된다: kind {} code {}", id, name, kind, code);
                    }
                    Some(Annex {
                        kind,
                        code,
                        title: s_of(x.get("title"), "별표 title"),
                        text: s_of(x.get("text"), "별표 text"),
                    })
                })
                .collect()
        };
        // 모든 사본이 삭제된 조 번호만 제외하고, 현행 사본이 하나라도 있으면 `codes_sorted` 에 남긴다.
        codes_sorted.sort();
        codes_sorted.dedup();
        Law {
            id,
            name,
            kind: match v.get("kind") {
                Some(Value::String(s)) => Some(s.clone()),
                None | Some(Value::Null) => None,
                Some(other) => panic!("법령 kind 가 문자열이 아니다: {}", other),
            },
            context,
            articles,
            annexes,
            codes_sorted,
            dup_articles,
            dup_paras,
            dup_items,
        }
    }
}


re!(heading, r"^\s*제\d+조(?:의\d+)?(?:\([^)]*\))?");

/// 조·호·별표의 갈래(`제N조의M`, `제N호의M`, `별표 N의M`)는 `N*1000 + M` 으로 인코딩한다.
/// 1000 이상의 갈래를 그대로 더하면 `제1조의1000` 이 `제2조` 와 같은 코드가 되어 없는 위치가 생기므로,
/// 호 갈래(#611)와 같은 상한을 조·별표에도 둔다(#754).
pub const BRANCH_MAX: i64 = 999;

/// 표현할 수 없는 위치(갈래가 0~999 밖이거나 번호가 i64 밖)에 쓰는 코드.
/// 0(기본 위치)으로 접으면 `제1조의1000` 이 `제1조` 와 짝지어지므로 어떤 실제 코드(0 이상)와도
/// 겹치지 않는 음수를 쓴다(#817).
pub const INVALID_CODE: i64 = -1;

pub fn encode_branch(no: i64, sub: i64) -> i64 {
    // #817: 표현할 수 없는 갈래를 기본 위치(0)로 접으면 엉뚱한 조와 짝지어진다.
    // #867: 번호 0 이하도 기본 위치(0)나 빈 위치와 겹치므로 받지 않는다.
    if no <= 0 || !(0..=BRANCH_MAX).contains(&sub) {
        return INVALID_CODE;
    }
    match no.checked_mul(1000).and_then(|x| x.checked_add(sub)) {
        Some(v) => v,
        None => INVALID_CODE,
    }
}

/// klawc.units: (조, 항, 호, 본문)
pub fn units(law: &Law) -> Vec<(i64, i64, i64, String)> {
    let mut out = Vec::new();
    for a in &law.articles {
        if a.deleted {
            continue;
        }
        out.push((a.code, 0, 0, heading().sub1(a.text.as_deref().unwrap_or(""), "")));
        for p in &a.paras {
            if p.deleted {
                continue;
            }
            out.push((a.code, p.no, 0, p.text.clone()));
            for it in &p.items {
                if it.deleted {
                    continue;
                }
                let subs: Vec<&str> = it.subs.iter().filter(|s| !s.deleted).map(|s| s.text.as_str()).collect();
                out.push((a.code, p.no, it.no, format!("{} {}", it.text, subs.join(" "))));
            }
        }
    }
    out
}

const LEVEL: [(&str, i64); 17] = [
    ("헌법", 0),
    ("법률", 1),
    ("대통령령", 2),
    ("총리령", 3),
    ("부령", 3),
    ("대법원규칙", 3),
    ("국회규칙", 3),
    ("헌법재판소규칙", 3),
    ("중앙선거관리위원회규칙", 3),
    ("감사원규칙", 3),
    ("훈령", 4),
    ("예규", 4),
    ("고시", 4),
    ("공고", 4),
    ("지침", 4),
    ("조례", 5),
    ("규칙", 6),
];

/// `C` + 10진 숫자 4자리 종류 코드. #897: 파이썬 `\d` 가 받는 유니코드 숫자를 ASCII 로 옮겨 `C0001`(조례)과 견준다.
fn kind_code_level(kt: &str) -> Option<i64> {
    let cs: Vec<char> = kt.chars().collect();
    if cs.len() != 5 || cs[0] != 'C' {
        return None;
    }
    let mut digits = String::with_capacity(4);
    for &c in &cs[1..] {
        let d = klaw_xml::py::decimal_value(c)?;
        digits.push(char::from_digit(d, 10)?);
    }
    Some(if digits == "0001" { 5 } else { 6 })
}

/// ksemcheck.level_of
pub fn level_of(kind: Option<&str>, name: &str) -> i64 {
    let k = kind.unwrap_or("");
    let kt = k.trim();
    if let Some(v) = kind_code_level(kt) {
        return v;
    }
    if matches!(kt, "학칙" | "학교규정" | "학교규칙" | "규정" | "내규" | "세칙" | "요령")
        || kt.starts_with("학교")
        || kt.contains("공단")
        || kt.contains("공공기관")
    {
        return 4;
    }
    if let Some((_, v)) = LEVEL.iter().find(|(n, _)| *n == kt) {
        return *v;
    }
    // 긴 이름부터 (sorted(key=len, reverse=True) 는 안정 정렬: 같은 길이는 표 순서)
    let mut keys: Vec<(&str, i64)> = LEVEL.to_vec();
    keys.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));
    for (n, v) in keys {
        if kt.contains(n) {
            return v;
        }
    }
    // #897: 이름 끝의 공백·줄바꿈을 접미사 판정에 넣지 않는다.
    let name = name.trim();
    if name.ends_with("시행령") {
        return 2;
    }
    if name.ends_with("시행규칙") {
        return 3;
    }
    if name.ends_with("조례") {
        return 5;
    }
    1
}

pub fn _unused(_: &Re) {}

#[cfg(test)]
mod level_tests {
    use super::level_of;

    #[test]
    fn school_and_public_rules_map_to_level_4() {
        assert_eq!(level_of(Some("학교규정"), "학칙"), 4);
        assert_eq!(level_of(Some("학교규칙"), "대학원 시행규칙"), 4);
        assert_eq!(level_of(Some("공단규정"), "인사규정"), 4);
        assert_eq!(level_of(Some("법률"), "민법"), 1);
    }

    #[test]
    fn context_law_prunes_empty_paras_while_preserving_codes_and_fine_text() {
        let raw: serde_json::Value = serde_json::from_str(
            r#"{"id":"CTX1","name":"문맥시험법","kind":"법률","context":true,"annexes":[{"kind":1,"code":1000,"title":"","text":""}],"articles":[{"code":1000,"title":"목적","text":"","deleted":false,"paras":[{"no":1,"text":"","deleted":false,"items":[{"no":1000,"text":"","subs":[{"no":1,"text":""}]}]}]},{"code":20000,"title":"과태료","text":"","deleted":false,"paras":[{"no":1,"text":"","deleted":false,"items":[]}],"fine_text":{"all":"1천만원 이하의 과태료를 부과한다.","paras":[[1,"1천만원 이하의 과태료를 부과한다."]]}}]}"#,
        )
        .unwrap();
        let law = super::Law::from_value(&raw);
        assert!(law.context);
        assert_eq!(law.codes_sorted, vec![1000, 20000]);
        assert!(law.annexes.is_empty());
        assert_eq!(law.articles.len(), 1);
        assert_eq!(law.articles[0].code, 20000);
        assert!(law.articles[0].paras.is_empty());
        assert!(law.articles[0].fine_text.is_some());
    }
}
