//! 입력 법령 AST (klawc.parse_law_xml 이 만드는 dict 중 이 단계가 읽는 칸만).

use crate::json::J;
use crate::py::is_space;
use crate::re::rx;
use regex::Regex;
use serde::de::Error as _;
use serde::de::{Deserializer, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use unicode_normalization::UnicodeNormalization;

/// `context`·`deleted`·`future` 같은 참거짓 칸. 파이썬 truthiness 대신 **JSON true/false 만** 받는다 (#765).
/// 문자열 `"false"`·숫자·null 을 그대로 읽으면 판정이 조용히 뒤집혔다(문자열 `"false"` 는 참).
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Flag(pub bool);

impl<'de> Deserialize<'de> for Flag {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        strict_flag(deserializer, "참거짓 칸")
    }
}

/// 칸 이름을 붙여 true/false 만 받는다. 다른 꼴이면 `true/false 만 받습니다 (받은 값: …)` 로 멈춘다 (#765).
fn strict_flag<'de, D: Deserializer<'de>>(deserializer: D, name: &str) -> Result<Flag, D::Error> {
    struct V<'a>(&'a str);
    impl<'de> Visitor<'de> for V<'_> {
        type Value = Flag;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "`{}` 는 true/false 만 받습니다", self.0)
        }
        fn visit_bool<E: serde::de::Error>(self, v: bool) -> Result<Flag, E> {
            Ok(Flag(v))
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Flag, E> {
            Err(E::custom(format!(
                "`{}` 는 true/false 만 받습니다 (받은 값: {:?})",
                self.0, v
            )))
        }
        fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Flag, E> {
            self.visit_str(&v)
        }
        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Flag, E> {
            Err(E::custom(format!(
                "`{}` 는 true/false 만 받습니다 (받은 값: {})",
                self.0, v
            )))
        }
        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Flag, E> {
            Err(E::custom(format!(
                "`{}` 는 true/false 만 받습니다 (받은 값: {})",
                self.0, v
            )))
        }
        fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Flag, E> {
            Err(E::custom(format!(
                "`{}` 는 true/false 만 받습니다 (받은 값: {})",
                self.0, v
            )))
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<Flag, E> {
            Err(E::custom(format!(
                "`{}` 는 true/false 만 받습니다 (받은 값: null)",
                self.0
            )))
        }
        fn visit_none<E: serde::de::Error>(self) -> Result<Flag, E> {
            self.visit_unit()
        }
        fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Flag, D2::Error> {
            strict_flag(d, self.0)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Flag, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Err(A::Error::custom(format!(
                "`{}` 는 true/false 만 받습니다 (받은 값: 배열)",
                self.0
            )))
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Flag, A::Error> {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Err(A::Error::custom(format!(
                "`{}` 는 true/false 만 받습니다 (받은 값: 객체)",
                self.0
            )))
        }
    }
    deserializer.deserialize_any(V(name))
}

fn de_context<'de, D: Deserializer<'de>>(d: D) -> Result<Flag, D::Error> {
    strict_flag(d, "context")
}
fn de_deleted<'de, D: Deserializer<'de>>(d: D) -> Result<Flag, D::Error> {
    strict_flag(d, "deleted")
}
fn de_future<'de, D: Deserializer<'de>>(d: D) -> Result<Flag, D::Error> {
    strict_flag(d, "future")
}
fn de_no_sem<'de, D: Deserializer<'de>>(d: D) -> Result<Flag, D::Error> {
    strict_flag(d, "no_sem")
}
fn de_old_version<'de, D: Deserializer<'de>>(d: D) -> Result<Flag, D::Error> {
    strict_flag(d, "old_version")
}

/// 기준 법령 이름(`own_name`, #20). 삼단비교·연계조문은 조마다, 별표·신구법은 문서 단위로
/// 기준 법령이 따로 있어 문서 이름이 본문의 법령이 아니다. 없거나 null 이면 `None`,
/// 문자열이 아닌 형은 손상 입력이라 오류로 낸다(조용히 버리면 문서 이름으로 스캔된다).
fn de_own_name<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let v = Value::deserialize(d)?;
    match v {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s)),
        other => Err(D::Error::custom(format!(
            "own_name 은 문자열이어야 한다: {other}"
        ))),
    }
}

/// 생산자(`klaw-xml`)가 실은 법령 위계 `level` (#20). 결정례 9·별표 강제 위계처럼
/// 종류·이름 재계산으로는 복원할 수 없는 값이 있어, 있으면 그대로 쓴다.
/// 없거나 null 이면 `None`(소비자가 생산자 계산과 같은 폴백으로 다시 계산한다).
/// 문자열·실수·범위 밖 정수는 손상 입력이라 조용히 접지 않고 오류로 낸다(INV-03·INV-04).
fn de_level<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    let v = Value::deserialize(d)?;
    match v {
        Value::Null => Ok(None),
        Value::Number(n) => match n.as_i64() {
            Some(i) if (0..=9).contains(&i) => Ok(Some(i)),
            _ => Err(D::Error::custom(format!(
                "법령 level 은 0..=9 정수여야 한다: {n}"
            ))),
        },
        other => Err(D::Error::custom(format!(
            "법령 level 은 0..=9 정수여야 한다: {other}"
        ))),
    }
}

/// 판본 칸(`effective`·`doc_date`·`mst`·`prom_date`). 누락·null은 빈 문자열, 문자열은 그대로,
/// 정수는 십진 문자열로 접는다. 그 밖의 형은 손상 입력이라 읽기 오류로 낸다(#83 규약).
fn de_edition<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = Value::deserialize(d)?;
    match v {
        Value::Null => Ok(String::new()),
        Value::String(s) => Ok(s),
        Value::Number(n) => match n.as_i64() {
            Some(i) => Ok(i.to_string()),
            None => Err(D::Error::custom(format!(
                "판본 칸이 문자열도 정수도 아니다: {n}"
            ))),
        },
        other => Err(D::Error::custom(format!(
            "판본 칸이 문자열이 아니다: {other}"
        ))),
    }
}

/// 정체성 문자열 칸(`kind`·`doc`). null·누락은 빈 문자열로 접고(klaw-num·klaw-check와
/// 동일 규약, #85), 문자열이 아닌 다른 형은 손상 입력이라 오류로 낸다.
/// 참거짓 칸(`context`·`old_version`)의 null 거부는 #765 규약대로 유지한다.
fn de_null_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = Value::deserialize(d)?;
    match v {
        Value::Null => Ok(String::new()),
        Value::String(s) => Ok(s),
        other => Err(D::Error::custom(format!(
            "정체성 칸이 문자열이 아니다: {other}"
        ))),
    }
}

/// 법령 `expired` 행: `[art, para, item, [y, m, d], passed]`. 모양·달력 오류는 읽기에서 오류로 낸다 (#840).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpRow {
    pub art: i64,
    pub para: i64,
    pub item: i64,
    pub passed: bool,
}

pub(crate) fn valid_date(y: i64, m: i64, d: i64) -> bool {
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

/// `YYYYMMDD` 8자리 문자열이 실제 달력 날짜인지 검사한다 (lean4#929).
/// 문자열 사전순 비교만으로는 `20261301` 같은 없는 날짜가 미래/만료로 굳는다.
pub(crate) fn valid_ymd8(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 8 || !b.iter().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let num = |r: std::ops::Range<usize>| s[r].parse::<i64>().unwrap_or(0);
    valid_date(num(0..4), num(4..6), num(6..8))
}

fn parse_expired_value(v: &Value) -> Result<Vec<ExpRow>, String> {
    if v.is_null() {
        return Ok(Vec::new());
    }
    let arr = v
        .as_array()
        .ok_or_else(|| format!("`expired` 는 목록이어야 합니다 (받은 값: {v})"))?;
    let mut out = Vec::with_capacity(arr.len());
    for r in arr {
        let a = r
            .as_array()
            .ok_or_else(|| format!("`expired` 행이 목록이 아닙니다: {r}"))?;
        if a.len() != 5 {
            return Err(format!(
                "`expired` 행의 원소가 {}개입니다 (5개여야 합니다)",
                a.len()
            ));
        }
        let int = |i: usize| -> Result<i64, String> {
            a[i].as_i64()
                .ok_or_else(|| format!("`expired` 행[{i}] 가 정수가 아닙니다: {}", a[i]))
        };
        let (art, para, item) = (int(0)?, int(1)?, int(2)?);
        if art < 0 || para < 0 || item < 0 {
            return Err(format!(
                "`expired` 행 좌표가 음수입니다: [{art}, {para}, {item}]"
            ));
        }
        let da = a[3]
            .as_array()
            .ok_or_else(|| "`expired` 날짜가 목록이 아닙니다".to_string())?;
        if da.len() != 3 {
            return Err(format!("`expired` 날짜 원소가 {}개입니다", da.len()));
        }
        let (y, m, d) = (
            da[0].as_i64().ok_or("`expired` 날짜가 정수가 아닙니다")?,
            da[1].as_i64().ok_or("`expired` 날짜가 정수가 아닙니다")?,
            da[2].as_i64().ok_or("`expired` 날짜가 정수가 아닙니다")?,
        );
        if !valid_date(y, m, d) {
            return Err(format!("`expired` 날짜가 달력에 없습니다: {y}-{m}-{d}"));
        }
        let passed = a[4]
            .as_bool()
            .ok_or_else(|| format!("`expired` passed 가 참거짓이 아닙니다: {}", a[4]))?;
        out.push(ExpRow {
            art,
            para,
            item,
            passed,
        });
    }
    Ok(out)
}

fn de_expired<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<ExpRow>, D::Error> {
    let v = Value::deserialize(d)?;
    parse_expired_value(&v).map_err(D::Error::custom)
}

pub trait AsTruthy {
    fn is_truthy(&self) -> bool;
}

impl AsTruthy for Flag {
    fn is_truthy(&self) -> bool {
        self.0
    }
}

impl AsTruthy for bool {
    fn is_truthy(&self) -> bool {
        *self
    }
}

impl AsTruthy for Value {
    fn is_truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_f64().map_or(true, |f| f != 0.0),
            Value::String(s) => !s.is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
pub struct Sub {
    pub no: i64,
    pub text: String,
    /// 삭제된 목. 삭제된 호와 마찬가지로 본문이 표·대응 검사에 섞이지 않게 거른다 (#822).
    #[serde(default, deserialize_with = "de_deleted")]
    pub deleted: Flag,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Item {
    pub no: i64,
    pub text: String,
    #[serde(default)]
    pub subs: Vec<Sub>,
    /// 삭제된 호. 예전에는 `Item` 에 이 칸이 없어, 삭제된 호의 본문이 그대로 표 검사에 들어졌다 (#822).
    #[serde(default, deserialize_with = "de_deleted")]
    pub deleted: Flag,
}

impl Item {
    /// 시험·기본값용 자리. 삭제되지 않은 호다.
    #[cfg(test)]
    pub fn live(no: i64, text: impl Into<String>) -> Item {
        Item {
            no,
            text: text.into(),
            subs: Vec::new(),
            deleted: Flag(false),
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
pub struct Para {
    pub no: i64,
    pub text: String,
    #[serde(default, deserialize_with = "de_deleted")]
    pub deleted: Flag,
    pub items: Vec<Item>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Article {
    pub code: i64,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default, deserialize_with = "de_deleted")]
    pub deleted: Flag,
    #[serde(default)]
    pub effective: Value,
    #[serde(default, deserialize_with = "de_future")]
    pub future: Flag,
    /// 별표·관계 문서·영문법령 조의 자리 표지. 본문 자리가 제목·영문이라 단위 스캔 대상이 아니다 (#841).
    #[serde(default, deserialize_with = "de_no_sem")]
    pub no_sem: Flag,
    /// 이 조의 기준 법령 이름(삼단비교·연계조문, #20). 있으면 문서 이름 기준 스캔 대상이 아니다.
    #[serde(default, deserialize_with = "de_own_name")]
    pub own_name: Option<String>,
    pub paras: Vec<Para>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Annex {
    pub kind: i64,
    pub code: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub text: String,
}

#[derive(Deserialize, Debug, Clone)]
pub struct Law {
    pub id: Value,
    pub name: String,
    #[serde(default, deserialize_with = "de_null_string")]
    pub kind: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub annexes: Vec<Annex>,
    #[serde(default, deserialize_with = "de_context")]
    pub context: Flag,
    #[serde(default)]
    pub effective: Value,
    /// 판본 칸(`doc_date` 문서일·`mst` 법령일련번호·`prom_date` 공포일·발령일). `record_id`에서 다중 판본을 가른다 (#2).
    #[serde(default, deserialize_with = "de_edition")]
    pub doc_date: String,
    #[serde(default, deserialize_with = "de_edition")]
    pub mst: String,
    #[serde(default, deserialize_with = "de_edition")]
    pub prom_date: String,
    /// 개정문 (kamend_impact 만 읽는다)
    #[serde(default)]
    pub amendment: String,
    /// `doc` (보조 문서 종류), `old_version` (연혁 문서). 현행 국가법령 본문이 아니면 단위 스캔을 하지 않는다 (#841).
    #[serde(default, deserialize_with = "de_null_string")]
    pub doc: String,
    #[serde(default, deserialize_with = "de_old_version")]
    pub old_version: Flag,
    /// 효력 기한이 지난 단위 행 (#840). 덮인 단위는 현행 표에 넣지 않는다.
    #[serde(default, deserialize_with = "de_expired")]
    pub expired: Vec<ExpRow>,
    /// 생산자 위계 `level` (#20). 없으면 소비자가 생산자 계산 폴백으로 구한다.
    #[serde(default, deserialize_with = "de_level")]
    pub level: Option<i64>,
    /// 문서의 기준 법령 이름(별표·신구법·삼단비교 등, #20). 결정례는 빈 문자열이다.
    /// 있으면 문서 이름이 본문의 법령이 아니므로 현행 본문 스캔에서 뺀다.
    #[serde(default, deserialize_with = "de_own_name")]
    pub own_name: Option<String>,
    pub articles: Vec<Article>,
}

/// 크레이트 중립 법령 정체성 스키마 식별자 (`#2`, klaw-num과 동일 규약).
#[allow(dead_code)]
pub const LAW_IDENTITY_SCHEMA_V1: &str = "klaw.law_identity.v1";
const LAW_RECORD_TYPE: &str = "Law";

/// `klaw.law_identity.v1` 정규 페이로드. 키를 ASCII 사전순으로 고정한 정적 구조체라
/// `preserve_order` 활성 여부와 무관하게 klaw-num·타 크레이트와 바이트 단위로 같다.
/// 판본 칸(`doc_date`·`effective`·`mst`·`prom_date`)은 누락·null·`""`를 `""`로, 정수는 십진
/// 문자열로 접고, 문자열 칸은 전부 NFC 정규화한다(#83 규약).
#[derive(Serialize)]
#[allow(dead_code)] // bin 크레이트: record_id 소비는 #2 후속 조각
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

#[allow(dead_code)]
fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// `Value` 판본·식별 칸 접기. null은 빈 문자열, 문자열은 그대로, 정수는 십진 문자열.
/// 그 밖의 형은 손상 입력이라 멈춘다(klaw-num `edition_of`와 동일 규약, #83).
#[allow(dead_code)]
fn edition_value(v: &Value, what: &str) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => match n.as_i64() {
            Some(i) => i.to_string(),
            None => panic!("{what} 이(가) 문자열도 정수도 아니다: {n}"),
        },
        other => panic!("{what} 이(가) 문자열이 아니다: {other}"),
    }
}

impl Law {
    /// klaw-spec 정규 타입 `RecordId` 해시 참조 (#2, klaw-num #83과 동일 규약).
    ///
    /// 정체성 칸(id·name·kind·doc·old_version·context)과 판본 칸(effective·doc_date·mst·prom_date)을
    /// NFC 정규화해 정규 JSON 해시한다. 같은 법령이 klaw-num·klaw-resolve·klaw-check에서
    /// 같은 참조를 갖고, 다중 판본·연혁본·보조 문서·문맥 사본은 갈린다(INV-04·INV-06).
    /// `prom_date` 는 행정규칙처럼 `mst`·`doc_date`·`effective` 가 비어도 같은 행정규칙ID 의
    /// 두 판본을 가르는 `klaw-xml` 공포일·발령일이다 (#2 BLK-1).
    #[allow(dead_code)]
    pub fn record_id(&self) -> klaw_spec::RecordId {
        let payload = CanonicalLawIdentityPayload {
            context: self.context.0,
            doc: nfc(&self.doc),
            doc_date: nfc(&self.doc_date),
            effective: nfc(&edition_value(&self.effective, "법령 effective")),
            id: nfc(&edition_value(&self.id, "법령 id")),
            kind: nfc(&self.kind),
            mst: nfc(&self.mst),
            name: nfc(&self.name),
            old_version: self.old_version.0,
            prom_date: nfc(&self.prom_date),
            schema: LAW_IDENTITY_SCHEMA_V1,
            record_type: LAW_RECORD_TYPE,
        };
        klaw_spec::RecordId::from_canonical_json(&payload)
            .expect("Law identity canonical JSON serialization must not fail")
    }

    /// 보조 문서·연혁 문서처럼 현행 국가법령 본문이 아닌 법령인가 (#841).
    /// `own_name` 이 있으면 기준 법령이 따로 있는 보조 문서라 문서 이름으로 스캔하지 않는다 (#20).
    pub fn out_of_sem_scope(&self) -> bool {
        self.own_name.is_some()
            || truthy(&self.old_version)
            || (!self.doc.is_empty()
                && (self.doc == "eflaw_history"
                    || !matches!(
                        klaw_xml::kdocs::category_of(&self.doc),
                        Some(klaw_xml::kdocs::DocCategory::Statute)
                    )))
    }

    /// 이 조·항·호가 효력 기한이 지났는가 (`expired` 행이 모두 덮고 지났을 때).
    pub fn expired_at(&self, art: i64, para: i64, item: i64) -> bool {
        let mut covered = false;
        for r in &self.expired {
            if r.art == art && (r.para == 0 || r.para == para) && (r.item == 0 || r.item == item) {
                if !r.passed {
                    return false;
                }
                covered = true;
            }
        }
        covered
    }

    /// 조 본문이 단위 스캔 대상인가: 삭제·시행 전(`future`)·`no_sem`·보조 문서·만료 조가 아니고,
    /// 조 기준 법령(`own_name`, 삼단비교)이 따로 있지 않다 (#20).
    pub fn art_live(&self, a: &Article) -> bool {
        !self.out_of_sem_scope()
            && a.own_name.is_none()
            && !truthy(&a.deleted)
            && !truthy(&a.future)
            && !truthy(&a.no_sem)
            && !self.expired_at(a.code, 0, 0)
    }

    pub fn para_live(&self, a: &Article, p: &Para) -> bool {
        self.art_live(a) && !truthy(&p.deleted) && !self.expired_at(a.code, p.no, 0)
    }

    pub fn item_live(&self, a: &Article, p: &Para, it: &Item) -> bool {
        self.para_live(a, p) && !truthy(&it.deleted) && !self.expired_at(a.code, p.no, it.no)
    }

    pub fn sub_live(&self, a: &Article, p: &Para, it: &Item, sb: &Sub) -> bool {
        self.item_live(a, p, it) && !truthy(&sb.deleted) && !self.expired_at(a.code, p.no, it.no)
    }
}

/// klaw-xml `parse` 의 한 줄 `{"file", "law", "err"}`. `law` 키는 **있어야** 한다(null 가능, #765).
#[derive(Deserialize)]
struct WrappedLaw {
    law: Option<Law>,
}

/// `law` 를 읽기 전에 래퍼인지만 가리는 데 쓴다(값은 버린다).
#[derive(Deserialize)]
struct WrappedShape {
    #[serde(default)]
    err: Option<Value>,
    #[serde(default)]
    file: String,
    #[serde(rename = "law")]
    _law: serde::de::IgnoredAny,
}

/// 문자열인지만 보고 버린다. 골격의 빈 본문을 적재하지 않으면서 `text: 123` 같은 꼴 어긋남은 잡는다.
#[derive(Default)]
struct DiscardString;
impl<'de> Deserialize<'de> for DiscardString {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = DiscardString;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("문자열")
            }
            fn visit_str<E: serde::de::Error>(self, _v: &str) -> Result<DiscardString, E> {
                Ok(DiscardString)
            }
            fn visit_string<E: serde::de::Error>(self, _v: String) -> Result<DiscardString, E> {
                Ok(DiscardString)
            }
        }
        d.deserialize_string(V)
    }
}

/// `compact` 빠른 경로에서 원소 스키마만 대조하는 머리 구조체들. 본문 문자열은 버리므로
/// 골격을 적재하지 않지만, 필수 칸·타입은 전체 역직렬화(`Article`·`Annex` 등)와 같은 기준으로 본다.
#[derive(Deserialize)]
struct SubHead {
    #[serde(rename = "no")]
    _no: i64,
    #[serde(rename = "text")]
    _text: DiscardString,
    #[serde(default, deserialize_with = "de_deleted", rename = "deleted")]
    _deleted: Flag,
}
#[derive(Deserialize)]
struct ItemHead {
    #[serde(rename = "no")]
    _no: i64,
    #[serde(rename = "text")]
    _text: DiscardString,
    #[serde(default, rename = "subs")]
    _subs: Vec<SubHead>,
    #[serde(default, deserialize_with = "de_deleted", rename = "deleted")]
    _deleted: Flag,
}
#[derive(Deserialize)]
struct ParaHead {
    #[serde(rename = "no")]
    _no: i64,
    #[serde(rename = "text")]
    _text: DiscardString,
    #[serde(default, deserialize_with = "de_deleted", rename = "deleted")]
    _deleted: Flag,
    #[serde(rename = "items")]
    _items: Vec<ItemHead>,
}
#[derive(Deserialize)]
struct ArticleHead {
    #[serde(rename = "code")]
    _code: i64,
    #[serde(default, rename = "title")]
    _title: Option<DiscardString>,
    #[serde(default, rename = "text")]
    _text: DiscardString,
    #[serde(default, deserialize_with = "de_deleted", rename = "deleted")]
    _deleted: Flag,
    #[serde(default, rename = "effective")]
    _effective: serde::de::IgnoredAny,
    #[serde(default, deserialize_with = "de_future", rename = "future")]
    _future: Flag,
    #[serde(default, deserialize_with = "de_own_name", rename = "own_name")]
    _own_name: Option<String>,
    #[serde(rename = "paras")]
    _paras: Vec<ParaHead>,
}
#[derive(Deserialize)]
struct AnnexHead {
    #[serde(rename = "kind")]
    _kind: i64,
    #[serde(rename = "code")]
    _code: i64,
    #[serde(default, rename = "title")]
    _title: DiscardString,
    #[serde(default, rename = "text")]
    _text: DiscardString,
}

fn de_array_of<'de, D, T>(d: D) -> Result<(), D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct ArrayVisitor<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for ArrayVisitor<T> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("JSON 배열")
        }
        fn visit_seq<A>(self, mut seq: A) -> Result<(), A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            while seq.next_element::<T>()?.is_some() {}
            Ok(())
        }
    }
    d.deserialize_seq(ArrayVisitor::<T>(std::marker::PhantomData))
}

fn de_articles<'de, D>(d: D) -> Result<(), D::Error>
where
    D: serde::Deserializer<'de>,
{
    de_array_of::<D, ArticleHead>(d)
}

fn de_annexes<'de, D>(d: D) -> Result<(), D::Error>
where
    D: serde::Deserializer<'de>,
{
    de_array_of::<D, AnnexHead>(d)
}

#[derive(Deserialize)]
pub struct LawHead {
    pub id: Value,
    pub name: String,
    #[serde(default, deserialize_with = "de_null_string")]
    pub kind: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default, deserialize_with = "de_context")]
    pub context: Flag,
    #[serde(default)]
    pub effective: Value,
    #[serde(default, deserialize_with = "de_edition")]
    pub doc_date: String,
    #[serde(default, deserialize_with = "de_edition")]
    pub mst: String,
    #[serde(default, deserialize_with = "de_edition")]
    pub prom_date: String,
    #[serde(default, deserialize_with = "de_null_string")]
    pub doc: String,
    #[serde(default, deserialize_with = "de_old_version")]
    pub old_version: Flag,
    /// 생산자 위계 `level` (#20). 골격 빠른 경로에서도 잃지 않는다.
    #[serde(default, deserialize_with = "de_level")]
    pub level: Option<i64>,
    /// 기준 법령 이름(#20). 골격 빠른 경로에서도 잃지 않는다.
    #[serde(default, deserialize_with = "de_own_name")]
    pub own_name: Option<String>,
    /// `compact` 빠른 경로에서도 `articles`·`annexes` 누락·비배열·원소 스키마 위반을 놓치지 않는다 (#765).
    #[serde(rename = "articles", deserialize_with = "de_articles")]
    _articles: (),
    #[serde(default, rename = "annexes", deserialize_with = "de_annexes")]
    _annexes: (),
}

#[derive(Deserialize)]
struct WrappedHead {
    law: Option<LawHead>,
}

/// 파이썬 참 거짓 (None, False, 0, "", [], {} 는 거짓).
pub fn truthy<T: AsTruthy>(v: &T) -> bool {
    v.is_truthy()
}

const AMEND_TAX_BASE: [&str; 5] = [
    "소득세법",
    "법인세법",
    "조세특례제한법",
    "상속세및증여세법",
    "부가가치세법",
];

fn is_amend_tax_name(lname: &str) -> bool {
    // kamend 는 국세 법령(5종과 시행령)의 amendment 만 읽는다. 지방세 개정문까지 보존하지 않는다 (#843).
    AMEND_TAX_BASE.contains(&lname)
        || lname
            .strip_suffix("시행령")
            .is_some_and(|b| AMEND_TAX_BASE.contains(&b))
}

fn is_unescaped_quote(bytes: &[u8], idx: usize) -> bool {
    let mut backslashes = 0usize;
    let mut k = idx;
    while k > 0 && bytes[k - 1] == b'\\' {
        backslashes += 1;
        k -= 1;
    }
    backslashes % 2 == 0
}

/// JSON 줄 안에 비어 있지 않은 `"text": "..."` 값이 있는지 빠르게 검사한다.
/// `skeleton()` 이 만든 문맥 전용 골격(`context: true`)은 모든 조·항·호·목·별표의 `"text"` 가 `""` 이므로
/// 수백만 개의 빈 `Article`/`Para`/`Item`/`Sub` 구조체를 역직렬화하지 않고 헤더만 남길 수 있다 (#576).
/// 생산자가 없는 `plain_text` 는 글의 출처로 치지 않는다 (#843).
fn has_non_empty_text_field(line: &str) -> bool {
    let b = line.as_bytes();
    for needle in ["\"text\""] {
        let mut pos = 0usize;
        while pos + needle.len() < b.len() {
            let Some(rel) = line[pos..].find(needle) else {
                break;
            };
            let idx = pos + rel;
            pos = idx + needle.len();
            if !is_unescaped_quote(b, idx) {
                continue;
            }
            let mut j = pos;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= b.len() || b[j] != b':' {
                continue;
            }
            j += 1;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= b.len() {
                continue;
            }
            if b[j] == b'"' {
                if j + 1 >= b.len() || b[j + 1] != b'"' {
                    return true;
                }
            } else if !b[j..].starts_with(b"null") {
                return true;
            }
        }
    }
    false
}

fn line_marks_context(line: &str) -> bool {
    line.contains("\"context\":true") || line.contains("\"context\": true")
}

/// 한 줄을 읽은 결과 (#765).
///
/// 래퍼의 `err` 는 앞 단계(klaw-xml)가 남긴 실패다. 이 단계가 그 법령을 표·대응 검사에서 빼놓은 채
/// 성공으로 보고하면 안 되므로, 부르는 쪽이 `ErrLine` 을 받아 명시 오류로 올린다.
#[derive(Debug)]
pub enum Line {
    Law(Box<Law>),
    ErrLine { file: String, err: String },
}

/// `read_plain` 이 가리는 두 꼴: 법령 dict 하나, 또는 래퍼에 `err` 가 실린 줄.
enum Parsed {
    Law(Law),
    ErrLine { file: String, err: String },
}

/// 줄 수·법령 수·의도적으로 건너뛴 문맥 골격 수·중복·모르는 키 수 (#765).
#[derive(Default, Debug, Clone, Copy)]
pub struct InputStats {
    pub lines: i64,
    pub laws: i64,
    /// 래퍼가 `err` 를 실어 건너뛴 줄
    pub err: i64,
    pub context: i64,
    pub dup_name: i64,
    pub dup_id: i64,
}

fn err_message(v: &Option<Value>) -> Result<Option<String>, String> {
    match v.as_ref() {
        // 칸이 없거나 null 이면 앞 단계가 실패를 남기지 않은 줄이다.
        None | Some(Value::Null) => Ok(None),
        // 빈 문자열도 "오류 표시가 있다"로 드러낸다(예전에는 없음으로 접혔다, #822).
        Some(Value::String(s)) if s.trim().is_empty() => Ok(Some("(빈 문자열)".to_string())),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        // `0`·`false` 같은 값을 오류 줄로 읽지 않는다. `err` 칸은 사유 문자열 칸이다 (#822).
        Some(v) => Err(format!("err 는 문자열이어야 합니다 (받은 값: {v})")),
    }
}

/// 법령 dict 로 읽힌 줄에 래퍼 키(`err`·`law`)가 남아 있는지 보는 최소 골격 (#822).
/// 칸이 없는 것과 `null` 인 것을 가르려고 이중 `Option` 으로 받는다.
#[derive(Deserialize)]
struct StrayWrapperKeys {
    #[serde(default, deserialize_with = "de_present")]
    err: Option<Option<Value>>,
    #[serde(default, rename = "law", deserialize_with = "de_present")]
    law: Option<Option<Value>>,
}

fn de_present<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Option<Value>>, D::Error> {
    Option::<Value>::deserialize(d).map(Some)
}

/// 법령 dict 에 남은 래퍼 키를 드러낸다. `err` 문자열이면 오류 줄 사유를 돌려준다.
///
/// 확인 파싱이 실패하면(같은 `err`·`law` 키 중복 등) 건너뛰지 않고 오류로 낸다.
/// `err: null`·`law: null` 도 래퍼 키가 남은 것이므로 없음으로 접지 않는다.
fn stray_wrapper_err(line: &str, file: &str) -> Result<Option<String>, String> {
    if !(line.contains("\"err\"") || line.contains("\"law\"") || line.contains("\\u")) {
        return Ok(None);
    }
    let s: StrayWrapperKeys = serde_json::from_str(line).map_err(|e| {
        add_file(
            &format!("법령 dict 의 래퍼 키(err·law) 확인 실패: {e}"),
            file,
        )
    })?;
    if s.law.is_some() {
        return Err(add_file(
            "법령 dict 에 래퍼 키 law 가 함께 있습니다 (한 줄에 법령 하나)",
            file,
        ));
    }
    match s.err {
        None => Ok(None),
        Some(None) => Err(add_file(
            "법령 dict 에 래퍼 키 err 가 null 로 함께 있습니다",
            file,
        )),
        Some(v) => err_message(&v).map_err(|e| add_file(&e, file)),
    }
}

fn add_file(msg: &str, file: &str) -> String {
    if file.is_empty() {
        msg.to_string()
    } else {
        format!("{msg} (파일 {file})")
    }
}

impl Law {
    /// JSONL 한 줄: 법령 dict, 또는 klaw-xml 의 `{"file","law","err"}`.
    ///
    /// 꼴(직접 dict / 래퍼)을 먼저 확정하고, 어느 쪽으로도 읽히지 않거나 스키마를 어기거나 `err` 를 실은 줄은
    /// 조용히 버리지 않고 `Err(사유)` · `Line::ErrLine` 으로 드러낸다 (#765).
    pub fn read_line(line: &str, compact: bool) -> Result<Line, String> {
        scan_unknown_keys(line);
        // JSON \uXXXX 이스케이프가 들어 있으면 원시 문자열 fast path 가 키("text" 등)를 놓칠 수 있으므로
        // serde_json 전체 디코드 경로로 내려보낸다 (#630).
        if compact
            && !line.contains("\\u")
            && line_marks_context(line)
            && !has_non_empty_text_field(line)
        {
            let h = match serde_json::from_str::<LawHead>(line) {
                Ok(h) => h,
                Err(e_law) => {
                    let shape = match serde_json::from_str::<WrappedShape>(line) {
                        Ok(s) => s,
                        Err(_) => return Err(format!("법령 JSON 을 읽지 못함: {e_law}")),
                    };
                    let err = err_message(&shape.err).map_err(|e| add_file(&e, &shape.file))?;
                    if let Some(err) = err {
                        return Ok(Line::ErrLine {
                            file: shape.file,
                            err,
                        });
                    }
                    match serde_json::from_str::<WrappedHead>(line) {
                        Ok(w) => match w.law {
                            Some(h) => h,
                            None => {
                                return Err(format!(
                                    "래퍼의 law 가 null 인데 err 가 없습니다{}",
                                    if shape.file.is_empty() {
                                        String::new()
                                    } else {
                                        format!(" (파일 {})", shape.file)
                                    }
                                ));
                            }
                        },
                        Err(e) => {
                            return Err(format!(
                                "래퍼 law 스키마 위반{}",
                                if shape.file.is_empty() {
                                    format!(": {e}")
                                } else {
                                    format!(" (파일 {}): {e}", shape.file)
                                }
                            ));
                        }
                    }
                }
            };
            if truthy(&h.context) {
                // 골격 빠른 경로에서도 래퍼 키가 남은 줄을 정상 법령으로 넘기지 않는다 (#822).
                if let Some(err) = stray_wrapper_err(line, &h.file)? {
                    return Ok(Line::ErrLine { file: h.file, err });
                }
                let l = Law {
                    id: h.id,
                    name: h.name,
                    kind: h.kind,
                    file: h.file,
                    sha256: h.sha256,
                    annexes: Vec::new(),
                    context: h.context,
                    effective: h.effective,
                    doc_date: h.doc_date,
                    mst: h.mst,
                    prom_date: h.prom_date,
                    amendment: String::new(),
                    doc: h.doc,
                    old_version: h.old_version,
                    expired: Vec::new(),
                    level: h.level,
                    own_name: h.own_name,
                    articles: Vec::new(),
                };
                l.check()?;
                return Ok(Line::Law(Box::new(l)));
            }
        }
        match Self::read_plain(line)? {
            Parsed::Law(mut l) => {
                if compact {
                    if l.is_context() && !l.has_any_text() {
                        l.articles = Vec::new();
                        l.annexes = Vec::new();
                        l.amendment = String::new();
                    } else if !is_amend_tax_name(&l.lname()) {
                        l.amendment = String::new();
                    }
                }
                if !l.is_context()
                    && !l.articles.is_empty()
                    && !l.has_any_text()
                    && Self::has_context_typo(line)
                {
                    return Err(format!(
                        "본문이 모두 비어 있는데 context 가 아닙니다 (골격이면 context: true) — 「{}」 id {}",
                        l.name,
                        l.id_str()
                    ));
                }
                l.check()?;
                Ok(Line::Law(Box::new(l)))
            }
            Parsed::ErrLine { file, err } => Ok(Line::ErrLine { file, err }),
        }
    }

    /// 최상위 또는 래퍼 `law` 안에 `context` 오타로 보이는 키가 있는가 (#56).
    fn has_context_typo(line: &str) -> bool {
        fn scan(v: &Value) -> bool {
            v.as_object().is_some_and(|o| {
                o.keys()
                    .any(|k| k != "context" && is_one_edit(k, "context"))
            })
        }
        match serde_json::from_str::<Value>(line) {
            Ok(v) => scan(&v) || v.get("law").is_some_and(scan),
            Err(_) => false,
        }
    }

    /// 꼴을 가려 읽는다. `err` 를 실은 래퍼는 `Parsed::ErrLine` 으로 돌려준다(버리지 않는다).
    fn read_plain(line: &str) -> Result<Parsed, String> {
        match serde_json::from_str::<Law>(line) {
            Ok(l) => {
                // 법령 dict 로 읽혔는데 래퍼 키(`err`·`law`)가 함께 있으면 그 표시를 버리지 않는다 (#822).
                // 예전에는 serde 가 모르는 키로 보고 넘어가, 실패 표시가 붙은 줄을 정상 법령으로 처리했다.
                if let Some(err) = stray_wrapper_err(line, &l.file)? {
                    return Ok(Parsed::ErrLine { file: l.file, err });
                }
                Ok(Parsed::Law(l))
            }
            Err(e_law) => {
                // `law` 키가 있어야 래퍼다. 없으면 법령 dict 로 읽다 실패한 줄이다(예전에는 이것도 래퍼로 읽혀 `law: null` 이 됰다).
                let shape = match serde_json::from_str::<WrappedShape>(line) {
                    Ok(s) => s,
                    Err(_) => return Err(format!("법령 JSON 을 읽지 못함: {e_law}")),
                };
                let err = err_message(&shape.err).map_err(|e| add_file(&e, &shape.file))?;
                if let Some(err) = err {
                    return Ok(Parsed::ErrLine {
                        file: shape.file,
                        err,
                    });
                }
                match serde_json::from_str::<WrappedLaw>(line) {
                    Ok(w) => match w.law {
                        Some(l) => Ok(Parsed::Law(l)),
                        // `law: null` 인데 err 도 없다: 처리할 법령이 없다는 사실만 남긴다.
                        None => Err(format!(
                            "래퍼의 law 가 null 인데 err 가 없습니다{}",
                            if shape.file.is_empty() {
                                String::new()
                            } else {
                                format!(" (파일 {})", shape.file)
                            }
                        )),
                    },
                    Err(e) => Err(format!(
                        "래퍼 law 스키마 위반{}",
                        if shape.file.is_empty() {
                            format!(": {e}")
                        } else {
                            format!(" (파일 {}): {e}", shape.file)
                        }
                    )),
                }
            }
        }
    }

    /// 실행 전에 반드시 통과해야 하는 검사: `id`·`name` 꼴과 골격/본문 모순 (#765, #822).
    fn check(&self) -> Result<(), String> {
        self.check_id()?;
        // 이름이 없으면 경고·보고서에서 그 법령을 가리킬 수 없다. 예전에는 지나갔다 (#822).
        if self.name.trim().is_empty() {
            return Err(format!("법령 이름이 비어 있습니다 — id {}", self.id_str()));
        }
        // 코드·번호의 모양은 문맥 표에 그대로 들어가는 값이라 조용히 지나가면 안 된다.
        // 다만 실코퍼스에 있을 수 있어 멈추지 않고 경고와 통계로 드러만 낸다 (#822).
        self.note_code_problems();
        if !self.is_context() && self.articles.is_empty() && !self.has_any_text() {
            note_law_problem(
                &EMPTY_LAWS,
                &format!(
                    "조문도 본문도 없는 비문맥 법령입니다: 「{}」 id {}",
                    self.name,
                    self.id_str()
                ),
            );
        }
        // 조·항 구조는 있는데 본문이 한 글자도 없는 비문맥 문서: 실코퍼스에는 본문이
        // 통째로 빈 별표·서식 문서가 주 입력으로 들어온다 (#56). 1건 때문에 단계 전체를
        // 죽이지 않고 빈 법령 진단으로 명시 기록한다. `conext` 오타 경로는 read_line 이
        // 키를 직접 보고 여전히 멈춘다 (빈 본문으로 검사가 성립하는 공허 통과 방지).
        if !self.is_context() && !self.articles.is_empty() && !self.has_any_text() {
            note_law_problem(
                &EMPTY_LAWS,
                &format!(
                    "조 구조는 있으나 본문이 모두 빈 비문맥 문서입니다: 「{}」 id {}",
                    self.name,
                    self.id_str()
                ),
            );
        }
        Ok(())
    }

    /// `id` 는 비어 있지 않은 문자열이나 i64 범위 정수만. 예전에는 `1.5`·`true`·`null`·i64 밖 정수에서 처리 중 패닉했고,
    /// 빈 문자열도 그대로 지나갔다 (#765, #822).
    fn check_id(&self) -> Result<(), String> {
        match &self.id {
            Value::String(s) if s.trim().is_empty() => {
                Err("법령 id 가 빈 문자열입니다".to_string())
            }
            Value::String(_) => Ok(()),
            Value::Number(n) if n.as_i64().is_some() => Ok(()),
            Value::Number(n) => Err(format!("법령 id 가 i64 범위의 정수가 아님: {n}")),
            v => Err(format!("법령 id 가 문자열도 정수도 아님: {v}")),
        }
    }

    pub fn has_any_text(&self) -> bool {
        if self.annexes.iter().any(|ax| !ax.text.is_empty()) {
            return true;
        }
        self.articles.iter().any(|a| {
            !a.text.is_empty()
                || a.paras.iter().any(|p| {
                    !p.text.is_empty()
                        || p.items.iter().any(|it| {
                            !it.text.is_empty() || it.subs.iter().any(|s| !s.text.is_empty())
                        })
                })
        })
    }
    pub fn is_context(&self) -> bool {
        truthy(&self.context)
    }
    /// str(l["id"])
    pub fn id_str(&self) -> String {
        match &self.id {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            // `check_id` 를 지난 법령에는 오지 않는다. 패닉 대신 글자로 바꿔 남긴다 (#765).
            v => v.to_string(),
        }
    }
    /// 출력에 쓰는 `J` 로 바꾼 `id`. 파이썬 `json.dumps(l["id"])` 와 같은 바이트.
    pub fn id_json(&self) -> J {
        match &self.id {
            Value::String(s) => J::Str(s.clone()),
            Value::Number(n) => match n.as_i64() {
                Some(i) => J::I(i),
                None => J::Str(n.to_string()),
            },
            v => J::Str(v.to_string()),
        }
    }
    /// re.sub(r"\s+", "", name)
    pub fn lname(&self) -> String {
        self.name.chars().filter(|&c| !is_space(c)).collect()
    }

    /// 조·항·호·목 코드·번호의 음수·중복을 법령 하나당 한 번씩 알린다 (#822).
    fn note_code_problems(&self) {
        let mut bad: Vec<String> = Vec::new();
        let mut arts: HashSet<i64> = HashSet::new();
        for a in &self.articles {
            if a.code < 0 {
                bad.push(format!("조 코드가 음수: {}", a.code));
            }
            if !arts.insert(a.code) {
                bad.push(format!("조 코드가 겹침: {}", a.code));
            }
            let mut paras: HashSet<i64> = HashSet::new();
            for p in &a.paras {
                if p.no < 0 {
                    bad.push(format!(
                        "제{}조의 항 번호가 음수: {}",
                        a.code.div_euclid(1000),
                        p.no
                    ));
                }
                if !paras.insert(p.no) {
                    bad.push(format!(
                        "제{}조의 항 번호가 겹침: {}",
                        a.code.div_euclid(1000),
                        p.no
                    ));
                }
                let mut items: HashSet<i64> = HashSet::new();
                for it in &p.items {
                    if it.no < 0 {
                        bad.push(format!(
                            "제{}조제{}항의 호 번호가 음수: {}",
                            a.code.div_euclid(1000),
                            p.no,
                            it.no
                        ));
                    }
                    if !items.insert(it.no) {
                        bad.push(format!(
                            "제{}조제{}항의 호 번호가 겹침: {}",
                            a.code.div_euclid(1000),
                            p.no,
                            it.no
                        ));
                    }
                    let mut subs: HashSet<i64> = HashSet::new();
                    for s in &it.subs {
                        if s.no < 0 {
                            bad.push(format!("목 번호가 음수: {}", s.no));
                        }
                        if !subs.insert(s.no) {
                            bad.push(format!("목 번호가 겹침: {}", s.no));
                        }
                    }
                }
            }
        }
        if bad.is_empty() {
            return;
        }
        note_law_problem(
            &CODE_PROBLEMS,
            &format!("「{}」 id {}: {}", self.name, self.id_str(), bad.join(", ")),
        );
    }
}

fn heading() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| rx(r"^\s*제\d+조(?:의\d+)?(?:\([^)]*\))?"))
}

/// klawc.units: (조코드, 항번호, 호번호, 텍스트)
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
            heading().replacen(&a.text, 1, "").into_owned(),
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

/// `LAWS.jsonl` (또는 `"-"`) 을 1 MiB 버퍼 스트리밍으로 읽으면서 문맥 골격 AST 를 즉시 경량화한다 (#576).
/// 줄 수·문맥 골격 수는 `InputStats` 로 돌려주고, 래퍼 `err`·스키마 위반·법령 0건은 명시 오류다 (#765).
pub fn read_laws_compact(laws_path: &str) -> Result<(Vec<Law>, InputStats), String> {
    let input: Box<dyn BufRead> = if laws_path == "-" {
        Box::new(BufReader::new(std::io::stdin()))
    } else {
        let f = File::open(laws_path).map_err(|e| format!("--laws 읽기 실패: {e}"))?;
        Box::new(BufReader::with_capacity(1 << 20, f))
    };
    let mut laws = Vec::new();
    let mut stats = InputStats::default();
    for (k, line) in input.lines().enumerate() {
        let line = line.map_err(|e| format!("--laws 읽기 실패: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        stats.lines += 1;
        match Law::read_line(&line, true).map_err(|e| format!("{}번째 줄: {e}", k + 1))? {
            Line::Law(l) => {
                stats.laws += 1;
                laws.push(*l);
            }
            Line::ErrLine { file, err } => {
                stats.err += 1;
                if file.is_empty() {
                    eprintln!(
                        "경고: {}번째 줄: klaw-xml 이 남긴 err — {err} (건너뜁니다)",
                        k + 1
                    );
                } else {
                    eprintln!(
                        "경고: {}번째 줄: klaw-xml 이 남긴 err ({file}) — {err} (건너뜁니다)",
                        k + 1
                    );
                }
            }
        }
    }
    if laws.is_empty() {
        return Err(format!(
            "입력에 법령이 없습니다: {laws_path} (줄 {}건 가운데 err {}건, 읽은 법령 0건)",
            stats.lines, stats.err
        ));
    }
    Ok((laws, stats))
}

// ------------------------------------------------------------ 모르는 키(오타) 경고

/// 이 단계가 읽는 키. 한 글자 차이(자리바꿈 포함)로 다른 키가 오면 오타로 보고 경고한다 (#765).
/// `no`·`id` 처럼 두 글자 키는 다른 낱말과 너무 가까와 뺐다.
const READ_KEYS: [&str; 23] = [
    "name",
    "kind",
    "file",
    "sha256",
    "annexes",
    "context",
    "effective",
    "amendment",
    "articles",
    "code",
    "title",
    "text",
    "deleted",
    "future",
    "expired",
    "doc",
    "no_sem",
    "old_version",
    "level",
    "own_name",
    "paras",
    "items",
    "subs",
];

/// klaw-xml 이 실제로 내는 키. 오타 판정에서 제외한다(이 단계가 안 읽는 칸은 정상이다).
const UPSTREAM_KEYS: [&str; 81] = [
    "add_signals",
    "addendum",
    "addendum_date",
    "alias_text",
    "all",
    "amendment",
    "annex_known",
    "annex_unsure",
    "annexes",
    "art",
    "articles",
    "base_date",
    "case_atom",
    "cite",
    "code",
    "context",
    "date",
    "deleted",
    "doc",
    "doc_date",
    "doc_stats",
    "eff",
    "eff_clause",
    "effective",
    "expired",
    "expires",
    "expiry",
    "fam",
    "fams",
    "file",
    "fine_text",
    "form",
    "from",
    "id",
    "item",
    "items",
    "kind",
    "level",
    "mark",
    "n",
    "name",
    "no",
    "no_sem",
    "no_sem_paras",
    "note_date",
    "note_detc",
    "old_version",
    "org",
    "own_name",
    "para",
    "paras",
    "prom",
    "prom_date",
    "proviso",
    "quote",
    "ratified",
    "reg_date",
    "roundtrip_checked",
    "roundtrip_ok",
    "sha256",
    "skipped",
    "skipped_checks",
    "structure",
    "subs",
    "targets",
    "text",
    "title",
    "unit",
    "valid",
    "why",
    "word",
    "addenda",
    "definitions",
    "delegation_links",
    "entries",
    "hierarchy_nodes",
    "linked_articles",
    "new_articles",
    "old_articles",
    "related_laws",
    "relations",
];

fn warned_keys() -> &'static Mutex<HashSet<String>> {
    static W: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(HashSet::new()))
}

static UNKNOWN_KEYS: AtomicUsize = AtomicUsize::new(0);
/// 경고로 알린 서로 다른 키 수(출력 상한용).
static UNKNOWN_PRINTED: AtomicUsize = AtomicUsize::new(0);
const UNKNOWN_KEY_PRINT_LIMIT: usize = 20;

/// 음수·중복 코드·번호가 있는 법령 수 (#822).
static CODE_PROBLEMS: AtomicUsize = AtomicUsize::new(0);
/// 조문도 본문도 없는 비문맥 법령 수 (#822).
static EMPTY_LAWS: AtomicUsize = AtomicUsize::new(0);
static LAW_PRINTED: AtomicUsize = AtomicUsize::new(0);
const LAW_PRINT_LIMIT: usize = 20;

pub fn code_problem_count() -> i64 {
    CODE_PROBLEMS.load(Ordering::Relaxed) as i64
}

pub fn empty_law_count() -> i64 {
    EMPTY_LAWS.load(Ordering::Relaxed) as i64
}

/// 법령 하나에서 찾은 문제를 세고, 앞 `LAW_PRINT_LIMIT` 건만 표준오류에 남긴다.
fn note_law_problem(counter: &AtomicUsize, what: &str) {
    counter.fetch_add(1, Ordering::Relaxed);
    let n = LAW_PRINTED.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= LAW_PRINT_LIMIT {
        eprintln!("경고: {what}");
    } else if n == LAW_PRINT_LIMIT + 1 {
        eprintln!("경고: 법령 입력 문제가 더 있습니다 (앞 {LAW_PRINT_LIMIT}개만 알렸습니다)");
    }
}

/// 모르는 키의 **발생 건수**. 예전에는 서로 다른 키 수만 세어, 같은 오타가 100줄에 있어도 1이었다 (#822).
pub fn unknown_key_count() -> i64 {
    UNKNOWN_KEYS.load(Ordering::Relaxed) as i64
}

/// 오타로 보이는 키를 본다. 발생은 매번 세고, 경고는 키마다 처음 한 번만 남긴다.
fn note_unknown_key(key: &str) -> Option<&'static str> {
    if UPSTREAM_KEYS.contains(&key) || READ_KEYS.contains(&key) {
        return None;
    }
    let guessed = READ_KEYS.iter().copied().find(|k| is_one_edit(key, k))?;
    UNKNOWN_KEYS.fetch_add(1, Ordering::Relaxed);
    if !warned_keys()
        .lock()
        .expect("경고 잠금")
        .insert(key.to_string())
    {
        return Some(guessed);
    }
    let n = UNKNOWN_PRINTED.fetch_add(1, Ordering::Relaxed) + 1;
    if n <= UNKNOWN_KEY_PRINT_LIMIT {
        eprintln!("경고: 모르는 키 '{key}' — '{guessed}' 오타로 보입니다 (이 단계는 '{guessed}' 만 읽습니다)");
    } else if n == UNKNOWN_KEY_PRINT_LIMIT + 1 {
        eprintln!("경고: 모르는 키가 더 있습니다 (앞 {UNKNOWN_KEY_PRINT_LIMIT}개만 알렸습니다)");
    }
    Some(guessed)
}

/// JSON 한 줄의 객체 키(문자열 바로 뒤에 `:` 가 오는 것)를 모두 훑는다. 값 안의 문자열은 건너뛴다.
/// 이스케이프된 키(`\u0063ontext`)도 풀어서 넘긴다. 예전에는 오타 스캔에서 통째로 건너뛰었다 (#822).
fn for_each_key(line: &str, mut f: impl FnMut(&str)) {
    let b = line.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] != b'"' {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut j = start;
        let mut escaped = false;
        while j < b.len() {
            match b[j] {
                b'\\' => {
                    escaped = true;
                    j += 2;
                }
                b'"' => break,
                _ => j += 1,
            }
        }
        if j >= b.len() {
            return;
        }
        let mut k = j + 1;
        while k < b.len() && b[k].is_ascii_whitespace() {
            k += 1;
        }
        if k < b.len() && b[k] == b':' {
            let raw = &line[start..j];
            if !escaped {
                f(raw);
            } else if let Some(decoded) = json_key_unescape(raw) {
                f(&decoded);
            }
        }
        i = j + 1;
    }
}

/// JSON 문자열 키의 이스케이프를 푼다. `\uXXXX` 짝이 아닌 서로게이트·알 수 없는 이스케이프는 `None`.
fn json_key_unescape(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next()? {
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            '/' => out.push('/'),
            'b' => out.push('\u{8}'),
            'f' => out.push('\u{c}'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'u' => {
                let hex: String = (0..4).map(|_| it.next().unwrap_or('\0')).collect();
                let v = u32::from_str_radix(&hex, 16).ok()?;
                if (0xD800..0xE000).contains(&v) {
                    return None;
                }
                out.push(char::from_u32(v)?);
            }
            _ => return None,
        }
    }
    Some(out)
}

fn scan_unknown_keys(line: &str) {
    for_each_key(line, |k| {
        note_unknown_key(k);
    });
}

/// 두 낱말이 한 번의 삽입·삭제·바꿔쓰기·맞바꿈으로 같아지는가.
fn is_one_edit(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a == b {
        return false;
    }
    if a.len() == b.len() {
        let diff: Vec<usize> = (0..a.len()).filter(|&i| a[i] != b[i]).collect();
        return match diff.len() {
            1 => true,
            2 => diff[1] == diff[0] + 1 && a[diff[0]] == b[diff[1]] && a[diff[1]] == b[diff[0]],
            _ => false,
        };
    }
    let (short, long) = if a.len() < b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    if long.len() != short.len() + 1 {
        return false;
    }
    let (mut i, mut j, mut skipped) = (0usize, 0usize, false);
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
        } else if skipped {
            return false;
        } else {
            skipped = true;
            j += 1;
        }
    }
    true
}

#[cfg(test)]
pub fn law_of(line: &str, compact: bool) -> Law {
    match Law::read_line(line, compact).expect("법령 줄 읽기") {
        Line::Law(l) => *l,
        Line::ErrLine { file, err } => panic!("err 줄: {file}: {err}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_line_compact_skips_empty_context_skeleton_ast_and_keeps_non_empty_context() {
        let skel = r#"{"id":"CTX1","name":"문맥골격법","kind":"법률","context":true,"amendment":"개정문","annexes":[{"kind":1,"code":1000,"title":"","text":""}],"articles":[{"code":1000,"title":"목적","text":"","deleted":false,"paras":[{"no":1,"text":"","deleted":false,"items":[{"no":1000,"text":"","subs":[{"no":1,"text":""}]}]}],"fine_text":{"all":"과태료 100만원","paras":[[1,"과태료 100만원"]]}}]}"#;
        let l = law_of(skel, true);
        assert!(l.is_context());
        assert_eq!(l.id_str(), "CTX1");
        assert_eq!(l.name, "문맥골격법");
        assert!(
            l.articles.is_empty(),
            "빈 본문 문맥 골격은 조·항·호·목 AST 를 적재하지 않아야 함"
        );
        assert!(l.annexes.is_empty());
        assert!(l.amendment.is_empty());

        // #561: --part K/N 에서 조문 본문이 보존된 국세 문맥 법령은 본문을 그대로 유지해야 한다.
        let preserved_ctx = r#"{"id":"NAT1","name":"조세특례제한법","kind":"법률","context":true,"articles":[{"code":1000,"title":"목적","text":"제1조(목적) 이 법은 조세 특례를 정한다.","paras":[]}]}"#;
        let keep = law_of(preserved_ctx, true);
        assert!(keep.is_context());
        assert_eq!(keep.articles.len(), 1);
        assert!(keep.articles[0].text.contains("조세 특례"));
    }

    #[test]
    fn from_line_compact_retains_amendment_only_for_tax_laws() {
        let general = r#"{"id":"L1","name":"일반행정법","kind":"법률","context":false,"amendment":"제1조 중 10을 20으로 한다.","articles":[]}"#;
        let tax = r#"{"id":"T1","name":"조세특례제한법","kind":"법률","context":false,"amendment":"제10조 중 100분의 10을 100분의 20으로 한다.","articles":[]}"#;
        let gl = law_of(general, true);
        let tl = law_of(tax, true);
        assert!(gl.amendment.is_empty());
        assert!(!tl.amendment.is_empty());
    }

    #[test]
    fn compact_drops_local_tax_amendment_and_plain_text_is_not_text_843() {
        // kamend 는 국세 법령의 개정문만 읽는다. 지방세 개정문은 보존하지 않는다.
        for name in ["지방세법", "지방세특례제한법"] {
            let line = format!(
                r#"{{"id":"L2","name":"{name}","kind":"법률","context":false,"amendment":"제10조 중 100분의 10을 100분의 20으로 한다.","articles":[]}}"#
            );
            assert!(law_of(&line, true).amendment.is_empty(), "{name}");
        }
        // 생산자가 없는 plain_text 를 본문으로 치지 않는다: 본문이 빈 비문맥 문서는
        // 거부 대신 빈 법령 진단으로 기록되고 읽힌다 (#56).
        match Law::read_line(
            r#"{"id":"P1","name":"수제법","kind":"법률","plain_text":"제1조 제1항 시험.","articles":[{"code":1000,"text":"","paras":[]}]}"#,
            false,
        )
        .unwrap()
        {
            Line::Law(l) => assert!(!l.has_any_text()),
            Line::ErrLine { .. } => panic!("빈 본문 문서가 err 줄로 읽힘"),
        }
    }

    #[test]
    fn from_line_compact_handles_unicode_escaped_json_keys_without_dropping_body() {
        let escaped = r#"{"id":"ESC1","name":"유니코드시험법","kind":"법률","context":true,"articles":[{"code":1000,"title":"목적","\u0074ext":"제1조(목적) 보존되어야 하는 본문.","paras":[]}]}"#;
        let l = law_of(escaped, true);
        assert!(l.is_context());
        assert_eq!(l.articles.len(), 1);
        assert!(l.articles[0].text.contains("보존되어야 하는 본문"));
    }

    #[test]
    fn read_line_rejects_broken_law_dict_and_wrapper_err() {
        // 래퍼가 아닌 깨진 법령 dict 는 `law: null` 로 읽혀 조용히 버려지면 안 된다 (#765).
        let e = Law::read_line(r#"{"id":"1","name":"시험법","kind":"법률"}"#, false).unwrap_err();
        assert!(e.contains("법령 JSON 을 읽지 못함"), "{e}");

        let e = Law::read_line(
            r#"{"id":"1","id":"2","name":"시험법","articles":[]}"#,
            false,
        )
        .unwrap_err();
        assert!(e.contains("법령 JSON 을 읽지 못함"), "{e}");

        // `context` 가 null/문자열이면 참거짓 판정이 뒤집히지 않게 멈춘다.
        let e = Law::read_line(
            r#"{"id":"1","name":"시험법","context":"false","articles":[]}"#,
            false,
        )
        .unwrap_err();
        assert!(e.contains("true/false 만 받습니다"), "{e}");

        // 조 구조만 있고 본문이 모두 빈 법령은 골격이다(context 오타 경로).
        let e = Law::read_line(
            r#"{"id":"1","name":"지방세법","conext":true,"articles":[{"code":1000,"text":"","paras":[]}]}"#,
            false,
        )
        .unwrap_err();
        assert!(e.contains("본문이 모두 비어 있는데"), "{e}");
    }

    #[test]
    fn read_line_reports_wrapper_err_and_null_law() {
        match Law::read_line(r#"{"file":"a.xml","law":null,"err":"파싱 실패"}"#, false).unwrap()
        {
            Line::ErrLine { file, err } => {
                assert_eq!(file, "a.xml");
                assert_eq!(err, "파싱 실패");
            }
            Line::Law(_) => panic!("err 줄이 법령으로 읽힘"),
        }
        let e = Law::read_line(r#"{"file":"a.xml","law":null,"err":null}"#, false).unwrap_err();
        assert!(e.contains("err 가 없습니다"), "{e}");
        let e = Law::read_line(
            r#"{"file":"a.xml","law":{"id":"1","name":"A","articles":"x"},"err":null}"#,
            false,
        )
        .unwrap_err();
        assert!(e.contains("law 스키마 위반"), "{e}");
    }

    #[test]
    fn is_one_edit_catches_typos() {
        assert!(is_one_edit("conext", "context"));
        assert!(is_one_edit("delited", "deleted"));
        assert!(is_one_edit("articels", "articles"));
        assert!(is_one_edit("item", "items"));
        assert!(!is_one_edit("item", "items_") && !is_one_edit("org", "code"));
        assert!(!is_one_edit("text", "text"));
    }

    #[test]
    fn for_each_key_skips_string_values() {
        let mut keys = Vec::new();
        for_each_key(
            r#"{"id":"\"text\": 1", "text": "a:b", "paras": [{"no": 1, "text": "x"}]}"#,
            |k| keys.push(k.to_string()),
        );
        assert_eq!(keys, vec!["id", "text", "paras", "no", "text"], "{keys:?}");
    }

    use serde_json::json;

    fn law_from(v: serde_json::Value) -> Law {
        serde_json::from_value(v).expect("law")
    }

    fn base_law_json() -> serde_json::Value {
        json!({"id": "L1", "name": "시험법", "kind": "법률",
            "articles": [
                {"code": 1000, "text": "제1조(목적) 3일 이내", "deleted": false, "paras": []},
                {"code": 2000, "text": "제2조 시행 전", "deleted": false, "future": true,
                 "paras": [{"no": 1, "text": "시행 전 항", "items": []}]},
                {"code": 3000, "text": "제3조 별표 제목", "deleted": false, "no_sem": true, "paras": []},
                {"code": 4000, "text": "제4조 만료", "deleted": false, "paras": [
                    {"no": 1, "text": "만료 항", "items": []},
                    {"no": 2, "text": "현행 항", "items": []}
                ]}
            ],
            "expired": [[4000, 1, 0, [2020, 1, 1], true]]})
    }

    /// #840·#841: 시행 전(future)·no_sem·효력 만료 단위는 표 스캔 단위에서 빠지고 현행 단위는 남는다.
    #[test]
    fn issue_840_units_skip_future_expired_and_no_sem() {
        let l = law_from(base_law_json());
        let got: Vec<(i64, i64, i64)> = units(&l)
            .into_iter()
            .map(|(a, p, i, _)| (a, p, i))
            .collect();
        assert_eq!(
            got,
            vec![(1000, 0, 0), (4000, 0, 0), (4000, 2, 0)],
            "future·no_sem·만료 항 제외: {got:?}"
        );
        // 양성 대조: 만료 표지가 없다면 4000 제1항도 포함된다
        let mut ok = base_law_json();
        ok.as_object_mut().unwrap().remove("expired");
        let l2 = law_from(ok);
        assert!(
            units(&l2).iter().any(|(a, p, _, _)| *a == 4000 && *p == 1),
            "만료 없는 조문은 남는다"
        );
        // 양성 대조: passed=false 면 만료가 아니다(계속 현행)
        let mut np = base_law_json();
        np["expired"] = json!([[4000, 1, 0, [2020, 1, 1], false]]);
        let l3 = law_from(np);
        assert!(
            units(&l3).iter().any(|(a, p, _, _)| *a == 4000 && *p == 1),
            "passed=false 는 만료가 아니다"
        );
    }

    /// #841: 보조 문서·연혁 문서(doc·old_version)는 현행 국가법령 본문이 아니므로 단위 스캔을 하지 않는다.
    #[test]
    fn issue_841_out_of_scope_docs_produce_no_units() {
        let mut l = base_law_json();
        l["doc"] = json!("oldAndNew");
        assert!(
            units(&law_from(l)).is_empty(),
            "보조 문서는 스캔하지 않는다"
        );
        let mut l = base_law_json();
        l["old_version"] = json!(true);
        assert!(
            units(&law_from(l)).is_empty(),
            "연혁 문서는 스캔하지 않는다"
        );
        let mut l = base_law_json();
        l["doc"] = json!("eflaw_upcoming");
        assert!(
            !units(&law_from(l)).is_empty(),
            "시행예정 법령(현행 국가법령)은 스캔한다"
        );
    }

    /// #20: 삼단비교처럼 기준 법령이 조마다 다른 문서(`own_name`)는 문서 이름 기준으로
    /// 표 스캔하지 않는다. `doc` 가 빠져도 `own_name` 자체가 보조 문서 표지다.
    #[test]
    fn issue_20_own_name_articles_produce_no_units() {
        let mut l = base_law_json();
        l["name"] = json!("시험법 삼단비교");
        l["own_name"] = json!("시험법");
        l["articles"][0]["own_name"] = json!("시험법");
        l["articles"][3]["own_name"] = json!("시험법 시행령");
        assert!(
            units(&law_from(l)).is_empty(),
            "own_name 조는 문서 이름으로 스캔하지 않는다"
        );
        // 조 수준 own_name 만 있어도 그 조는 빠지고, 없는 조는 남는다.
        let mut l = base_law_json();
        l["articles"][0]["own_name"] = json!("시험법 시행령");
        let got: Vec<i64> = units(&law_from(l))
            .into_iter()
            .map(|(a, _, _, _)| a)
            .collect();
        assert!(!got.contains(&1000) && got.contains(&4000), "{got:?}");
        // 양성 대조: own_name 이 없거나 null 이면 현행 법령으로 스캔한다.
        let mut l = base_law_json();
        l["own_name"] = json!(null);
        l["articles"][0]["own_name"] = json!(null);
        assert!(!units(&law_from(l)).is_empty());
        // 모양 오류는 조용히 버리지 않는다.
        let mut l = base_law_json();
        l["articles"][0]["own_name"] = json!(123);
        assert!(serde_json::from_value::<Law>(l).is_err());
    }

    /// #20: 생산자 level 은 그대로 읽고, 모양·범위 오류는 읽기에서 오류로 낸다.
    #[test]
    fn issue_20_producer_level_is_read_strictly() {
        let mut l = base_law_json();
        l["level"] = json!(9);
        assert_eq!(law_from(l).level, Some(9), "결정례 level 9 보존");
        // level 이 없거나 null 이면 None(소비자 폴백 계산).
        assert_eq!(law_from(base_law_json()).level, None);
        let mut l = base_law_json();
        l["level"] = json!(null);
        assert_eq!(law_from(l).level, None);
        for bad in [json!("9"), json!(9.0), json!(-1), json!(10), json!(true)] {
            let mut l = base_law_json();
            l["level"] = bad.clone();
            assert!(
                serde_json::from_value::<Law>(l).is_err(),
                "level {bad} 는 오류다"
            );
        }
    }

    /// #840: 모양·달력 오류가 있는 expired 행은 읽기에서 오류로 낸다.
    #[test]
    fn issue_840_malformed_expired_is_rejected() {
        for bad in [
            json!([[4000, 0, 0, [2020, 13, 1], true]]),
            json!([[4000, 0, 0, [2021, 2, 29], true]]),
            json!([[4000, 0, 0, [2020, 1, 1], "yes"]]),
            json!({"not": "list"}),
            json!([[4000, 0, 0, [2020, 1, 1], true, "junk"]]),
            json!([[-5, -1, -2, [0, 2, 29], true]]),
        ] {
            let mut l = base_law_json();
            l["expired"] = bad.clone();
            assert!(serde_json::from_value::<Law>(l).is_err(), "{bad}");
        }
    }

    /// #2: record_id KAT(klaw-num #83과 동일 해시)와 INV-10 양성·음성 대조.
    #[test]
    fn record_id_matches_num_kat_and_edition_rules() {
        let a = law_from(base_law_json());
        assert_eq!(
            a.record_id().0,
            "68110ca5816417f6145313ddf80d18d1f4b4ad4636b9e5c4e3a710089bfbd68b",
            "klaw-num KAT와 같은 정체성 해시여야 한다"
        );
        for (key, val) in [
            ("effective", json!("20260101")),
            ("doc_date", json!("20251225")),
            ("mst", json!("123456")),
            ("prom_date", json!("20250101")),
            ("old_version", json!(true)),
            ("context", json!(true)),
            ("doc", json!("thdCmp_cite")),
        ] {
            let mut v = base_law_json().clone();
            v[key] = val;
            assert_ne!(
                law_from(v).record_id(),
                a.record_id(),
                "{key} 변경은 정체성을 가른다"
            );
        }
        for key in ["effective", "doc_date", "mst", "prom_date"] {
            for val in [serde_json::Value::Null, json!("")] {
                let mut v = base_law_json().clone();
                v[key] = val;
                assert_eq!(
                    law_from(v).record_id(),
                    a.record_id(),
                    "{key} null/빈값은 누락과 같다"
                );
            }
        }
        let mut eff_int = base_law_json().clone();
        eff_int["effective"] = json!(20260101);
        let mut eff_str = base_law_json().clone();
        eff_str["effective"] = json!("20260101");
        assert_eq!(
            law_from(eff_int).record_id(),
            law_from(eff_str).record_id(),
            "effective 정수=십진 문자열"
        );
        let mut nfd = base_law_json().clone();
        nfd["name"] = json!("\u{1109}\u{1175}\u{1112}\u{1165}\u{11b7}\u{1107}\u{1165}\u{11b8}");
        nfd["kind"] = json!("\u{1107}\u{1165}\u{11b8}\u{1105}\u{1172}\u{11af}");
        assert_eq!(
            law_from(nfd).record_id(),
            a.record_id(),
            "NFD 이름·종류는 NFC 원본과 같다"
        );
        let mut body = base_law_json();
        body["articles"][0]["text"] = json!("제1조(목적) 5일 이내");
        assert_eq!(
            law_from(body).record_id(),
            a.record_id(),
            "본문 변경은 정체성을 바꾸지 않는다"
        );
        // 판본 칸을 서로 다른 비어 있지 않은 값으로 모두 채운 KAT (#85 validNB2):
        // 칸 순열·교환 뮤턴트는 빈 칸 기준 `!=` 대조로는 잡히지 않으므로 정확한 해시를 고정한다.
        let mut full = base_law_json();
        full["effective"] = json!("20260101");
        full["doc_date"] = json!("20251225");
        full["mst"] = json!("123456");
        full["prom_date"] = json!("20250101");
        assert_eq!(
            law_from(full).record_id().0,
            "9c9f241284168d2e345e83f71cc07c94b223b1a0fdd18fc4d41a2de5486e8f3c",
            "판본 만재 KAT는 타 크레이트와 같은 해시여야 한다"
        );
        // 정체성 문자열 칸 null 접기 (#85 validNB1): kind/doc null = "" = 누락.
        // 참거짓 칸(context·old_version) null 거부는 #765 규약이라 여기서 접지 않는다.
        let empty = json!({"id": "L1", "name": "시험법", "kind": "", "doc": "", "articles": []});
        let missing = json!({"id": "L1", "name": "시험법", "articles": []});
        assert_eq!(
            law_from(empty.clone()).record_id(),
            law_from(missing).record_id(),
            "빈값은 누락과 같다"
        );
        for key in ["kind", "doc"] {
            let mut v = empty.clone();
            v[key] = serde_json::Value::Null;
            assert_eq!(
                law_from(v).record_id(),
                law_from(empty.clone()).record_id(),
                "{key} null은 빈값과 같다"
            );
            let mut bad = empty.clone();
            bad[key] = json!(3);
            assert!(
                serde_json::from_value::<Law>(bad).is_err(),
                "{key} 비문자열은 오류다"
            );
        }
        for key in ["context", "old_version"] {
            let mut bad_null = empty.clone();
            bad_null[key] = serde_json::Value::Null;
            let err = match Law::read_line(&serde_json::to_string(&bad_null).unwrap(), false) {
                Err(e) => e,
                Ok(_) => panic!("{key}: null 은 #765 규약대로 거부되어야 한다"),
            };
            assert!(
                err.contains("true/false 만 받습니다"),
                "{key} null 오류 문구: {err}"
            );
        }
        for key in ["doc_date", "mst", "prom_date"] {
            let mut bad_float = empty.clone();
            bad_float[key] = json!(1.5);
            assert!(
                serde_json::from_value::<Law>(bad_float).is_err(),
                "{key} 실수 판본 값은 오류다"
            );
        }
        let mut bad_eff = empty.clone();
        bad_eff["effective"] = json!(1.5);
        assert!(
            std::panic::catch_unwind(|| law_from(bad_eff).record_id()).is_err(),
            "effective 실수 판본 값은 edition_value가 거부해야 한다"
        );
        // 골격(compact) 빠른 경로 보존 (#85 validNB2): context 골격이
        // doc/old_version/doc_date/mst/prom_date/effective를 떨어뜨리면 정체성과
        // out_of_sem_scope 판정이 함께 갈린다.
        let skel = json!({"id": "L1", "name": "시험법", "kind": "법률", "context": true,
            "doc": "oldAndNew", "old_version": true,
            "effective": "20260101", "doc_date": "20251225", "mst": "123456", "prom_date": "20250101",
            "articles": [{"code": 1000, "text": "", "deleted": false, "paras": []}],
            "annexes": []});
        let line = serde_json::to_string(&skel).unwrap();
        let got = match Law::read_line(&line, true).expect("skeleton line") {
            Line::Law(l) => *l,
            Line::ErrLine { .. } => panic!("골격 줄이 오류 줄로 읽혔다"),
        };
        assert_eq!(got.doc, "oldAndNew", "골격 경로는 doc를 보존한다");
        assert!(got.old_version.0, "골격 경로는 old_version을 보존한다");
        assert_eq!(got.doc_date, "20251225", "골격 경로는 doc_date를 보존한다");
        assert_eq!(got.mst, "123456", "골격 경로는 mst를 보존한다");
        assert_eq!(
            got.prom_date, "20250101",
            "골격 경로는 prom_date를 보존한다"
        );
        assert!(
            got.out_of_sem_scope(),
            "보존된 doc/old_version이 범위 판정에 닿는다"
        );
        assert_eq!(
            got.record_id(),
            law_from(skel).record_id(),
            "골격 경로 정체성은 전체 파싱과 같다"
        );
    }

    /// #2 BLK-1: `klaw-xml` 실제 출력 모양 그대로인 행정규칙 두 판본의 충돌 방지(INV-10 양성/음성 대조).
    /// 공포일자(`prom_date`)만 다른 두 판본이 다른 `record_id` 를 받고, 같은 판본은 파일 이름·
    /// 조문 본문에 흔들리지 않는다. 4크레이트 정렬을 위해 해시를 `klaw-num` 과 같이 고정한다.
    #[test]
    fn record_id_admrul_prom_date_separates_editions_from_xml_shape() {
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
        let ra = law_from(a.clone()).record_id();
        let rb = law_from(b.clone()).record_id();
        assert_ne!(
            ra, rb,
            "공포일만 다른 두 행정규칙 판본이 같은 RecordId 를 받는다"
        );
        let a2 = out(
            "renamed.xml",
            "20260326",
            "제1조(목적) 이 훈령은 다른 조문이다.",
        );
        assert_eq!(
            law_from(a2).record_id(),
            ra,
            "같은 판본은 파일 이름·본문에 결합하지 않는다"
        );
        assert_eq!(
            ra.0, "5b0705dadfa71aafb5b94248764d84a62a5b83ec3504fa17061e62e10a7ad2af",
            "klaw-xml 행정규칙 판본 KAT가 타 크레이트와 같아야 한다"
        );
        // 골격 빠른 경로(`context:true`, 본문 없음)도 prom_date 판본 칸을 보존해 같은 참조를 낸다.
        let ctx_law = klaw_xml::parse_law_bytes(
            "2100000276532.xml",
            xml("20260326", body).as_bytes(),
            true,
            None,
            false,
        )
        .expect("klaw-xml ctx parse");
        let ctx_json = serde_json::to_string(&ctx_law).expect("klaw-xml ctx json");
        let ctx_val: serde_json::Value = serde_json::from_str(&ctx_json).unwrap();
        assert_eq!(ctx_val["context"], json!(true));
        let got = match Law::read_line(&ctx_json, true).expect("skeleton line") {
            Line::Law(l) => *l,
            Line::ErrLine { .. } => panic!("골격 줄이 오류 줄로 읽혔다"),
        };
        assert_eq!(
            got.prom_date, "20260326",
            "골격 빠른 경로는 prom_date를 보존한다"
        );
        assert_eq!(
            got.record_id(),
            law_from(ctx_val).record_id(),
            "골격 경로 정체성은 전체 파싱과 같다"
        );
    }
}
