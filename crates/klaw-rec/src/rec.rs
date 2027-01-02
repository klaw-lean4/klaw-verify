//! `law_records(law, res, ctx)` 와 그 도우미: resolve_anaphora, fold_items, deadlines.

use crate::qty::{quantities_ex, Q};
use crate::text::*;
use crate::util::*;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// `(art, para, item, [y, m, d], passed)` — `klawc.mark_expired` (#214)
pub type ExpRow = (i64, i64, i64, [i64; 3], bool);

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

/// `expired` 표 행렬을 읽는다. 모양 오류(목록 아님·원소 모자람·정수 아님·없는 날짜·`passed` 가 참거짓 아님)는
/// 건너뛰지 않고 오류로 낸다 (#821).
pub fn parse_expired(v: Option<&Value>) -> R<Vec<ExpRow>> {
    let mut out = Vec::new();
    let v = match v {
        None | Some(Value::Null) => return Ok(out),
        Some(v) => v,
    };
    let arr = v
        .as_array()
        .ok_or_else(|| format!("TypeError: expired 가 목록이 아닙니다: {}", type_name(v)))?;
    for r in arr {
        let a = r
            .as_array()
            .ok_or_else(|| format!("TypeError: expired 행이 목록이 아닙니다: {}", type_name(r)))?;
        if a.len() != 5 {
            return Err(format!(
                "ValueError: expired 행의 원소가 {}개입니다 (5개여야 합니다)",
                a.len()
            ));
        }
        let int = |i: usize| -> R<i64> {
            a[i].as_i64()
                .ok_or_else(|| format!("TypeError: expired 행[{i}] 가 정수가 아닙니다: {}", a[i]))
        };
        let (art, para, item) = (int(0)?, int(1)?, int(2)?);
        if art < 0 || para < 0 || item < 0 {
            return Err(format!(
                "ValueError: expired 행 좌표가 음수입니다: [{art}, {para}, {item}]"
            ));
        }
        let da = a[3]
            .as_array()
            .ok_or("TypeError: expired 날짜가 목록이 아닙니다")?;
        if da.len() != 3 {
            return Err(format!(
                "ValueError: expired 날짜 원소가 {}개입니다",
                da.len()
            ));
        }
        let g = |i: usize| -> R<i64> {
            da[i].as_i64().ok_or_else(|| {
                format!("TypeError: expired 날짜[{i}] 가 정수가 아닙니다: {}", da[i])
            })
        };
        let (y, m, d) = (g(0)?, g(1)?, g(2)?);
        if !valid_date(y, m, d) {
            return Err(format!(
                "ValueError: expired 날짜가 달력에 없습니다: {y}-{m}-{d}"
            ));
        }
        let passed = a[4]
            .as_bool()
            .ok_or_else(|| format!("TypeError: expired passed 가 참거짓이 아닙니다: {}", a[4]))?;
        out.push((art, para, item, [y, m, d], passed));
    }
    Ok(out)
}

/// 그 조·항·호를 덮는 효력 기한(`mark_expired`)이 모두 기준일 전에 지났으면 가장 늦은 기한 `[연, 월, 일]`, 아니면 `None` (#214).
/// 행의 항이 0 이면 그 조의 모든 항에, 호가 0 이면 그 항의 모든 호에 걸친다(호만 지정한 행도 닿는다, #821).
pub fn expiry_of(rows: &[ExpRow], art: i64, para: i64, item: i64) -> Option<[i64; 3]> {
    let mut max_d: Option<[i64; 3]> = None;
    for &(a, p, it, d, passed) in rows {
        if a == art && (p == 0 || p == para) && (it == 0 || it == item) {
            if !passed {
                return None;
            }
            max_d = Some(match max_d {
                Some(cur) if cur >= d => cur,
                _ => d,
            });
        }
    }
    max_d
}

/// `ordinance_delegations.jsonl` 에서 읽은 조례 위임 법령 이름(공백 제거) 집합과 서명 (#249).
#[derive(Clone, Debug)]
pub struct OrdDeleg {
    pub names: HashSet<String>,
    pub sig: String,
}

fn norm_law_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().concat()
}

pub fn ord_deleg_from_names(names: HashSet<String>) -> Option<OrdDeleg> {
    if names.is_empty() {
        return None;
    }
    use sha2::{Digest, Sha256};
    let mut sorted: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    sorted.sort_unstable();
    let joined = sorted.join("\n");
    let dig = Sha256::digest(joined.as_bytes());
    let mut sig = String::with_capacity(16);
    for b in &dig[..8] {
        use std::fmt::Write;
        let _ = write!(&mut sig, "{:02x}", b);
    }
    Some(OrdDeleg { names, sig })
}

/// 쉼표로 구분된 `ordinance_delegations.jsonl` 경로들에서 위임 법령 이름을 읽는다.
pub fn load_ord_deleg(paths_csv: &str) -> R<Option<OrdDeleg>> {
    use std::io::{BufRead, BufReader};
    let mut names = HashSet::new();
    for raw in paths_csv.split(',') {
        let p = raw.trim();
        if p.is_empty() {
            continue;
        }
        let path = std::path::Path::new(p);
        // 없는 위임 목록 파일을 조용히 건너뛰지 않는다 (#821).
        let f =
            std::fs::File::open(path).map_err(|e| format!("ord-deleg {}: {e}", path.display()))?;
        for ln in BufReader::new(f).lines() {
            let ln = ln.map_err(|e| e.to_string())?;
            let t = ln.trim();
            if t.is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(t).map_err(|e| format!("ord-deleg json: {e}"))?;
            match v.get("law_name") {
                Some(nm) => {
                    let nm = nm.as_str().ok_or_else(|| {
                        format!("ord-deleg: law_name 이 글이 아닙니다: {}", type_name(nm))
                    })?;
                    let k = norm_law_name(nm);
                    if !k.is_empty() {
                        names.insert(k);
                    }
                }
                None => return Err("ord-deleg: law_name 이 없는 줄이 있습니다".into()),
            }
        }
    }
    Ok(ord_deleg_from_names(names))
}

static ORD_DELEG_RX: std::sync::OnceLock<fancy_regex::Regex> = std::sync::OnceLock::new();

fn ord_deleg_rx() -> &'static fancy_regex::Regex {
    ORD_DELEG_RX.get_or_init(|| {
        // 표준 조례 위임 표현과 그 금지 문장을 가른다 (#587): '조례에서/조례로/조례가 … 정하는·정한·정할 수 있다·정한다'는
        // 위임이고, '조례로 정하여서는 아니 된다'·'조례로 정할 수 없다'·'조례로 정하지 못한다' 같은 금지는 위임이 아니다.
        // `조례에서 정하는`(#579) 도 포함한다.
        // `조례에서 정하는`(#579), `조례로써 정하는`·`조례에 의하여/의해서/의해 정하는`(#821), 한정 연결(`조례로만`·`조례만으로`·`조례에서만`·`조례로써만`·`조례에 의하여만`·`조례에 의해서만`), 병렬 체인(`조례 또는 규칙…`), 부사 개재(`따로`·`별도로`·`직접`)도 포함한다 (#93).
        fancy_regex::Regex::new(r"조례(?:(?:[ \t]*(?:또는|및|이나|나|와|과|,|ㆍ|·)[ \t]*(?:대통령령|총리령|[가-힣]*부령|고시|훈령|예규|지침|[가-힣]*조례|[가-힣]*규칙))+[ \t]*(?:으로써만|으로써|으로만|으로|로써만|로써|로만|로|만으로써|만으로|만이|이|가|에서는|에서만|에서|에\s*의하여서만|에\s*의하여서는|에\s*의하여만|에\s*의하여는|에\s*의하여서|에\s*의하여|에\s*의해서만|에\s*의해서는|에\s*의해만|에\s*의해서|에\s*의해|에)|(?:에서는|에서만|에서|로써만|로써|로만|로|만으로써|만으로|만이|가|에\s*의하여서만|에\s*의하여서는|에\s*의하여만|에\s*의하여는|에\s*의하여서|에\s*의하여|에\s*의해서만|에\s*의해서는|에\s*의해만|에\s*의해서|에\s*의해|에))\s*(?:(?:따로|별도로|직접)\s*)?정(?:한다|합니다|하도록|하는|한|하고|하며|하여야|할\s*수\s*있|하여(?!\s*서는))").unwrap()
    })
}

/// 정규식 적중 가운데 위임 자체를 금지하는 문장을 뺀 첫 적중의 시작 위치 (#821).
/// 정규식 오류(백트래킹 한도 등)는 조용히 건너뛰지 않고 오류로 낸다.
fn ord_deleg_match(rx: &fancy_regex::Regex, t: &str) -> R<Option<usize>> {
    for m in rx.captures_iter(t) {
        let m = m.map_err(|e| format!("ord-deleg regex: {e}"))?;
        let m0 = m.get(0).unwrap();
        if !ord_deleg_prohibited(&t[m0.end()..]) {
            return Ok(Some(m0.start()));
        }
    }
    Ok(None)
}

fn ord_snippet_at(t: &str, start: usize) -> String {
    let mut out = String::new();
    let mut first = true;
    for w in t[start..].split_whitespace() {
        if !first {
            out.push(' ');
        }
        first = false;
        out.push_str(w);
    }
    out.chars().take(120).collect()
}

/// 법령 하나에서 `ordinance_delegations.jsonl` 행들을 뽑는다 (lv <= 3, !doc).
/// `--context` 로 주입된 상위 모법(조문 원문이 있는 경우)도 자치법규 위임 근거로 포함한다 (#534).
pub fn extract_ord_deleg_law(l: &Value) -> R<Vec<(String, i64, i64, Value)>> {
    if truthy(l.get("doc")) {
        return Ok(vec![]);
    }
    let name = as_s(req(l, "name")?)?;
    let kind = req(l, "kind")?;
    let lv = level_of(kind.as_str(), Some(name));
    if lv > 3 {
        return Ok(vec![]);
    }
    let rx = ord_deleg_rx();
    let lid = py_str(req(l, "id")?);
    let mut out = Vec::new();
    // `articles` 가 없거나 빈 목록인 법령은 뽑을 조문이 없는 정상 입력이지만,
    // 있는데 목록이 아니면 모양 오류라 빈 결과로 접지 않는다 (#774).
    for art in ga(l, "articles")? {
        if !art.is_object() {
            return Err(format!(
                "TypeError: 'articles' element expected object, got {}",
                type_name(art)
            ));
        }
        if flag_on(art.get("deleted")) || crate::util::unit_future(art) {
            continue;
        }
        let code = gi(art, "code")?;
        let t0 = gs_or(art, "text")?;
        if let Some(pos) = ord_deleg_match(rx, t0)? {
            out.push((
                lid.clone(),
                code,
                0,
                json!({"law": lid, "law_name": name, "level": lv, "art": code, "para": 0, "snippet": ord_snippet_at(t0, pos)}),
            ));
        }
        for p in ga(art, "paras")? {
            if !p.is_object() {
                return Err(format!(
                    "TypeError: 'paras' element expected object, got {}",
                    type_name(p)
                ));
            }
            if flag_on(p.get("deleted")) || crate::util::unit_future(p) {
                continue;
            }
            // 모양 검증은 적중 판정보다 먼저 한다: 항·호 본문이 위임 표현에 맞아도
            // 그 아래 items·subs 가 목록이 아니면 오류로 돌린다 (도달 순서 무관).
            for it in ga(p, "items")? {
                if !it.is_object() {
                    return Err(format!(
                        "TypeError: 'items' element expected object, got {}",
                        type_name(it)
                    ));
                }
                for sub in ga(it, "subs")? {
                    if !sub.is_object() {
                        return Err(format!(
                            "TypeError: 'subs' element expected object, got {}",
                            type_name(sub)
                        ));
                    }
                }
            }
            let mut hit: Option<(&str, usize)> = None;
            let pt = gs_or(p, "text")?;
            if let Some(pos) = ord_deleg_match(rx, pt)? {
                hit = Some((pt, pos));
            } else {
                'outer: for it in ga(p, "items")? {
                    if flag_on(it.get("deleted")) || crate::util::unit_future(it) {
                        continue;
                    }
                    let itt = gs_or(it, "text")?;
                    if let Some(pos) = ord_deleg_match(rx, itt)? {
                        hit = Some((itt, pos));
                        break 'outer;
                    }
                    for sub in ga(it, "subs")? {
                        if flag_on(sub.get("deleted")) || crate::util::unit_future(sub) {
                            continue;
                        }
                        let st = gs_or(sub, "text")?;
                        if let Some(pos) = ord_deleg_match(rx, st)? {
                            hit = Some((st, pos));
                            break 'outer;
                        }
                    }
                }
            }
            if let Some((h, pos)) = hit {
                let pno = gi(p, "no")?;
                out.push((
                    lid.clone(),
                    code,
                    pno,
                    json!({"law": lid, "law_name": name, "level": lv, "art": code, "para": pno, "snippet": ord_snippet_at(h, pos)}),
                ));
            }
        }
    }
    Ok(out)
}

/// `law_ctx(l, chains)`
#[derive(Clone, Debug)]
pub struct Ctx {
    pub fam: String,
    pub level: i64,
    pub skip_arts: HashSet<i64>,
    /// `ctx.get("chain")`: None 이거나 이름 목록
    pub chain: Option<Value>,
    pub expired: Vec<ExpRow>,
    pub doc: String,
    pub case_atom: Option<String>,
    pub fams: Option<Vec<String>>,
    pub ord_deleg: Option<std::sync::Arc<OrdDeleg>>,
}

/// 보조 문서의 `fams` (가족 목록). 결정례(Case 60종)는 개별 사건 처분이므로 인용 법령
/// 이름으로 타 사건끼리 한 fam 에 묶지 않는다 (#493, Discussions #487).
/// 앞뒤 공백을 벗겨 정규화하고 중복·빈 원소(공백만 있는 값 포함)는 한 번만 남기며,
/// 비정규 `@` 구분자(빈 base 또는 빈 기관 접미)는 하류 패닉 대신 명시적 오류로 거부한다 (#20, INV-02, INV-03).
fn parse_fams(l: &Value, doc: &str) -> R<Option<Vec<String>>> {
    if klaw_xml::kdocs::is_case_kind(doc) {
        return Ok(None);
    }
    match l.get("fams") {
        Some(Value::Array(a)) => {
            let mut v: Vec<String> = Vec::with_capacity(a.len());
            for x in a {
                let raw = as_s(x)?.trim();
                if raw.is_empty() {
                    continue;
                }
                let f = match raw.split_once('@') {
                    Some((base, org)) => {
                        let b = base.trim();
                        let o = org.trim();
                        if b.is_empty() || o.is_empty() {
                            return Err(format!("invalid fam in fams: {raw:?}"));
                        }
                        format!("{b}@{o}")
                    }
                    None => raw.to_string(),
                };
                if !v.contains(&f) {
                    v.push(f);
                }
            }
            Ok(if v.is_empty() { None } else { Some(v) })
        }
        _ => Ok(None),
    }
}

/// `fams` 가 있으면 행을 가족마다 복제해 넣고, 없으면 그대로 한 행만 넣는다 (#20).
/// 규범·수량·정의·기한 행이 같은 팬아웃을 써야 같은 문서의 충돌 그룹이 갈리지 않는다.
/// 주문 절(`art == 100_000_000`)은 종전 규범 행과 같이 팬아웃하지 않는다.
fn push_fanned(rows: &mut Vec<Value>, obj: Obj, fams: Option<&[String]>, art: i64) {
    if art != 100_000_000 {
        if let Some(fams) = fams {
            for fx in fams {
                let mut o = obj.clone();
                o.insert("fam".into(), s(fx));
                rows.push(Value::Object(o));
            }
            return;
        }
    }
    rows.push(Value::Object(obj));
}

fn is_active_statute_doc(doc: &str) -> bool {
    matches!(
        klaw_xml::kdocs::category_of(doc),
        Some(klaw_xml::kdocs::DocCategory::Statute)
    ) && doc != "eflaw_history"
}

pub fn law_ctx(
    l: &Value,
    chains: Option<&serde_json::Map<String, Value>>,
    ord_deleg: Option<&std::sync::Arc<OrdDeleg>>,
) -> R<Ctx> {
    let doc_name = if truthy(l.get("doc")) {
        as_s(req(l, "doc")?)?.to_string()
    } else {
        String::new()
    };
    if !doc_name.is_empty() && !is_active_statute_doc(&doc_name) {
        let doc = doc_name;
        let fam = if truthy(l.get("fam")) {
            py_str(req(l, "fam")?)
        } else {
            py_str(req(l, "id")?)
        };
        let level = gi(l, "level")?;
        let case_atom = match l.get("case_atom") {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        let fams = parse_fams(l, &doc)?;
        return Ok(Ctx {
            fam,
            level,
            skip_arts: HashSet::new(),
            chain: None,
            expired: vec![],
            doc,
            case_atom,
            fams,
            ord_deleg: None,
        });
    }
    let mut skip = HashSet::new();
    let arts = req(l, "articles")?
        .as_array()
        .ok_or("articles is not a list")?;
    for a in arts {
        let title = gs_or(a, "title")?;
        if rx().skip_title.is_match(title) {
            skip.insert(gi(a, "code")?);
        }
    }
    let name = as_s(req(l, "name")?)?;
    let kind = req(l, "kind")?;
    let level = l
        .get("level")
        .and_then(|v| v.as_i64())
        .unwrap_or_else(|| level_of(kind.as_str(), Some(name)));
    let id = py_str(req(l, "id")?);
    let chain = chains
        .and_then(|c| c.get(&id))
        .cloned()
        .filter(|v| !v.is_null());
    let has_org = truthy(l.get("org"));
    let mut fam = if truthy(l.get("fam")) {
        py_str(req(l, "fam")?)
    } else {
        let base_fam = family_key(name);
        if ordinance_parent_candidate(level, kind.as_str().unwrap_or(""), name, has_org) {
            // 자치법규는 인용 사슬의 첫 비헌법 최상위 조상(root) 모법 법령군을 얻어 `모법fam@지자체명` 으로 붙인다 (verify#3 M1).
            // 사슬이 없으면 본문 인용 추론 폴백 없이 종전처럼 자기 법령군 이름을 유지한다.
            infer_nonstandard_fam_from_chain(chain.as_ref()).unwrap_or(base_fam)
        } else if (2..=4).contains(&level) && base_fam == norm(name) {
            infer_nonstandard_fam(arts, chain.as_ref()).unwrap_or(base_fam)
        } else {
            base_fam
        }
    };
    if has_org && !fam.contains('@') {
        fam = format!("{fam}@{}", as_s(req(l, "org")?)?);
    }
    let expired = parse_expired(l.get("expired"))?;
    let od = if level >= 5 { ord_deleg.cloned() } else { None };
    Ok(Ctx {
        fam,
        level,
        skip_arts: skip,
        chain,
        expired,
        doc: doc_name,
        case_atom: None,
        fams: None,
        ord_deleg: od,
    })
}

/// 자치법규(지방자치단체 조례·자치규칙) 여부 (verify#3 M1, blk-1).
/// def·dl 레코드에 `ordinance: true` 표지로 실려 `fam@지자체명` 격리 해제 대상이 된다.
/// `klaw_xml::ast_v1` 의 LocalOrdinance 분류(자치법규 종류 코드 C0001/C0002, 종류에
/// 조례·자치·교육규칙, 이름이 조례로 끝남)를 따르되, 행정규칙에도 있는 level 6 같은 위계
/// 수치만으로는 판정하지 않는다.
/// 자치법규종류 실측값 `규칙`(자치규칙)은 종류만으로 일반 `규칙`(학교·기관)과 구별되지
/// 않으므로, 제목이 지자체명으로 시작하는 자치규칙 모양(`성남시 … 규칙`, `서울특별시 조례
/// 시행규칙`)일 때만 자치법규로 본다 (#605 `starts_with_local_gov_name` 재사용).
pub fn is_autonomous_law(kind: &str, name: &str) -> bool {
    let kd = kind.trim();
    let nm = name.trim();
    kd == "C0001"
        || kd == "C0002"
        || kd.contains("조례")
        || kd.contains("자치")
        || kd.contains("교육규칙")
        || nm.ends_with("조례")
        || (kd == "규칙" && starts_with_local_gov_name(nm))
}

/// 자치법규(조례·자치규칙)에 인용 사슬의 모법 법령군을 붙일 후보인가 (verify#3 M1 후속).
/// 지자체 기관(`org`)이 있는 자치법규만 대상이다: 행정규칙(`@부처`)·국가기관 규칙은
/// 자치법규가 아니므로 격리를 유지하고, `fam` 이 명시된 기록은 `law_ctx` 쪽에서 먼저 처리한다.
fn ordinance_parent_candidate(level: i64, kind: &str, name: &str, has_org: bool) -> bool {
    level >= 5 && has_org && is_autonomous_law(kind, name)
}

/// 비정형 하위법령(`공무원보수규정`, 고시 등)의 상위 모법 법령군을 위임 사슬 또는 제1조 유일 모법에서 추론한다 (#579).
fn infer_nonstandard_fam(arts: &[Value], chain: Option<&Value>) -> Option<String> {
    if let Some(Value::Array(arr)) = chain {
        if arr.len() >= 2 {
            for item in &arr[..arr.len() - 1] {
                if let Some(s) = item.as_str() {
                    let fk = family_key(s);
                    if !fk.is_empty() && !fk.ends_with("헌법") {
                        return Some(fk);
                    }
                }
            }
        }
    }
    static LAW_QUOTE_RX: std::sync::OnceLock<fancy_regex::Regex> = std::sync::OnceLock::new();
    static ALIAS_BLOCK_RX: std::sync::OnceLock<fancy_regex::Regex> = std::sync::OnceLock::new();
    let qrx = LAW_QUOTE_RX.get_or_init(|| fancy_regex::Regex::new(r"「([^」]{1,80})」").unwrap());
    // 닫힌 균형 괄호 블록 안에서 시작하는 약칭 선언 (#125 BLK-1: 정규식이 블록
    // 스캐너와 같은 문법으로만 매칭하도록 `「법」` 인용과 분리한다).
    let alias_block_rx = ALIAS_BLOCK_RX.get_or_init(|| {
        // `이 법에서`(법령 전체 약칭)와 `"모법"`·`"영"` 같은 1~3음절 약칭뿐 아니라
        // 법령 접미사(`법`·`법률`·`령`·`규칙`·`규정`·`조례` 등)로 끝나는 4음절 이상
        // 축약 약칭(`"공무원법"`·`"기본법률"`·`"개인정보 보호법"`)도 받는다 (#125 NB-2).
        // 한정 표기는 종전대로 조·항·호·목·장·절·관·편만 인정한다.
        fancy_regex::Regex::new(r#"(?s)^\s*[\(（\[［]\s*이하(?:\s*이\s*(조|항|호|목|장|절|관|편|영|규칙|고시|훈령|예규|지침|법)?에서(?:는)?)?\s*(?:["“'‘「『]([가-힣]{1,30}(?:\s+[가-힣]{1,30}){0,6})["”'’」』]|["“'‘「『]?([가-힣]{1,30})["”'’」』]?)(?:이)?라\s*(?:한다|함)"#).unwrap()
    });
    // 약칭 후보는 첫 적중으로 확정하지 않는다 (#22): 조·항·호 한정 약칭은
    // 법령 전체 모법 선언이 아니고, 서로 다른 법의 법령 전체 약칭이 여럿이면
    // 제1·2조 정의만 우선하며 그 밖에는 모호로 격리한다.
    // 닫는 낫표 직후 연속된 균형 괄호/대괄호 블록을 모두 건너뛴다.
    // `(법률 제1000호)(이하 "법"이라 한다)의 목적…`처럼 블록이 겹쳐도,
    // `(이하 "법"이라 한다.)`처럼 닫는 괄호 앞에 마침표·부연 절이 있어도
    // 블록 뒤 꼬리로 목적 인용을 판정한다. 미닫힘 블록은 건너뛰지 않는다.
    fn skip_bracket_blocks(after: &str) -> (Vec<&str>, &str) {
        let mut blocks = Vec::new();
        let mut rest = after;
        loop {
            let trimmed = rest.trim_start();
            if !trimmed.starts_with(['(', '（', '[', '［']) {
                return (blocks, trimmed);
            }
            let mut depth = 0i32;
            let mut end = None;
            for (i, ch) in trimmed.char_indices() {
                match ch {
                    '(' | '（' | '[' | '［' => depth += 1,
                    ')' | '）' | ']' | '］' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(i + ch.len_utf8());
                            break;
                        }
                    }
                    _ => {}
                }
            }
            match end {
                Some(e) => {
                    blocks.push(&trimmed[..e]);
                    rest = &trimmed[e..];
                }
                None => return (blocks, trimmed),
            }
        }
    }
    // 문자열 전체가 한 쌍의 괄호로 감싸여 있으면 바깥 괄호 한 겹을 벗긴다.
    // `((이하 "법"이라 한다))`처럼 이중 괄호로 감싼 약칭 선언의 바깥 겹을
    // 벗겨 안쪽 선언을 볼 수 있게 한다 (#125 nb-1). 감싸지 않았으면 원문 유지.
    fn peel_one_wrapping_paren(s: &str) -> &str {
        let t = s.trim();
        let first = match t.chars().next() {
            Some(c) if matches!(c, '(' | '（' | '[' | '［') => c,
            _ => return s,
        };
        let last = match t.chars().last() {
            Some(c) if matches!(c, ')' | '）' | ']' | '］') => c,
            _ => return s,
        };
        let mut depth = 0i32;
        for (i, ch) in t.char_indices() {
            match ch {
                '(' | '（' | '[' | '［' => depth += 1,
                ')' | '）' | ']' | '］' => {
                    depth -= 1;
                    if depth == 0 {
                        if i + ch.len_utf8() == t.len()
                            && t.len() > first.len_utf8() + last.len_utf8()
                        {
                            return &t[first.len_utf8()..t.len() - last.len_utf8()];
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
        s
    }
    // 법령·자치법규·행정규칙 접미사로 끝나되 비법령 접미사(`방법`·`명령` 등)로 끝나지는
    // 않는지. 음절 수와 무관하게 접미사만 보므로 `이라`의 `이` 분리 판정에서도 쓴다 (#153 nb-1).
    fn ends_with_law_suffix(term: &str) -> bool {
        let compact: String = term.chars().filter(|ch| !ch.is_whitespace()).collect();
        const LAW_SUFFIXES: [&str; 11] = [
            "법률", "법", "령", "규칙", "규정", "조례", "고시", "훈령", "예규", "지침", "세칙",
        ];
        const NON_LAW_SUFFIXES: [&str; 7] =
            ["방법", "기법", "요법", "명령", "연령", "발령", "수령"];
        LAW_SUFFIXES.iter().any(|sfx| compact.ends_with(sfx))
            && !NON_LAW_SUFFIXES.iter().any(|sfx| compact.ends_with(sfx))
    }
    // 약칭어 허용 판정 (#125 NB-2): 1~3음절(`"법"`·`"영"`·`"모법"`·`"조례"`)은 그대로
    // 인정하고, 4음절 이상은 법령·자치법규·행정규칙 접미사로 끝나는 축약 약칭만
    // 인정해 `"징계혐의자"`·`"산정방법"`·`"시정명령"` 같은 비법령 약칭을 배제한다.
    fn valid_alias_term(term: &str) -> bool {
        let compact: String = term.chars().filter(|ch| !ch.is_whitespace()).collect();
        let syllables = compact.chars().count();
        if syllables == 0 {
            return false;
        }
        if syllables <= 3 {
            return true;
        }
        ends_with_law_suffix(&compact)
    }
    fn has_jongseong(ch: char) -> bool {
        ('\u{AC00}'..='\u{D7A3}').contains(&ch) && (ch as u32 - 0xAC00) % 28 != 0
    }
    fn match_alias_prefix<'a>(
        cand: &'a str,
        alias_block_rx: &fancy_regex::Regex,
    ) -> Option<(bool, usize)> {
        let ac = alias_block_rx.captures(cand).ok()??;
        let m = ac.get(0)?;
        if m.start() != 0 {
            return None;
        }
        let term = if let Some(g2) = ac.get(2) {
            g2.as_str()
        } else {
            let g3 = ac.get(3)?;
            let raw_term = g3.as_str();
            // 무따옴표 `(이하 공무원법이라 한다)`에서 탐욕 매칭(`[가-힣]{1,30}`)이 서술격 조사
            // `이라`의 `이`까지 흡수한 경우, 직후가 닫는 따옴표 없이 `라`이고 앞 음절에 받침이
            // 있으면 조사 `이`를 분리해 본래 약칭어로 접미사를 판정한다 (#144 NB-A).
            // 받침 없는 법령 접미사 어간 + `이라`(`자치조례이라`·`보수고시이라`·`보수예규이라`)도
            // 어간이 법령 접미사로 끝나면 흡수하고, 어간이 법령 접미사가 아닌 `입법추이` 같은
            // 3음절 어간은 받침 없이 떼지 않는다 (#153 nb-1).
            if cand[g3.end()..].starts_with('라') {
                match raw_term.strip_suffix('이') {
                    Some(stem)
                        if ends_with_law_suffix(stem)
                            || stem.chars().next_back().is_some_and(has_jongseong) =>
                    {
                        stem
                    }
                    _ => raw_term,
                }
            } else {
                raw_term
            }
        };
        if !valid_alias_term(term) {
            return None;
        }
        let scope_words = [
            "이조에서",
            "이항에서",
            "이호에서",
            "이목에서",
            "이장에서",
            "이절에서",
            "이관에서",
            "이편에서",
        ];
        let compact: String = cand.chars().filter(|ch| !ch.is_whitespace()).collect();
        let scoped = matches!(
            ac.get(1).map(|g| g.as_str()),
            Some("조" | "항" | "호" | "목" | "장" | "절" | "관" | "편")
        ) || scope_words.iter().any(|w| compact.contains(w));
        Some((scoped, m.end()))
    }
    // 약칭 선언의 한정 여부를 판정한다: 조·항·호 등에 한정한 선언이면 true.
    // `이하 이 조에서 "법"이라 한다`처럼 한정 표기가 있거나, 이중 괄호로 감싼
    // 선언도 바깥 괄호를 벗겨 판정한다 (#125 nb-1).
    // 반환: (한정 여부, 선언 끝(`한다|함`) 뒤 블록 안 꼬리).
    fn alias_decl_in<'a>(
        s: &'a str,
        alias_block_rx: &fancy_regex::Regex,
    ) -> Option<(bool, &'a str)> {
        let mut cur = s;
        for _ in 0..4 {
            if let Some((scoped, end)) = match_alias_prefix(cur, alias_block_rx) {
                return Some((scoped, &cur[end..]));
            }
            let next = peel_one_wrapping_paren(cur);
            if next.len() == cur.len() {
                break;
            }
            cur = next;
        }
        None
    }
    // 닫힌 약칭 블록 안에서 선언 뒤에 목적 구절이 어디에든 있거나 다른
    // `「…」` 인용이 이어지면 닫는 괄호가 뒤로 밀린 블록이다 — 블록 전체를
    // 약칭 선언으로 확정하지 않는다 (#125 BLK-2 U5b·U5d·U5e, 인접 변형
    // N17·N19·N20·N22: 접속사·괄호·구두점이 목적 구절 앞에 와도 잡는다).
    fn alias_block_contaminated(tail: &str, alias_block_rx: &fancy_regex::Regex) -> bool {
        tail.contains('「') || purpose_in(tail, alias_block_rx)
    }
    // 닫히지 않은 괄호로 시작하는 꼬리에서 약칭 선언을 찾는다.
    // 반환: (한정 여부, 선언 끝(`한다|함`) 이후 꼬리). 선행 중첩 여는 괄호도
    // 한 겹씩 벗겨 본다 (#125 nb-1).
    fn unclosed_alias<'a>(
        rest: &'a str,
        alias_block_rx: &fancy_regex::Regex,
    ) -> Option<(bool, &'a str)> {
        let t = rest.trim_start();
        if !t.starts_with(['(', '（', '[', '［']) {
            return None;
        }
        let mut peeled = 0usize;
        loop {
            let cand = &t[peeled..];
            if let Some((scoped, end)) = match_alias_prefix(cand, alias_block_rx) {
                return Some((scoped, &t[peeled + end..]));
            }
            let first_len = cand.chars().next()?.len_utf8();
            let after_first = cand[first_len..].trim_start();
            if after_first.starts_with(['(', '（', '[', '［']) {
                peeled = t.len() - after_first.len();
            } else {
                return None;
            }
        }
    }
    // 인용 직후의 약칭 선언 판정: 닫힌 균형 괄호 블록들(이중 괄호는 벗겨서)과
    // 닫힌 블록 뒤에 오는 미닫힘 약칭 선언을 함께 본다. 전체 약칭 선언이
    // 하나라도 있으면 한정 선언보다 우선한다 (#125 nb-1: 한정·전체 동시 선언).
    // 반환: (전체 약칭 여부, 한정 약칭 여부).
    fn quote_alias(after: &str, alias_block_rx: &fancy_regex::Regex) -> (bool, bool) {
        let (blocks, rest) = skip_bracket_blocks(after);
        let mut full = false;
        let mut scoped = false;
        for blk in &blocks {
            if let Some((is_scoped, tail)) = alias_decl_in(blk, alias_block_rx) {
                // 선언 뒤 블록 안에 목적 구절·다른 인용이 있으면 닫는 괄호가
                // 뒤로 밀린 블록이라 약칭 선언으로 확정하지 않는다 (#125 BLK-2).
                if alias_block_contaminated(tail, alias_block_rx) {
                    continue;
                }
                if is_scoped {
                    scoped = true;
                } else {
                    full = true;
                }
            }
        }
        if let Some((is_scoped, _)) = unclosed_alias(rest, alias_block_rx) {
            if is_scoped {
                scoped = true;
            } else {
                full = true;
            }
        }
        (full, scoped)
    }
    // 목적 구절 판정: `의 목적을/에/달성/부합`, `의 취지에/를`,
    // `목적을 달성`만 목적 인용이다. `의 목적물·목적사업·목적 외`는 아니다.
    // 단일 음절 접두(`부`·`과`·`위`)는 `목적부동산`·`목적과제`·`목적위반`
    // 같은 복합명사까지 목적 인용으로 오판하므로 어절 단위 접두만 인정한다.
    // `목적`·`취지` 두 갈래에 같은 후행 규칙을 적용해 무조사·어절 접두
    // 비대칭을 없앤다 (#125 BLK-2). 주어진 위치에서 시작하는지만 본다.
    // 합당 nb-1의 목적 꼬리 `의 목적 하에/아래/범위`, `의 취지대로/상`,
    // `의 목적(달성)을`도 같은 후행 규칙에 넣는다.
    // `allow_bare`가 false면 `의`가 붙지 않은 꼴(`목적을`·`취지에`)은 보지
    // 않는다 — `제5조의 목적을`·`관계 법령의 목적을`의 `목적을`이 어절 경계라서
    // 걸리는 과잉 제외를 막는다 (#125 blk-1).
    fn purpose_phrase_at(rest: &str, allow_bare: bool) -> bool {
        let s0 = rest.trim_start();
        let (has_ui, kw_src) = match s0.strip_prefix("의") {
            Some(r) => (true, r.trim_start()),
            None => (false, s0),
        };
        if !has_ui && !allow_bare {
            return false;
        }
        fn is_eojeol_end(s: &str) -> bool {
            s.chars().next().is_none_or(|c| !c.is_alphanumeric())
        }
        fn is_post_sang_boundary(s: &str) -> bool {
            is_eojeol_end(s)
                || [
                    "으로는",
                    "으로도",
                    "으로",
                    "에서",
                    "에는",
                    "에도",
                    "의",
                    "은",
                    "는",
                    "도",
                    "에",
                ]
                .iter()
                .any(|p| s.strip_prefix(p).is_some_and(is_eojeol_end))
        }
        let follows = |after_kw: &str| -> bool {
            let raw = ["(달성)", "（달성）"]
                .iter()
                .find_map(|p| after_kw.trim_start().strip_prefix(p))
                .unwrap_or(after_kw);
            if has_ui && raw.trim_start().is_empty() {
                return true;
            }
            // 붙여 쓴 조사(`의 목적을 달성…`·`의 취지에 따라…`)와 띄어 쓴 조사(`의 목적 을 달성…`·
            // `의 취지 에 따라…`) 모두 조사 뒤에 어절 경계가 뒤따를 때만 인정해
            // `의 목적에너지`·`의 목적와해`·`의 목적을종`·`의 취지를종` 및 띄어 쓴 유사어 오탐을
            // 함께 막는다 (#144 NB-B, #153 nb-2, #171 BLK-1).
            let trimmed = raw.trim_start();
            if [
                "을조차",
                "을",
                "를조차",
                "를",
                "에서는",
                "에서도",
                "에서만",
                "에서",
                "에는",
                "에도",
                "에만",
                "에까지",
                "에",
                "와는",
                "와도",
                "와",
            ]
            .iter()
            .any(|p| trimmed.strip_prefix(p).is_some_and(is_eojeol_end))
            {
                return true;
            }
            // 접미사 `-상`(`목적상`·`취지상`)은 붙여쓰기 + 어절·조사 경계일 때만 인정해
            // `의 목적 상실`·`의 목적 상충`·`의 목적상실`·`의 목적 상` 오탐을 막는다 (#125 NB-1).
            if raw.strip_prefix('상').is_some_and(is_post_sang_boundary) {
                return true;
            }
            let compact: String = raw
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .take(10)
                .collect();
            [
                "달성",
                "부합",
                "구현",
                "실현",
                "과취지",
                "및취지",
                "와목적",
                "과목적",
                "및목적",
                "하에",
                "아래",
                "범위",
                "대로",
            ]
            .iter()
            .any(|p| compact.starts_with(p))
        };
        let mokjeok = kw_src.strip_prefix("목적").is_some_and(follows);
        let chwiji = kw_src.strip_prefix("취지").is_some_and(follows);
        mokjeok || chwiji
    }
    // 창(window) 안에서 인용에 **직접 붙은** 목적 구절을 찾는다 (#125 blk-1).
    // 창의 왼쪽 끝은 인용 닫는 낫표·약칭 선언 끝(`한다`)·여는 괄호 안 직후다.
    // - `의 목적…`/`의 취지…`는 `의`가 어절 경계일 때만 잡히므로 `제5조의
    //   목적`·`관계 법령의 목적`처럼 앞 낱말에 들러붙은 `의`는 걸리지 않는다.
    // - 무조사 꼴(`목적을`·`취지에`)은 창 시작부터 구두점·연결어만 건넌
    //   깨끗한 자리에서만 인정한다 — `제5조의 목적을`·`및 관계 법령의 목적을`의
    //   `목적을`이 어절 경계로 보이는 과잉 제외를 막는다.
    // 마커 문자열 절단(`적용례`의 `적용`, `이에 의하여`의 `의하`)을 쓰지 않으므로
    // 합당 nb-1의 마커 부분문자열 우회도 걸리지 않는다.
    fn purpose_scan(window: &str) -> bool {
        let mut clean = true;
        let mut i = 0usize;
        while i < window.len() {
            let ch = window[i..].chars().next().unwrap();
            if purpose_phrase_at(&window[i..], clean) {
                return true;
            }
            if ch.is_alphanumeric() {
                let mut j = i + ch.len_utf8();
                while j < window.len() {
                    let c = window[j..].chars().next().unwrap();
                    if c.is_alphanumeric() {
                        j += c.len_utf8();
                    } else {
                        break;
                    }
                }
                if !matches!(
                    &window[i..j],
                    "그리고" | "및" | "또는" | "내지" | "이하" | "같다" | "같음"
                ) {
                    clean = false;
                }
                i = j;
            } else {
                i += ch.len_utf8();
            }
        }
        false
    }
    // 다음 `「…」` 인용 전까지로 창을 자른다.
    fn cut_next_quote(s: &str) -> &str {
        match s.find('「') {
            Some(i) => &s[..i],
            None => s,
        }
    }
    // 인용(또는 약칭 선언) 뒤에 직접 붙은 목적 전용 인용인지 본다
    // (#125 BLK-1·BLK-2·blk-1·합당 nb-1). 닫힌 괄호 블록은 인용에 붙은
    // 삽입/약칭으로 보고, 약칭 블록이면 선언 뒤 꼬리(지연 닫힘 블록)에서,
    // 그 밖의 블록이면 블록 안에서 목적 구절을 본다. 닫히지 않은 괄호도
    // 인용에 붙은 삽입 잡음이므로 그 안에서 본다. 블록 밖에서는 창 시작부터
    // 직접 이어진 자리에서만 목적 구절을 인정한다.
    fn purpose_in(after: &str, alias_block_rx: &fancy_regex::Regex) -> bool {
        let (blocks, rest) = skip_bracket_blocks(after);
        for blk in &blocks {
            if let Some((_, tail)) = alias_decl_in(blk, alias_block_rx) {
                if purpose_scan(cut_next_quote(tail)) {
                    return true;
                }
            }
            let inner = blk
                .trim_start()
                .strip_prefix(['(', '（', '[', '［'])
                .unwrap_or(blk);
            let inner = inner.strip_suffix([')', '）', ']', '］']).unwrap_or(inner);
            if purpose_scan(cut_next_quote(inner)) {
                return true;
            }
        }
        if rest.starts_with(['(', '（', '[', '［']) {
            if let Some((_, tail)) = unclosed_alias(rest, alias_block_rx) {
                return purpose_scan(cut_next_quote(tail));
            }
            let inner = rest.trim_start_matches(['(', '（', '[', '［']);
            return purpose_scan(cut_next_quote(inner));
        }
        purpose_scan(cut_next_quote(rest))
    }
    let mut alias_fams: Vec<String> = Vec::new();
    let mut early_alias_fams: Vec<String> = Vec::new();
    let mut cands: Vec<String> = Vec::new();
    for a in arts {
        if flag_on(a.get("deleted")) {
            continue;
        }
        let code = a.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
        let mut body = a
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if let Some(ps) = a.get("paras").and_then(|v| v.as_array()) {
            for p in ps {
                if !flag_on(p.get("deleted")) {
                    if let Some(pt) = p.get("text").and_then(|v| v.as_str()) {
                        body.push(' ');
                        body.push_str(pt);
                    }
                }
            }
        }
        for c in qrx.captures_iter(&body).flatten() {
            let quote = c.get(0).unwrap();
            // 약칭 선언은 닫힌 균형 괄호 블록과, 닫힌 블록 뒤 미닫힘 약칭
            // 선언(`(이하 "법"이라 한다` 처럼 닫히지 않은 것) 모두에서 인정한다.
            // 한정·전체 선언이 함께 있으면 전체 약칭을 채택한다 (#125 nb-1).
            let (full, _scoped) = quote_alias(&body[quote.end()..], alias_block_rx);
            if !full {
                continue;
            }
            // 제1·2조 목적 전용 문장의 약칭 선언도 모법 근거로 쓰지 않는다.
            if (1000..3000).contains(&code) && purpose_in(&body[quote.end()..], alias_block_rx) {
                continue;
            }
            if let Some(m) = c.get(1) {
                let fk = family_key(m.as_str());
                if (fk.ends_with("법") || fk.ends_with("법률")) && !fk.ends_with("헌법") {
                    if !alias_fams.contains(&fk) {
                        alias_fams.push(fk.clone());
                    }
                    if (1000..3000).contains(&code) && !early_alias_fams.contains(&fk) {
                        early_alias_fams.push(fk);
                    }
                }
            }
        }
        if code == 1000 {
            for c in qrx.captures_iter(&body).flatten() {
                if let Some(m) = c.get(1) {
                    // `「X법」의 목적을 달성하기 위하여` 같은 목적 인용만으로는
                    // 모법으로 확정하지 않는다 (#22). 위임·근거 인용은 그대로 센다.
                    // 닫는 낫표 뒤 괄호 삽입(`(이하 같다)`, 한정 약칭)이 있어도
                    // 그 뒤를 보고, 조·항·호·목·장·절·관·편 한정 약칭이 붙은
                    // 인용은 목적 구절이 없어도 제1조 후보에서 뺀다 (#123 blk-1).
                    let after = &body[c.get(0).unwrap().end()..];
                    let (full, scoped) = quote_alias(after, alias_block_rx);
                    // 전체 약칭이 함께 선언됐으면 한정 약칭으로 빼지 않는다 (#125 nb-1).
                    if !full && scoped {
                        continue;
                    }
                    if purpose_in(after, alias_block_rx) {
                        continue;
                    }
                    let fk = family_key(m.as_str());
                    if (fk.ends_with("법") || fk.ends_with("법률"))
                        && !fk.ends_with("헌법")
                        && !cands.contains(&fk)
                    {
                        cands.push(fk);
                    }
                }
            }
        }
    }
    if alias_fams.len() == 1 {
        // 제1조 유일 인용(위임 등)과 뒤 조 단독 약칭이 충돌하면 제1조가 우선한다.
        if cands.len() == 1 && cands[0] != alias_fams[0] && early_alias_fams.is_empty() {
            return cands.into_iter().next();
        }
        return alias_fams.into_iter().next();
    }
    if alias_fams.len() > 1 {
        if early_alias_fams.len() == 1 {
            return early_alias_fams.into_iter().next();
        }
        // 제1조 유일 인용(위임 등)은 조기 약칭이 없을 때 뒤 조 약칭이
        // 몇 개든 우선한다(단독 약칭 1개일 때와 같은 규칙 — 비단조성 방지).
        if early_alias_fams.is_empty() && cands.len() == 1 {
            return cands.into_iter().next();
        }
        // 제1조 유일 인용이 약칭 후보 중 하나와 일치할 때만 그쪽으로 확정한다.
        if cands.len() == 1 && alias_fams.contains(&cands[0]) {
            return cands.into_iter().next();
        }
        return None;
    }
    if cands.len() == 1 {
        cands.into_iter().next()
    } else {
        None
    }
}

/// 인용·위임 사슬(`arr[..arr.len() - 1]`)에서 자기 직전 원소(pre-self)가 아니라
/// 헌법을 제외한 첫 번째 최상위 조상(root) 법령의 법령군 열쇠(`family_key`)를 반환한다.
fn infer_nonstandard_fam_from_chain(chain: Option<&Value>) -> Option<String> {
    if let Some(Value::Array(arr)) = chain {
        if arr.len() >= 2 {
            for item in &arr[..arr.len() - 1] {
                if let Some(s) = item.as_str() {
                    let fk = family_key(s);
                    if !fk.is_empty() && !fk.ends_with("헌법") {
                        return Some(fk);
                    }
                }
            }
        }
    }
    None
}

/// 단일 패스 `laws.jsonl` 스캔에서 줄 해시(`line_sha256`) 적중 시 거대한 `articles` JSON 재파싱 없이
/// `recpkl::ctx_sig` 및 `expired` 를 원본 `law_ctx` 와 100% 동일하게 복원하기 위한 요약 문맥 입력 (#36).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PrecomputedLawCtx {
    NonStatute {
        fam: String,
        level: i64,
        doc: String,
        case_atom: Option<String>,
        fams: Option<Vec<String>>,
    },
    Statute {
        id: String,
        base_fam: String,
        explicit_fam: Option<String>,
        needs_nonstandard_infer: bool,
        arts_inferred_fam: Option<String>,
        org_suffix: Option<String>,
        level: i64,
        skip_sorted: Vec<i64>,
        expired: Vec<ExpRow>,
        doc: String,
    },
}

impl PrecomputedLawCtx {
    pub fn from_law(l: &Value) -> R<Self> {
        let doc_name = if truthy(l.get("doc")) {
            as_s(req(l, "doc")?)?.to_string()
        } else {
            String::new()
        };
        if !doc_name.is_empty() && !is_active_statute_doc(&doc_name) {
            let doc = doc_name;
            let fam = if truthy(l.get("fam")) {
                py_str(req(l, "fam")?)
            } else {
                py_str(req(l, "id")?)
            };
            let level = gi(l, "level")?;
            let case_atom = match l.get("case_atom") {
                Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                _ => None,
            };
            let fams = parse_fams(l, &doc)?;
            return Ok(Self::NonStatute {
                fam,
                level,
                doc,
                case_atom,
                fams,
            });
        }
        let mut skip_set = HashSet::new();
        let arts = req(l, "articles")?
            .as_array()
            .ok_or("articles is not a list")?;
        for a in arts {
            let title = gs_or(a, "title")?;
            if rx().skip_title.is_match(title) {
                skip_set.insert(gi(a, "code")?);
            }
        }
        let mut skip_sorted: Vec<i64> = skip_set.into_iter().collect();
        skip_sorted.sort();
        let name = as_s(req(l, "name")?)?;
        let kind = req(l, "kind")?;
        let level = l
            .get("level")
            .and_then(|v| v.as_i64())
            .unwrap_or_else(|| level_of(kind.as_str(), Some(name)));
        let id = py_str(req(l, "id")?);
        let explicit_fam = if truthy(l.get("fam")) {
            Some(py_str(req(l, "fam")?))
        } else {
            None
        };
        let base_fam = family_key(name);
        let org_suffix = if truthy(l.get("org")) {
            Some(as_s(req(l, "org")?)?.to_string())
        } else {
            None
        };
        let nonstandard_infer = (2..=4).contains(&level) && base_fam == norm(name);
        let ordinance_parent_infer = ordinance_parent_candidate(
            level,
            kind.as_str().unwrap_or(""),
            name,
            org_suffix.is_some(),
        );
        let needs_nonstandard_infer =
            explicit_fam.is_none() && (nonstandard_infer || ordinance_parent_infer);
        // 자치법규는 인용 사슬의 모법만 쓴다(본문 인용 추론 폴백 없음): 사슬이 없으면 base_fam.
        let arts_inferred_fam = if explicit_fam.is_none() && nonstandard_infer {
            infer_nonstandard_fam(arts, None)
        } else {
            None
        };
        let expired = parse_expired(l.get("expired"))?;
        Ok(Self::Statute {
            id,
            base_fam,
            explicit_fam,
            needs_nonstandard_infer,
            arts_inferred_fam,
            org_suffix,
            level,
            skip_sorted,
            expired,
            doc: doc_name,
        })
    }

    pub fn expired_rows(&self) -> &[ExpRow] {
        match self {
            Self::NonStatute { .. } => &[],
            Self::Statute { expired, .. } => expired,
        }
    }

    pub fn eval_ctx_sig(
        &self,
        chains: Option<&serde_json::Map<String, Value>>,
        ord_deleg: Option<&std::sync::Arc<OrdDeleg>>,
    ) -> crate::recpkl::P {
        use crate::recpkl::P;
        match self {
            Self::NonStatute {
                fam,
                level,
                doc,
                case_atom,
                fams,
            } => {
                let mut items = vec![
                    P::Str(fam.clone()),
                    P::Int(*level),
                    P::Tuple(vec![]),
                    P::Tuple(vec![]),
                    P::Tuple(vec![]),
                ];
                if !doc.is_empty() {
                    items.push(P::Str(doc.clone()));
                    items.push(match case_atom {
                        Some(a) => P::Str(a.clone()),
                        None => P::None,
                    });
                    items.push(P::Tuple(
                        fams.clone()
                            .unwrap_or_default()
                            .into_iter()
                            .map(P::Str)
                            .collect(),
                    ));
                    if fams.as_ref().is_some_and(|f| !f.is_empty()) {
                        // #20: 수량·정의·기한 행까지 fams 팬아웃이 넓어져, 같은 입력이라도
                        // 산출 행이 달라진다. 옛 캐시 행을 재사용하지 않게 표지를 넣는다.
                        items.push(P::Str(crate::recpkl::FAMS_FANOUT_SIG.into()));
                    }
                }
                P::Tuple(items)
            }
            Self::Statute {
                id,
                base_fam,
                explicit_fam,
                needs_nonstandard_infer,
                arts_inferred_fam,
                org_suffix,
                level,
                skip_sorted,
                expired,
                doc,
            } => {
                let chain_val = chains.and_then(|c| c.get(id)).filter(|v| !v.is_null());
                let mut fam = if let Some(ef) = explicit_fam {
                    ef.clone()
                } else if *needs_nonstandard_infer {
                    infer_nonstandard_fam_from_chain(chain_val)
                        .or_else(|| arts_inferred_fam.clone())
                        .unwrap_or_else(|| base_fam.clone())
                } else {
                    base_fam.clone()
                };
                if let Some(org) = org_suffix {
                    if !fam.contains('@') {
                        fam = format!("{fam}@{org}");
                    }
                }
                let chain_p = match chain_val {
                    Some(Value::Array(a)) => P::Tuple(a.iter().map(P::from_json).collect()),
                    _ => P::Tuple(vec![]),
                };
                let expired_p = P::Tuple(
                    expired
                        .iter()
                        .map(|&(a, p, it, d, b)| {
                            P::Tuple(vec![
                                P::Int(a),
                                P::Int(p),
                                P::Int(it),
                                P::Tuple(vec![P::Int(d[0]), P::Int(d[1]), P::Int(d[2])]),
                                P::Bool(b),
                            ])
                        })
                        .collect(),
                );
                let mut items = vec![
                    P::Str(fam),
                    P::Int(*level),
                    P::Tuple(skip_sorted.iter().copied().map(P::Int).collect()),
                    chain_p,
                    expired_p,
                ];
                if !doc.is_empty() {
                    items.push(P::Str(doc.clone()));
                    items.push(P::None);
                    items.push(P::Tuple(vec![]));
                }
                if *level >= 5 {
                    if let Some(od) = ord_deleg {
                        items.push(P::Str(od.sig.clone()));
                    }
                }
                P::Tuple(items)
            }
        }
    }
}

/// 법령별 명사구 질의 집합 `NP_queries(L)` 과 결과 다이제스트 `knp_res_hash(L)` (#36).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LawKnpSig {
    pub np_queries: Vec<String>,
    pub knp_res_hash: [u8; 32],
}

impl Default for LawKnpSig {
    fn default() -> Self {
        Self {
            np_queries: Vec::new(),
            knp_res_hash: hash_knp_results(std::iter::empty()),
        }
    }
}

/// 정렬된 `(query, Knp)` 쌍 목록으로부터 도메인 분리 길이-접두 SHA-256 다이제스트를 계산한다 (#36).
pub fn hash_knp_results<'a>(items: impl IntoIterator<Item = (&'a str, &'a Knp)>) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"klaw-law-knp-res-v1\0");
    let mut count: u64 = 0;
    for (q, k) in items {
        count += 1;
        h.update((q.len() as u64).to_le_bytes());
        h.update(q.as_bytes());
        h.update([u8::from(k.ok), u8::from(flag_on(Some(&k.truncated)))]);
        h.update((k.heads.len() as u64).to_le_bytes());
        for hv in &k.heads {
            h.update((hv.len() as u64).to_le_bytes());
            for s in hv {
                h.update((s.len() as u64).to_le_bytes());
                h.update(s.as_bytes());
            }
        }
        h.update((k.keys.len() as u64).to_le_bytes());
        for s in &k.keys {
            h.update((s.len() as u64).to_le_bytes());
            h.update(s.as_bytes());
        }
    }
    h.update(b"\xffcount=");
    h.update(count.to_le_bytes());
    h.finalize().into()
}

/// 명사구 층(`knp.analyze`)의 결과 가운데 law_records 가 쓰는 것. keys 는 `sorted({np_key(x) for x in readings})`.
#[derive(Clone, Debug)]
pub struct Knp {
    pub ok: bool,
    pub truncated: Value,
    pub heads: Vec<Vec<String>>,
    pub keys: Vec<String>,
}

/// 명사구 층 결과를 주는 곳: 미리 만든 표(`--knp`) 또는 그 자리에서 libkiwi 로 분석(`--kiwi-model`, klaw-knp).
pub struct KnpTable {
    pub table: HashMap<String, Knp>,
    pub live: Option<KnpLive>,
}

/// 그 자리 분석. 모델은 한 번 적재해 모든 스레드가 나눠 쓴다.
/// templates 를 켜면 분석한 글의 템플릿(knp._analyze_body 의 열쇠와 결과)을 모은다(_knp_cache.pkl 용).
/// keep 이 있으면 그 법령 id 에서 부른 글만 모은다(파이썬은 레코드 캐시를 쓰는 법령에서 analyze 를 부르지 않는다).
pub struct KnpLive {
    pub an: klaw_knp::Analyzer,
    pub templates: bool,
    pub keep: Option<HashSet<String>>,
    pub seen: std::sync::Mutex<std::collections::BTreeMap<String, String>>,
}

impl KnpTable {
    pub fn from_table(table: HashMap<String, Knp>) -> KnpTable {
        KnpTable { table, live: None }
    }

    pub fn live(
        an: klaw_knp::Analyzer,
        templates: bool,
        keep: Option<HashSet<String>>,
    ) -> KnpTable {
        KnpTable {
            table: HashMap::new(),
            live: Some(KnpLive {
                an,
                templates,
                keep,
                seen: Default::default(),
            }),
        }
    }

    /// `knp.analyze(text)` 의 law_records 가 쓰는 부분. law 는 부르는 법령 id(템플릿 모으기에만 씀).
    pub fn lookup(&self, text: &str, law: &str) -> R<Cow<'_, Knp>> {
        let Some(lv) = &self.live else {
            return self
                .table
                .get(text)
                .map(Cow::Borrowed)
                .ok_or_else(|| format!("knp table has no entry for {text:?}"));
        };
        let a = lv.an.analyze(text)?;
        if lv.templates && lv.keep.as_ref().map(|k| k.contains(law)).unwrap_or(true) {
            let mut seen = lv.seen.lock().unwrap();
            if !seen.contains_key(text) {
                let line = serde_json::to_string(
                    &json!({"text": text, "key": a.key.to_json(), "res": a.template.to_json()}),
                )
                .unwrap();
                seen.insert(text.to_string(), line);
            }
        }
        let r = klaw_knp::row_of(&a.res);
        Ok(Cow::Owned(Knp {
            ok: r.ok,
            truncated: Value::Bool(r.truncated),
            heads: r.heads,
            keys: r.keys,
        }))
    }

    /// 템플릿 수집(`seen`) 부수효과 없이 현재 명사구 표/모델에서 `text` 분석 결과만 조회한다 (#36).
    pub fn lookup_readonly(&self, text: &str) -> R<Cow<'_, Knp>> {
        let Some(lv) = &self.live else {
            return self
                .table
                .get(text)
                .map(Cow::Borrowed)
                .ok_or_else(|| format!("knp table has no entry for {text:?}"));
        };
        let a = lv.an.analyze(text)?;
        let r = klaw_knp::row_of(&a.res);
        Ok(Cow::Owned(Knp {
            ok: r.ok,
            truncated: Value::Bool(r.truncated),
            heads: r.heads,
            keys: r.keys,
        }))
    }

    /// `(rm_ns, rg_ns)` 또는 `--knp` 표 변경 시 법령의 고유 명사구 목록 `np_queries` 를
    /// 프로세스 내 메모이제이션과 함께 재평가해 `knp_res_hash(L)` 을 계산한다 (#36).
    pub fn eval_knp_res_hash_cached(
        &self,
        np_queries: &[String],
        memo: &mut HashMap<String, R<Knp>>,
    ) -> R<[u8; 32]> {
        let mut evaluated: Vec<(&str, Knp)> = Vec::with_capacity(np_queries.len());
        for q in np_queries {
            let entry = match memo.get(q) {
                Some(res) => res.clone(),
                None => {
                    let res = self.lookup_readonly(q).map(Cow::into_owned);
                    memo.insert(q.clone(), res.clone());
                    res
                }
            };
            evaluated.push((q.as_str(), entry?));
        }
        Ok(hash_knp_results(evaluated.iter().map(|(q, k)| (*q, k))))
    }

    /// 모은 템플릿을 글 차례로 한 줄에 하나({"text","key","res"}).
    pub fn write_templates(&self, path: &std::path::Path) -> R<()> {
        let mut w =
            std::io::BufWriter::new(std::fs::File::create(path).map_err(|e| e.to_string())?);
        self.write_templates_to(&mut w)
    }

    /// 이미 열어 둔 파일에 쓴다. 처리 전에 열어 경로 오류를 먼저 드러내는 쪽이 쓴다(#751).
    pub fn write_templates_to(&self, w: &mut dyn std::io::Write) -> R<()> {
        if let Some(lv) = &self.live {
            for l in lv.seen.lock().unwrap().values() {
                w.write_all(l.as_bytes()).map_err(|e| e.to_string())?;
                w.write_all(b"\n").map_err(|e| e.to_string())?;
            }
        }
        w.flush().map_err(|e| e.to_string())
    }
}

/// `--knp-collect` (통합용): 표를 보지 않고 law_records 가 `knp.analyze` 를 부를 주어 글을 모은다.
/// 그 자리 뒤의 흐름(어느 IR 을 보는가)은 명사구 결과와 무관하므로, 모은 글이 파이썬이 부르는 글과 같다.
/// 결과 레코드는 쓰지 않는다(명사구 결과 자리에 ok=false 를 넣고 계속한다).
pub static KNP_COLLECT: std::sync::OnceLock<std::sync::Mutex<HashSet<String>>> =
    std::sync::OnceLock::new();

const DEONTIC: &[&str] = &["OBL", "PERM", "PROH", "NOPOWER"];
const POS: &[&str] = &["OBL", "PERM"];

fn mod_of(ir: &Value) -> Option<&str> {
    ir.get("mod").and_then(|v| v.as_str())
}

fn in_deontic(m: Option<&str>) -> bool {
    m.map(|m| DEONTIC.contains(&m)).unwrap_or(false)
}

fn ir_list(r: &Value) -> &[Value] {
    match r.get("ir") {
        Some(Value::Array(a)) => a,
        _ => &[],
    }
}

/// `resolve_anaphora(res)`
fn resolve_anaphora(res: &[Value]) -> R<Vec<Cow<'_, Value>>> {
    let x = rx();
    let mut out: Vec<Cow<Value>> = res.iter().map(Cow::Borrowed).collect();
    let mut para_cond: HashMap<(i64, i64), String> = HashMap::new();
    let mut last_subj: HashMap<i64, String> = HashMap::new();
    for (k, r) in res.iter().enumerate() {
        if !truthy(r.get("ok")) {
            continue;
        }
        let unit = as_s(req(r, "unit")?)?;
        if !(unit == "article" || unit == "para") || !truthy(r.get("ir")) {
            continue;
        }
        let art = gi(r, "art")?;
        let para = gi(r, "para")?;
        let mut changed = false;
        let mut new_irs = vec![];
        for ir in ir_list(r) {
            let mut ir2 = ir.as_object().ok_or("ir is not a dict")?.clone();
            let mut conds = vec![];
            for c in gl(ir, "conds")? {
                let c0 = strip(c);
                let pm = x.para_cond.captures(c0);
                let mut rf: Option<&String> = None;
                if x.anaph_cond.is_match(c0) {
                    rf = para_cond.get(&(art, para));
                } else if let Some(pm) = pm {
                    let p = if pm.get(1).is_some() {
                        Some(para - 1)
                    } else {
                        py_int_small(pm.get(2).unwrap().as_str())
                    };
                    rf = p.and_then(|p| para_cond.get(&(art, p)));
                }
                match rf {
                    Some(v) if !v.is_empty() => {
                        conds.push(s(v));
                        changed = true;
                    }
                    _ => conds.push(s(c)),
                }
            }
            ir2.insert("conds".into(), Value::Array(conds));
            let sj = strip(gs_or(ir, "subj")?);
            if let Some(ms) = x.anaph.captures(sj) {
                let e = ms.get(0).unwrap().end();
                let rest = strip(&sj[e..]);
                if let Some(ls) = last_subj.get(&art) {
                    if x.imgi.is_match(rest) {
                        ir2.insert("subj".into(), s(&format!("{ls}의 {rest}")));
                        changed = true;
                    }
                }
            }
            new_irs.push(Value::Object(ir2));
        }
        if changed {
            let mut o = r.as_object().unwrap().clone();
            o.insert("ir".into(), Value::Array(new_irs));
            o.insert("anaph_res".into(), Value::Bool(true));
            out[k] = Cow::Owned(Value::Object(o));
        }
        let ir0 = &ir_list(r)[0];
        if as_s(req(r, "role")?)? == "main" {
            let mut keep = None;
            for c in gl(ir0, "conds")? {
                let cs = strip(c);
                if x.kyungu_tail.is_match(cs) && !x.anaph_cond.is_match(cs) {
                    keep = Some(c);
                    break;
                }
            }
            if let Some(c) = keep {
                para_cond.insert((art, para), c.to_string());
            }
            let sj = strip(gs_or(ir0, "subj")?);
            if !sj.is_empty() && !x.anaph.is_match(sj) {
                last_subj.insert(art, sj.to_string());
            }
        }
    }
    Ok(out)
}

/// `fold_items(res)`
fn fold_items(res: Vec<Cow<'_, Value>>) -> R<Vec<Cow<'_, Value>>> {
    let x = rx();
    let mut items: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, r) in res.iter().enumerate() {
        if truthy(r.get("ok"))
            && as_s(req(r, "unit")?)? == "item"
            && truthy(r.get("ir"))
            && mod_of(&ir_list(r)[0]) == Some("ITEM")
        {
            items
                .entry((gi(r, "art")?, gi(r, "para")?))
                .or_default()
                .push(i);
        }
    }
    let mut extra = vec![];
    for r in res.iter().map(|c| c.as_ref()) {
        if !truthy(r.get("ok")) {
            continue;
        }
        let unit = as_s(req(r, "unit")?)?;
        if !(unit == "article" || unit == "para")
            || !truthy(r.get("ir"))
            || !in_deontic(mod_of(&ir_list(r)[0]))
        {
            continue;
        }
        // 호 개수 상한을 두지 않는다: 옛 상한(25개)을 넘으면 침묵 무접힘이라
        // 규범이 "다음 각 호" 원문 그대로 남아 조건이 통째로 소실됐다 (#22 잔여).
        // 접힌 레코드는 호마다 하나라 입력 호 수에 선형이다.
        let its = match items.get(&(gi(r, "art")?, gi(r, "para")?)) {
            Some(v) if !v.is_empty() => v,
            _ => continue,
        };
        let ir0 = &ir_list(r)[0];
        let conds0 = gl(ir0, "conds")?;
        let in_cond: Vec<usize> = conds0
            .iter()
            .enumerate()
            .filter(|(_, c)| x.each_item.is_match(c))
            .map(|(i, _)| i)
            .collect();
        let in_obj = x.each_item.is_match(gs_or(ir0, "obj")?);
        let in_subj = x.each_item.is_match(gs_or(ir0, "subj")?);
        if !(!in_cond.is_empty() || in_obj || in_subj) {
            continue;
        }
        for &ii in its {
            let it = &res[ii];
            let xi = &ir_list(it)[0];
            let irefs = gl(it, "refs")?;
            let mut ir2 = ir0.as_object().ok_or("ir is not a dict")?.clone();
            let mut applied = false;
            // 조건과 명사구가 둘 다 있으면 둘 다 적용한다: 예전 `else if` 는 조건을 적용한 뒤
            // 명사구 쪽을 건너뛰어 대상에 `다음 각 호` 가 남았다 (#821).
            if truthy(xi.get("cond")) && !in_cond.is_empty() {
                let cv = unref(as_s(req(xi, "cond")?)?, &irefs);
                let conds: Vec<Value> = conds0
                    .iter()
                    .enumerate()
                    .map(|(i, c)| if in_cond.contains(&i) { s(&cv) } else { s(c) })
                    .collect();
                ir2.insert("conds".into(), Value::Array(conds));
                applied = true;
            }
            if truthy(xi.get("np")) && (in_obj || in_subj) {
                let nv = unref(as_s(req(xi, "np")?)?, &irefs);
                if in_obj {
                    ir2.insert("obj".into(), s(&nv));
                }
                if in_subj {
                    ir2.insert("subj".into(), s(&nv));
                }
                applied = true;
            }
            if !applied {
                continue;
            }
            let mut o = r.as_object().unwrap().clone();
            o.insert("ir".into(), Value::Array(vec![Value::Object(ir2)]));
            o.insert(
                "orig_item".into(),
                r.get("item").cloned().unwrap_or(json!(0)),
            );
            o.insert("item".into(), req(it, "item")?.clone());
            o.insert("folded".into(), Value::Bool(true));
            let ra = gi_or(r, "readings", 1)?;
            let rb = gi_or(it, "readings", 1)?;
            o.insert("readings".into(), json!(ra.max(rb)));
            o.insert(
                "readings_truncated".into(),
                Value::Bool(
                    truthy(r.get("readings_truncated")) || truthy(it.get("readings_truncated")),
                ),
            );
            let it_excl = gl(it, "paren_excl")?;
            if !it_excl.is_empty() {
                let mut merged: Vec<Value> = match o.get("paren_excl") {
                    Some(Value::Array(a)) => a.clone(),
                    _ => vec![],
                };
                for e in it_excl {
                    let v = s(&unref(e, &irefs));
                    if !merged.contains(&v) {
                        merged.push(v);
                    }
                }
                o.insert("paren_excl".into(), Value::Array(merged));
            }
            let t = format!("{} ⟨{}⟩", as_s(req(r, "text")?)?, as_s(req(it, "text")?)?);
            o.insert("text".into(), s(prefix(&t, 300)));
            extra.push(Cow::Owned(Value::Object(o)));
        }
    }
    let mut res = res;
    res.extend(extra);
    Ok(res)
}

/// `deadlines(law, fam, ext, ordinance, res)`
fn deadlines(
    law: &Value,
    fam: &str,
    ext: bool,
    ordinance: bool,
    res: &[Cow<Value>],
) -> R<Vec<Value>> {
    let x = rx();
    let mut out = vec![];
    for r in res.iter().map(|c| c.as_ref()) {
        if !truthy(r.get("ok")) {
            continue;
        }
        let unit = as_s(req(r, "unit")?)?;
        if !matches!(unit, "article" | "para" | "item" | "mok") || truthy(r.get("folded")) {
            continue;
        }
        let t = gs(r, "text")?;
        for (which, re_) in [(0, &x.dl_before), (1, &x.dl_within), (2, &x.dl_after)] {
            for m in re_.captures_all(t) {
                let e1 = m.name("e1").unwrap().as_str();
                let e2 = m.name("e2").unwrap().as_str();
                let d = py_int_small(m.name("d").unwrap().as_str())
                    .ok_or("integer exceeds 64-bit range")?;
                if d == 0 {
                    // `0일 전까지` 같은 0 기한은 기한이 아니다 (#821).
                    continue;
                }
                let (a, b, w) = match which {
                    0 => (e1, e2, -d),
                    1 => (e2, e1, d),
                    _ => (e2, e1, -d),
                };
                let mut o = Obj::new();
                o.insert("fam".into(), s(fam));
                o.insert("law".into(), req(law, "id")?.clone());
                o.insert("law_name".into(), req(law, "name")?.clone());
                o.insert("art".into(), req(r, "art")?.clone());
                o.insert("para".into(), req(r, "para")?.clone());
                o.insert(
                    "item".into(),
                    r.get("item").cloned().unwrap_or_else(|| json!(0)),
                );
                if ext {
                    o.insert("ext".into(), Value::Bool(true));
                }
                o.insert("e_from".into(), s(a));
                o.insert("e_to".into(), s(b));
                o.insert("w".into(), json!(w));
                o.insert("text".into(), s(prefix(t, 240)));
                if ordinance {
                    o.insert("ordinance".into(), Value::Bool(true));
                }
                out.push(Value::Object(o));
            }
        }
    }
    // 호·목 행이 같은 기한을 두 번 내지 않게 정확히 같은 레코드는 하나만 남긴다 (#821).
    let mut seen = HashSet::new();
    out.retain(|v| seen.insert(v.to_string()));
    Ok(out)
}

/// 단순 union-find (같은 묶음인지만 묻는다)
#[derive(Default)]
struct Uf {
    p: HashMap<String, String>,
}
impl Uf {
    fn find(&mut self, x: &str) -> String {
        let mut root = x.to_string();
        loop {
            match self.p.get(&root) {
                Some(p) if *p != root => root = p.clone(),
                Some(_) => break,
                None => {
                    self.p.insert(root.clone(), root.clone());
                    break;
                }
            }
        }
        root
    }
    fn union(&mut self, a: &str, b: &str) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            self.p.insert(rb, ra);
        }
    }
    fn same(&mut self, a: &str, b: &str) -> bool {
        self.find(a) == self.find(b)
    }
}

fn frac_json(q: &Q) -> R<Value> {
    use num_traits::ToPrimitive;
    let n = q.numer().to_i64().ok_or("Integer exceeds 64-bit range")?;
    let d = q.denom().to_i64().ok_or("Integer exceeds 64-bit range")?;
    Ok(json!([n, d]))
}

pub struct Records {
    pub norms: Vec<Value>,
    pub qtys: Vec<Value>,
    pub defs: Vec<Value>,
    pub typing: Vec<Value>,
    pub dls: Vec<Value>,
    /// `QTY_DROPPED` 의 증가분
    pub qty_dropped: i64,
    /// 자치법규 법률유보 분모 (`local_reserve`, #212)
    pub local_reserve: indexmap::IndexMap<String, i64>,
}

fn local_addr(subj: &str) -> &'static str {
    let x = rx();
    let s: String = subj
        .chars()
        .filter(|&c| !c.is_whitespace() && c != '⟨' && c != '⟩')
        .collect();
    if x.local_addr_thing.is_match(&s) {
        return "thing";
    }
    if s.starts_with("누구") {
        return "resident";
    }
    if x.local_addr_sanctioned.is_match(&s) && x.local_addr_resident.is_match(&s) {
        return "resident";
    }
    if x.local_addr_ambig.is_match(&s) {
        return "other";
    }
    // 민간 주체(민간업체·협회, 사업장·공장·주차장·전통시장 같은 사설 시설)는 행정 내부가 아니다 (#587).
    if !x.local_addr_private.is_match(&s)
        && (x.local_addr_official.is_match(&s) || x.local_addr_official_in.is_match(&s))
    {
        return "official";
    }
    if x.local_addr_benef.is_match(&s) || x.local_addr_benef_in.is_match(&s) {
        return "benef";
    }
    if x.local_addr_resident.is_match(&s) {
        return "resident";
    }
    "other"
}

/// 지자체 기관명(`서울특별시종로구` 등)에서 광역·기초 행정구역 토큰을 모두 분리한다 (#563).
fn org_tokens(org: &str) -> Vec<String> {
    let mut toks: Vec<String> = Vec::new();
    let mut push_tok = |s: &str| {
        if s.chars().count() >= 2 && !toks.iter().any(|x| x == s) {
            toks.push(s.to_string());
        }
    };
    let ns: String = org.split_whitespace().collect();
    push_tok(&ns);
    for t in org.split_whitespace() {
        push_tok(t);
    }
    const SUFS: &[&str] = &[
        "특별자치시",
        "특별자치도",
        "특별시",
        "광역시",
        "자치도",
        "도",
        "시",
        "군",
        "구",
    ];
    let mut rem = ns.as_str();
    while !rem.is_empty() {
        let mut best: Option<usize> = None;
        for suf in SUFS {
            if let Some(pos) = rem.find(suf) {
                let end = pos + suf.len();
                // 1글자 토큰(`구` 단독 등)이 나오지 않도록 최소 2글자 이상인 경계만 채택한다.
                if rem[..end].chars().count() >= 2 {
                    best = Some(match best {
                        Some(b) => b.min(end),
                        None => end,
                    });
                }
            }
        }
        if let Some(end) = best {
            push_tok(&rem[..end]);
            rem = &rem[end..];
        } else {
            push_tok(rem);
            break;
        }
    }
    toks
}

fn local_law_name(n: &str, org: &str) -> bool {
    if n.contains("조례") {
        return true;
    }
    let k: String = n.split_whitespace().collect();
    org_tokens(org).iter().any(|t| k.starts_with(t.as_str()))
}

/// 자치법규명 `n` 이 자치단체명(행정구역명)으로 시작하는지 판정한다 (#605).
/// 자치규칙의 제목은 자치단체명으로 시작하므로(`성남시 공유재산 관리 규칙`,
/// `충청남도 사무위임 규칙`), 이런 제목의 `...규칙`은 국가 법령이 아니라 자치규칙이다.
/// 소비자 `klaw-norm` 의 단위 시험에서 생산자–소비자 drift 0 동치를 검증할 수 있도록 공개한다.
pub fn starts_with_local_gov_name(n: &str) -> bool {
    const MUNI_SUFS: &[&str] = &["특별자치시", "특별자치도", "특별시", "광역시", "자치도"];
    const AREA_SUFS: &[&str] = &[
        "특별자치시",
        "특별자치도",
        "특별시",
        "광역시",
        "자치도",
        "도",
        "시",
        "군",
        "구",
    ];
    // 대한민국 기초자치단체 가운데 2글자 행정구역명은 방위·중앙 자치구 5곳뿐이고,
    // 4글자 도·시·군·구는 아래 20곳뿐이며 나머지 단일 어근 도·시·군·구는 3글자다
    // (`해군…`·`반구…`·`교도…` 2글자 오탐 및 `도로의구조…`·`재판연구원…` 4글자 오탐 차단).
    const TWO_CHAR_GU: &[&str] = &["남구", "동구", "북구", "서구", "중구"];
    const FOUR_CHAR_AREA: &[&str] = &[
        "경상남도",
        "경상북도",
        "남양주시",
        "남제주군",
        "동대문구",
        "동두천시",
        "미추홀구",
        "부산진구",
        "북제주군",
        "서귀포시",
        "서대문구",
        "영등포구",
        "의정부시",
        "일산동구",
        "일산서구",
        "전라남도",
        "전라북도",
        "충청남도",
        "충청북도",
        "해운대구",
    ];
    // 자치단체명 뒤에 기관 표지가 이어 붙는다: `경기도교육감 소속 … 인사규칙`,
    // `서울특별시의회 회의 규칙`. 표지를 벗긴 뒤 행정구역명인지 본다 (#605).
    const ORG_SUFS: &[&str] = &["교육감", "교육청", "의회", "위원회", "사무처", "본부", "청"];
    // 행정구역 접미어로 끝나지만 행정구역명이 아닌 낱말(국가 부령 제목의 머리).
    // `도시철도운전규칙`·`철도건설규칙`·`도시철도 운전규칙` 을 자치규칙으로 오인하지 않는다.
    const NON_AREA: &[&str] = &[
        "도시", "철도", "수도", "제도", "정도", "고도", "궤도", "유도", "각도", "태도",
    ];
    let is_non_area = |s: &str| NON_AREA.iter().any(|x| s.starts_with(x));
    fn strip_org<'a>(s: &'a str) -> &'a str {
        for suf in ORG_SUFS {
            if let Some(t) = s.strip_suffix(suf) {
                if !t.is_empty() {
                    return t;
                }
            }
        }
        s
    }
    let toks: Vec<&str> = n.split_whitespace().collect();
    let is_area = |s: &str| {
        let s = strip_org(s);
        !is_non_area(s)
            && (TWO_CHAR_GU.contains(&s)
                || (s.chars().count() >= 3 && AREA_SUFS.iter().any(|x| s.ends_with(x))))
    };
    if toks.len() >= 2 {
        // 띄어 쓴 제목은 첫 낱말이 행정구역명인지만 본다.
        // (`도로의 구조·시설 기준에 관한 규칙` 같은 국가 법령 제목을 자치규칙으로 오인하지 않도록)
        return is_area(toks[0]);
    }
    // 붙여 쓴 제목은 행정구역명이 끝나는 자리에서 끊어 본다(`성남시공유재산관리규칙` → `성남시`).
    let ns = toks.join("");
    for (i, ch) in ns.char_indices() {
        let head = &ns[..i + ch.len_utf8()];
        if is_non_area(head) {
            continue;
        }
        if MUNI_SUFS.iter().any(|s| head.ends_with(s)) {
            return true;
        }
        // `도`·`시`·`군`·`구` 한 글자 접미어는 2글자 자치구 5곳, 3글자 행정구역명, 또는
        // 4글자 행정구역명 20곳일 때만 경계로 본다 (`해군…`·`반구…`·`도로의구조…규칙` 차단).
        let len = head.chars().count();
        if TWO_CHAR_GU.contains(&head)
            || FOUR_CHAR_AREA.contains(&head)
            || (len == 3 && AREA_SUFS.iter().any(|s| head.ends_with(s)))
        {
            return true;
        }
    }
    false
}

/// 법령명 `n` 이 조례·규칙의 상위 법령 근거가 될 수 없는 자치규칙·행정규칙 이름인지 판정한다 (#563, #605).
fn is_non_statutory_name(n: &str) -> bool {
    const NON_STAT: &[&str] = &[
        "훈령",
        "예규",
        "고시",
        "지침",
        "요령",
        "내규",
        "학칙",
        "정관",
        "조약",
        "협약",
        "협정",
        "의정서",
        "규약",
        "헌장",
        "약정",
        "선언",
        "결의",
    ];
    let k: String = n.split_whitespace().collect();
    if NON_STAT.iter().any(|s| k.ends_with(s)) {
        return true;
    }
    if k.ends_with("규칙") {
        // 조례 시행규칙은 자치단체가 자기 조례를 시행하려고 만든 자치규칙이다.
        if k.ends_with("조례시행규칙") {
            return true;
        }
        // 국가 법령의 시행규칙(부령)은 법률유보 근거다.
        // (`제주특별자치도 설치 및 … 특별법 시행규칙`처럼 제목이 행정구역명으로 시작해도 국가 법령이다.)
        if k.ends_with("시행규칙") {
            return false;
        }
        // 나머지 `...규칙` 가운데 자치단체명으로 시작하는 제목은 자치규칙이다
        // (`경기도 … 규칙`, `성남시 … 규칙`, `양평군 … 규칙` 등. 5대 광역 외에도 모두 해당, #605).
        if starts_with_local_gov_name(n) {
            return true;
        }
    }
    false
}

fn local_basis(ref_texts: &[String], lv: i64, org: &str) -> bool {
    let x = rx();
    for t in ref_texts {
        if let Some(m) = x.local_ref_law.captures(t) {
            let n = m.name("n").map_or("", |g| strip(g.as_str()));
            if n.is_empty() {
                return true;
            }
            let k: String = n.split_whitespace().collect();
            if is_non_statutory_name(n) {
                continue;
            }
            let local = local_law_name(n, org);
            if !local || (lv >= 6 && k.ends_with("조례")) {
                return true;
            }
        }
        if lv >= 6 && x.local_ref_ord.is_match(t) {
            return true;
        }
    }
    false
}

/// front 단계가 `시행령 ⟦R0⟧에 따라`·`조례 ⟦R0⟧에 따라`처럼 앞말과 떼어 둔 인용을 되살린 문맥 문자열 (#587).
fn unref_ctx(r: &Value, refs: &[&str]) -> R<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let txt = unref(gs_or(r, "text")?, refs);
    if !txt.is_empty() {
        out.push(txt);
    }
    for ir in ir_list(r) {
        for k in ["subj", "obj"] {
            if let Some(v) = ir.get(k).and_then(|v| v.as_str()) {
                let u = unref(v, refs);
                if !u.is_empty() {
                    out.push(u);
                }
            }
        }
        for k in ["args", "conds", "excs"] {
            for v in gl(ir, k)? {
                let u = unref(v, refs);
                if !u.is_empty() {
                    out.push(u);
                }
            }
        }
    }
    Ok(out)
}

fn local_purpose_basis(res: &[Cow<'_, Value>], lv: i64, org: &str) -> R<bool> {
    for r in res {
        if gi_or(r, "art", 0)? == 1000 {
            let mut refs: Vec<String> = vec![];
            let txt = gs_or(r, "text")?;
            for part in txt.split('「').skip(1) {
                if let Some(end) = part.find('」') {
                    refs.push(format!("「{}」", &part[..end]));
                }
            }
            let row_refs = gl(r, "refs")?;
            for t in &row_refs {
                refs.push(t.to_string());
            }
            refs.extend(unref_ctx(r.as_ref(), &row_refs)?);
            if local_basis(&refs, lv, org) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn local_law_names(ref_texts: &[String], org: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for t in ref_texts {
        for part in t.split('「').skip(1) {
            if let Some(end) = part.find('」') {
                let n = part[..end].trim();
                if !n.is_empty() && !local_law_name(n, org) {
                    out.insert(norm_law_name(n));
                }
            }
        }
    }
    out
}

fn local_purpose_names(res: &[Cow<'_, Value>], org: &str) -> R<HashSet<String>> {
    let mut out = HashSet::new();
    for r in res {
        if gi_or(r, "art", 0)? == 1000 {
            let mut texts: Vec<String> = vec![gs_or(r, "text")?.to_string()];
            for t in gl(r, "refs")? {
                texts.push(t.to_string());
            }
            out.extend(local_law_names(&texts, org));
        }
    }
    Ok(out)
}

fn local_law_delegates(
    art_refs: &[String],
    pnames: &HashSet<String>,
    org: &str,
    ord_deleg: Option<&OrdDeleg>,
) -> bool {
    let Some(od) = ord_deleg else { return false };
    if pnames.iter().any(|n| od.names.contains(n)) {
        return true;
    }
    local_law_names(art_refs, org)
        .iter()
        .any(|n| od.names.contains(n))
}

fn lits_json(ls: &[(String, bool)]) -> Value {
    Value::Array(ls.iter().map(|(a, b)| json!([a, b])).collect())
}

/// `law_records(law, res, ctx)`. knp 가 None 이면 `_knp.available()` 이 False 인 경우와 같다.
pub fn law_records(law: &Value, res0: &[Value], ctx: &Ctx, knp: Option<&KnpTable>) -> R<Records> {
    let (recs, _) = law_records_with_knp_sig(law, res0, ctx, knp)?;
    Ok(recs)
}

/// `law_records` 와 동일하되 법령별 고유 명사구 질의 목록과 결과 다이제스트(`LawKnpSig`)를 함께 수집한다 (#36).
pub fn law_records_with_knp_sig(
    law: &Value,
    res0: &[Value],
    ctx: &Ctx,
    knp: Option<&KnpTable>,
) -> R<(Records, LawKnpSig)> {
    let mut observed_knp: std::collections::BTreeMap<String, Knp> =
        std::collections::BTreeMap::new();
    let x = rx();
    let fam = ctx.fam.as_str();
    let lv = ctx.level;
    let law_id = req(law, "id")?.clone();
    let law_name = req(law, "name")?.clone();
    // 자치법규 표지: `fam@지자체명` 격리 해제(def·dl)는 자치법규 레코드에만 적용한다 (verify#3 M1, blk-1).
    let ordinance = is_autonomous_law(
        law.get("kind").and_then(Value::as_str).unwrap_or(""),
        law_name.as_str().unwrap_or(""),
    ) && fam.contains('@');
    let mut exempt: HashMap<(i64, i64, i64, i64), Vec<String>> = HashMap::new();
    let mut art_basis: HashSet<i64> = HashSet::new();
    let mut art_refs: HashMap<i64, Vec<String>> = HashMap::new();
    let mut para_refs: HashMap<(i64, i64), Vec<String>> = HashMap::new();
    let mut all_refs: HashMap<i64, Vec<String>> = HashMap::new();
    // local_basis 에 넘길 문맥 포함 인용 문자열 (front 가 뗀 앞말을 되살림, #587)
    let mut basis_refs: HashMap<i64, Vec<String>> = HashMap::new();
    for r in res0 {
        if truthy(r.get("ok"))
            && r.get("role").and_then(|v| v.as_str()) == Some("proviso")
            && truthy(r.get("ir"))
            && mod_of(&ir_list(r)[0]) == Some("EXEMPT")
        {
            let ir0 = &ir_list(r)[0];
            let mut parts: Vec<&str> = gl(ir0, "conds")?;
            parts.extend(gl(ir0, "args")?);
            if truthy(ir0.get("subj")) {
                parts.push(as_s(req(ir0, "subj")?)?);
            }
            let atom_txt = parts.join(" ");
            let src = if atom_txt.is_empty() {
                as_s(req(r, "text")?)?.to_string()
            } else {
                atom_txt
            };
            let ex_v = exc_atom(&src, &gl(r, "refs")?);
            if !ex_v.is_empty() {
                exempt
                    .entry((
                        gi(r, "art")?,
                        gi(r, "para")?,
                        gi(r, "item")?,
                        gi(r, "sent")? - 1,
                    ))
                    .or_default()
                    .push(ex_v);
            }
        }
        let art = gi(r, "art")?;
        let row_refs = gl(r, "refs")?;
        for &t in &row_refs {
            all_refs.entry(art).or_default().push(t.to_string());
            basis_refs.entry(art).or_default().push(t.to_string());
            let ts = strip(t);
            if x.basis_ref.is_match(ts) {
                art_basis.insert(art);
            }
            if x.rel_basis_ref.is_match(ts) {
                art_refs.entry(art).or_default().push(ts.to_string());
                para_refs
                    .entry((art, gi(r, "para")?))
                    .or_default()
                    .push(ts.to_string());
            }
        }
        let ctxs = unref_ctx(r, &row_refs)?;
        if !ctxs.is_empty() {
            basis_refs.entry(art).or_default().extend(ctxs);
        }
    }
    let mut art_body: HashMap<i64, Option<String>> = HashMap::new();
    for r in res0 {
        let art = gi(r, "art")?;
        let e = art_body.entry(art).or_insert(None);
        if e.is_none() {
            if let Some(mb) = x.body.captures(gs(r, "text")?) {
                *e = Some(mb.get(1).unwrap().as_str().to_string());
            }
        }
    }
    let res = fold_items(resolve_anaphora(res0)?)?;
    let mut art_scope: HashMap<i64, (String, i64)> = HashMap::new();
    let mut para_scope: HashMap<(i64, i64), (String, i64)> = HashMap::new();
    for r in res.iter().map(|c| c.as_ref()) {
        let unit = as_s(req(r, "unit")?)?;
        let art = gi(r, "art")?;
        let text = gs(r, "text")?;
        if (unit == "article" || unit == "para") && x.term_word.is_match(text) {
            if let Some(ms) = x.scope.captures(text) {
                let g = ms.get(1).unwrap().as_str().to_string();
                if g == "항" {
                    // 항 한정 범위는 해당 (art, para)에만 묶고 조 전체(art_scope)로 확산시키지 않는다 (#640).
                    if unit == "para" {
                        let p = gi(r, "para")?;
                        para_scope.entry((art, p)).or_insert((g, p));
                    }
                } else {
                    if unit == "para" {
                        let p = gi(r, "para")?;
                        para_scope.entry((art, p)).or_insert((g.clone(), 0));
                    }
                    art_scope.entry(art).or_insert((g, 0));
                }
            }
        }
    }
    let mut uf = Uf::default();
    let mut lab2term: HashMap<String, String> = HashMap::new();
    for r in res.iter().map(|c| c.as_ref()) {
        if truthy(r.get("ok"))
            && truthy(r.get("item"))
            && truthy(r.get("ir"))
            && mod_of(&ir_list(r)[0]) == Some("DEF")
        {
            if let Some(qt) = x.def_qt.captures(as_s(req(r, "text")?)?) {
                let art = gi(r, "art")?;
                let item = gi(r, "item")?;
                let mut lab = format!("제{}조", art.div_euclid(1000));
                if art.rem_euclid(1000) != 0 {
                    lab += &format!("의{}", art.rem_euclid(1000));
                }
                lab += &format!("제{}호", item.div_euclid(1000));
                if item.rem_euclid(1000) != 0 {
                    // `제1호의1` 같은 가지 번호를 라벨에서 잃지 않는다 (#821).
                    lab += &format!("의{}", item.rem_euclid(1000));
                }
                let term = norm(qt.get(1).unwrap().as_str());
                // 같은 호 라벨에 두 용어가 붙으면 먼저 용어를 유지하고 두 번째 용어를 같은 묶음으로 잇지 않는다 (#821).
                if let Some(prev) = lab2term.get(&lab) {
                    if prev != &term {
                        continue;
                    }
                } else {
                    lab2term.insert(lab.clone(), term.clone());
                }
                uf.union(&lab, &term);
            }
        }
    }
    let (mut norms, mut qtys, mut defs, mut typing) = (vec![], vec![], vec![], vec![]);
    let mut local_reserve: indexmap::IndexMap<String, i64> = indexmap::IndexMap::new();
    let mut purpose: Option<bool> = None;
    let mut pnames: HashSet<String> = HashSet::new();
    let org = gs_or(law, "org")?;
    let mut dropped = 0i64;
    for (k, r) in res.iter().map(|c| c.as_ref()).enumerate() {
        if !truthy(r.get("ok")) {
            continue;
        }
        let refs_r = gl(r, "refs")?;
        let text = as_s(req(r, "text")?)?;
        for (ri, ir) in ir_list(r).iter().enumerate() {
            let md = ir.get("mod");
            let mds = md.and_then(|v| v.as_str());
            if mds == Some("DEF") && ri == 0 {
                if ctx.case_atom.is_some() {
                    continue;
                }
                let body_src = match ir.get("body") {
                    None => "",
                    Some(v) => as_s(v)?,
                };
                let body = x.def_body_strip.sub(&unref(body_src, &refs_r), "");
                let multi = x.def_multi.count(text) > 1;
                let qt = x.def_qt.captures(text);
                let term0 = match &qt {
                    Some(qt) => norm(qt.get(1).unwrap().as_str()),
                    None => strip(gs(ir, "term")?).to_string(),
                };
                let term = unref(&term0, &refs_r)
                    .trim_matches(|c| c == '「' || c == '」')
                    .to_string();
                if let Some(m) = x.def_recite.captures(&body) {
                    if m.name("t").unwrap().as_str() == term {
                        continue;
                    }
                }
                let art = gi(r, "art")?;
                let p_no = gi_or(r, "para", 0)?;
                // 우선순위: 정의 문장 선두 인라인 범위 > 같은 항 범위 > 같은 조 범위 > 기본("법") (#640).
                let sc = if let Some(ms) = x.def_inline_scope.captures(text) {
                    let g = ms.get(1).unwrap().as_str().to_string();
                    let p = if g == "항" { p_no } else { 0 };
                    (g, p)
                } else if let Some(ps) = para_scope.get(&(art, p_no)) {
                    ps.clone()
                } else if let Some(as_) = art_scope.get(&art) {
                    as_.clone()
                } else {
                    ("법".into(), 0)
                };
                let skey = if ["법", "영", "규칙", "조례"].contains(&sc.0.as_str()) {
                    String::new()
                } else {
                    format!("{}:{}:{}", py_str(&law_id), art, sc.1)
                };
                if !ctx.doc.is_empty() && qt.is_none() {
                    let needle = format!("{term}란");
                    if let Some(pos) = text.find(&needle) {
                        if text[pos + needle.len()..]
                            .chars()
                            .next()
                            .is_some_and(|c| ('가'..='힣').contains(&c))
                        {
                            continue;
                        }
                    }
                }
                if !body.is_empty() && !multi {
                    let mut o = Obj::new();
                    let i_no = gi_or(r, "item", 0)?;
                    if let Some(xp) = expiry_of(&ctx.expired, art, p_no, i_no) {
                        o.insert("expired".into(), json!(xp));
                    }
                    o.insert("fam".into(), s(fam));
                    o.insert("term".into(), s(&term));
                    o.insert("scope".into(), s(&sc.0));
                    o.insert("scope_key".into(), s(&skey));
                    o.insert("body".into(), s(&body));
                    o.insert("law".into(), law_id.clone());
                    o.insert("law_name".into(), law_name.clone());
                    o.insert("art".into(), req(r, "art")?.clone());
                    o.insert("para".into(), r.get("para").cloned().unwrap_or(json!(0)));
                    o.insert("item".into(), r.get("item").cloned().unwrap_or(json!(0)));
                    o.insert("text".into(), s(prefix(text, 240)));
                    if ordinance {
                        o.insert("ordinance".into(), Value::Bool(true));
                    }
                    push_fanned(&mut defs, o, ctx.fams.as_deref(), art);
                }
                continue;
            }
            let unit = as_s(req(r, "unit")?)?;
            let allow_junyong_unit = truthy(r.get("junyong_unit"));
            if (!allow_junyong_unit && (unit == "item" || unit == "mok" || unit == "subitem"))
                || !truthy(ir.get("subj"))
            {
                continue;
            }
            let ir_subj = as_s(req(ir, "subj")?)?;
            let mut subj = unref(&norm_np(ir_subj), &refs_r);
            if let Some(ml) = x.label_subj.captures(&subj) {
                let g = ml.get(1).unwrap().as_str().to_string();
                if let Some(t) = lab2term.get(&g).cloned() {
                    if uf.same(&g, &t) {
                        subj = t;
                    }
                }
            }
            if x.bad_subj.is_match(&subj) {
                continue;
            }
            let obj = gs_or(ir, "obj")?;
            let verb = gs_or(ir, "verb")?;
            let args = gl(ir, "args")?;
            let art = gi(r, "art")?;
            let para_v = req(r, "para")?;
            let mut act = unref(&format!("{}|{}", norm_np(obj), lemma(verb)), &refs_r);
            if x.next_items
                .is_match(&format!("{} {}", obj, args.join(" ")))
            {
                act += &format!("@{}.{}", art, py_str(para_v));
            }
            let mut qual: Vec<String> = args
                .iter()
                .filter(|a| !a.is_empty())
                .map(|a| canon(&unref(a, &refs_r)))
                .collect();
            qual.sort();
            let mut variants = vec![subj.clone()];
            let mut sheads = Value::Null;
            let mut ntrunc = Value::Bool(false);
            if let Some(c) = KNP_COLLECT.get() {
                c.lock().unwrap().insert(ir_subj.to_string());
            } else if let Some(tab) = knp {
                let na = tab.lookup(ir_subj, &py_str(&law_id))?;
                observed_knp
                    .entry(ir_subj.to_string())
                    .or_insert_with(|| na.clone().into_owned());
                if na.ok {
                    ntrunc = na.truncated.clone();
                    let hs: Vec<String> = na
                        .heads
                        .iter()
                        .map(|hs| hs.iter().map(|h| unref(h, &refs_r)).collect::<String>())
                        .collect();
                    sheads = str_arr(&sorted_set(hs));
                    if na.keys.len() > 1 {
                        variants = na
                            .keys
                            .iter()
                            .map(|k| format!("{subj}⟨{}⟩", unref(k, &refs_r)))
                            .collect();
                    }
                }
            }
            let obj_raw = norm(obj) + act.find('@').map(|i| &act[i..]).unwrap_or("");
            let readings = gi_or(r, "readings", 1)?.max(variants.len() as i64);
            let truncated = if truthy(r.get("readings_truncated")) {
                Value::Bool(true)
            } else {
                ntrunc
            };
            let mut base = Obj::new();
            base.insert("law".into(), law_id.clone());
            base.insert("law_name".into(), law_name.clone());
            base.insert("level".into(), json!(lv));
            base.insert("fam".into(), s(fam));
            base.insert("art".into(), req(r, "art")?.clone());
            base.insert("para".into(), para_v.clone());
            let sent_v = if allow_junyong_unit {
                r.get("sent").cloned().unwrap_or(json!(0))
            } else {
                req(r, "sent")?.clone()
            };
            let role_v = if allow_junyong_unit {
                r.get("role").cloned().unwrap_or_else(|| s("main"))
            } else {
                req(r, "role")?.clone()
            };
            base.insert("item".into(), r.get("item").cloned().unwrap_or(json!(0)));
            base.insert("sent".into(), sent_v);
            base.insert("role".into(), role_v.clone());
            base.insert("subj".into(), s(&subj));
            base.insert("act".into(), s(&act));
            base.insert("obj_raw".into(), s(&obj_raw));
            base.insert("qual".into(), str_arr(&qual));
            base.insert("text".into(), s(prefix(text, 300)));
            base.insert("reading".into(), json!(ri));
            base.insert("readings".into(), json!(readings));
            base.insert("truncated".into(), truncated);
            base.insert("anaph_res".into(), Value::Bool(truthy(r.get("anaph_res"))));
            base.insert("folded".into(), Value::Bool(truthy(r.get("folded"))));
            base.insert("idx".into(), json!(k));
            base.insert("subj_heads".into(), sheads);
            if !ctx.doc.is_empty() {
                base.insert("doc".into(), s(&ctx.doc));
            }
            if let Some(xp) = r
                .get("expired")
                .filter(|v| truthy(Some(v)))
                .cloned()
                .or_else(|| {
                    expiry_of(
                        &ctx.expired,
                        art,
                        as_i(para_v).unwrap_or(0),
                        gi_or(r, "item", 0).unwrap_or(0),
                    )
                    .map(|d| json!(d))
                })
            {
                base.insert("expired".into(), xp);
            }
            let case_conds: Vec<(String, bool)> =
                ctx.case_atom.iter().map(|a| (a.clone(), false)).collect();
            let role = as_s(&role_v)?;
            let conds_raw = gl(ir, "conds")?;
            if ri == 0 {
                let defin = crate::text::is_defin_qty(text)
                    && !x.nondef_qty.is_match(text)
                    && !truthy(ir.get("conds"))
                    && role == "main";
                let mut qsubj = subj.clone();
                if !x.body.is_match(&subj) && x.qsubj_word.is_match(&subj) {
                    let b = art_body
                        .get(&art)
                        .cloned()
                        .flatten()
                        .unwrap_or_else(|| "?".into());
                    qsubj = format!("{b}/{subj}");
                }
                let anaph = x.anaph.is_match(gs_or(ir, "subj")?)
                    || x.anaph.is_match(obj)
                    || ["이", "그", "이를", "그것"].contains(&strip(obj));
                let qqual = if text.matches('(').count() != text.matches(')').count() {
                    // 괄호 짝이 안 맞는 문장은 수량을 내지 않되, 버린 수에는 센다 (#821).
                    // 충돌로 버린 구간(dr)뿐 아니라 남았을 구간까지 센다 (#22 리뷰).
                    if !klaw_xml::kdocs::is_case_kind(&ctx.doc) {
                        let (ivs, dr) = quantities_ex(text)?;
                        dropped += dr + ivs.len() as i64;
                    }
                    None
                } else {
                    Some(sorted_set(
                        args.iter()
                            .filter(|a| !a.is_empty())
                            .map(|a| {
                                x.qqual_num.sub(
                                    &crate::qty::normalize_compound_units(&unref(a, &refs_r)),
                                    "#",
                                )
                            })
                            .collect(),
                    ))
                };
                if !klaw_xml::kdocs::is_case_kind(&ctx.doc) {
                    if let Some(qq) = &qqual {
                        let (ivs, dr) = quantities_ex(text)?;
                        dropped += dr;
                        if !ivs.is_empty() {
                            let mut cl: Vec<(String, bool)> = conds_raw
                                .iter()
                                .map(|c| cond_atom(&unref(c, &refs_r)))
                                .collect();
                            cl.extend(case_conds.iter().cloned());
                            cl.sort();
                            for (kind, iv) in ivs {
                                let mut o = base.clone();
                                o.insert("subj".into(), s(&qsubj));
                                o.insert("mod".into(), md.cloned().unwrap_or(Value::Null));
                                o.insert("kind".into(), s(kind));
                                o.insert("defin".into(), Value::Bool(defin));
                                o.insert("anaph".into(), Value::Bool(anaph));
                                o.insert("qqual".into(), str_arr(qq));
                                o.insert("conds".into(), lits_json(&cl));
                                o.insert("lo".into(), frac_json(&iv.lo)?);
                                o.insert(
                                    "hi".into(),
                                    match &iv.hi {
                                        None => Value::Null,
                                        Some(h) => frac_json(h)?,
                                    },
                                );
                                o.insert("lo_open".into(), Value::Bool(iv.lo_o));
                                o.insert("hi_open".into(), Value::Bool(iv.hi_o));
                                push_fanned(&mut qtys, o, ctx.fams.as_deref(), art);
                            }
                        }
                    }
                }
            }
            if !in_deontic(mds) || act == "|" {
                continue;
            }
            let mds = mds.unwrap();
            let excs = gl(ir, "excs")?;
            let ex_inline: Vec<String> = excs
                .iter()
                .filter(|e| x.inline_exc.is_match(strip(e)))
                .map(|e| exc_atom(e, &refs_r))
                .collect();
            let ex_paren: Vec<String> = gl(r, "paren_excl")?
                .iter()
                .map(|e| exc_atom(e, &refs_r))
                .collect();
            let ex_prov: Vec<String> = if role == "main" {
                let oi = match r.get("orig_item") {
                    Some(v) => as_i(v)?,
                    None => gi_or(r, "item", 0)?,
                };
                let sv = if allow_junyong_unit {
                    gi_or(r, "sent", 0)?
                } else {
                    gi(r, "sent")?
                };
                exempt
                    .get(&(art, as_i(para_v)?, oi, sv))
                    .cloned()
                    .unwrap_or_default()
            } else {
                vec![]
            };
            let mut ex_all: Vec<String> = vec![];
            for e in ex_prov.into_iter().chain(ex_inline).chain(ex_paren) {
                if !e.is_empty() && !ex_all.contains(&e) {
                    ex_all.push(e);
                }
            }
            let over_all: Vec<String> = excs
                .iter()
                .filter(|e| !x.inline_exc.is_match(strip(e)))
                .map(|e| unref(e, &refs_r))
                .collect();
            let mut conds: Vec<(String, bool)> = case_conds.clone();
            for c in &conds_raw {
                conds.extend(cond_lits(&unref(c, &refs_r))?);
            }
            // 위임 표현은 인자뿐 아니라 주어·대상·조건 안에도 온다 (#587).
            let mut deleg_src: Vec<&str> = vec![ir_subj, obj];
            deleg_src.extend(args.iter().copied());
            deleg_src.extend(conds_raw.iter().copied());
            deleg_src.extend(excs.iter().copied());
            let deleg = if POS.contains(&mds) || mds == "PROH" {
                deleg_atoms(&deleg_src, &refs_r)
            } else {
                vec![]
            };
            let ar = sorted_set(art_refs.get(&art).cloned().unwrap_or_default());
            let pr = sorted_set(
                para_refs
                    .get(&(art, as_i(para_v)?))
                    .cloned()
                    .unwrap_or_default(),
            );
            for sv in &variants {
                let mut o = base.clone();
                o.insert("subj".into(), s(sv));
                o.insert("mod".into(), s(mds));
                o.insert("conds".into(), lits_json(&conds));
                o.insert("deleg".into(), str_arr(&deleg));
                o.insert("overrides".into(), str_arr(&over_all));
                o.insert("excs".into(), str_arr(&ex_all));
                o.insert("refs".into(), gv_list(r, "refs"));
                o.insert("art_refs".into(), str_arr(&ar));
                o.insert("para_refs".into(), str_arr(&pr));
                push_fanned(&mut norms, o, ctx.fams.as_deref(), art);
            }
            let doc =
                matches!(lv, 8..=12) || (!ctx.doc.is_empty() && !is_active_statute_doc(&ctx.doc));
            if ri == 0
                && !doc
                && lv >= 5
                && ["OBL", "PROH", "NOPOWER"].contains(&mds)
                && !ctx.skip_arts.contains(&art)
            {
                let addr = local_addr(&subj);
                let abasis = basis_refs
                    .get(&art)
                    .map_or(false, |rs| local_basis(rs, lv, org));
                let purp = match purpose {
                    Some(b) => b,
                    None => {
                        let b = local_purpose_basis(&res, lv, org)?;
                        pnames = local_purpose_names(&res, org)?;
                        purpose = Some(b);
                        b
                    }
                };
                let ld = local_law_delegates(
                    all_refs.get(&art).map(|v| v.as_slice()).unwrap_or(&[]),
                    &pnames,
                    org,
                    ctx.ord_deleg.as_deref(),
                );
                let hort = x.local_hortatory.is_match(text);
                let btag = if abasis {
                    "basis"
                } else if ld {
                    "law_deleg"
                } else if purp {
                    "purpose"
                } else {
                    "none"
                };
                *local_reserve.entry(format!("{addr}|{btag}")).or_insert(0) += 1;
                if matches!(addr, "resident" | "benef" | "other") && !abasis && !ld {
                    let mut o = base.clone();
                    o.insert("mod".into(), s(mds));
                    o.insert("rooted".into(), Value::Bool(truthy(ctx.chain.as_ref())));
                    o.insert(
                        "chain".into(),
                        match &ctx.chain {
                            Some(c) if truthy(Some(c)) => c.clone(),
                            _ => json!([]),
                        },
                    );
                    o.insert(
                        "local".into(),
                        json!({
                            "addr": addr,
                            "art_basis": false,
                            "purpose_basis": purp,
                            "hortatory": hort,
                            "law_delegates": false,
                            "all_readings": addr == "resident" && !purp && !hort,
                        }),
                    );
                    typing.push(Value::Object(o));
                }
            } else if ri == 0
                && !doc
                && lv >= 2
                && ["OBL", "PROH", "NOPOWER"].contains(&mds)
                && !art_basis.contains(&art)
                && !x.public_subj.is_match(&subj)
                && !truthy(r.get("refs"))
                && !ctx.skip_arts.contains(&art)
            {
                let mut o = base.clone();
                o.insert("mod".into(), s(mds));
                o.insert("rooted".into(), Value::Bool(truthy(ctx.chain.as_ref())));
                o.insert(
                    "chain".into(),
                    match &ctx.chain {
                        Some(c) if truthy(Some(c)) => c.clone(),
                        _ => json!([]),
                    },
                );
                typing.push(Value::Object(o));
            }
        }
    }
    let is_ext = truthy(law.get("context")) || truthy(law.get("ext"));
    let mut dls = if ctx.case_atom.is_some() {
        vec![]
    } else {
        deadlines(law, fam, is_ext, ordinance, &res)?
    };
    for d in &mut dls {
        let a = gi_or(d, "art", 0)?;
        let p = gi_or(d, "para", 0)?;
        let it = gi_or(d, "item", 0)?;
        if let Some(xp) = expiry_of(&ctx.expired, a, p, it) {
            if let Some(o) = d.as_object_mut() {
                o.insert("expired".into(), json!(xp));
            }
        }
    }
    if let Some(fams) = &ctx.fams {
        let mut fanned: Vec<Value> = Vec::with_capacity(dls.len() * fams.len());
        for d in dls {
            let a = gi_or(&d, "art", 0)?;
            match d {
                Value::Object(o) => push_fanned(&mut fanned, o, Some(fams), a),
                other => fanned.push(other),
            }
        }
        dls = fanned;
    }
    let knp_sig = LawKnpSig {
        np_queries: observed_knp.keys().cloned().collect(),
        knp_res_hash: hash_knp_results(observed_knp.iter().map(|(q, k)| (q.as_str(), k))),
    };
    Ok((
        Records {
            norms,
            qtys,
            defs,
            typing,
            dls,
            qty_dropped: dropped,
            local_reserve,
        },
        knp_sig,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_law_name_splits_compound_org_and_basis_rejects_non_statutory() {
        // #563: 공백 없는 광역+기초 기관명에서 기초단체명("종로구") 분리 인식
        assert!(local_law_name(
            "종로구 공유재산 관리 규칙",
            "서울특별시종로구"
        ));
        assert!(local_law_name(
            "서울특별시 행정기구 규칙",
            "서울특별시종로구"
        ));
        assert!(!local_law_name("건축법", "서울특별시종로구"));

        // #563: 행정규칙(훈령·예규·고시·지침), 조약·협약, 자기 지자체 규칙은 법률유보 근거로 인정하지 않음
        assert!(!local_basis(
            &["「행정안전부 훈령」 제3조".into()],
            5,
            "서울특별시종로구"
        ));
        assert!(!local_basis(
            &["「국토교통부 고시」 제5조".into()],
            5,
            "서울특별시종로구"
        ));
        assert!(!local_basis(
            &["「한미 조약」 제2조".into()],
            5,
            "서울특별시종로구"
        ));
        assert!(!local_basis(
            &["「종로구 공유재산 관리 규칙」 제4조".into()],
            5,
            "서울특별시종로구"
        ));
        assert!(!local_basis(
            &["「서울특별시 건축 조례 시행규칙」 제2조".into()],
            6,
            "서울특별시"
        ));

        // 상위 법령 근거(법률·시행령·시행규칙, 규칙의 경우 조례)는 계속 인정
        assert!(local_basis(
            &["「지방자치법」 제28조".into()],
            5,
            "서울특별시종로구"
        ));
        assert!(local_basis(
            &["「지방자치법 시행령」 제10조".into()],
            5,
            "서울특별시종로구"
        ));
        assert!(local_basis(
            &["「서울특별시 건축 조례」 제5조".into()],
            6,
            "서울특별시"
        ));
    }

    #[test]
    fn deleg_atoms_and_nonstandard_subordinate_fam_579() {
        // 병렬·선택 위임, 에서 정하는, 별표 위임, 행정규칙 위임(고시/훈령/예규/지침), 정하여 고시하는
        assert_eq!(
            deleg_atoms(&["대통령령 또는 환경부령으로 정하는 기준"], &[]),
            vec!["위임:대통령령", "위임:부령"]
        );
        assert_eq!(
            deleg_atoms(
                &["대통령령 별표 1에서 정하는 범위와 훈령 및 고시에서 정하는 바"],
                &[]
            ),
            vec!["위임:고시", "위임:대통령령", "위임:훈령"]
        );
        assert_eq!(
            deleg_atoms(&["환경부장관이 정하여 고시하는 기준"], &[]),
            vec!["위임:고시"]
        );
        // 조례에서 정하는 위임 표현 인식
        assert!(ord_deleg_rx()
            .is_match("세부사항은 조례에서 정하는 바에 따른다.")
            .unwrap());

        // 비정형 하위법령(공무원보수규정): chain 우선(헌법 건너뜀), 없으면 제1조 유일 모법, 복수 모법은 비연결
        let l_reg = serde_json::json!({
            "id": "REG1",
            "name": "공무원보수규정",
            "kind": "대통령령",
            "articles": [
                {"code": 1000, "text": "이 영은 「국가공무원법」에서 위임된 사항을 규정한다.", "deleted": false, "paras": []}
            ]
        });
        let mut chains = serde_json::Map::new();
        chains.insert(
            "REG1".into(),
            serde_json::json!(["대한민국헌법", "국가공무원법", "공무원보수규정"]),
        );
        let ctx_chain = law_ctx(&l_reg, Some(&chains), None).unwrap();
        assert_eq!(ctx_chain.fam, "국가공무원법");

        let ctx_art1 = law_ctx(&l_reg, None, None).unwrap();
        assert_eq!(ctx_art1.fam, "국가공무원법");

        let l_ambig = serde_json::json!({
            "id": "REG2",
            "name": "공무원수당등에관한규정",
            "kind": "대통령령",
            "articles": [
                {"code": 1000, "text": "이 영은 「국가공무원법」과 「지방공무원법」에서 위임된 사항을 정한다.", "deleted": false, "paras": []}
            ]
        });
        let ctx_ambig = law_ctx(&l_ambig, None, None).unwrap();
        assert_eq!(ctx_ambig.fam, "공무원수당등에관한규정");
    }

    #[test]
    fn local_basis_accepts_front_citation_surface_forms() {
        // #587: front 가 실제로 만드는 인용 표면형과 앞말이 붙은 꼴을 모두 근거로 받는다.
        let org = "서울특별시종로구";
        for t in [
            "시행령 제10조",
            "같은 법 시행령 제10조",
            "이 법 제11조",
            "같은 영 제10조",
            "이 영 제10조",
            "시행규칙 제2조",
            "시행령 제10조에 따라",
            "같은 법 시행령 제10조에 따라",
            "이 법 제11조에 따라",
            "같은 영 제10조에 따라",
            "이 영 제10조에 따라",
            "시행 규칙 제2조에 따라",
        ] {
            assert!(
                local_basis(&[t.to_string()], 5, org),
                "조례 근거로 받아야 함: {t}"
            );
        }
        // 조례 안의 내부 조 인용 및 단독 '규칙'/'이 규칙' 인용(하위 자치규칙·자체 규칙 참조)은 상위 국가 법령 근거가 아니다.
        for t in [
            "제10조",
            "제10조에 따라",
            "규칙 제2조",
            "규칙에 따라",
            "이 규칙 제5조",
            "같은 규칙 제5조",
            "이 규칙에서 정하는 바에 따라",
        ] {
            assert!(
                !local_basis(&[t.to_string()], 5, org),
                "조례 상위 근거로 오인하면 안 됨: {t}"
            );
            assert!(
                !local_basis(&[t.to_string()], 6, "서울특별시"),
                "규칙 자체·단독 규칙 인용을 상위 근거로 오인하면 안 됨: {t}"
            );
        }
        // 규칙은 조례 인용을 근거로 받는다(앞말이 붙은 꼴 포함). 조례에는 조례 인용이 근거가 아니다.
        for t in [
            "조례 제5조",
            "이 조례 제5조",
            "같은 조례 제5조",
            "조례 제5조에 따라",
        ] {
            assert!(
                local_basis(&[t.to_string()], 6, "서울특별시"),
                "규칙의 조례 근거로 받아야 함: {t}"
            );
        }
        assert!(!local_basis(&["조례 제5조".into()], 5, org));
    }

    #[test]
    fn law_records_recovers_citation_context_for_local_basis() {
        let law = ord_law();
        let ctx = law_ctx(&law, None, None).unwrap();
        // front: '시행령 제10조에 따라' -> refs ['제10조'], args ['시행령 ⟦R0⟧에 따라']
        let rows = vec![ob_row(
            2000,
            1,
            "주민",
            None,
            vec!["시행령 ⟦R0⟧에 따라"],
            vec![],
            vec!["제10조"],
        )];
        let recs = law_records(&law, &rows, &ctx, None).unwrap();
        assert!(
            recs.typing.is_empty(),
            "시행령 근거 인용이 local_basis 에서 빠지면 typing 오탐"
        );
        // front: '시행규칙 제2조에 따라' -> refs ['규칙 제2조'], args ['시행 ⟦R0⟧에 따라'] -> unref 문맥 복원으로 근거 인정
        let rows = vec![ob_row(
            2000,
            1,
            "주민",
            None,
            vec!["시행 ⟦R0⟧에 따라"],
            vec![],
            vec!["규칙 제2조"],
        )];
        let recs = law_records(&law, &rows, &ctx, None).unwrap();
        assert!(
            recs.typing.is_empty(),
            "시행규칙 문맥 복원 근거 인용이 local_basis 에서 빠지면 typing 오탐"
        );
        // 같은 조례 안의 내부 인용('제10조')만 있으면 국가 법령 근거가 아니다.
        let rows = vec![ob_row(
            2000,
            1,
            "주민",
            None,
            vec!["⟦R0⟧에 따라"],
            vec![],
            vec!["제10조"],
        )];
        let recs = law_records(&law, &rows, &ctx, None).unwrap();
        assert_eq!(
            recs.typing.len(),
            1,
            "근거 없는 조례 의무는 typing 후보여야 함"
        );

        // 규칙(6): front: '조례 제5조에 따라' -> refs ['제5조'], args ['조례 ⟦R0⟧에 따라']
        let rule = json!({
            "id": "RULE587",
            "name": "가도 시험 규칙",
            "kind": "C0002",
            "org": "가도",
            "articles": [{"code": 2000, "title": "", "text": "", "paras": []}]
        });
        let rctx = law_ctx(&rule, None, None).unwrap();
        assert_eq!(rctx.level, 6);
        let rows = vec![ob_row(
            2000,
            1,
            "주민",
            None,
            vec!["조례 ⟦R0⟧에 따라"],
            vec![],
            vec!["제5조"],
        )];
        let recs = law_records(&rule, &rows, &rctx, None).unwrap();
        assert!(
            recs.typing.is_empty(),
            "규칙의 조례 근거 인용이 local_basis 에서 빠지면 typing 오탐"
        );
        // 규칙(6)에서 '이 규칙 제5조'·'이 규칙에 따라' 같은 자체 인용은 상위 법령 근거가 아니다.
        let rows = vec![ob_row(
            2000,
            1,
            "주민",
            None,
            vec!["⟦R0⟧에 따라"],
            vec![],
            vec!["이 규칙 제5조"],
        )];
        let recs = law_records(&rule, &rows, &rctx, None).unwrap();
        assert_eq!(
            recs.typing.len(),
            1,
            "규칙 자체 인용('이 규칙 제5조')을 상위 근거로 오인해 typing 을 놓치면 안 됨"
        );
    }

    #[test]
    fn private_subjects_are_not_official_and_keep_typing_candidates() {
        for (s, want) in [
            ("사업장", "other"),
            ("공장", "other"),
            ("주차장", "other"),
            ("전통시장", "other"),
            ("협회에 소속된 회원", "benef"),
            ("민간업체 직원", "other"),
        ] {
            assert_eq!(local_addr(s), want, "주소 분류: {s}");
        }
        for s in [
            "공무원",
            "시장",
            "군수",
            "위원회",
            "기관의 장",
            "지방자치단체 직원",
        ] {
            assert_eq!(local_addr(s), "official", "행정 내부 주어: {s}");
        }
        // 기관 이름 안에 민간 표지 낱말(`기업`·`회사`·`업체`)이 들어 있어도 행정 내부 주어는 official 이다.
        for s in [
            "중소기업청장",
            "중소벤처기업부장관",
            "기업도시지원센터",
            "한국토지주택공사",
        ] {
            assert_eq!(
                local_addr(s),
                "official",
                "민간 표지 낱말이 기관 이름 안에 있는 주어: {s}"
            );
        }
        assert_eq!(local_addr("주민"), "resident");
        assert_eq!(local_addr("신청인"), "benef");

        let law = ord_law();
        let ctx = law_ctx(&law, None, None).unwrap();
        for (s, want) in [
            ("사업장", "other"),
            ("공장", "other"),
            ("주차장", "other"),
            ("전통시장", "other"),
            ("협회에 소속된 회원", "benef"),
            ("민간업체 직원", "other"),
        ] {
            let rows = vec![ob_row(2000, 1, s, None, vec![], vec![], vec![])];
            let recs = law_records(&law, &rows, &ctx, None).unwrap();
            assert_eq!(
                recs.typing.len(),
                1,
                "민간 주체의 무근거 조례 의무가 typing 에서 사라짐: {s}"
            );
            assert_eq!(
                recs.typing[0]["local"]["addr"], want,
                "typing local.addr: {s}"
            );
        }
    }

    #[test]
    fn ord_deleg_collects_standard_forms_and_excludes_prohibitions() {
        let rx = ord_deleg_rx();
        for t in [
            "조례에서 정하는 바에 따른다",
            "조례에서는 정하는 바에 따른다",
            "조례에서만 정하는 사항",
            "조례로만 정하는 기준",
            "조례로 정할 수 있다",
            "조례로 정한 기준",
            "조례로 정한다",
            "조례가 정하는 바에 따른다",
            "조례로 정하여야 한다",
            "조례로 별도로 정하는 사항",
            "조례로 직접 정하는 사항",
        ] {
            assert!(rx.is_match(t).unwrap(), "조례 위임 표현을 놓침: {t}");
        }
        for t in [
            "이 사항은 조례로 정하여서는 아니 된다",
            "조례로 정할 수 없다",
            "조례로 정하지 못한다",
            "조례로 정하지 아니한다",
        ] {
            assert!(
                !rx.is_match(t).unwrap(),
                "조례 위임 금지 문장을 수집함: {t}"
            );
        }

        let law = json!({
            "id": "L587",
            "name": "시험법",
            "kind": "법률",
            "articles": [
                {"code": 1000, "text": "이 사항은 조례로 정하여서는 아니 된다.", "paras": []},
                {"code": 2000, "text": "이 사항은 조례에서 정하는 바에 따른다.", "paras": []},
                {"code": 3000, "text": "세부 기준은 조례로 정할 수 있다.", "paras": []},
                {"code": 4000, "text": "조례로 정한 기준에 따라야 한다.", "paras": []},
                {"code": 5000, "text": "세부 사항은 조례로 정한다.", "paras": []}
            ]
        });
        let rows = extract_ord_deleg_law(&law).unwrap();
        let arts: Vec<i64> = rows
            .iter()
            .map(|(_, a, p, _)| {
                assert_eq!(*p, 0);
                *a
            })
            .collect();
        assert_eq!(arts, vec![2000, 3000, 4000, 5000]);
    }

    #[test]
    fn ord_deleg_rejects_non_list_articles_and_nested_lists() {
        // #774: 목록이 아닌 `articles` 를 빈 결과로 접으면 위임 문구가 보고 없이 사라진다.
        for bad in [
            json!({"id": "000001", "name": "시험법", "kind": "법률", "articles": "not_a_list"}),
            json!({"id": "000001", "name": "시험법", "kind": "법률", "articles": null}),
            json!({"id": "000001", "name": "시험법", "kind": "법률",
                   "articles": [{"code": 1000, "text": "", "paras": "not_a_list"}]}),
            json!({"id": "000001", "name": "시험법", "kind": "법률",
                   "articles": [{"code": 1000, "text": "",
                                 "paras": [{"no": 1, "text": "", "items": "not_a_list"}]}]}),
            json!({"id": "000001", "name": "시험법", "kind": "법률",
                   "articles": [{"code": 1000, "text": "",
                                 "paras": [{"no": 1, "text": "",
                                            "items": [{"text": "", "subs": "not_a_list"}]}]}]}),
            // 항 본문이 위임 표현에 맞아도 아래 items 모양 오류를 건너뛰지 않는다.
            json!({"id": "000001", "name": "시험법", "kind": "법률",
                   "articles": [{"code": 1000, "text": "",
                                 "paras": [{"no": 1, "text": "조례로 정한다", "items": "not_a_list"}]}]}),
            // 호 본문이 맞아도 subs 모양 오류를, 적중 뒤 항목의 오류도 건너뛰지 않는다.
            json!({"id": "000001", "name": "시험법", "kind": "법률",
                   "articles": [{"code": 1000, "text": "",
                                 "paras": [{"no": 1, "text": "",
                                            "items": [{"text": "조례로 정한다", "subs": "not_a_list"}]}]}]}),
            json!({"id": "000001", "name": "시험법", "kind": "법률",
                   "articles": [{"code": 1000, "text": "",
                                 "paras": [{"no": 1, "text": "",
                                            "items": [{"text": "조례로 정한다", "subs": []},
                                                      {"text": "", "subs": "not_a_list"}]}]}]}),
            // 목록 원소가 객체가 아니면 침묵으로 건너뛰지 않는다.
            json!({"id": "000001", "name": "시험법", "kind": "법률",
                   "articles": [{"code": 1000, "text": "", "paras": [123]}]}),
        ] {
            let err = extract_ord_deleg_law(&bad).unwrap_err();
            assert!(
                err.contains("expected"),
                "모양 오류가 오류로 나와야 함: {err}"
            );
        }
        // 오류 메시지는 값 전체가 아니라 타입 이름만 담는다 (거대한 객체로 로그가 부풀지 않음).
        let huge = json!({"id": "000001", "name": "시험법", "kind": "법률",
                          "articles": {"blob": "x".repeat(100_000)}});
        let err = extract_ord_deleg_law(&huge).unwrap_err();
        assert!(
            err.contains("got object") && err.len() < 100,
            "타입 이름만: {err}"
        );
        // `articles` 가 없거나 빈 목록인 법령은 뽑을 조문이 없는 정상 입력이다.
        for ok in [
            json!({"id": "000001", "name": "시험법", "kind": "법률"}),
            json!({"id": "000001", "name": "시험법", "kind": "법률", "articles": []}),
        ] {
            assert!(extract_ord_deleg_law(&ok).unwrap().is_empty());
        }
    }

    #[test]
    fn issue_19_ord_deleg_skips_subunit_future() {
        // #19: 미래 항·호·목의 조례 위임이 현행 위임 근거로 새면 안 된다.
        let law = json!({
            "id": "L19F", "name": "시험법", "kind": "법률",
            "articles": [{"code": 1000, "text": "", "paras": [
                {"no": 1, "future": true, "text": "세부 사항은 조례로 정한다.", "items": []},
                {"no": 2, "text": "", "items": [
                    {"no": 1, "future": true, "text": "세부 사항은 조례로 정한다.", "subs": []},
                    {"no": 2, "text": "", "subs": [
                        {"no": 1, "future": "true", "text": "세부 사항은 조례로 정한다."}
                    ]}
                ]},
                {"no": 3, "future": "false", "text": "세부 사항은 조례로 정한다.", "items": []}
            ]}]
        });
        let rows = extract_ord_deleg_law(&law).unwrap();
        let paras: Vec<i64> = rows.iter().map(|(_, _, p, _)| *p).collect();
        assert_eq!(paras, vec![3], "현행(future:\"false\") 항만 남아야 함");
    }

    #[test]
    fn issue_19_ord_deleg_retains_article_false_future_spellings() {
        // #19 후속(M7): 조 단위 `future: "false"`·`"0"`·`"no"`가 truthy 오판으로
        // 현행 조 전체를 버리지 않고, `future: "true"` 조만 제외해야 한다.
        let law = json!({
            "id": "L19AF", "name": "시험법", "kind": "법률",
            "articles": [
                {
                    "code": 1000,
                    "future": "false",
                    "text": "기준은 조례로 정한다.",
                    "paras": [
                        {"no": 1, "text": "절차는 조례로 정한다.", "items": []}
                    ]
                },
                {
                    "code": 2000,
                    "future": "0",
                    "text": "",
                    "paras": [
                        {"no": 1, "text": "방법은 조례로 정한다.", "items": []}
                    ]
                },
                {
                    "code": 3000,
                    "future": "true",
                    "text": "미래 기준은 조례로 정한다.",
                    "paras": [
                        {"no": 1, "text": "미래 절차는 조례로 정한다.", "items": []}
                    ]
                }
            ]
        });
        let coords: Vec<(i64, i64)> = extract_ord_deleg_law(&law)
            .unwrap()
            .into_iter()
            .map(|(_, a, p, _)| (a, p))
            .collect();
        assert_eq!(coords, vec![(1000, 0), (1000, 1), (2000, 1)]);
    }

    #[test]
    fn issue_19_ord_deleg_deleted_false_spellings_are_not_deleted() {
        // #19 후속(NB-2): `deleted` 를 truthy 로 읽으면 `"false"`·`"no"`·`"0"` 이
        // 참이 되어 현행 조·항·호·목의 조례 위임이 빠진다. `future` 와 같은 `flag_on`
        // 기준을 네 단위 모두에서 고정하고, 참 표기(`true`·`"true"`)만 제외되는지 본다.
        let law = json!({
            "id": "L19DEL", "name": "시험법", "kind": "법률",
            "articles": [
                {"code": 1000, "deleted": "false", "text": "기준은 조례로 정한다.", "paras": []},
                {"code": 2000, "deleted": true, "text": "미삭제 기준은 조례로 정한다.", "paras": []},
                {"code": 3000, "text": "", "paras": [
                    {"no": 1, "deleted": "no", "text": "절차는 조례로 정한다.", "items": []},
                    {"no": 2, "deleted": true, "text": "삭제 절차는 조례로 정한다.", "items": []}
                ]},
                {"code": 4000, "text": "", "paras": [
                    {"no": 1, "text": "", "items": [
                        {"no": 1, "deleted": "0", "text": "1. 세부 사항은 조례로 정한다.", "subs": []},
                        {"no": 2, "deleted": "true", "text": "2. 삭제 세부 사항은 조례로 정한다.", "subs": []}
                    ]}
                ]},
                {"code": 5000, "text": "", "paras": [
                    {"no": 1, "text": "", "items": [
                        {"no": 1, "text": "", "subs": [
                            {"no": 1, "deleted": "no", "text": "가. 세부 사항은 조례로 정한다."},
                            {"no": 2, "deleted": true, "text": "나. 삭제 세부 사항은 조례로 정한다."}
                        ]}
                    ]}
                ]}
            ]
        });
        let coords: Vec<(i64, i64)> = extract_ord_deleg_law(&law)
            .unwrap()
            .into_iter()
            .map(|(_, a, p, _)| (a, p))
            .collect();
        assert_eq!(
            coords,
            vec![(1000, 0), (3000, 1), (4000, 1), (5000, 1)],
            "거짓 deleted 표기 단위만 남고 참 표기 단위는 빠져야 함"
        );
    }

    #[test]
    fn issue_19_infer_nonstandard_fam_deleted_false_spellings_are_not_deleted() {
        // #19 후속(NB-2): infer_nonstandard_fam 의 조·항 `deleted` 도 같은 `flag_on` 기준.
        let art_body = "이 조는 「국가공무원법」(이하 \"법\"이라 한다)에 따른다.";
        let arts = vec![json!({"code": 1000, "deleted": "false", "text": art_body, "paras": []})];
        assert_eq!(
            infer_nonstandard_fam(&arts, None).as_deref(),
            Some("국가공무원법"),
            "deleted: \"false\" 조문의 약칭 선언이 배제되면 안 됨"
        );
        let arts_deleted =
            vec![json!({"code": 1000, "deleted": true, "text": art_body, "paras": []})];
        assert_eq!(
            infer_nonstandard_fam(&arts_deleted, None),
            None,
            "deleted: true 조문은 제외"
        );

        let para_body = "이 조는 「지방공무원법」(이하 \"법\"이라 한다)에 따른다.";
        let para_arts = vec![json!({"code": 1000, "text": "", "paras": [
            {"no": 1, "deleted": "no", "text": para_body}
        ]})];
        assert_eq!(
            infer_nonstandard_fam(&para_arts, None).as_deref(),
            Some("지방공무원법"),
            "deleted: \"no\" 항의 약칭 선언이 배제되면 안 됨"
        );
        let para_deleted = vec![json!({"code": 1000, "text": "", "paras": [
            {"no": 1, "deleted": true, "text": para_body}
        ]})];
        assert_eq!(
            infer_nonstandard_fam(&para_deleted, None),
            None,
            "deleted: true 항은 제외"
        );
    }

    #[test]
    fn deleg_atoms_detect_any_noun_after_delegation_verb() {
        for (a, want) in [
            ("대통령령으로 정하는 사항", vec!["위임:대통령령"]),
            ("대통령령으로 정하는 금액의 범위에서", vec!["위임:대통령령"]),
            ("대통령령으로 정하는 절차에 따라", vec!["위임:대통령령"]),
            ("총리령으로 정하는 요건", vec!["위임:총리령"]),
            ("행정안전부령으로 정하는 서식", vec!["위임:부령"]),
            ("대통령령에서 정하는 바", vec!["위임:대통령령"]),
            ("대통령령에 정하는 바에 따라", vec!["위임:대통령령"]),
        ] {
            assert_eq!(deleg_atoms(&[a], &[]), want, "위임 원자: {a}");
        }
    }

    #[test]
    fn law_records_collects_delegation_atoms_from_all_fields() {
        let law = ord_law();
        let ctx = law_ctx(&law, None, None).unwrap();
        let rows = vec![
            ob_row(
                2000,
                1,
                "대통령령으로 정하는 사항",
                Some("위원회의 승인"),
                vec![],
                vec![],
                vec![],
            ),
            ob_row(
                2000,
                2,
                "주민",
                None,
                vec!["대통령령으로 정하는 금액의 범위에서"],
                vec![],
                vec![],
            ),
            ob_row(
                2000,
                3,
                "주민",
                None,
                vec!["대통령령으로 정하는 절차에 따라"],
                vec![],
                vec![],
            ),
            ob_row(
                2000,
                4,
                "주민",
                Some("총리령으로 정하는 요건"),
                vec![],
                vec![],
                vec![],
            ),
            ob_row(
                2000,
                5,
                "주민",
                Some("행정안전부령으로 정하는 서식"),
                vec![],
                vec![],
                vec![],
            ),
            ob_row(
                2000,
                6,
                "주민",
                None,
                vec!["대통령령에 정하는 바에 따라"],
                vec![],
                vec![],
            ),
            ob_row(
                2000,
                7,
                "주민",
                None,
                vec![],
                vec!["대통령령으로 정하는 경우"],
                vec![],
            ),
        ];
        let recs = law_records(&law, &rows, &ctx, None).unwrap();
        let want = [
            vec!["위임:대통령령"],
            vec!["위임:대통령령"],
            vec!["위임:대통령령"],
            vec!["위임:총리령"],
            vec!["위임:부령"],
            vec!["위임:대통령령"],
            vec!["위임:대통령령"],
        ];
        assert_eq!(recs.norms.len(), rows.len(), "규범 수");
        for (i, w) in want.iter().enumerate() {
            let got: Vec<&str> = recs.norms[i]["deleg"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            assert_eq!(&got, w, "row {i} deleg");
        }
    }

    fn ord_law() -> Value {
        json!({
            "id": "ORD587",
            "name": "가도 시험 조례",
            "kind": "C0001",
            "org": "가도",
            "articles": [{"code": 2000, "title": "", "text": "", "paras": []}]
        })
    }

    fn ob_row(
        art: i64,
        para: i64,
        subj: &str,
        obj: Option<&str>,
        args: Vec<&str>,
        conds: Vec<&str>,
        refs: Vec<&str>,
    ) -> Value {
        json!({
            "law": "ORD587",
            "art": art,
            "para": para,
            "item": 0,
            "mok": 0,
            "sent": 1,
            "unit": "para",
            "role": "main",
            "ok": true,
            "text": "",
            "refs": refs,
            "readings": 1,
            "ir": [{
                "mod": "OBL",
                "subj": subj,
                "obj": obj,
                "verb": "신고하",
                "conds": conds,
                "excs": [],
                "args": args
            }]
        })
    }

    #[test]
    fn local_basis_rejects_rules_of_non_metro_and_other_municipalities() {
        // #605: 5대 광역 외 일반 도·시·군·구 자치규칙도 상위 법령 근거가 아니다.
        assert!(!local_basis(
            &["「충청남도 사무위임 규칙」 제4조".into()],
            5,
            "경기도 수원시"
        ));
        assert!(!local_basis(
            &["「성남시 공유재산 관리 규칙」 제3조".into()],
            5,
            "경기도 수원시"
        ));
        assert!(!local_basis(
            &["「양평군 공유재산 관리 규칙」 제2조".into()],
            5,
            "경기도 수원시"
        ));
        assert!(!local_basis(
            &["「경기도 사무위임 규칙」 제4조".into()],
            5,
            "경기도 수원시"
        ));
        // 타 지자체 조례 시행규칙도 근거가 아니다(규칙·조례 양쪽).
        assert!(!local_basis(
            &["「성남시 공유재산 관리 조례 시행규칙」 제3조".into()],
            5,
            "경기도 수원시"
        ));
        assert!(!local_basis(
            &["「성남시 공유재산 관리 규칙」 제3조".into()],
            6,
            "경기도 수원시"
        ));

        // 국가 법령의 규칙(부령·헌법기관 규칙)은 제목이 행정구역명처럼 보여도 계속 근거다.
        assert!(local_basis(
            &["「건축법 시행규칙」 제5조".into()],
            5,
            "경기도 수원시"
        ));
        assert!(local_basis(
            &["「부동산등기규칙」 제4조".into()],
            5,
            "경기도 수원시"
        ));
        assert!(local_basis(
            &["「건축물대장의 기재 및 관리 등에 관한 규칙」 제7조".into()],
            5,
            "경기도 수원시"
        ));
        assert!(local_basis(
            &["「도로의 구조·시설 기준에 관한 규칙」 제3조".into()],
            5,
            "경기도 수원시"
        ));
        assert!(local_basis(
            &["「제주특별자치도 설치 및 국제자유도시 조성을 위한 특별법 시행규칙」 제3조".into()],
            5,
            "경기도 수원시"
        ));
    }

    #[test]
    fn non_statutory_name_covers_municipal_rule_titles() {
        // 자치단체명으로 시작하는 `...규칙`은 자치규칙이다.
        assert!(is_non_statutory_name("충청남도 사무위임 규칙"));
        assert!(is_non_statutory_name("성남시 공유재산 관리 규칙"));
        assert!(is_non_statutory_name("성남시공유재산관리규칙"));
        assert!(is_non_statutory_name("양평군 공유재산 관리 규칙"));
        assert!(is_non_statutory_name("부산광역시 행정기구 규칙"));
        assert!(is_non_statutory_name("경기도 수원시 공유재산 관리 규칙"));
        assert!(is_non_statutory_name("서울특별시 건축 조례 시행규칙"));
        // 국가 법령의 규칙과 행정규칙 밖 규칙은 근거가 될 수 있다.
        assert!(!is_non_statutory_name("건축법 시행규칙"));
        assert!(!is_non_statutory_name("부동산등기규칙"));
        assert!(!is_non_statutory_name(
            "건축물대장의 기재 및 관리 등에 관한 규칙"
        ));
        assert!(!is_non_statutory_name("도로의 구조·시설 기준에 관한 규칙"));
        assert!(!is_non_statutory_name("지방자치법"));
    }

    /// #605 재검토: 행정구역 접미어로 끝나지만 행정구역명이 아닌 낱말로 시작하는 국가 부령은
    /// 자치규칙으로 오인하지 않는다(수정 전에는 자치규칙으로 뒤집혔다).
    #[test]
    fn non_statutory_name_keeps_national_rules_that_look_like_place_names() {
        for t in [
            "도시철도운전규칙",
            "도시철도건설규칙",
            "철도건설규칙",
            "도시철도 운전규칙",
            "수도시설 규칙",
        ] {
            assert!(!is_non_statutory_name(t), "{t} 를 자치규칙으로 오인함");
        }
        assert!(local_basis(
            &["「도시철도운전규칙」 제3조".into()],
            5,
            "경기도 수원시"
        ));
        assert!(local_basis(
            &["「철도건설규칙」 제3조".into()],
            5,
            "경기도 수원시"
        ));
        // 붙여 쓴 자치규칙 판정은 그대로다 (2글자 5대 자치구 포함).
        assert!(is_non_statutory_name("성남시공유재산관리규칙"));
        assert!(is_non_statutory_name("충청남도사무위임규칙"));
        assert!(is_non_statutory_name("중구공유재산관리규칙"));
        assert!(is_non_statutory_name("동구 공유재산 관리 규칙"));
        // 2·4글자 비자치 한자어 접두(`해군…`·`반구…`·`교도…`·`도로의구…`·`재판연구…`)는 자치단체명으로 오인하지 않는다.
        assert!(!starts_with_local_gov_name("해군사관학교설치조례"));
        assert!(!starts_with_local_gov_name("반구대암각화보존조례"));
        assert!(!is_non_statutory_name("해군사관학교운영규칙"));
        assert!(!is_non_statutory_name("반구대암각화보존규칙"));
        assert!(!is_non_statutory_name("교도관직무규칙"));
        assert!(!is_non_statutory_name("재판연구원규칙"));
        assert!(!is_non_statutory_name("도로의구조·시설기준에관한규칙"));
        assert!(!is_non_statutory_name("도시군계획시설규칙"));
        assert!(is_non_statutory_name("동대문구공유재산관리규칙"));
        assert!(is_non_statutory_name("남양주시공유재산관리규칙"));
    }

    /// #605 재검토: 자치단체명 뒤에 기관 표지가 붙은 자치규칙도 근거로 인정하지 않는다.
    #[test]
    fn non_statutory_name_covers_org_prefixed_municipal_rules() {
        for t in [
            "경기도교육감 소속 지방공무원 인사규칙",
            "서울특별시교육감 소속 지방공무원 정원 규칙",
            "경기도의회 회의규칙",
            "서울특별시의회 회의 규칙",
            "경기도교육청 공무원 행동 규칙",
        ] {
            assert!(is_non_statutory_name(t), "{t} 를 국가 법령으로 남김");
            assert!(
                !local_basis(&[format!("「{t}」 제3조")], 5, "경기도 수원시"),
                "{t} 를 근거로 인정함"
            );
        }
        // 기관 표지가 붙어도 국가 법령은 그대로 근거다.
        assert!(!is_non_statutory_name("대법원규칙"));
        assert!(!is_non_statutory_name("국회규칙"));
        assert!(!is_non_statutory_name("헌법재판소규칙"));
        assert!(!is_non_statutory_name("중앙선거관리위원회규칙"));
        assert!(!is_non_statutory_name("감사원규칙"));
    }

    /// #605 재검토(비차단): 기초지자체·특별자치시·붙여 쓴 조례 시행규칙 표본을 함께 고정한다.
    #[test]
    fn non_statutory_name_covers_basic_municipalities_and_compact_suffixes() {
        for t in [
            "종로구 공유재산 관리 규칙",
            "세종특별자치시 공유재산 관리 규칙",
            "서울특별시건축조례시행규칙",
            "성남시공유재산관리조례시행규칙",
            "제주특별자치도 공유재산 관리 규칙",
        ] {
            assert!(is_non_statutory_name(t), "{t} 를 국가 법령으로 남김");
        }
        // 국가 법령의 규칙은 계속 근거다.
        for t in [
            "민사소송규칙",
            "부동산등기규칙",
            "건축법 시행규칙",
            "공직선거관리규칙",
        ] {
            assert!(!is_non_statutory_name(t), "{t} 를 자치규칙으로 오인함");
        }
    }

    #[test]
    fn fold_items_preserves_item_paren_excl_and_rel_refs_kept_in_para_refs() {
        // #633: 호의 paren_excl이 접힌 규범 레코드에 전파되고, '같은 영 제3조' 등 상대 법령 인용이 para_refs/art_refs에 수록된다
        let law = json!({"id": "000001", "name": "시험법 시행규칙", "level": 3, "articles": []});
        let res = vec![
            json!({
                "ok": true, "art": 5000, "para": 1, "item": 0, "sent": 0, "role": "main",
                "unit": "para",
                "text": "시장은 같은 영 제3조에 따라 다음 각 호의 자에게 통보하여야 한다.",
                "refs": ["같은 영 제3조"],
                "ir": [{"mod": "OBL", "subj": "시장", "obj": "다음 각 호의 자", "verb": "통보하다", "conds": [], "args": []}],
                "readings": 1
            }),
            json!({
                "ok": true, "art": 5000, "para": 1, "item": 1000, "sent": 0, "role": "main",
                "unit": "item",
                "text": "신고인(⟦R0⟧에 해당하는 자는 제외한다)",
                "refs": ["제2조"],
                "paren_excl": ["⟦R0⟧에 해당하는 자는 제외한다"],
                "ir": [{"mod": "ITEM", "np": "신고인"}],
                "readings": 1
            }),
        ];
        let ctx = Ctx {
            fam: "시험법".into(),
            level: 3,
            skip_arts: HashSet::new(),
            chain: None,
            expired: vec![],
            doc: "law".into(),
            case_atom: None,
            fams: None,
            ord_deleg: None,
        };
        let recs = law_records(&law, &res, &ctx, None).unwrap();
        let folded = recs
            .norms
            .iter()
            .find(|n| n.get("item") == Some(&json!(1000)))
            .expect("접힌 호 레코드 필요");
        let pr = folded
            .get("para_refs")
            .and_then(|v| v.as_array())
            .expect("para_refs 필요");
        assert!(
            pr.iter().any(|v| v == &json!("같은 영 제3조")),
            "상대 법령 인용 누락: {pr:?}"
        );
        let ex = folded
            .get("excs")
            .and_then(|v| v.as_array())
            .expect("excs 필요");
        assert!(
            ex.iter()
                .any(|v| v.as_str().is_some_and(|s| s.contains("제2조"))),
            "호 paren_excl 전파 누락: {ex:?}"
        );
    }
    #[test]
    fn issue_640_def_scope_isolation_and_inline_scope() {
        let law = json!({
            "id": "L1",
            "name": "전력망법",
            "kind": "법률",
            "org": ""
        });
        let ctx = Ctx {
            fam: "전력망".into(),
            level: 1,
            skip_arts: HashSet::new(),
            chain: None,
            expired: vec![],
            doc: String::new(),
            case_atom: None,
            fams: None,
            ord_deleg: None,
        };
        let res0 = vec![
            // 제2조 ①항: "이 항에서 사용하는 용어의 뜻은 다음과 같다."
            json!({
                "ok": true, "art": 2000, "para": 1, "item": 0, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "para",
                "text": "이 항에서 사용하는 용어의 뜻은 다음과 같다.",
                "refs": [], "ir": [{"mod": "ENUM"}]
            }),
            // 제2조 ①항 1호: "전용구역" (①항의 "항" 범위를 상속해야 함)
            json!({
                "ok": true, "art": 2000, "para": 1, "item": 1000, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "item",
                "text": "\"전용구역\"이란 제1항의 관할 구역을 말한다.",
                "refs": ["제1항"],
                "ir": [{"mod": "DEF", "term": "전용구역", "body": "⟦R0⟧의 관할 구역"}]
            }),
            // 제2조 ①항 2호: 다문장 호 정의 "단서시설" (①항의 "항" 범위를 상속해야 함)
            json!({
                "ok": true, "art": 2000, "para": 1, "item": 2000, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "item",
                "text": "\"단서시설\"이란 토지에 정착하는 영구 구조물을 말한다. 다만, 임시천막은 제외한다.",
                "refs": [],
                "ir": [{"mod": "DEF", "term": "단서시설", "body": "토지에 정착하는 영구 구조물"}]
            }),
            // 제2조 ②항: 인라인 "이 법에서" + 따옴표 정의 (①항의 "항" 범위가 누수되면 안 됨)
            json!({
                "ok": true, "art": 2000, "para": 2, "item": 0, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "para",
                "text": "이 법에서 \"전역용어\"란 국가 전력망 설비를 말한다.",
                "refs": [],
                "ir": [{"mod": "DEF", "term": "전역용어", "body": "국가 전력망 설비"}]
            }),
            // 제2조 ③항: 인라인 "이 법에서" + 무인용어 정의
            json!({
                "ok": true, "art": 2000, "para": 3, "item": 0, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "para",
                "text": "이 법에서 무인용어란 지역 배전망 설비를 말한다.",
                "refs": [],
                "ir": [{"mod": "DEF", "term": "무인용어", "body": "지역 배전망 설비"}]
            }),
            // 제2조 ④항: 본문 안에 "이 항에서"가 있으나 선두 범위 접두어가 아님 → 전역("법") 유지
            json!({
                "ok": true, "art": 2000, "para": 4, "item": 0, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "para",
                "text": "\"본문인용\"이란 이 항에서 규정하는 설비를 말한다.",
                "refs": [],
                "ir": [{"mod": "DEF", "term": "본문인용", "body": "이 항에서 규정하는 설비"}]
            }),
            // 제3조 ①항: 조 범위("이 조에서") 선언 + ②항에서 인라인 "이 법에서"로 상쇄
            json!({
                "ok": true, "art": 3000, "para": 1, "item": 0, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "para",
                "text": "이 조에서 사용하는 용어의 뜻은 다음과 같다.",
                "refs": [], "ir": [{"mod": "ENUM"}]
            }),
            json!({
                "ok": true, "art": 3000, "para": 1, "item": 1000, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "item",
                "text": "\"조전용\"이란 제3조의 시설을 말한다.",
                "refs": ["제3조"],
                "ir": [{"mod": "DEF", "term": "조전용", "body": "⟦R0⟧의 시설"}]
            }),
            json!({
                "ok": true, "art": 3000, "para": 2, "item": 0, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "para",
                "text": "이 법에서 \"전역상쇄\"란 전국 설비를 말한다.",
                "refs": [],
                "ir": [{"mod": "DEF", "term": "전역상쇄", "body": "전국 설비"}]
            }),
        ];

        let recs = law_records(&law, &res0, &ctx, None).expect("law_records");
        let by_term: HashMap<String, (&str, &str)> = recs
            .defs
            .iter()
            .map(|d| {
                (
                    d["term"].as_str().unwrap().to_string(),
                    (
                        d["scope"].as_str().unwrap(),
                        d["scope_key"].as_str().unwrap(),
                    ),
                )
            })
            .collect();

        assert_eq!(
            by_term.get("전용구역"),
            Some(&("항", "L1:2000:1")),
            "defs: {:?}",
            recs.defs
        );
        assert_eq!(
            by_term.get("단서시설"),
            Some(&("항", "L1:2000:1")),
            "defs: {:?}",
            recs.defs
        );
        assert_eq!(
            by_term.get("전역용어"),
            Some(&("법", "")),
            "defs: {:?}",
            recs.defs
        );
        assert_eq!(
            by_term.get("무인용어"),
            Some(&("법", "")),
            "defs: {:?}",
            recs.defs
        );
        assert_eq!(
            by_term.get("본문인용"),
            Some(&("법", "")),
            "defs: {:?}",
            recs.defs
        );
        assert_eq!(
            by_term.get("조전용"),
            Some(&("조", "L1:3000:0")),
            "defs: {:?}",
            recs.defs
        );
        assert_eq!(
            by_term.get("전역상쇄"),
            Some(&("법", "")),
            "defs: {:?}",
            recs.defs
        );
    }

    #[test]
    fn autonomous_law_marker_on_def_and_dl_records_only() {
        // 표지 판정 기준: 자치법규 종류 코드·조례 표지가 있을 때만 참이고, 위계 수치만으로는 참이 아니다.
        assert!(is_autonomous_law("C0001", ""));
        assert!(is_autonomous_law("C0002", ""));
        assert!(is_autonomous_law("조례", "시험 조례"));
        assert!(is_autonomous_law("고시", "어떤 조례"));
        assert!(!is_autonomous_law("지침", "운영지침"));
        assert!(!is_autonomous_law("학칙", "학위수여규정"));
        // 행정규칙에도 level 6 은 있다: 종류·이름에 자치법규 표지가 없으면 거짓이다.
        assert!(!is_autonomous_law("규칙", "국립대학교 규칙"));

        let def_row = json!({
            "ok": true, "art": 2000, "para": 1, "item": 0, "mok": 0,
            "sent": 0, "clause": 0, "role": "main", "unit": "para",
            "text": "\"건축물\"이란 주거용 외의 용도로 쓰이는 공작물을 말한다.",
            "refs": [],
            "ir": [{"mod": "DEF", "term": "건축물", "body": "주거용 외의 용도로 쓰이는 공작물"}]
        });
        let dl_row = json!({
            "ok": true, "art": 3000, "para": 1, "item": 0, "mok": 0,
            "sent": 0, "clause": 0, "role": "main", "unit": "para",
            "text": "신청인은 신청일 10일 전까지 통보해야 한다.",
            "refs": [], "ir": []
        });
        let res0 = vec![def_row, dl_row];

        // 자치법규(조례): kind C0001·org 지자체 → fam `고성군건축조례@경상남도 고성군`, def·dl 에 ordinance: true.
        let ordin = json!({
            "id": "ORD001",
            "name": "고성군 건축 조례",
            "kind": "C0001",
            "org": "경상남도 고성군",
            "articles": []
        });
        let octx = law_ctx(&ordin, None, None).unwrap();
        assert_eq!(octx.level, 5);
        assert_eq!(octx.fam, "고성군건축조례@경상남도 고성군");
        let orecs = law_records(&ordin, &res0, &octx, None).unwrap();
        assert_eq!(orecs.defs.len(), 1, "defs: {:?}", orecs.defs);
        assert_eq!(orecs.defs[0]["ordinance"], true, "defs: {:?}", orecs.defs);
        assert_eq!(orecs.dls.len(), 1, "dls: {:?}", orecs.dls);
        assert_eq!(orecs.dls[0]["ordinance"], true, "dls: {:?}", orecs.dls);

        // 행정규칙(level 6 이어도): 부모법률 fam@부처, 자치법규가 아니므로 표지 없음.
        let adm = json!({
            "id": "ADM001",
            "name": "부패방지 및 국민권익위원회의 설치와 운영에 관한 법률 운영지침",
            "kind": "규칙",
            "level": 6,
            "org": "재외동포청",
            "fam": "부패방지및국민권익위원회의설치와운영에관한법률",
            "articles": []
        });
        let actx = law_ctx(&adm, None, None).unwrap();
        assert_eq!(
            actx.fam,
            "부패방지및국민권익위원회의설치와운영에관한법률@재외동포청"
        );
        let arecs = law_records(&adm, &res0, &actx, None).unwrap();
        assert_eq!(arecs.defs.len(), 1, "defs: {:?}", arecs.defs);
        assert!(
            arecs.defs[0].get("ordinance").is_none(),
            "행정규칙 def 에 표지가 붙으면 안 된다: {:?}",
            arecs.defs
        );
        assert_eq!(arecs.dls.len(), 1, "dls: {:?}", arecs.dls);
        assert!(
            arecs.dls[0].get("ordinance").is_none(),
            "행정규칙 dl 에 표지가 붙으면 안 된다: {:?}",
            arecs.dls
        );

        // 학교 규정: org 가 학교명이고 자치법규가 아니므로 표지 없음.
        let school = json!({
            "id": "SCH001",
            "name": "학위수여규정",
            "kind": "학칙",
            "org": "서울대학교",
            "articles": []
        });
        let sctx = law_ctx(&school, None, None).unwrap();
        assert_eq!(sctx.fam, "학위수여규정@서울대학교");
        let srecs = law_records(&school, &res0, &sctx, None).unwrap();
        assert!(srecs.defs[0].get("ordinance").is_none(), "{:?}", srecs.defs);
        assert!(srecs.dls[0].get("ordinance").is_none(), "{:?}", srecs.dls);
    }

    #[test]
    fn fams_fanout_covers_qty_def_dl_rows_20() {
        // #20/#841: 규범 행만 fams 로 복제되고 수량·정의·기한 행은 문서 fam 하나로
        // 나가면 같은 문서의 충돌 그룹이 갈린다. 네 행 종류 모두 가족별로 복제돼야 한다.
        let rows = vec![
            json!({
                "ok": true, "art": 2000, "para": 1, "item": 0, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "para",
                "text": "\"공유재산\"이란 지방자치단체가 소유하는 재산을 말한다.",
                "refs": [], "ir": [{"mod": "DEF", "term": "공유재산", "body": "지방자치단체가 소유하는 재산"}]
            }),
            json!({
                "ok": true, "art": 3000, "para": 1, "item": 0, "mok": 0,
                "sent": 1, "clause": 0, "role": "main", "unit": "para",
                "text": "위원은 30일 이내에 1억원을 지급하여야 한다.",
                "refs": [], "readings": 1,
                "ir": [{"mod": "OBL", "subj": "위원", "act": "지급", "obj": "1억원",
                        "args": ["30일 이내에"], "conds": [], "excs": []}]
            }),
            json!({
                "ok": true, "art": 4000, "para": 1, "item": 0, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "para",
                "text": "신청인은 신청일 10일 전까지 통보해야 한다.",
                "refs": [], "ir": []
            }),
        ];
        let fams_of = |rows: &[Value]| -> Vec<String> {
            let mut v: Vec<String> = rows
                .iter()
                .map(|r| r["fam"].as_str().unwrap_or("<none>").to_string())
                .collect();
            v.sort();
            v
        };
        // 양성: 중복·빈 fams 원소(공백만 있는 "  " 포함)는 한 번만, 빈 값은 버린다 (이중 계수 금지 INV-02).
        let law = json!({
            "id": "TERM99", "name": "용어 문서", "kind": "용어", "org": "",
            "doc": "lstrm", "level": 9,
            "fams": ["갑법", "을법", "갑법", "", "  "],
            "articles": []
        });
        let ctx = law_ctx(&law, None, None).unwrap();
        assert_eq!(
            ctx.fams.as_deref(),
            Some(&["갑법".to_string(), "을법".to_string()][..]),
            "공백만 있는 fams 원소는 버려야 한다: {:?}",
            ctx.fams
        );
        let recs = law_records(&law, &rows, &ctx, None).unwrap();
        assert_eq!(
            fams_of(&recs.norms),
            ["갑법", "을법"],
            "norms: {:?}",
            recs.norms
        );
        assert_eq!(
            fams_of(&recs.defs),
            ["갑법", "을법"],
            "defs: {:?}",
            recs.defs
        );
        assert!(!recs.qtys.is_empty(), "qtys: {:?}", recs.qtys);
        assert_eq!(recs.qtys.len() % 2, 0, "qtys: {:?}", recs.qtys);
        let mut qf = fams_of(&recs.qtys);
        qf.dedup();
        assert_eq!(qf, ["갑법", "을법"], "qtys: {:?}", recs.qtys);
        assert!(!recs.dls.is_empty(), "dls: {:?}", recs.dls);
        assert_eq!(recs.dls.len() % 2, 0, "dls: {:?}", recs.dls);
        let mut df = fams_of(&recs.dls);
        df.dedup();
        assert_eq!(df, ["갑법", "을법"], "dls: {:?}", recs.dls);
        // 음성: fams 가 없으면 종전대로 문서 fam 한 행만 나간다.
        let plain = json!({
            "id": "TERM98", "name": "용어 문서", "kind": "용어", "org": "",
            "doc": "lstrm", "level": 9, "articles": []
        });
        let pctx = law_ctx(&plain, None, None).unwrap();
        let precs = law_records(&plain, &rows, &pctx, None).unwrap();
        assert_eq!(
            fams_of(&precs.norms),
            ["TERM98"],
            "norms: {:?}",
            precs.norms
        );
        assert_eq!(fams_of(&precs.defs), ["TERM98"], "defs: {:?}", precs.defs);
        assert!(
            precs.qtys.iter().all(|r| r["fam"] == "TERM98"),
            "qtys: {:?}",
            precs.qtys
        );
        assert!(
            precs.dls.iter().all(|r| r["fam"] == "TERM98"),
            "dls: {:?}",
            precs.dls
        );
        assert_eq!(recs.norms.len(), precs.norms.len() * 2, "norm 팬아웃 배수");
        assert_eq!(recs.defs.len(), precs.defs.len() * 2, "def 팬아웃 배수");
        assert_eq!(recs.qtys.len(), precs.qtys.len() * 2, "qty 팬아웃 배수");
        assert_eq!(recs.dls.len(), precs.dls.len() * 2, "dl 팬아웃 배수");
        // 주문 절(`art == 100_000_000`)은 네 행 종류 모두 팬아웃하지 않고 문서 fam 한 벌만 낸다.
        // 같은 행을 일반 art(2000/3000/4000)로 넣은 위 양성 대조와 짝을 이룬다 (INV-10).
        let sentinel_rows: Vec<Value> = rows
            .iter()
            .map(|r| {
                let mut r = r.clone();
                r["art"] = json!(100_000_000);
                r
            })
            .collect();
        let srecs = law_records(&law, &sentinel_rows, &ctx, None).unwrap();
        let sprecs = law_records(&plain, &sentinel_rows, &pctx, None).unwrap();
        for (kind, fanned, single) in [
            ("norms", &srecs.norms, &sprecs.norms),
            ("defs", &srecs.defs, &sprecs.defs),
            ("qtys", &srecs.qtys, &sprecs.qtys),
            ("dls", &srecs.dls, &sprecs.dls),
        ] {
            assert!(
                !fanned.is_empty(),
                "art=100_000_000 {kind} 가 비면 공허하다 (INV-03)"
            );
            assert!(
                !single.is_empty(),
                "art=100_000_000 {kind} 대조 행이 비면 공허하다 (INV-03)"
            );
            assert_eq!(
                fanned.len(),
                single.len(),
                "art=100_000_000 {kind} 는 팬아웃하면 안 된다: {:?}",
                fanned
            );
            assert!(
                fanned.iter().all(|r| r["fam"] == "TERM99"),
                "art=100_000_000 {kind} 는 문서 fam 이어야 한다: {:?}",
                fanned
            );
            assert!(
                single.iter().all(|r| r["fam"] == "TERM98"),
                "art=100_000_000 {kind} 대조: {:?}",
                single
            );
        }
    }

    #[test]
    fn fams_trims_surrounding_whitespace_dedupes_shards_and_rejects_broken_at_20() {
        // #20 합당 nb-1: 앞뒤 공백이 붙은 fams 원소(" 갑법 ", "\t을법\n")가 trim 없이
        // 통과하면 중복 제거를 우회해 서로 다른 샤드(예: def 샤드 1 vs 47)로 이중 팬아웃된다 (INV-02).
        let law = json!({
            "id": "TERM_TRIM", "name": "용어 문서", "kind": "용어", "org": "",
            "doc": "lstrm", "level": 9,
            "fams": ["갑법", " 갑법 ", "\t을법\n", "을법", "갑법 @ 기관 ", "갑법@기관", "", "   "],
            "articles": [], "sha256": "deadbeef"
        });
        let ctx = law_ctx(&law, None, None).unwrap();
        assert_eq!(
            ctx.fams.as_deref(),
            Some(
                &[
                    "갑법".to_string(),
                    "을법".to_string(),
                    "갑법@기관".to_string()
                ][..]
            ),
            "앞뒤 공백 및 @ 주변 공백을 정규화한 뒤 중복 제거해야 한다"
        );
        let pre = PrecomputedLawCtx::from_law(&law).unwrap();
        assert_eq!(
            pre.eval_ctx_sig(None, None),
            crate::recpkl::ctx_sig(&law, None, None).unwrap(),
            "PrecomputedLawCtx::eval_ctx_sig 와 recpkl::ctx_sig 가 정규화된 fams 서명에서 일치해야 한다"
        );

        // 단일 가족("갑법" + " 갑법 ") 입력 시 모든 행 종류가 1벌만 생성되고 단일 샤드로만 모인다.
        let dup_padded = json!({
            "id": "TERM_PAD", "name": "용어 문서", "kind": "용어", "org": "",
            "doc": "lstrm", "level": 9,
            "fams": ["갑법", " 갑법 ", "\t갑법 "],
            "articles": []
        });
        let rows = vec![
            json!({
                "ok": true, "art": 2000, "para": 1, "item": 0, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "para",
                "text": "\"공유재산\"이란 지방자치단체가 소유하는 재산을 말한다.",
                "refs": [], "ir": [{"mod": "DEF", "term": "공유재산", "body": "지방자치단체가 소유하는 재산"}]
            }),
            json!({
                "ok": true, "art": 3000, "para": 1, "item": 0, "mok": 0,
                "sent": 1, "clause": 0, "role": "main", "unit": "para",
                "text": "위원은 30일 이내에 1억원을 지급하여야 한다.",
                "refs": [], "readings": 1,
                "ir": [{"mod": "OBL", "subj": "위원", "act": "지급", "obj": "1억원",
                        "args": ["30일 이내에"], "conds": [], "excs": []}]
            }),
            json!({
                "ok": true, "art": 4000, "para": 1, "item": 0, "mok": 0,
                "sent": 0, "clause": 0, "role": "main", "unit": "para",
                "text": "신청인은 신청일 10일 전까지 통보해야 한다.",
                "refs": [], "ir": []
            }),
        ];
        let dctx = law_ctx(&dup_padded, None, None).unwrap();
        let drecs = law_records(&dup_padded, &rows, &dctx, None).unwrap();
        assert_eq!(drecs.norms.len(), 1);
        assert_eq!(drecs.defs.len(), 1);
        assert_eq!(drecs.dls.len(), 1);
        assert_eq!(drecs.qtys.len(), 2);
        let shards = crate::shard_lines(&drecs).unwrap();
        let def_shards: Vec<u32> = shards
            .iter()
            .filter(|x| x.0 == "def")
            .map(|x| x.1)
            .collect();
        assert_eq!(
            def_shards.len(),
            1,
            "공백 변형이 별도 샤드로 갈리면 안 된다: {:?}",
            def_shards
        );

        // 음성 대조: 빈 base("@서울특별시") 또는 빈 기관 접미("임기시험법@  ")는 하류 fam_shard_base 패닉 대신 Err 를 돌려준다.
        for bad in [
            "@서울특별시",
            " @서울특별시 ",
            "임기시험법@",
            "임기시험법@   ",
            "@",
        ] {
            let bad_law = json!({
                "id": "TERM_BAD", "name": "용어 문서", "kind": "용어", "org": "",
                "doc": "lstrm", "level": 9,
                "fams": [bad],
                "articles": []
            });
            assert!(
                law_ctx(&bad_law, None, None).is_err(),
                "비정규 fam 거부 실패: {bad:?}"
            );
            assert!(
                PrecomputedLawCtx::from_law(&bad_law).is_err(),
                "PrecomputedLawCtx 비정규 fam 거부 실패: {bad:?}"
            );
        }
    }

    #[test]
    fn plain_rule_kind_is_autonomous_only_for_local_gov_title_m1() {
        // 자치법규종류 실측값은 `조례`·`규칙` 두 가지다(법제처 자치법규 API). 종류 `규칙`(자치규칙)은
        // 제목이 지자체명으로 시작하는 자치법규 모양일 때만 자치법규로 본다 (INV-10 양성).
        assert!(is_autonomous_law("규칙", "성남시 공유재산 관리 규칙"));
        assert!(is_autonomous_law("규칙", "서울특별시 조례 시행규칙"));
        assert!(is_autonomous_law(
            "규칙",
            "경기도교육청 소속 공무원 징계 규칙"
        ));
        assert!(is_autonomous_law("규칙", "성남시공유재산관리규칙"));
        // 같은 종류 `규칙` 이라도 지자체명으로 시작하지 않는 일반 규칙은 자치법규가 아니다 (INV-10 음성).
        assert!(!is_autonomous_law("규칙", "국립대학교 규칙"));
        assert!(!is_autonomous_law(
            "규칙",
            "도로의 구조·시설 기준에 관한 규칙"
        ));
        assert!(!is_autonomous_law(
            "규칙",
            "부패방지 및 국민권익위원회의 설치와 운영에 관한 법률 운영지침"
        ));

        let def_row = json!({
            "ok": true, "art": 2000, "para": 1, "item": 0, "mok": 0,
            "sent": 0, "clause": 0, "role": "main", "unit": "para",
            "text": "\"공유재산\"이란 지방자치단체가 소유하는 재산을 말한다.",
            "refs": [], "ir": [{"mod": "DEF", "term": "공유재산", "body": "지방자치단체가 소유하는 재산"}]
        });
        let dl_row = json!({
            "ok": true, "art": 3000, "para": 1, "item": 0, "mok": 0,
            "sent": 0, "clause": 0, "role": "main", "unit": "para",
            "text": "신청인은 신청일 10일 전까지 통보해야 한다.",
            "refs": [], "ir": []
        });
        let res0 = vec![def_row, dl_row];

        // 양성: 자치규칙(종류 `규칙` + 지자체명 제목) → def·dl 레코드에 ordinance: true 표지.
        let sigun = json!({
            "id": "SIGC2",
            "name": "성남시 공유재산 관리 규칙",
            "kind": "규칙",
            "org": "경기도 성남시",
            "articles": []
        });
        let sctx = law_ctx(&sigun, None, None).unwrap();
        assert_eq!(sctx.level, 6);
        assert_eq!(sctx.fam, "성남시공유재산관리규칙@경기도 성남시");
        let srecs = law_records(&sigun, &res0, &sctx, None).unwrap();
        assert_eq!(srecs.defs.len(), 1, "defs: {:?}", srecs.defs);
        assert_eq!(srecs.defs[0]["ordinance"], true, "defs: {:?}", srecs.defs);
        assert_eq!(srecs.dls.len(), 1, "dls: {:?}", srecs.dls);
        assert_eq!(srecs.dls[0]["ordinance"], true, "dls: {:?}", srecs.dls);

        // 음성: 같은 종류 `규칙` 이지만 지자체명 제목이 아닌 일반 규칙 → 표지 없음(격리 유지).
        let univ = json!({
            "id": "UNIVC2",
            "name": "국립대학교 규칙",
            "kind": "규칙",
            "level": 6,
            "org": "국립대학교",
            "articles": []
        });
        let uctx = law_ctx(&univ, None, None).unwrap();
        assert_eq!(uctx.fam, "국립대학교규칙@국립대학교");
        let urecs = law_records(&univ, &res0, &uctx, None).unwrap();
        assert!(
            urecs.defs[0].get("ordinance").is_none(),
            "일반 규칙 def 에 표지가 붙으면 안 된다: {:?}",
            urecs.defs
        );
        assert!(
            urecs.dls[0].get("ordinance").is_none(),
            "일반 규칙 dl 에 표지가 붙으면 안 된다: {:?}",
            urecs.dls
        );
    }

    #[test]
    fn ordinance_parent_fam_attachment_from_chain_m1() {
        // verify#3 M1 후속: 자치법규(조례·자치규칙)의 fam 은 자기 이름 그대로여서
        // fam 격리 해제(#88/#92)만으로는 국가법령 가족에 닿지 못한다. 인용 사슬
        // (`--chains`)의 모법을 가족 열쇠로 접어 `모법fam@지자체명` 으로 붙인다.
        let ord = json!({
            "id": "ORD_M1",
            "name": "서울특별시 임기시험 조례",
            "kind": "조례",
            "org": "서울특별시",
            "articles": [{"code": 3000, "title": "", "text": "", "paras": []}]
        });
        let mut chains = serde_json::Map::new();
        chains.insert(
            "ORD_M1".into(),
            json!(["임기시험법", "서울특별시 임기시험 조례"]),
        );
        // 양성: 사슬의 모법 가족에 지자체 접미가 붙는다.
        let ctx = law_ctx(&ord, Some(&chains), None).unwrap();
        assert_eq!(
            ctx.fam, "임기시험법@서울특별시",
            "모법 fam 부착: {}",
            ctx.fam
        );
        // 양성(중간 시행령·헌법 건너뜀): 가족 열쇠가 같은 모법 가족으로 접힌다.
        let mut mid = serde_json::Map::new();
        mid.insert(
            "ORD_M1".into(),
            json!([
                "대한민국헌법",
                "임기시험법",
                "임기시험법 시행령",
                "서울특별시 임기시험 조례"
            ]),
        );
        assert_eq!(
            law_ctx(&ord, Some(&mid), None).unwrap().fam,
            "임기시험법@서울특별시"
        );
        // INV-10 음성: 사슬이 없으면 종전 자기 법령군 이름을 유지한다.
        assert_eq!(
            law_ctx(&ord, None, None).unwrap().fam,
            "서울특별시임기시험조례@서울특별시"
        );
        // INV-10 음성: 명시 fam 은 사슬보다 우선한다.
        let mut explicit = ord.clone();
        explicit["fam"] = json!("지정법");
        assert_eq!(
            law_ctx(&explicit, Some(&chains), None).unwrap().fam,
            "지정법@서울특별시"
        );
        // INV-10 음성: 지자체 기관이 없는 조례는 부착하지 않는다(기관 접미 격리 보호).
        let mut no_org = ord.clone();
        no_org.as_object_mut().unwrap().remove("org");
        assert_eq!(
            law_ctx(&no_org, Some(&chains), None).unwrap().fam,
            "서울특별시임기시험조례"
        );
        // INV-10 음성: 자치법규가 아닌 level 6 국가기관 규칙은 부착하지 않는다.
        let national_rule = json!({
            "id": "ORD_M1",
            "name": "해군사관학교운영규칙",
            "kind": "규칙",
            "level": 6,
            "org": "국방부",
            "articles": []
        });
        assert_eq!(
            law_ctx(&national_rule, Some(&chains), None).unwrap().fam,
            "해군사관학교운영규칙@국방부"
        );
        // 양성(다중 조상 root 선택 핀, #253 validNB-2): 자기 직전 원소(pre-self)가 아니라
        // 헌법을 건너뛴 첫 비헌법 최상위 조상(root)의 법령군 열쇠를 취한다.
        let mut multi_anc = serde_json::Map::new();
        multi_anc.insert(
            "ORD_M1".into(),
            json!(["다른시험법", "임기시험법", "서울특별시 임기시험 조례"]),
        );
        assert_eq!(
            law_ctx(&ord, Some(&multi_anc), None).unwrap().fam,
            "다른시험법@서울특별시",
            "다중 조상 사슬에서는 pre-self 가 아닌 첫 비헌법 최상위 조상 가족을 선택한다"
        );
        let mut const_multi_anc = serde_json::Map::new();
        const_multi_anc.insert(
            "ORD_M1".into(),
            json!([
                "대한민국헌법",
                "다른시험법",
                "임기시험법",
                "임기시험법 시행령",
                "서울특별시 임기시험 조례"
            ]),
        );
        assert_eq!(
            law_ctx(&ord, Some(&const_multi_anc), None).unwrap().fam,
            "다른시험법@서울특별시"
        );

        // INV-10 양성/음성 대조(#253 validNB-1): 제1조 본문이 모법(`「임기시험법」`)을 위임·약칭 인용하더라도,
        // 비정형 하위법령(level 2..=4)은 본문 추론 폴백이 작동하지만 자치법규는 `arts_inferred_fam = None` 으로
        // 본문 인용 추론을 금지하고 사슬이 없을 때 자기 법령군 이름을 유지해야 한다.
        let parent_quote_arts = json!([{
            "code": 1000,
            "title": "제1조(목적)",
            "text": "이 규정은 「임기시험법」(이하 \"법\"이라 한다) 제10조에서 위임된 사항을 규정한다.",
            "paras": []
        }]);
        let subord_citing = json!({
            "id": "SUB_M1",
            "name": "임기시험운영규정",
            "kind": "대통령령",
            "articles": parent_quote_arts
        });
        assert_eq!(law_ctx(&subord_citing, None, None).unwrap().level, 2);
        assert_eq!(
            law_ctx(&subord_citing, None, None).unwrap().fam,
            "임기시험법",
            "비정형 하위법령(level 2(대통령령)) 양성 대조: 동일 제1조 본문에서 모법 추론 성립"
        );
        match PrecomputedLawCtx::from_law(&subord_citing).unwrap() {
            PrecomputedLawCtx::Statute {
                needs_nonstandard_infer,
                arts_inferred_fam,
                ..
            } => {
                assert!(needs_nonstandard_infer);
                assert_eq!(arts_inferred_fam.as_deref(), Some("임기시험법"));
            }
            other => panic!("Statute 기대: {other:?}"),
        }

        let ord_citing = json!({
            "id": "ORD_M1",
            "name": "서울특별시 임기시험 조례",
            "kind": "조례",
            "org": "서울특별시",
            "articles": [
                {
                    "code": 1000,
                    "title": "제1조(목적)",
                    "text": "이 조례는 「임기시험법」(이하 \"법\"이라 한다) 제10조에서 위임된 사항을 규정한다.",
                    "paras": []
                },
                {"code": 3000, "title": "", "text": "", "paras": []}
            ]
        });
        assert_eq!(
            law_ctx(&ord_citing, None, None).unwrap().fam,
            "서울특별시임기시험조례@서울특별시",
            "사슬 없는 조례는 제1조가 모법을 인용해도 자기 법령군 이름을 유지한다"
        );
        assert_eq!(
            law_ctx(&ord_citing, Some(&chains), None).unwrap().fam,
            "임기시험법@서울특별시"
        );
        let pre_citing = PrecomputedLawCtx::from_law(&ord_citing).unwrap();
        match &pre_citing {
            PrecomputedLawCtx::Statute {
                needs_nonstandard_infer,
                arts_inferred_fam,
                ..
            } => {
                assert!(
                    *needs_nonstandard_infer,
                    "조례 후보는 사슬 추론 경로가 켜져 있어야 한다"
                );
                assert_eq!(
                    *arts_inferred_fam, None,
                    "자치법규는 본문 인용 추론 폴백 금지(arts_inferred_fam = None)"
                );
            }
            other => panic!("Statute 기대: {other:?}"),
        }

        // 캐시 서명 대조: PrecomputedLawCtx::eval_ctx_sig 와 recpkl::ctx_sig 가
        // 본문 모법 인용 조례·다중 조상 사슬·사슬 유무 모두에서 바이트 동치여야 한다.
        let pre = PrecomputedLawCtx::from_law(&ord).unwrap();
        for (doc, pre_ctx) in [(&ord, &pre), (&ord_citing, &pre_citing)] {
            for ch in [
                None,
                Some(&chains),
                Some(&multi_anc),
                Some(&const_multi_anc),
            ] {
                assert_eq!(
                    pre_ctx.eval_ctx_sig(ch, None),
                    crate::recpkl::ctx_sig(doc, ch, None).unwrap(),
                    "조례 모법 부착 ctx 서명 대조 (chain={})",
                    ch.is_some()
                );
            }
        }
    }
}
