//! 법령 dict (klawc.parse_law_xml / skeleton 의 결과) 가운데 kfine·kcap 이 읽는 부분만 담는다.
//! 그리고 `klawc.units`, `ksemcheck.level_of`.

use crate::pyre::Re;
use crate::re;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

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
    /// 시행 전(`future`) 조. 현행 금액·과태료 상한에 넣지 않는다 (#840).
    pub future: bool,
    /// 별표·관계 문서·영문법령 조의 자리 표지. 본문 자리가 제목·영문이라 단위 스캔에서 뺀다 (#841).
    pub no_sem: bool,
    /// 이 조의 기준 법령 이름(삼단비교·연계조문, #20). 있으면 문서 이름 기준 스캔 대상이 아니다.
    pub own_name: Option<String>,
    pub paras: Vec<Para>,
    /// skeleton 이 남긴 과태료 조 본문: (all, [(항, 본문)])
    pub fine_text: Option<(String, Vec<(i64, String)>)>,
    /// 삭제된 항 번호. 문맥 골격에서 빈 항 트리를 버릴 때도 `fine_text.paras` 로
    /// 삭제된 항의 본문이 되살아나지 않게 남겨 둔다(#817).
    pub deleted_paras: Vec<i64>,
    /// 문맥 골격이 버린 빈 트리의 삭제 호·목이 속한 항 (#33).
    pub non_live_fine_paras: Vec<i64>,
}

#[derive(Debug, Default)]
pub struct Annex {
    pub kind: i64,
    pub code: i64,
    pub title: String,
    pub text: String,
}

/// 효력 기한이 지난 단위 행: (조, 항, 호, passed) (#840).
pub type ExpRow = (i64, i64, i64, bool);

fn valid_date(y: i64, m: i64, d: i64) -> bool {
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || d < 1 {
        return false;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if leap {
                29
            } else {
                28
            }
        }
    };
    d <= dim
}

fn parse_expired(v: Option<&Value>) -> Vec<ExpRow> {
    let arr = match v {
        None | Some(Value::Null) => return Vec::new(),
        Some(Value::Array(a)) => a,
        Some(other) => panic!("expired 가 배열이 아니다: {}", other),
    };
    let mut out = Vec::with_capacity(arr.len());
    for r in arr {
        let a = match r.as_array() {
            Some(a) if a.len() == 5 => a,
            _ => panic!(
                "expired 행은 [조, 항, 호, [연, 월, 일], passed] 여야 한다: {}",
                r
            ),
        };
        let int = |i: usize| -> i64 {
            a[i].as_i64()
                .unwrap_or_else(|| panic!("expired 행[{i}] 가 정수가 아니다: {}", a[i]))
        };
        let (art, para, item) = (int(0), int(1), int(2));
        if art < 0 || para < 0 || item < 0 {
            panic!("expired 행 좌표가 음수이다: [{art}, {para}, {item}]");
        }
        let da = match a[3].as_array() {
            Some(d) if d.len() == 3 => d,
            _ => panic!("expired 날짜는 [연, 월, 일] 이어야 한다: {}", a[3]),
        };
        let g = |i: usize| -> i64 {
            da[i]
                .as_i64()
                .unwrap_or_else(|| panic!("expired 날짜[{i}] 가 정수가 아니다: {}", da[i]))
        };
        if !valid_date(g(0), g(1), g(2)) {
            panic!("expired 날짜가 달력에 없습니다: {}-{}-{}", g(0), g(1), g(2));
        }
        let passed = a[4]
            .as_bool()
            .unwrap_or_else(|| panic!("expired passed 가 참거짓이 아니다: {}", a[4]));
        out.push((art, para, item, passed));
    }
    out
}

/// 기준 법령 이름(`own_name`, #20). 없거나 null 이면 `None`, 문자열이 아닌 형은
/// 손상 입력이라 멈춘다(조용히 버리면 문서 이름으로 스캔된다).
fn own_name_of(v: Option<&Value>, what: &str) -> Option<String> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(other) => panic!("{what} own_name 이 문자열이 아니다: {other}"),
    }
}

/// 보조 문서·연혁 문서처럼 현행 국가법령 본문이 아닌가 (#841).
/// `own_name` 이 있으면 기준 법령이 따로 있는 보조 문서라 문서 이름으로 스캔하지 않는다 (#20).
fn out_of_sem_scope(doc: &str, old_version: bool, own_name: &Option<String>) -> bool {
    own_name.is_some()
        || old_version
        || (!doc.is_empty()
            && (doc == "eflaw_history"
                || !matches!(
                    klaw_xml::kdocs::category_of(doc),
                    Some(klaw_xml::kdocs::DocCategory::Statute)
                )))
}

/// 이 조·항·호가 효력 기한이 지났는가 (`expired` 행이 모두 덮고 지났을 때) (#840).
fn expired_at_rows(rows: &[ExpRow], art: i64, para: i64, item: i64) -> bool {
    let mut covered = false;
    for &(a, p, it, passed) in rows {
        if a == art && (p == 0 || p == para) && (it == 0 || it == item) {
            if !passed {
                return false;
            }
            covered = true;
        }
    }
    covered
}

#[derive(Debug, Default)]
pub struct Law {
    pub id: String,
    pub name: String,
    pub kind: Option<String>,
    pub context: bool,
    /// `doc`·`old_version`: 보조 문서·연혁 문서는 현행 국가법령 본문이 아니므로 단위 스캔에서 뺀다 (#841).
    pub doc: String,
    pub old_version: bool,
    /// 판본 칸(`effective` 시행일·`doc_date` 문서일·`mst` 법령일련번호·`prom_date` 공포일·발령일).
    /// 같은 `id` 의 다중 판본을 `record_id` 에서 가르며, 없거나 null 이면 빈 문자열로 접는다 (#83 validNB).
    pub effective: String,
    pub doc_date: String,
    pub mst: String,
    pub prom_date: String,
    /// 효력 기한이 지난 단위 행 (#840).
    pub expired: Vec<ExpRow>,
    /// 생산자(`klaw-xml`) 위계 `level` (#20). 결정례 9·별표 강제 위계처럼
    /// 재계산으로 복원할 수 없는 값이 있어, 있으면 그대로 쓴다. 없으면 폴백 계산.
    pub level: Option<i64>,
    /// 문서의 기준 법령 이름(별표·신구법·삼단비교 등, #20). 결정례는 빈 문자열이다.
    /// 있으면 문서 이름이 본문의 법령이 아니므로 현행 본문 스캔에서 뺀다.
    pub own_name: Option<String>,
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

/// 판본 칸. 없거나 null 이면 빈 문자열, 문자열은 그대로, 정수는 십진 문자열로 접는다.
/// 날짜·일련번호가 원천마다 `"20260101"` 과 `20260101` 로 갈려 와도 같은 정체성이어야 한다.
/// 그 밖의 형(참거짓·실수·배열·객체)은 손상 입력이라 멈춘다(#754).
fn edition_of(v: Option<&Value>, what: &str) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(i) => i.to_string(),
            None => panic!("{} 이(가) 문자열도 정수도 아니다: {}", what, n),
        },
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

/// 파이썬 truthiness. 숫자는 0 만 거짓이다(#754). `flag_on` 이 문자열이 아닌 입력의 폴백으로 쓴다.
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

/// 표지 칸(`deleted`·`future`·`no_sem`)의 참 판정. 기준은 `klaw_rec::util::flag_on`
/// 하나로 통일한다 (#760, #19, #149 NB-A): 거짓 표기 문자열(`"False"`·`" false "`·`"0"`·
/// `"no"`·`"off"`·`"null"`·`"none"`)을 참으로 읽으면 삭제·시행 전·별표 자리가 거꾸로
/// 뒤집힌다. 생산자는 불리언이나 날짜 배열을 쓰며, 그 밖의 비어 있지 않은 문자열
/// (참 표기·날짜 문자열 등)은 기존대로 참이다. 문자열이 아닌 입력은 `truthy` 그대로다.
fn flag_on(v: Option<&Value>) -> bool {
    match v {
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                return false;
            }
            if t.eq_ignore_ascii_case("false")
                || t.eq_ignore_ascii_case("no")
                || t.eq_ignore_ascii_case("off")
                || t.eq_ignore_ascii_case("null")
                || t.eq_ignore_ascii_case("none")
            {
                return false;
            }
            // "0"·"0.0" 같은 수치 0 문자열은 거짓, "1" 등은 참.
            if let Ok(n) = t.parse::<f64>() {
                return n != 0.0;
            }
            true
        }
        other => truthy(other),
    }
}

/// 정체성 참거짓 칸(`context`·`old_version`). `klaw-tables`·`klaw-resolve`·`klaw-check` 와
/// 같이 JSON true/false 만 받는다(#2 validNB). 없거나 null 이면 거짓이고, 문자열 `"false"`·
/// 숫자처럼 판정이 뒤집힐 수 있는 다른 형은 멈춘다. 연혁본·문맥 사본 판정과 `record_id` 가
/// 이 값을 쓰므로 조용히 참으로 접으면 검사 범위와 정체성이 함께 틀어진다.
fn identity_flag(v: Option<&Value>, what: &str) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        other => panic!("{} 이(가) 참거짓이 아니다: {:?}", what, other),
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

/// 크레이트 중립 법령 정체성 스키마 식별자 (`#2`).
pub const LAW_IDENTITY_SCHEMA_V1: &str = "klaw.law_identity.v1";
const LAW_RECORD_TYPE: &str = "Law";

/// `serde_json/preserve_order`(`IndexMap`) 활성 여부와 무관하게 `BTreeMap` 정규 JSON 과
/// 바이트 단위로 일치하도록 키를 ASCII 사전순(`context`..`type`)으로 고정한 정적 직렬화 구조체.
///
/// `kind` 는 `klaw.law_identity.v1` 크로스 크레이트 정규화 규약에 따라 null·누락·`""` 를 모두
/// `""` 로 접어 해시한다. `klaw-tables::law::Law.kind` 는 `#[serde(default)] String` 으로 누락을
/// `""` 로 두고, 이 크레이트의 `level_of` 도 `kind.unwrap_or("")` 로 `None` 과 `""` 를 같게 본다.
/// 판본 칸(`doc_date`·`effective`·`mst`·`prom_date`)도 누락·null·`""` 를 `""` 로, 정수는 십진 문자열로 접는다.
/// 문자열 칸은 전부 NFC 정규화해 NFD 로 들어온 같은 이름이 다른 참조가 되지 않게 한다.
#[derive(Serialize)]
struct CanonicalLawIdentityPayload {
    context: bool,
    doc: String,
    doc_date: String,
    effective: String,
    id: String,
    kind: String,
    mst: String,
    name: String,
    old_version: bool,
    prom_date: String,
    schema: &'static str,
    #[serde(rename = "type")]
    record_type: &'static str,
}

/// 정체성 문자열 칸의 NFC 정규화. 이미 NFC 면 바이트가 그대로라 기존 KAT 입력은 변하지 않는다.
fn nfc(s: &str) -> String {
    s.nfc().collect()
}

impl Law {
    /// klaw-spec 정규 타입 `RecordId` 해시 참조 (#2 첫 조각).
    ///
    /// 법령 정체성 칸(id·name·kind·doc·old_version·context)과 판본 칸(effective·doc_date·mst·prom_date),
    /// 크레이트 중립 스키마 태그를 ASCII 사전순 정적 구조체로 정규 JSON 해시한다. 조 본문·별표·
    /// 만료 행이 바뀌어도 같은 법령 참조는 유지되고, 연혁본(old_version)·보조 문서(doc)·문맥
    /// 사본(context)과 다중 판본(effective·doc_date·mst·prom_date)은 현행본과 갈린다. 줄 번호나 입력
    /// 순서·맵 백엔드(`preserve_order` vs `BTreeMap`)에 결합하지 않는다(INV-06).
    /// `prom_date` 는 `klaw-xml` 이 내는 공포일·발령일이며, 행정규칙처럼 `mst`·`doc_date`·
    /// `effective` 가 비어도 같은 행정규칙ID 의 두 판본을 가르는 실제 입력 칸이다 (#2 BLK-1).
    /// `kind` 의 `None`(null/누락)과 `Some("")` 는 같은 `""` 로, 판본 칸의 누락·null·정수는
    /// `""`·십진 문자열로 정규화하고 문자열 칸은 NFC 로 접어, 같은 법령이 다른 크레이트·다른
    /// 유니코드 정규형으로 들어와도 같은 참조를 갖게 한다.
    pub fn record_id(&self) -> klaw_spec::RecordId {
        let payload = CanonicalLawIdentityPayload {
            context: self.context,
            doc: nfc(&self.doc),
            doc_date: nfc(&self.doc_date),
            effective: nfc(&self.effective),
            id: nfc(&self.id),
            kind: nfc(self.kind.as_deref().unwrap_or("")),
            mst: nfc(&self.mst),
            name: nfc(&self.name),
            old_version: self.old_version,
            prom_date: nfc(&self.prom_date),
            schema: LAW_IDENTITY_SCHEMA_V1,
            record_type: LAW_RECORD_TYPE,
        };
        klaw_spec::RecordId::from_canonical_json(&payload)
            .expect("Law identity canonical JSON serialization must not fail")
    }

    /// 법령 위계: 생산자 `level` 이 있으면 그대로, 없으면 생산자 계산 폴백 (#20).
    pub fn hierarchy_level(&self) -> i64 {
        self.level
            .unwrap_or_else(|| level_of(self.kind.as_deref(), &self.name))
    }

    /// 보조 문서·연혁 문서처럼 현행 국가법령 본문이 아닌가 (#841).
    pub fn out_of_sem_scope(&self) -> bool {
        out_of_sem_scope(&self.doc, self.old_version, &self.own_name)
    }

    /// 이 조·항·호가 효력 기한이 지났는가 (`expired` 행이 모두 덮고 지났을 때) (#840).
    pub fn expired_at(&self, art: i64, para: i64, item: i64) -> bool {
        expired_at_rows(&self.expired, art, para, item)
    }

    pub fn art_live(&self, a: &Article) -> bool {
        // 조 기준 법령(`own_name`, 삼단비교)이 따로 있으면 문서 이름으로 스캔하지 않는다 (#20).
        !self.out_of_sem_scope()
            && a.own_name.is_none()
            && !a.deleted
            && !a.future
            && !a.no_sem
            && !self.expired_at(a.code, 0, 0)
    }

    pub fn para_live(&self, a: &Article, p: &Para) -> bool {
        self.art_live(a) && !p.deleted && !self.expired_at(a.code, p.no, 0)
    }

    pub fn item_live(&self, a: &Article, p: &Para, it: &Item) -> bool {
        self.para_live(a, p) && !it.deleted && !self.expired_at(a.code, p.no, it.no)
    }

    pub fn sub_live(&self, a: &Article, p: &Para, it: &Item, sb: &Sub) -> bool {
        self.item_live(a, p, it) && !sb.deleted && !self.expired_at(a.code, p.no, it.no)
    }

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
        let context = identity_flag(v.get("context"), "법령 context");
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
            let deleted = flag_on(a.get("deleted"));
            let future = flag_on(a.get("future"));
            let no_sem = flag_on(a.get("no_sem"));
            let own_name = own_name_of(a.get("own_name"), "조");
            // #817: 삭제된 조의 코드는 범위 전개에 쓰지 않는다. #840: 시행 전(future)·no_sem 조도,
            // #20: 기준 법령이 따로 있는 own_name(삼단비교) 조도 현행 범위가 아니다.
            if !deleted && !future && !no_sem && own_name.is_none() {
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
                eprintln!(
                    "경고: 법령 {} ({:?}) 의 조 코드가 중복된다: {}",
                    id, name, code
                );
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
                    && !flag_on(p.get("deleted"))
                    && !seen_paras.insert(no)
                    && dup_paras.insert((code, no))
                {
                    eprintln!(
                        "경고: 법령 {} ({:?}) 조 {} 의 항 번호가 중복된다: {}",
                        id, name, code, no
                    );
                }
                if flag_on(p.get("deleted")) {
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
            let non_live_fine_paras: Vec<i64> = raw_paras
                .iter()
                .filter_map(|p| {
                    let has_deleted_child = arr(p.get("items"), "항 items").iter().any(|it| {
                        flag_on(it.get("deleted"))
                            || arr(it.get("subs"), "호 subs")
                                .iter()
                                .any(|s| flag_on(s.get("deleted")))
                    });
                    has_deleted_child.then(|| i_of(p.get("no"), "항 번호"))
                })
                .collect();
            // 문맥 골격(`context: true`)에서 조·항·호·목 본문이 모두 비어 있으면
            // `codes_sorted` 와 `fine_text` 만 보존하고 빈 `Para`/`Item` 트리는 적재하지 않는다 (#576).
            if context
                && text.as_deref().unwrap_or("").is_empty()
                && !para_array_has_text(raw_paras)
            {
                if fine_text.is_some() {
                    articles.push(Article {
                        code,
                        title: String::new(),
                        text: Some(String::new()),
                        deleted,
                        future,
                        no_sem,
                        own_name: own_name.clone(),
                        paras: Vec::new(),
                        fine_text,
                        deleted_paras,
                        non_live_fine_paras,
                    });
                }
                continue;
            }
            let mut paras = Vec::new();
            for p in raw_paras {
                let pno = i_of(p.get("no"), "항 번호");
                let ptext = s_of(p.get("text"), "항 text");
                let pdel = flag_on(p.get("deleted"));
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
                            deleted: flag_on(s.get("deleted")),
                        })
                        .collect();
                    let idel = flag_on(it.get("deleted"));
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
                paras.push(Para {
                    no: pno,
                    text: ptext,
                    deleted: pdel,
                    items,
                });
            }
            articles.push(Article {
                code,
                title: s_of(a.get("title"), "조 title"),
                text,
                deleted,
                future,
                no_sem,
                own_name,
                paras,
                fine_text,
                deleted_paras,
                non_live_fine_paras,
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
                        eprintln!(
                            "경고: 법령 {} ({:?}) 의 별표 번호가 중복된다: kind {} code {}",
                            id, name, kind, code
                        );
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
        let doc = match v.get("doc") {
            Some(Value::String(s)) => s.clone(),
            None | Some(Value::Null) => String::new(),
            Some(other) => panic!("법령 doc 가 문자열이 아니다: {}", other),
        };
        let old_version = identity_flag(v.get("old_version"), "법령 old_version");
        let expired = parse_expired(v.get("expired"));
        // #20: 생산자 level 은 0..=9 정수만 받는다. 문자열·실수·범위 밖을
        // 조용히 접으면 위계 비교가 뒤집힌 채 성공 처리된다(INV-03·INV-04).
        let level = match v.get("level") {
            None | Some(Value::Null) => None,
            Some(Value::Number(n)) => match n.as_i64() {
                Some(i) if (0..=9).contains(&i) => Some(i),
                _ => panic!("법령 level 은 0..=9 정수여야 한다: {}", n),
            },
            Some(other) => panic!("법령 level 은 0..=9 정수여야 한다: {}", other),
        };
        // codes_sorted 도 units 와 같은 현행 범위다: 보조/연혁 문서와 조 전체가 만료된 코드는
        // 범위 전개(kfine)에 현행처럼 다시 들어오지 않게 뺀다 (#20 리뷰).
        let own_name = own_name_of(v.get("own_name"), "법령");
        if out_of_sem_scope(&doc, old_version, &own_name) {
            codes_sorted.clear();
        } else {
            codes_sorted.retain(|code| !expired_at_rows(&expired, *code, 0, 0));
        }
        Law {
            id,
            name,
            kind: match v.get("kind") {
                Some(Value::String(s)) => Some(s.clone()),
                None | Some(Value::Null) => None,
                Some(other) => panic!("법령 kind 가 문자열이 아니다: {}", other),
            },
            context,
            doc,
            old_version,
            effective: edition_of(v.get("effective"), "법령 effective"),
            doc_date: edition_of(v.get("doc_date"), "법령 doc_date"),
            mst: edition_of(v.get("mst"), "법령 mst"),
            prom_date: edition_of(v.get("prom_date"), "법령 prom_date"),
            expired,
            level,
            own_name,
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
        if !law.art_live(a) {
            continue;
        }
        out.push((
            a.code,
            0,
            0,
            heading().sub1(a.text.as_deref().unwrap_or(""), ""),
        ));
        for p in &a.paras {
            if !law.para_live(a, p) {
                continue;
            }
            out.push((a.code, p.no, 0, p.text.clone()));
            for it in &p.items {
                if !law.item_live(a, p, it) {
                    continue;
                }
                let subs: Vec<&str> = it
                    .subs
                    .iter()
                    .filter(|s| law.sub_live(a, p, it, s))
                    .map(|s| s.text.as_str())
                    .collect();
                out.push((
                    a.code,
                    p.no,
                    it.no,
                    format!("{} {}", it.text, subs.join(" ")),
                ));
            }
        }
    }
    out
}

/// 생산자(`klaw-xml::kdocs`) 위계 표와 같은 순서 (#20). 부분열 검사가 이 순서를 탄다.
const LEVEL: [(&str, i64); 17] = [
    ("중앙선거관리위원회규칙", 3),
    ("헌법재판소규칙", 3),
    ("대법원규칙", 3),
    ("감사원규칙", 3),
    ("대통령령", 2),
    ("국회규칙", 3),
    ("총리령", 3),
    ("헌법", 0),
    ("법률", 1),
    ("부령", 3),
    ("훈령", 4),
    ("예규", 4),
    ("고시", 4),
    ("공고", 4),
    ("지침", 4),
    ("조례", 5),
    ("규칙", 6),
];

/// `C` + 10진 숫자 4자리 종류 코드. 생산자와 같이 유니코드 10진 숫자도 코드로 보되,
/// 조례 판정은 원문 `C0001` 과만 견준다 (#20).
fn kind_code_level(kt: &str) -> Option<i64> {
    let cs: Vec<char> = kt.chars().collect();
    if cs.len() != 5 || cs[0] != 'C' || !cs[1..].iter().all(|&c| klaw_xml::py::is_decimal(c)) {
        return None;
    }
    Some(if kt == "C0001" { 5 } else { 6 })
}

/// 생산자(`klaw-xml::kdocs::level_of`)와 같은 폴백 계산 (#20).
/// 입력에 생산자 `level` 이 있으면 그 값을 쓰고, 없을 때만 이 계산으로 구한다.
pub fn level_of(kind: Option<&str>, name: &str) -> i64 {
    let kt = kind.unwrap_or("").trim();
    if name == "대한민국헌법" || kt == "헌법" {
        return 0;
    }
    if let Some(v) = kind_code_level(kt) {
        return v;
    }
    if matches!(
        kt,
        "학칙" | "학교규정" | "학교규칙" | "규정" | "내규" | "세칙" | "요령"
    ) || kt.starts_with("학교")
        || kt.contains("공단")
        || kt.contains("공공기관")
    {
        return 4;
    }
    if let Some((_, v)) = LEVEL.iter().find(|(n, _)| *n == kt) {
        return *v;
    }
    for (n, v) in LEVEL {
        if kt.contains(n) {
            return v;
        }
    }
    let n = name.trim();
    if n.ends_with("시행령") {
        2
    } else if n.ends_with("시행규칙") {
        3
    } else if n.ends_with("조례") {
        5
    } else if n.ends_with("법") || n.ends_with("법률") {
        1
    } else {
        4
    }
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
    fn level_of_matches_producer_fallback() {
        // #20: 생산자(klaw-xml) 계산과 같은 폴백이어야 한다.
        assert_eq!(level_of(Some(""), "시험규정"), 4, "모르는 종류·이름은 4");
        assert_eq!(level_of(None, "대한민국헌법"), 0, "헌법 이름은 0");
        assert_eq!(level_of(Some(" 법률 "), "민법"), 1, "종류 앞뒤 공백 제거");
        assert_eq!(
            level_of(Some(""), "시험법 시행령 "),
            2,
            "이름 앞뒤 공백 제거"
        );
        assert_eq!(level_of(Some(""), "시험법"), 1, "법으로 끝나면 1");
        assert_eq!(level_of(Some("C0001"), "서울특별시 조례"), 5);
        assert_eq!(level_of(Some("C0002"), "서울특별시 규칙"), 6);
    }

    #[test]
    fn producer_level_overrides_recompute() {
        // #20: 결정례 level 9 는 종류·이름 재계산(1)으로 덮으면 안 된다.
        let raw: serde_json::Value = serde_json::from_str(
            r#"{"id":"C1","name":"시험결정례","kind":"법률","level":9,"articles":[],"annexes":[]}"#,
        )
        .unwrap();
        assert_eq!(super::Law::from_value(&raw).hierarchy_level(), 9);
        // level 이 없으면 생산자 계산 폴백(모르는 종류·이름은 4).
        let bare: serde_json::Value = serde_json::from_str(
            r#"{"id":"C2","name":"시험규정","kind":"","articles":[],"annexes":[]}"#,
        )
        .unwrap();
        assert_eq!(super::Law::from_value(&bare).hierarchy_level(), 4);
    }

    #[test]
    #[should_panic(expected = "level 은 0..=9")]
    fn producer_level_rejects_string() {
        let raw: serde_json::Value = serde_json::from_str(
            r#"{"id":"C3","name":"시험법","kind":"법률","level":"9","articles":[],"annexes":[]}"#,
        )
        .unwrap();
        let _ = super::Law::from_value(&raw);
    }

    #[test]
    #[should_panic(expected = "level 은 0..=9")]
    fn producer_level_rejects_out_of_range() {
        let raw: serde_json::Value = serde_json::from_str(
            r#"{"id":"C4","name":"시험법","kind":"법률","level":10,"articles":[],"annexes":[]}"#,
        )
        .unwrap();
        let _ = super::Law::from_value(&raw);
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

    use super::{units, Law};

    fn unit_json() -> serde_json::Value {
        serde_json::json!({"id": "L1", "name": "시험법", "kind": "법률", "annexes": [],
            "articles": [
                {"code": 1000, "text": "제1조(목적) 100만원", "paras": []},
                {"code": 2000, "text": "제2조 시행 전 500만원", "future": true,
                 "paras": [{"no": 1, "text": "시행 전 항 500만원", "items": []}]},
                {"code": 3000, "text": "제3조 별표", "no_sem": true, "paras": []},
                {"code": 4000, "text": "제4조 만료", "paras": [
                    {"no": 1, "text": "만료 항 900만원", "items": []},
                    {"no": 2, "text": "현행 항 100만원", "items": []}
                ]}
            ],
            "expired": [[4000, 1, 0, [2020, 1, 1], true]]})
    }

    /// #840: klaw-num units 가 시행 전(future)·no_sem·만료 단위를 현행 금액으로 스캔하지 않는다.
    #[test]
    fn issue_840_units_skip_future_expired_no_sem() {
        let l = Law::from_value(&unit_json());
        let got: Vec<(i64, i64, i64)> = units(&l)
            .into_iter()
            .map(|(a, p, i, _)| (a, p, i))
            .collect();
        assert_eq!(
            got,
            vec![(1000, 0, 0), (4000, 0, 0), (4000, 2, 0)],
            "{got:?}"
        );
        assert_eq!(
            l.codes_sorted,
            vec![1000, 4000],
            "future·no_sem 제외, 항만 만료된 조는 범위 유지"
        );
        // 조 전체가 만료된 코드는 codes_sorted 에서도 뺀다
        let mut whole = unit_json();
        whole["expired"] = serde_json::json!([
            [1000, 0, 0, [2020, 1, 1], true],
            [4000, 1, 0, [2020, 1, 1], true]
        ]);
        assert_eq!(Law::from_value(&whole).codes_sorted, vec![4000]);
        // 양성 대조: 만료 표지가 없으면 4000 제1항이 남는다
        let mut ok = unit_json();
        ok.as_object_mut().unwrap().remove("expired");
        assert!(units(&Law::from_value(&ok))
            .iter()
            .any(|(a, p, _, _)| *a == 4000 && *p == 1));
    }

    /// #840: 모양·달력 오류 expired 는 조용히 넘기지 않고 멈춘다. 양성: 올바른 행은 통과.
    #[test]
    fn issue_840_malformed_expired_stops() {
        let ok = Law::from_value(&unit_json());
        assert_eq!(ok.expired.len(), 1);
        for bad in [
            serde_json::json!([[4000, 0, 0, [2020, 13, 1], true]]),
            serde_json::json!([[4000, 0, 0, [2020, 1, 1], "yes"]]),
            serde_json::json!({"not": "list"}),
            serde_json::json!([[4000, 0, 0, [2020, 1, 1], true, "junk"]]),
            serde_json::json!([[-5, -1, -2, [0, 2, 29], true]]),
        ] {
            let mut v = unit_json();
            v["expired"] = bad.clone();
            let r = std::panic::catch_unwind(|| Law::from_value(&v));
            assert!(r.is_err(), "{bad}");
        }
    }

    /// #841: 보조 문서·연혁 문서(doc·old_version)는 단위 스캔에서 빠진다.
    #[test]
    fn issue_841_doc_scope_excludes_units() {
        let mut v = unit_json();
        v["doc"] = serde_json::json!("thdCmp_cite");
        assert!(units(&Law::from_value(&v)).is_empty());
        assert!(
            Law::from_value(&v).codes_sorted.is_empty(),
            "범위 전개 코드도 비운다"
        );
        let mut v = unit_json();
        v["old_version"] = serde_json::json!(true);
        assert!(units(&Law::from_value(&v)).is_empty());
        assert!(
            Law::from_value(&v).codes_sorted.is_empty(),
            "범위 전개 코드도 비운다"
        );
        let l = Law::from_value(&unit_json());
        assert!(!units(&l).is_empty());
    }

    /// #20: 삼단비교처럼 기준 법령이 조마다 다른 문서(`own_name`)는 문서 이름 기준으로
    /// 금액 스캔하지 않는다. `doc` 가 빠져도 `own_name` 자체가 보조 문서 표지다.
    #[test]
    fn issue_20_own_name_excludes_units_and_codes() {
        let mut v = unit_json();
        v["name"] = serde_json::json!("시험법 삼단비교");
        v["own_name"] = serde_json::json!("시험법");
        v["articles"][0]["own_name"] = serde_json::json!("시험법");
        v["articles"][3]["own_name"] = serde_json::json!("시험법 시행령");
        let l = Law::from_value(&v);
        assert!(
            units(&l).is_empty(),
            "own_name 조는 문서 이름으로 스캔하지 않는다"
        );
        assert!(l.codes_sorted.is_empty(), "범위 전개 코드도 비운다");
        // 조 수준 own_name 만 있어도 그 조 코드·단위는 빠진다.
        let mut v = unit_json();
        v["articles"][0]["own_name"] = serde_json::json!("시험법 시행령");
        let l = Law::from_value(&v);
        assert!(
            !l.codes_sorted.contains(&1000) && l.codes_sorted.contains(&4000),
            "{:?}",
            l.codes_sorted
        );
        assert!(units(&l).iter().all(|(a, _, _, _)| *a != 1000));
        // 양성 대조: own_name 이 없거나 null 이면 현행 법령으로 스캔한다.
        let mut v = unit_json();
        v["own_name"] = serde_json::Value::Null;
        v["articles"][0]["own_name"] = serde_json::Value::Null;
        assert!(!units(&Law::from_value(&v)).is_empty());
        // 모양 오류는 조용히 버리지 않는다.
        let mut v = unit_json();
        v["articles"][0]["own_name"] = serde_json::json!(123);
        assert!(std::panic::catch_unwind(|| Law::from_value(&v)).is_err());
    }

    /// #2: RecordId 참조는 정체성 칸에만 결합한다. 양성: 같은 정체성·다른 본문/별표/만료·다른 입력 키 순서는
    /// 같은 참조이며 `BTreeMap` 사전순 정규 JSON KAT 와 일치. 음성: id·name·kind·doc·old_version·context 가
    /// 갈리면 참조도 갈린다.
    #[test]
    fn issue_2_law_record_id_binds_identity_not_body_or_line() {
        let a = Law::from_value(&unit_json());
        assert_eq!(a.record_id().0.len(), 64);
        assert!(a
            .record_id()
            .0
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));

        // KAT 및 `BTreeMap` 사전순 정규 JSON 바이트 동치 검증(`preserve_order` on/off 무관, validNB-1/2).
        assert_eq!(
            a.record_id().0,
            "68110ca5816417f6145313ddf80d18d1f4b4ad4636b9e5c4e3a710089bfbd68b",
            "정규 JSON KAT 해시 불일치"
        );
        let mut btree = std::collections::BTreeMap::new();
        btree.insert("type", serde_json::json!("Law"));
        btree.insert("schema", serde_json::json!(super::LAW_IDENTITY_SCHEMA_V1));
        btree.insert("old_version", serde_json::json!(false));
        btree.insert("prom_date", serde_json::json!(""));
        btree.insert("name", serde_json::json!("시험법"));
        btree.insert("mst", serde_json::json!(""));
        btree.insert("effective", serde_json::json!(""));
        btree.insert("doc_date", serde_json::json!(""));
        btree.insert("kind", serde_json::json!("법률"));
        btree.insert("id", serde_json::json!("L1"));
        btree.insert("doc", serde_json::json!(""));
        btree.insert("context", serde_json::json!(false));
        assert_eq!(
            a.record_id(),
            klaw_spec::RecordId::from_canonical_json(&btree).unwrap(),
            "정적 구조체 직렬화는 BTreeMap 사전순 정규 JSON 과 바이트 단위로 같아야 한다"
        );

        // 판본 칸을 서로 다른 비어 있지 않은 값으로 모두 채운 KAT (#85 validNB2):
        // klaw-tables·klaw-resolve·klaw-check와 같은 해시를 고정해 칸 순열 뮤턴트를 잡는다.
        let mut full = unit_json();
        full["effective"] = serde_json::json!("20260101");
        full["doc_date"] = serde_json::json!("20251225");
        full["mst"] = serde_json::json!("123456");
        full["prom_date"] = serde_json::json!("20250101");
        assert_eq!(
            Law::from_value(&full).record_id().0,
            "9c9f241284168d2e345e83f71cc07c94b223b1a0fdd18fc4d41a2de5486e8f3c",
            "판본 만재 KAT는 타 크레이트와 같은 해시여야 한다"
        );

        let mut body_changed = unit_json();
        body_changed["articles"][0]["text"] = serde_json::json!("제1조(목적) 200만원으로 개정");
        body_changed["annexes"] =
            serde_json::json!([{"kind": 1, "code": 1000, "title": "별표", "text": "100원"}]);
        body_changed["expired"] = serde_json::json!([]);
        body_changed["doc"] = serde_json::Value::Null;
        let b = Law::from_value(&body_changed);
        assert_eq!(
            a.record_id(),
            b.record_id(),
            "본문·별표·만료 변경 및 null 기본값은 법령 참조를 바꾸지 않는다"
        );

        for (key, val) in [
            ("id", serde_json::json!("L2")),
            ("name", serde_json::json!("다른시험법")),
            ("kind", serde_json::json!("대통령령")),
            ("kind", serde_json::Value::Null),
            ("kind", serde_json::json!("")),
            ("doc", serde_json::json!("thdCmp_cite")),
            ("old_version", serde_json::json!(true)),
            ("context", serde_json::json!(true)),
            ("effective", serde_json::json!("20260101")),
            ("doc_date", serde_json::json!("20251225")),
            ("mst", serde_json::json!("123456")),
            ("prom_date", serde_json::json!("20250101")),
        ] {
            let mut v = unit_json();
            v[key] = val.clone();
            assert_ne!(
                a.record_id(),
                Law::from_value(&v).record_id(),
                "{key}={val} 가 갈리면 참조도 갈린다"
            );
        }

        // `kind` 정규화 규약: null·누락·`""` 는 모두 `""` 로 접혀 같은 참조다
        // (`klaw-tables::law::Law.kind` 의 `#[serde(default)] String`, `level_of` 의 `unwrap_or("")` 와 일치).
        let mut kind_null = unit_json();
        kind_null["kind"] = serde_json::Value::Null;
        let mut kind_empty = unit_json();
        kind_empty["kind"] = serde_json::json!("");
        let mut kind_missing = unit_json();
        kind_missing.as_object_mut().unwrap().remove("kind");
        assert_eq!(
            Law::from_value(&kind_null).record_id(),
            Law::from_value(&kind_empty).record_id(),
            "kind: null 은 kind: \"\" 와 같은 정체성이다"
        );
        assert_eq!(
            Law::from_value(&kind_missing).record_id(),
            Law::from_value(&kind_empty).record_id(),
            "kind 누락은 kind: \"\" 와 같은 정체성이다"
        );

        // 판본 칸 정규화 규약: 누락·null·"" 는 같은 "" 이고, 정수 날짜·일련번호는 십진 문자열과 같다.
        for key in ["effective", "doc_date", "mst", "prom_date"] {
            let mut null_v = unit_json();
            null_v[key] = serde_json::Value::Null;
            let mut empty_v = unit_json();
            empty_v[key] = serde_json::json!("");
            assert_eq!(
                Law::from_value(&null_v).record_id(),
                Law::from_value(&empty_v).record_id(),
                "{key}: null 은 {key}: \"\" 와 같은 정체성이다"
            );
            assert_eq!(
                Law::from_value(&empty_v).record_id(),
                a.record_id(),
                "{key}: \"\" 는 누락과 같은 정체성이다"
            );
        }
        let mut eff_int = unit_json();
        eff_int["effective"] = serde_json::json!(20260101);
        let mut eff_str = unit_json();
        eff_str["effective"] = serde_json::json!("20260101");
        assert_eq!(
            Law::from_value(&eff_int).record_id(),
            Law::from_value(&eff_str).record_id(),
            "effective 정수와 십진 문자열은 같은 판본이다"
        );

        // 비-8자리 정수 effective 도 십진 문자열과 같은 판본이다(정수는 `to_string()` 그대로 접고
        // 0 으로 채우지 않는다 — `{:08}` 패딩 뮤턴트 사살).
        for (int_val, str_val) in [(42_i64, "42"), (0_i64, "0"), (-5_i64, "-5")] {
            let mut int_v = unit_json();
            int_v["effective"] = serde_json::json!(int_val);
            let mut str_v = unit_json();
            str_v["effective"] = serde_json::json!(str_val);
            assert_eq!(
                Law::from_value(&int_v).record_id(),
                Law::from_value(&str_v).record_id(),
                "effective 정수 {int_val} 와 문자열 {str_val:?} 은 같은 판본이다"
            );
        }

        // 음성 대조: 정수 42 는 선행 0·후행 공백·0 패딩 문자열과 다른 판본이다(문자열 판본 칸은 그대로 접힌다).
        let mut eff_42 = unit_json();
        eff_42["effective"] = serde_json::json!(42);
        for s in ["042", "42 ", "00000042"] {
            let mut other = unit_json();
            other["effective"] = serde_json::json!(s);
            assert_ne!(
                Law::from_value(&eff_42).record_id(),
                Law::from_value(&other).record_id(),
                "effective 정수 42 와 문자열 {s:?} 는 다른 판본이다"
            );
        }

        // NFC 정규화: NFD 로 분해된 이름·종류는 NFC 원본과 같은 참조다.
        let mut nfd = unit_json();
        nfd["name"] =
            serde_json::json!("\u{1109}\u{1175}\u{1112}\u{1165}\u{11b7}\u{1107}\u{1165}\u{11b8}");
        nfd["kind"] = serde_json::json!("\u{1107}\u{1165}\u{11b8}\u{1105}\u{1172}\u{11af}");
        assert_eq!(
            Law::from_value(&nfd).record_id(),
            a.record_id(),
            "NFD 이름·종류는 NFC 원본과 같은 정체성이다"
        );
    }

    /// #2 BLK-1: `klaw-xml` 실제 출력 모양 그대로인 행정규칙 두 판본의 충돌 방지(INV-10 양성/음성 대조).
    /// 같은 행정규칙ID·이름·종류로 `prom_date`(공포일자)만 다른 두 `<AdmRulService>` 입력을
    /// `klaw_xml::parse_law_bytes` 로 파싱하면 `effective=""` 이고 `mst`·`doc_date` 키가 없으며
    /// `prom_date` 만 다르다. 예전 페이로드는 이 둘에 같은 `record_id` 를 냈다.
    #[test]
    fn issue_2_admrul_prom_date_separates_editions_from_xml_shape() {
        let xml = |prom: &str, body: &str| {
            format!(
                r#"<AdmRulService>
            <행정규칙기본정보>
                <행정규칙ID>2100000200001</행정규칙ID>
                <행정규칙명>시험 행정규칙</행정규칙명>
                <행정규칙종류>훈령</행정규칙종류>
                <공포일자>{prom}</공포일자>
            </행정규칙기본정보>
            <조문내용>{body}</조문내용>
        </AdmRulService>"#
            )
        };
        let out = |file: &str, prom: &str, body: &str| -> serde_json::Value {
            let law =
                klaw_xml::parse_law_bytes(file, xml(prom, body).as_bytes(), false, None, false)
                    .expect("klaw-xml parse");
            serde_json::to_value(&law).expect("klaw-xml json")
        };
        let body = "제1조(목적) 이 훈령은 시험을 목적으로 한다.";
        let a = out("2100000276532.xml", "20260326", body);
        let b = out("2100000289876.xml", "20261217", body);
        for j in [&a, &b] {
            assert_eq!(
                j["effective"], "",
                "klaw-xml 행정규칙은 effective 가 빈다: {j}"
            );
            assert!(
                j.get("mst").is_none(),
                "klaw-xml 출력에는 mst 키가 없다: {j}"
            );
            assert!(
                j.get("doc_date").is_none(),
                "klaw-xml 출력에는 doc_date 키가 없다: {j}"
            );
        }
        assert_eq!(a["id"], b["id"], "두 입력은 같은 행정규칙ID 다");
        assert_ne!(a["prom_date"], b["prom_date"], "두 판본은 공포일만 다르다");
        let ra = Law::from_value(&a).record_id();
        let rb = Law::from_value(&b).record_id();
        assert_ne!(
            ra, rb,
            "공포일만 다른 두 행정규칙 판본이 같은 RecordId 를 받는다"
        );
        // 양성 대조: 같은 공포일이면 파일 이름과 조문 본문이 달라도 같은 판본 참조다.
        let a2 = out(
            "renamed.xml",
            "20260326",
            "제1조(목적) 이 훈령은 다른 조문이다.",
        );
        assert_eq!(
            Law::from_value(&a2).record_id(),
            ra,
            "같은 판본은 파일 이름·본문에 결합하지 않는다"
        );
        // klaw-tables·klaw-resolve·klaw-check 와 같은 해시 고정(4크레이트 정렬).
        assert_eq!(
            ra.0, "5b0705dadfa71aafb5b94248764d84a62a5b83ec3504fa17061e62e10a7ad2af",
            "klaw-xml 행정규칙 판본 KAT가 타 크레이트와 같아야 한다"
        );
    }

    /// #2 validNB-1: `klaw-num` 정체성 참거짓 칸(`context`·`old_version`)은 다른 세 크레이트처럼
    /// JSON true/false 만 받는다. null·누락은 거짓, 문자열 `"false"`·숫자는 판정을 뒤집지 않고 멈춘다.
    /// 조문의 `deleted`·`future`·`no_sem` 은 `flag_on` 계약으로 읽는다 (#19, #149 NB-A).
    #[test]
    fn identity_flags_reject_string_false_and_numbers() {
        let mut v = unit_json();
        v["context"] = serde_json::Value::Null;
        v["old_version"] = serde_json::Value::Null;
        let l = Law::from_value(&v);
        assert!(!l.context && !l.old_version, "null 은 거짓으로 접는다");
        let mut v = unit_json();
        v.as_object_mut().unwrap().remove("context");
        v.as_object_mut().unwrap().remove("old_version");
        let l = Law::from_value(&v);
        assert!(!l.context && !l.old_version, "누락은 거짓이다");
        let mut v = unit_json();
        v["context"] = serde_json::json!(true);
        v["old_version"] = serde_json::json!(true);
        let l = Law::from_value(&v);
        assert!(l.context && l.old_version, "JSON true 는 참이다");
        for (key, val) in [
            ("context", serde_json::json!("false")),
            ("context", serde_json::json!("true")),
            ("context", serde_json::json!(0)),
            ("context", serde_json::json!(1)),
            ("old_version", serde_json::json!("false")),
            ("old_version", serde_json::json!(0)),
            ("old_version", serde_json::json!([])),
        ] {
            let mut bad = unit_json();
            bad[key] = val.clone();
            let r = std::panic::catch_unwind(|| Law::from_value(&bad));
            assert!(r.is_err(), "정체성 칸 {key}={val} 가 오류 없이 접혔다");
        }
    }
}

#[cfg(test)]
mod issue_149_nb_a_tests {
    use super::{flag_on, units, Law};
    use serde_json::{json, Value};

    fn base_law(articles: Value) -> Value {
        json!({"id": "L149", "name": "시험법", "kind": "법률", "annexes": [], "articles": articles})
    }

    /// #149 NB-A: `flag_on` 이 거짓 표기 문자열과 수치 0 문자열을 모두 거짓으로 보고,
    /// 참 표기·날짜 문자열·불리언·배열은 기존대로 참으로 본다 (INV-10 양성/음성 대조).
    #[test]
    fn issue_149_flag_on_false_spellings_are_off_and_true_spellings_are_on() {
        for v in [
            "false", "False", "FALSE", " false ", "no", "No", "NO", " no ", "off", "OFF", " off ",
            "null", "NULL", "Null", "none", "NONE", "None", "0", "0.0", "-0", "", "   ",
        ] {
            assert!(!flag_on(Some(&json!(v))), "flag_on({v:?}) 는 거짓이어야 함");
        }
        assert!(!flag_on(None));
        assert!(!flag_on(Some(&Value::Null)));
        assert!(!flag_on(Some(&json!(false))));
        assert!(!flag_on(Some(&json!(0))));
        assert!(!flag_on(Some(&json!(0.0))));
        assert!(!flag_on(Some(&json!([]))));
        for v in ["true", "True", "TRUE", "1", "yes", "Yes", "2027-01-01"] {
            assert!(flag_on(Some(&json!(v))), "flag_on({v:?}) 는 참이어야 함");
        }
        assert!(flag_on(Some(&json!(true))));
        assert!(flag_on(Some(&json!(1))));
        assert!(flag_on(Some(&json!([2027, 1, 1]))));
    }

    /// #149 NB-A: 조 표지 `deleted`·`future`·`no_sem` 의 거짓 표기 문자열은 참으로 읽지 않는다.
    /// 예전에는 raw `truthy` 였으므로 비어 있지 않은 `"false"`·`"no"`·`"0"` 이 조를 삭제·시행 전·
    /// 별표 자리로 만들어 `codes_sorted` 와 `units` 에서 조를 통째로 뺐다.
    #[test]
    fn issue_149_article_deleted_future_no_sem_false_spellings_are_not_flags() {
        for (key, val) in [
            ("deleted", "false"),
            ("deleted", "no"),
            ("deleted", "0"),
            ("deleted", " off "),
            ("deleted", "null"),
            ("deleted", "none"),
            ("deleted", ""),
            ("future", "False"),
            ("future", "no"),
            ("future", "0.0"),
            ("future", "NULL"),
            ("no_sem", "none"),
            ("no_sem", "0"),
        ] {
            let mut art = json!({"code": 1000, "text": "제1조 현행 본문", "paras": []});
            art[key] = json!(val);
            let law = Law::from_value(&base_law(json!([art])));
            let a = &law.articles[0];
            assert!(
                !a.deleted && !a.future && !a.no_sem,
                "{key}={val:?} 는 거짓 표기다: deleted={} future={} no_sem={}",
                a.deleted,
                a.future,
                a.no_sem
            );
            assert_eq!(
                law.codes_sorted,
                vec![1000],
                "{key}={val:?} 조가 범위에서 빠졌다"
            );
            let got: Vec<(i64, i64, i64)> = units(&law)
                .into_iter()
                .map(|(a, p, i, _)| (a, p, i))
                .collect();
            assert_eq!(got, vec![(1000, 0, 0)], "{key}={val:?} 조 단위가 빠졌다");
        }
        // 양성 대조: 참 표기(문자열·불리언·수치 1·날짜 문자열)는 그대로 표지가 켜진다.
        for (key, val) in [
            ("deleted", json!(true)),
            ("deleted", json!("true")),
            ("deleted", json!("1")),
            ("deleted", json!("yes")),
            ("deleted", json!(1)),
            ("future", json!(true)),
            ("future", json!("true")),
            ("future", json!("2027-01-01")),
            ("future", json!(1)),
            ("no_sem", json!(true)),
            ("no_sem", json!("TRUE")),
        ] {
            let mut art = json!({"code": 1000, "text": "제1조 현행 본문", "paras": []});
            art[key] = val.clone();
            let law = Law::from_value(&base_law(json!([art])));
            assert!(
                law.codes_sorted.is_empty(),
                "{key}={val} 조가 범위에 남았다"
            );
            assert!(units(&law).is_empty(), "{key}={val} 조 단위가 남았다");
            assert!(
                !law.art_live(&law.articles[0]),
                "{key}={val} 조가 현행으로 남았다"
            );
        }
    }

    /// #149 NB-A: 항·호·목의 `deleted` 거짓 표기 문자열은 삭제로 읽지 않는다(사이트 4곳:
    /// 중복 항 판정, `deleted_paras`, `non_live_fine_paras`, `Para`/`Item`/`Sub` 필드).
    /// 예전 `truthy` 는 `"false"`·`"no"`·`"0"` 을 삭제로 뒤집어 항·호·목을 숨기고
    /// `non_live_fine_paras` 에 엉뚱한 항을 넣었다.
    #[test]
    fn issue_149_para_item_sub_deleted_false_spellings_stay_live() {
        let law = Law::from_value(&base_law(json!([{
            "code": 1000, "text": "제1조 본문", "paras": [
                {"no": 1, "text": "항 하나", "deleted": "false", "items": [
                    {"no": 1001, "text": "호 하나", "deleted": " no ", "subs": [
                        {"no": 1, "text": "목 하나", "deleted": "0"}
                    ]}
                ]}
            ]
        }])));
        let a = &law.articles[0];
        let p = &a.paras[0];
        let it = &p.items[0];
        let sb = &it.subs[0];
        assert!(
            !p.deleted && !it.deleted && !sb.deleted,
            "거짓 표기 문자열이 삭제로 읽혔다"
        );
        assert!(a.deleted_paras.is_empty(), "{:?}", a.deleted_paras);
        assert!(
            a.non_live_fine_paras.is_empty(),
            "{:?}",
            a.non_live_fine_paras
        );
        let got: Vec<(i64, i64, i64)> = units(&law)
            .into_iter()
            .map(|(a, p, i, _)| (a, p, i))
            .collect();
        assert_eq!(got, vec![(1000, 0, 0), (1000, 1, 0), (1000, 1, 1001)]);
        let item_text = units(&law)
            .into_iter()
            .find(|(_, p, i, _)| *p == 1 && *i == 1001)
            .map(|(_, _, _, t)| t)
            .unwrap();
        assert!(
            item_text.contains("호 하나") && item_text.contains("목 하나"),
            "{item_text}"
        );

        // 양성 대조 (항 삭제): 참 표기면 항이 살아 있지 않고 `deleted_paras` 에 남는다.
        for d in [json!(true), json!("true"), json!("1")] {
            let law = Law::from_value(&base_law(json!([{
                "code": 1000, "text": "제1조 본문", "paras": [
                    {"no": 1, "text": "항 하나", "deleted": d, "items": []}
                ]
            }])));
            let a = &law.articles[0];
            assert!(a.paras[0].deleted, "{d} 항 삭제가 꺼졌다");
            assert_eq!(a.deleted_paras, vec![1], "{d}");
            assert!(!law.para_live(a, &a.paras[0]), "{d}");
            let got: Vec<(i64, i64, i64)> = units(&law)
                .into_iter()
                .map(|(a, p, i, _)| (a, p, i))
                .collect();
            assert_eq!(got, vec![(1000, 0, 0)], "{d}: {got:?}");
        }
        // 양성 대조 (호 삭제): 참 표기면 호가 빠지고 그 항이 `non_live_fine_paras` 에 들어간다.
        for d in [json!(true), json!("true"), json!("1")] {
            let law = Law::from_value(&base_law(json!([{
                "code": 1000, "text": "제1조 본문", "paras": [
                    {"no": 1, "text": "항 하나", "items": [
                        {"no": 1001, "text": "호 하나", "deleted": d, "subs": []}
                    ]}
                ]
            }])));
            let a = &law.articles[0];
            assert!(a.paras[0].items[0].deleted, "{d} 호 삭제가 꺼졌다");
            assert_eq!(a.non_live_fine_paras, vec![1], "{d}");
            assert!(!law.item_live(a, &a.paras[0], &a.paras[0].items[0]), "{d}");
            let got: Vec<(i64, i64, i64)> = units(&law)
                .into_iter()
                .map(|(a, p, i, _)| (a, p, i))
                .collect();
            assert_eq!(got, vec![(1000, 0, 0), (1000, 1, 0)], "{d}: {got:?}");
        }
        // 양성 대조 (목 삭제): 참 표기면 목이 빠지고 그 항이 `non_live_fine_paras` 에 들어간다.
        for d in [json!(true), json!("true"), json!("yes")] {
            let law = Law::from_value(&base_law(json!([{
                "code": 1000, "text": "제1조 본문", "paras": [
                    {"no": 1, "text": "항 하나", "items": [
                        {"no": 1001, "text": "호 하나", "subs": [
                            {"no": 1, "text": "목 하나", "deleted": d}
                        ]}
                    ]}
                ]
            }])));
            let a = &law.articles[0];
            assert!(a.paras[0].items[0].subs[0].deleted, "{d} 목 삭제가 꺼졌다");
            assert_eq!(a.non_live_fine_paras, vec![1], "{d}");
            let u = units(&law);
            let item_text = u
                .iter()
                .find(|(_, p, i, _)| *p == 1 && *i == 1001)
                .map(|(_, _, _, t)| t.clone())
                .unwrap();
            assert!(
                item_text.contains("호 하나") && !item_text.contains("목 하나"),
                "{d}: {item_text}"
            );
        }
    }

    /// #149 NB-A: 삭제 거짓 표기 항·호 사본은 중복 번호(`dup_paras`·`dup_items`) 판정에 참여한다.
    /// 예전에는 `"false"`·`"0"` 사본이 삭제로 읽혀 중복이 조용히 빠졌다.
    #[test]
    fn issue_149_duplicate_para_and_item_with_false_spelling_are_counted() {
        // 중복 항: 같은 항 번호 사본 하나가 `deleted: "false"` 거짓 표기다.
        let law = Law::from_value(&base_law(json!([{
            "code": 1000, "text": "제1조 본문", "paras": [
                {"no": 1, "text": "첫 항", "items": []},
                {"no": 1, "text": "둘째 항", "deleted": "false", "items": []}
            ]
        }])));
        assert!(law.dup_paras.contains(&(1000, 1)), "{:?}", law.dup_paras);
        // 중복 호: 같은 항 안의 같은 호 번호 사본 하나가 `deleted: "0"` 거짓 표기다.
        let law = Law::from_value(&base_law(json!([{
            "code": 1000, "text": "제1조 본문", "paras": [
                {"no": 1, "text": "첫 항", "items": [
                    {"no": 1001, "text": "첫 호", "subs": []},
                    {"no": 1001, "text": "둘째 호", "deleted": "0", "subs": []}
                ]}
            ]
        }])));
        assert!(
            law.dup_items.contains(&(1000, 1, 1001)),
            "{:?}",
            law.dup_items
        );

        // 양성 대조: 삭제 참 표기 사본은 중복으로 세지 않는다.
        let law = Law::from_value(&base_law(json!([{
            "code": 1000, "text": "제1조 본문", "paras": [
                {"no": 1, "text": "첫 항", "items": []},
                {"no": 1, "text": "둘째 항", "deleted": true, "items": []}
            ]
        }])));
        assert!(law.dup_paras.is_empty(), "{:?}", law.dup_paras);
        let law = Law::from_value(&base_law(json!([{
            "code": 1000, "text": "제1조 본문", "paras": [
                {"no": 1, "text": "첫 항", "items": [
                    {"no": 1001, "text": "첫 호", "subs": []},
                    {"no": 1001, "text": "둘째 호", "deleted": "true", "subs": []}
                ]}
            ]
        }])));
        assert!(law.dup_items.is_empty(), "{:?}", law.dup_items);
    }
}
