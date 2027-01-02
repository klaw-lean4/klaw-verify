//! 샤드 파일을 그룹 단위로 읽는다. 한 번 훑어 그룹 열쇠별 줄 자리(오프셋)만 모으고, 그룹마다 그 줄만 다시 읽는다.
//! 메모리는 (줄 수 × 자리) + 가장 큰 그룹 하나다. 그룹 순서는 파이썬 defaultdict 처럼 처음 나온 순서다.
use serde::de::{self, Deserialize, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

/// 플랫폼 독립 위치 지정 읽기 (Unix `pread`, Windows `OVERLAPPED seek_read`).
#[cfg_attr(not(windows), allow(unused_mut))]
pub fn read_exact_at_file(file: &File, mut buf: &mut [u8], mut off: u64) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(buf, off)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        while !buf.is_empty() {
            let n = file.seek_read(buf, off)?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "failed to fill whole buffer",
                ));
            }
            buf = &mut buf[n..];
            off += n as u64;
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        use std::io::{Read, Seek, SeekFrom};
        let mut c = file.try_clone()?;
        c.seek(SeekFrom::Start(off))?;
        c.read_exact(buf)
    }
}

/// 파일 변경 세대 표지(ctime). Unix 밖에서는 (0, 0) 으로 두고 길이·mtime 검사만 쓴다.
/// 선행의 플랫폼 독립 읽기(read_exact_at_file)를 깨지 않으면서 #886 ctime 탐지를 흡수한다.
#[cfg(unix)]
fn ctime_of(md: &std::fs::Metadata) -> (i64, i64) {
    (md.ctime(), md.ctime_nsec())
}
#[cfg(not(unix))]
fn ctime_of(_md: &std::fs::Metadata) -> (i64, i64) {
    (0, 0)
}

pub struct Grouped {
    file: File,
    pub groups: Vec<Vec<(u64, u32)>>,
    len: u64,
    modified: Option<std::time::SystemTime>,
    ctime: (i64, i64),
}

#[derive(Clone, Copy)]
pub enum Kind {
    Norm,
    Qty,
    Def,
    Dl,
}

fn is_key_field(kind: Kind, k: &str) -> bool {
    if matches!(k, "law" | "art" | "para" | "fam") {
        return true;
    }
    match kind {
        Kind::Norm => matches!(k, "subj" | "act"),
        Kind::Qty => matches!(k, "subj" | "act" | "kind"),
        Kind::Def => matches!(k, "term" | "scope" | "scope_key" | "ordinance"),
        Kind::Dl => matches!(k, "ordinance"),
    }
}

/// 줄 전체를 훑어 중복 키를 드러내고, 해당 샤드 종류의 그룹 열쇠에 필요한 스칼라 칸만 남긴다 (#886).
struct LineFields {
    fields: HashMap<String, Value>,
}

struct LineFieldsSeed(Kind);

struct SkipDup;

impl<'de> Deserialize<'de> for SkipDup {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(SkipDupVisitor)
    }
}

struct SkipDupVisitor;

impl<'de> Visitor<'de> for SkipDupVisitor {
    type Value = SkipDup;
    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("JSON value")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(k) = map.next_key::<String>()? {
            if !seen.insert(k.clone()) {
                return Err(de::Error::custom(format!(
                    "샤드 줄에 중복 키가 있다: {k:?}"
                )));
            }
            map.next_value::<SkipDup>()?;
        }
        Ok(SkipDup)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        while seq.next_element::<SkipDup>()?.is_some() {}
        Ok(SkipDup)
    }
    fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
        Ok(SkipDup)
    }
    fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
        Ok(SkipDup)
    }
    fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
        Ok(SkipDup)
    }
    fn visit_i128<E>(self, _: i128) -> Result<Self::Value, E> {
        Ok(SkipDup)
    }
    fn visit_u128<E>(self, _: u128) -> Result<Self::Value, E> {
        Ok(SkipDup)
    }
    fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
        Ok(SkipDup)
    }
    fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
        Ok(SkipDup)
    }
    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(SkipDup)
    }
    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(SkipDup)
    }
    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        SkipDup::deserialize(d)
    }
}

impl<'de> DeserializeSeed<'de> for LineFieldsSeed {
    type Value = LineFields;
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
        struct V(Kind);
        impl<'de> Visitor<'de> for V {
            type Value = LineFields;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("샤드 JSON 객체")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut seen: HashSet<String> = HashSet::new();
                let mut fields: HashMap<String, Value> = HashMap::new();
                while let Some(k) = map.next_key::<String>()? {
                    if !seen.insert(k.clone()) {
                        return Err(de::Error::custom(format!(
                            "샤드 줄에 중복 키가 있다: {k:?}"
                        )));
                    }
                    if is_key_field(self.0, &k) {
                        fields.insert(k, map.next_value::<Value>()?);
                    } else {
                        map.next_value::<SkipDup>()?;
                    }
                }
                Ok(LineFields { fields })
            }
        }
        d.deserialize_map(V(self.0))
    }
}

fn need_str(fields: &HashMap<String, Value>, k: &str) -> String {
    match fields.get(k) {
        Some(Value::String(s)) => crate::py::js(s),
        Some(x) => panic!("키 {k:?} 가 문자열이 아니다: {x}"),
        None => panic!("레코드에 키 {k:?} 가 없다"),
    }
}

/// 규범·수치 그룹 열쇠의 fam: 자치법규의 `fam@지자체명` 격리를 해제해 모법 fam
/// 그룹에 합류시킨다 (M1 국가↔조례 통합 검증, verify#3). 지자체가 다른 조례끼리의
/// 쌍·군집·순환은 각 검사 루프가 fam 원본(관할권 슬라이스)으로 걸러 오탐을 막는다. 빈 fam·빈 지자체 접미는
/// 침묵 통과시키지 않는다. 생산자 `klaw_rec::fam_shard_base` 도 기관명 앞뒤 공백을 벗긴
/// 같은 기준으로 공백뿐 접미를 거부한다(verify#104 2차 validNB-2).
fn fam_group_key(fields: &HashMap<String, Value>) -> String {
    let fam = match fields.get("fam") {
        Some(Value::String(s)) => s.as_str(),
        Some(x) => panic!("키 \"fam\" 가 문자열이 아니다: {x}"),
        None => panic!("레코드에 키 \"fam\" 가 없다"),
    };
    let base = match fam.split_once('@') {
        Some((base, org)) => {
            let org = org.trim();
            assert!(!org.is_empty(), "fam 지자체 접미가 비어 있다: {fam:?}");
            base
        }
        None => fam,
    };
    assert!(!base.is_empty(), "fam 이 비어 있다: {fam:?}");
    crate::py::js(base)
}

/// 정의·기한 그룹 열쇠의 fam: 자치법규 표지(`ordinance: true`)가 있는 레코드만 `fam@지자체명`
/// 격리를 해제해 base fam 으로 접는다. 행정규칙(`부모법률명@부처`)·학칙처럼 자치법규가 아닌
/// `@기관` fam 은 기관명 앞뒤 공백만 벗긴 `fam@기관` 으로 유지해 격리를 지킨다 (verify#3 M1, blk-1).
/// 표지가 없으면 거짓이다. 생산자 `klaw_rec::fam_shard_base_ordinance` 도 같은 열쇠 모양으로
/// 샤딩해 공백 변형 레코드가 같은 샤드에서 만난다(verify#104 2차 validNB-2).
fn fam_group_key_ordinance(fields: &HashMap<String, Value>) -> String {
    let fam = match fields.get("fam") {
        Some(Value::String(s)) => s.as_str(),
        Some(x) => panic!("키 \"fam\" 가 문자열이 아니다: {x}"),
        None => panic!("레코드에 키 \"fam\" 가 없다"),
    };
    let ordinance = match fields.get("ordinance") {
        None => false,
        Some(Value::Bool(b)) => *b,
        Some(x) => panic!("키 \"ordinance\" 가 불리언이 아니다: {x}"),
    };
    let (base, trimmed_org) = match fam.split_once('@') {
        Some((base, org)) => {
            let org = org.trim();
            assert!(!org.is_empty(), "fam 지자체 접미가 비어 있다: {fam:?}");
            (base, Some(org))
        }
        None => (fam, None),
    };
    assert!(!base.is_empty(), "fam 이 비어 있다: {fam:?}");
    if ordinance {
        crate::py::js(base)
    } else if let Some(org) = trimmed_org {
        crate::py::js(&format!("{base}@{org}"))
    } else {
        crate::py::js(fam)
    }
}

/// 정의 레코드의 scope 와 scope_key 가 생산자 계약에 맞는지 검사한다 (#886).
fn check_def_scope(fields: &HashMap<String, Value>, scope: &Option<String>, sk: &str) {
    let Some(sc) = scope.as_deref() else {
        if !sk.is_empty() {
            panic!("scope 없이 scope_key 가 있다: {sk:?}");
        }
        return;
    };
    match sc {
        "법" | "영" | "규칙" | "조례" => {
            if !sk.is_empty() {
                panic!("전역 정의 범위 {sc:?} 인데 scope_key 가 비어 있지 않다: {sk:?}");
            }
        }
        "조" | "항" | "장" | "절" => {
            if sk.is_empty() {
                panic!("정의 범위 {sc:?} 인데 scope_key 가 비어 있다");
            }
            let law = match fields.get("law") {
                Some(Value::String(s)) => s.as_str(),
                Some(x) => panic!("키 \"law\" 가 문자열이 아니다: {x}"),
                None => panic!("레코드에 키 \"law\" 가 없다"),
            };
            let art = crate::rec::int_of(
                fields
                    .get("art")
                    .unwrap_or_else(|| panic!("레코드에 키 \"art\" 가 없다")),
                "art",
            );
            let para = crate::rec::int_of(
                fields
                    .get("para")
                    .unwrap_or_else(|| panic!("레코드에 키 \"para\" 가 없다")),
                "para",
            );
            if sc == "항" && para < 1 {
                panic!("정의 범위 \"항\" 인데 para 가 1 이상이 아니다: {para}");
            }
            let p = if sc == "항" { para } else { 0 };
            let expect = format!("{law}:{art}:{p}");
            if sk != expect {
                panic!("scope {sc:?} 와 scope_key {sk:?} 가 맞지 않는다 (기대 {expect:?})");
            }
        }
        other => panic!("알 수 없는 정의 범위 scope {other:?}"),
    }
}

/// 모든 샤드 레코드의 법령·조·항 타입을 레코드 생성 시점에 검증한다 (#886).
fn check_loc_fields(fields: &HashMap<String, Value>) {
    match fields.get("law") {
        Some(Value::String(_)) => {}
        Some(x) => panic!("키 \"law\" 가 문자열이 아니다: {x}"),
        None => panic!("레코드에 키 \"law\" 가 없다"),
    }
    let art = fields
        .get("art")
        .unwrap_or_else(|| panic!("레코드에 키 \"art\" 가 없다"));
    let art_n = crate::rec::int_of(art, "art");
    assert!(art_n >= 0, "art 가 음수다: {art_n}");
    let para = fields
        .get("para")
        .unwrap_or_else(|| panic!("레코드에 키 \"para\" 가 없다"));
    let para_n = crate::rec::int_of(para, "para");
    assert!(para_n >= 0, "para 가 음수다: {para_n}");
}

/// 그룹 열쇠: 열쇠 값들을 정규화한 구조화 튜플 (#758, #886)
fn key_of(kind: Kind, line: &[u8]) -> String {
    if line.iter().all(|b| b.is_ascii_whitespace()) {
        panic!("샤드 빈 줄");
    }
    let mut de = serde_json::Deserializer::from_slice(line);
    let parsed: LineFields = LineFieldsSeed(kind)
        .deserialize(&mut de)
        .unwrap_or_else(|e| panic!("샤드 줄을 읽지 못함: {e}"));
    de.end()
        .unwrap_or_else(|e| panic!("샤드 줄 뒤에 여분 토큰이 있다: {e}"));
    let fields = &parsed.fields;
    check_loc_fields(fields);
    let mut parts: Vec<String> = Vec::new();
    match kind {
        Kind::Norm => {
            parts.push(fam_group_key(fields));
            parts.push(need_str(fields, "subj"));
            parts.push(need_str(fields, "act"));
        }
        Kind::Qty => {
            parts.push(fam_group_key(fields));
            parts.push(need_str(fields, "subj"));
            parts.push(need_str(fields, "act"));
            parts.push(need_str(fields, "kind"));
        }
        Kind::Def => {
            parts.push(fam_group_key_ordinance(fields));
            parts.push(need_str(fields, "term"));
            let scope = match fields.get("scope") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(x) => panic!("키 \"scope\" 가 문자열이 아니다: {x}"),
            };
            // scope·scope_key 누락과 null 은 전역 범위와 같은 빈 키로 본다(기존 생산자
            // 계약: 범위 없는 정의는 위계 간 비교 그룹에 합류한다). 있으면 문자열이어야 한다.
            // 전역 범위(법·영·규칙·조례)는 모두 빈 scope_key 를 써 같은 (base_fam, term) 그룹에서 위계·국가↔자치 간
            // 정의 충돌을 견주고, 지역 범위는 "{law}:{art}:{para|0}" 로 갈라 묶는다 (#886, verify#3).
            let sk = match fields.get("scope_key") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => s.clone(),
                Some(x) => panic!("키 \"scope_key\" 가 문자열이 아니다: {x}"),
            };
            check_def_scope(fields, &scope, &sk);
            parts.push(crate::py::js(&sk));
        }
        Kind::Dl => parts.push(fam_group_key_ordinance(fields)),
    }
    // 각 조각이 JSON 문자열이라 이어 붙여도 경계가 모호하지 않다
    parts.join("\u{0}")
}

impl Grouped {
    pub fn open(path: &str, kind: Kind) -> Grouped {
        let file = File::open(path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let md = file.metadata().unwrap_or_else(|e| panic!("{path}: {e}"));
        if !md.is_file() {
            panic!("{path}: 일반 파일이 아니다");
        }
        let (len0, modified, ctime) = (md.len(), md.modified().ok(), ctime_of(&md));
        let mut rd = BufReader::with_capacity(1 << 20, file.try_clone().unwrap());
        let mut index: HashMap<String, usize> = HashMap::new();
        let mut groups: Vec<Vec<(u64, u32)>> = Vec::new();
        let mut buf = Vec::new();
        let mut off = 0u64;
        loop {
            buf.clear();
            let n = rd.read_until(b'\n', &mut buf).unwrap();
            if n == 0 {
                break;
            }
            let line = buf.strip_suffix(b"\n").unwrap_or(&buf);
            let key = key_of(kind, line);
            let g = *index.entry(key).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            let line_len = u32::try_from(line.len())
                .unwrap_or_else(|_| panic!("{path}: 한 줄이 4GiB 를 넘는다"));
            groups[g].push((off, line_len));
            off += n as u64;
        }
        let out = Grouped {
            file,
            groups,
            len: len0,
            modified,
            ctime,
        };
        if off != len0 {
            panic!("샤드 파일이 스캔 중에 바뀌었다");
        }
        out.check_unchanged();
        out
    }

    fn check_unchanged(&self) {
        // 스캔 뒤 파일이 바뀌면 오프셋이 어긋난 줄을 읽게 되므로 드러낸다 (#758, #886).
        // 메타데이터를 읽지 못하면 검사를 건너뛰지 않고 명시 오류로 끝내며, ctime 도 함께 비교해
        // 같은 길이로 덮어쓰고 mtime 을 복원한 제자리 변경도 탐지한다.
        let md = self
            .file
            .metadata()
            .unwrap_or_else(|e| panic!("샤드 메타데이터를 읽지 못해 변경 검사를 할 수 없다: {e}"));
        let modified = match (self.modified, md.modified()) {
            (Some(_), Err(e)) => panic!("샤드 수정 시각을 읽지 못해 변경 검사를 할 수 없다: {e}"),
            (_, m) => m.ok(),
        };
        let ctime = ctime_of(&md);
        if md.len() != self.len
            || (self.modified.is_some() && modified != self.modified)
            || ctime != self.ctime
        {
            panic!("샤드 파일이 스캔 뒤 바뀌었다");
        }
    }

    /// 그룹의 줄들 (원문 바이트)
    pub fn read_raw(&self, g: usize) -> Vec<Vec<u8>> {
        self.check_unchanged();
        self.groups[g]
            .iter()
            .map(|&(off, len)| {
                let mut buf = vec![0u8; len as usize];
                read_exact_at_file(&self.file, &mut buf, off).unwrap();
                buf
            })
            .collect()
    }

    pub fn read(&self, g: usize) -> Vec<Value> {
        self.check_unchanged();
        let mut buf = Vec::new();
        self.groups[g]
            .iter()
            .map(|&(off, len)| {
                buf.resize(len as usize, 0);
                read_exact_at_file(&self.file, &mut buf, off).unwrap();
                serde_json::from_slice::<Value>(&buf)
                    .unwrap_or_else(|e| panic!("샤드 줄을 읽지 못함: {e}"))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn check_unchanged_detects_in_place_overwrite_even_when_len_and_mtime_restored() {
        let p = std::env::temp_dir().join(format!(
            "klaw_norm_shard_ctime_{}_{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let line1 = r#"{"fam":"가","subj":"갑","act":"허가","law":"000001","art":1000,"para":1}"#;
        let line2 = r#"{"fam":"가","subj":"갑","act":"허가","law":"000002","art":1000,"para":1}"#;
        assert_eq!(line1.len(), line2.len());
        std::fs::write(&p, format!("{line1}\n")).unwrap();
        let orig_mtime = std::fs::metadata(&p).unwrap().modified().unwrap();
        let g = Grouped::open(p.to_str().unwrap(), Kind::Norm);
        std::thread::sleep(std::time::Duration::from_millis(20));
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
            f.write_all(format!("{line2}\n").as_bytes()).unwrap();
            f.set_modified(orig_mtime).unwrap();
        }
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| g.read(0)));
        let _ = std::fs::remove_file(&p);
        assert!(
            r.is_err(),
            "같은 길이·복원된 mtime 의 제자리 덮어쓰기도 ctime 으로 탐지해야 한다"
        );
    }

    struct TempFileGuard(std::path::PathBuf);
    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    fn write_temp_shard(tag: &str, body: &str) -> TempFileGuard {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let p = std::env::temp_dir().join(format!(
            "klaw_norm_shard_{tag}_{}_{}_{}.jsonl",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&p, body).unwrap();
        TempFileGuard(p)
    }

    #[test]
    #[should_panic(expected = "키 \"ordinance\" 가 불리언이 아니다")]
    fn grouped_open_def_rejects_non_bool_ordinance_strict_typing() {
        let row = r#"{"fam":"건축법@서울특별시","term":"건축물","scope":"조례","scope_key":"","law":"ORD1","art":2000,"para":1,"ordinance":"true"}"#;
        let g = write_temp_shard("def_nonbool", &format!("{row}\n"));
        let _ = Grouped::open(g.0.to_str().unwrap(), Kind::Def);
    }

    #[test]
    #[should_panic(expected = "키 \"ordinance\" 가 불리언이 아니다")]
    fn grouped_open_dl_rejects_non_bool_ordinance_strict_typing() {
        let row = r#"{"fam":"건축법@서울특별시","law":"ORD1","art":4000,"para":1,"ordinance":1}"#;
        let g = write_temp_shard("dl_nonbool", &format!("{row}\n"));
        let _ = Grouped::open(g.0.to_str().unwrap(), Kind::Dl);
    }

    #[test]
    fn grouped_open_def_and_dl_accept_bool_or_absent_and_reject_non_bool_json_types() {
        let def_lines = [
            r#"{"fam":"건축법","term":"건축물","scope":"법","scope_key":"","law":"N1","art":2000,"para":1}"#,
            r#"{"fam":"건축법@서울특별시","term":"건축물","scope":"조례","scope_key":"","law":"O1","art":2000,"para":1,"ordinance":true}"#,
            r#"{"fam":"건축법@국토교통부","term":"건축물","scope":"법","scope_key":"","law":"A1","art":2000,"para":1,"ordinance":false}"#,
            r#"{"fam":"건축법@행정안전부","term":"건축물","scope":"법","scope_key":"","law":"A2","art":2000,"para":1}"#,
        ];
        let gd = write_temp_shard("def_pos", &format!("{}\n", def_lines.join("\n")));
        let od = Grouped::open(gd.0.to_str().unwrap(), Kind::Def);
        assert_eq!((od.groups.len(), od.groups[0].len()), (3, 2));

        let dl_lines = [
            r#"{"fam":"건축법","law":"N1","art":4000,"para":1}"#,
            r#"{"fam":"건축법@서울특별시","law":"O1","art":4000,"para":1,"ordinance":true}"#,
            r#"{"fam":"건축법@국토교통부","law":"A1","art":4000,"para":1,"ordinance":false}"#,
        ];
        let gl = write_temp_shard("dl_pos", &format!("{}\n", dl_lines.join("\n")));
        let ol = Grouped::open(gl.0.to_str().unwrap(), Kind::Dl);
        assert_eq!((ol.groups.len(), ol.groups[0].len()), (2, 2));

        for bad in [r#""false""#, "0", "null", "[]", "{}"] {
            let bd = format!(
                r#"{{"fam":"건축법@서울특별시","term":"건축물","scope":"조례","scope_key":"","law":"O1","art":2000,"para":1,"ordinance":{bad}}}"#
            );
            let f1 = write_temp_shard("def_bad", &format!("{bd}\n"));
            assert!(
                std::panic::catch_unwind(|| Grouped::open(f1.0.to_str().unwrap(), Kind::Def))
                    .is_err()
            );
            let bl = format!(
                r#"{{"fam":"건축법@서울특별시","law":"O1","art":4000,"para":1,"ordinance":{bad}}}"#
            );
            let f2 = write_temp_shard("dl_bad", &format!("{bl}\n"));
            assert!(
                std::panic::catch_unwind(|| Grouped::open(f2.0.to_str().unwrap(), Kind::Dl))
                    .is_err()
            );
        }
    }

    #[test]
    fn grouped_open_rejects_whitespace_only_org_and_trims_valid_org_across_all_kinds_104() {
        let bad_rows = [
            (
                Kind::Norm,
                r#"{"fam":"건축법@  ","subj":"시장","act":"허가","law":"A1","art":1000,"para":1}"#,
            ),
            (
                Kind::Qty,
                r#"{"fam":"건축법@\t ","subj":"위원","act":"임기","kind":"년","law":"A1","art":1000,"para":1}"#,
            ),
            (
                Kind::Def,
                r#"{"fam":"건축법@  ","term":"건축물","scope":"조례","scope_key":"","law":"O1","art":2000,"para":1,"ordinance":true}"#,
            ),
            (
                Kind::Dl,
                r#"{"fam":"건축법@ \t","law":"O1","art":4000,"para":1,"ordinance":false}"#,
            ),
        ];
        for (idx, (kind, row)) in bad_rows.iter().enumerate() {
            let f = write_temp_shard(&format!("ws_org_bad_{idx}"), &format!("{row}\n"));
            let err = match std::panic::catch_unwind(|| Grouped::open(f.0.to_str().unwrap(), *kind))
            {
                Ok(_) => panic!("공백뿐인 기관 접미는 거부돼야 한다"),
                Err(e) => e,
            };
            let msg = err
                .downcast_ref::<String>()
                .map(|s| s.as_str())
                .or_else(|| err.downcast_ref::<&str>().copied())
                .unwrap_or("");
            assert!(
                msg.contains("fam 지자체 접미가 비어 있다"),
                "kind={idx} msg={msg:?}"
            );
        }
        let def_admin = [
            r#"{"fam":"건축법@국토교통부","term":"건축물","scope":"법","scope_key":"","law":"A1","art":2000,"para":1,"ordinance":false}"#,
            r#"{"fam":"건축법@ 국토교통부 ","term":"건축물","scope":"법","scope_key":"","law":"A2","art":2000,"para":1,"ordinance":false}"#,
            r#"{"fam":"건축법@행정안전부 ","term":"건축물","scope":"법","scope_key":"","law":"A3","art":2000,"para":1,"ordinance":false}"#,
        ];
        let gd = write_temp_shard("ws_org_pos_def", &format!("{}\n", def_admin.join("\n")));
        let od = Grouped::open(gd.0.to_str().unwrap(), Kind::Def);
        assert_eq!(
            (od.groups.len(), od.groups[0].len(), od.groups[1].len()),
            (2, 2, 1)
        );
    }
}
