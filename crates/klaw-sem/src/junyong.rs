//! `ksemcheck.propagate_junyong(laws, junyong, out, chains)`.
//!
//! 하는 일(파이썬과 같음):
//! - 치환쌍(`subs`)이 있는 준용 간선마다 피준용 조(항)의 sem 줄(`OUT/sem/<dst>.jsonl`, 디스크에서 읽음)을 골라
//!   글을 바꾸고, 호출 법령의 `law_records(...)[0]`(규범)을 만들어 `idx`(10,000,001 부터)·`junyong_from` 을 붙여
//!   `OUT/shards/norm-NN.jsonl` 끝에 덧붙인다.
//! - 실제로 일어난 치환을 `OUT/junyong_audit.jsonl` 에 쓴다(하나도 없으면 기존 잔류 파일을 지운다).
//! - 옮긴 규범 수를 돌려준다.
//!
//! 파이썬은 피준용 법령의 sem 줄 전체를 dict 에 들고 있지만, 이 판은 간선이 쓰는 조의 `ok` 인 조·항 줄만 든다.

use crate::pyjson::{self, Style};
use klaw_rec::rec::{law_ctx, law_records, KnpTable};
use klaw_rec::util::{truthy, R};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

const JUNYONG_SRC_HASH: &str = env!("KLAW_JUNYONG_SRC_HASH");
pub const JUNYONG_CODE_HASH: &str = JUNYONG_SRC_HASH;
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 순환 판정 노드: 법령 id · 조 · 항 · 호. 조 단위로 묶으면 같은 조의 다른 항을 준용하는 간선도
/// 제 고리로 보고 버려진다 (#760).
type Node = (String, i64, i64, i64);

fn node_of(law: &str, art: i64, para: i64, item: i64) -> Node {
    (law.to_string(), art, para, item)
}

/// 간선에서 버린 간선 보고 (#760)
#[derive(Debug, Default)]
pub struct EdgeReport {
    /// 치환쌍이 없거나 dst 가 빈 줄
    pub no_subs: usize,
    /// src·dst 가 대상 법령 집합에 없는 간선
    pub outside: usize,
    /// 순환(제 고리)으로 버린 간선
    pub cyclic: usize,
}

impl EdgeReport {
    pub fn dropped(&self) -> usize {
        self.no_subs + self.outside + self.cyclic
    }
    pub fn warn(&self) {
        if self.dropped() > 0 {
            eprintln!(
                "klaw-sem: 준용 간선 {}개를 건너뛰었습니다(치환쌍 없음 {}, 대상 밖 {}, 순환 {})",
                self.dropped(),
                self.no_subs,
                self.outside,
                self.cyclic
            );
        }
    }
}

fn gs(j: &Value, k: &str) -> R<String> {
    match j.get(k) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(v) => Err(format!("TypeError: junyong {k} = {v}")),
        None => Err(format!("KeyError: '{k}'")),
    }
}

fn gi(j: &Value, k: &str) -> R<i64> {
    j.get(k)
        .and_then(|v| v.as_i64())
        .ok_or_else(|| format!("KeyError: '{k}'"))
}

/// Tarjan(반복형). 노드 → 순환 성분 번호(크기 2 이상이거나 제 고리가 있을 때만)
fn cyclic_comp(g: &HashMap<Node, BTreeSet<Node>>) -> HashMap<Node, usize> {
    let mut nodes: Vec<&Node> = g.keys().collect();
    nodes.extend(g.values().flatten());
    let mut index: HashMap<&Node, usize> = HashMap::new();
    let mut low: HashMap<&Node, usize> = HashMap::new();
    let mut on: HashSet<&Node> = HashSet::new();
    let mut st: Vec<&Node> = vec![];
    let mut n = 0usize;
    let mut out: HashMap<Node, usize> = HashMap::new();
    let mut ncomp = 0usize;
    let empty = BTreeSet::new();
    for root in nodes {
        if index.contains_key(root) {
            continue;
        }
        let mut work: Vec<(&Node, std::collections::btree_set::Iter<Node>)> =
            vec![(root, g.get(root).unwrap_or(&empty).iter())];
        index.insert(root, n);
        low.insert(root, n);
        n += 1;
        st.push(root);
        on.insert(root);
        while !work.is_empty() {
            let v = work.last().unwrap().0;
            let mut pushed = None;
            while let Some(w) = work.last_mut().unwrap().1.next() {
                if !index.contains_key(w) {
                    pushed = Some(w);
                    break;
                }
                if on.contains(w) {
                    let lv = low[v].min(index[w]);
                    low.insert(v, lv);
                }
            }
            if let Some(w) = pushed {
                index.insert(w, n);
                low.insert(w, n);
                n += 1;
                st.push(w);
                on.insert(w);
                work.push((w, g.get(w).unwrap_or(&empty).iter()));
                continue;
            }
            work.pop();
            if let Some((p, _)) = work.last() {
                let lp = low[p].min(low[v]);
                low.insert(p, lp);
            }
            if low[v] == index[v] {
                let mut comp = vec![];
                loop {
                    let w = st.pop().unwrap();
                    on.remove(w);
                    comp.push(w);
                    if w == v {
                        break;
                    }
                }
                let cyclic =
                    comp.len() > 1 || g.get(comp[0]).map(|s| s.contains(comp[0])).unwrap_or(false);
                if cyclic {
                    for x in comp {
                        out.insert(x.clone(), ncomp);
                    }
                }
                ncomp += 1;
            }
        }
    }
    out
}

/// `re.search(r"[가-힣]$", a)`: `$` 는 끝의 줄바꿈 앞에서도 맞는다
fn ends_hangul(a: &str) -> bool {
    let cs: Vec<char> = a.chars().rev().take(2).collect();
    let h = |c: char| ('가'..='힣').contains(&c);
    match cs.as_slice() {
        [c, ..] if h(*c) => true,
        ['\n', c] => h(*c),
        _ => false,
    }
}

const BLOCK: &[char] = &[
    '서', '원', '관', '소', '청', '실', '표', '권', '금', '비', '율',
];

/// 가운뎃점(`ㆍ` U+318D / `·` U+00B7)을 동치 비교하기 위한 정규화 (#633).
fn norm_dot(c: char) -> char {
    if c == 'ㆍ' {
        '·'
    } else {
        c
    }
}

/// `rest` 앞머리가 `pat`과 중점 변이를 무시하고 일치하면 `rest`에서 소비한 바이트 길이를 돌려준다.
fn starts_with_dot_eq(rest: &str, pat: &str) -> Option<usize> {
    let mut r_it = rest.char_indices();
    for pc in pat.chars() {
        let (_, rc) = r_it.next()?;
        if norm_dot(rc) != norm_dot(pc) {
            return None;
        }
    }
    Some(r_it.next().map_or(rest.len(), |(i, _)| i))
}

struct Subst {
    /// (a, b, 뒤보기 금지 여부) — 길이 내림차순(같으면 처음 나온 순서)
    pairs: Vec<(String, String, bool)>,
}

/// 치환쌍 표의 모양 검사: 쌍은 `[앞, 뒤]` 두 글자여야 한다. 뒤 값이 빠지면 빈 글로 바뀌어 원문이 지워지고,
/// 앞 값이 글이 아니면 쌍이 조용히 사라지므로 둘 다 오류다 (#760).
fn check_subs(subs: &Value) -> R<()> {
    if let Some(a) = subs.as_array() {
        for p in a {
            let pair = p
                .as_array()
                .ok_or_else(|| format!("TypeError: 치환쌍이 목록이 아닙니다: {p}"))?;
            if pair.len() != 2 {
                return Err(format!("TypeError: 치환쌍은 원소 2개여야 합니다: {p}"));
            }
            pair[0]
                .as_str()
                .ok_or_else(|| format!("TypeError: 치환쌍 앞 값이 글이 아닙니다: {p}"))?;
            pair[1]
                .as_str()
                .ok_or_else(|| format!("TypeError: 치환쌍 뒤 값이 글이 아닙니다: {p}"))?;
        }
        return Ok(());
    }
    if truthy(Some(subs)) {
        return Err(format!("TypeError: subs 가 목록이 아닙니다: {subs}"));
    }
    Ok(())
}

impl Subst {
    /// 치환쌍 표를 읽는다(모양은 `check_subs` 가 본다, #760).
    fn new(subs: &Value) -> R<Subst> {
        let mut m: indexmap::IndexMap<String, String> = indexmap::IndexMap::new();
        if let Some(a) = subs.as_array() {
            for p in a {
                let pair = p
                    .as_array()
                    .ok_or_else(|| format!("TypeError: 치환쌍이 목록이 아닙니다: {p}"))?;
                if pair.len() != 2 {
                    return Err(format!("TypeError: 치환쌍은 원소 2개여야 합니다: {p}"));
                }
                let x = pair[0]
                    .as_str()
                    .ok_or_else(|| format!("TypeError: 치환쌍 앞 값이 글이 아닙니다: {p}"))?;
                let y = pair[1]
                    .as_str()
                    .ok_or_else(|| format!("TypeError: 치환쌍 뒤 값이 글이 아닙니다: {p}"))?;
                if !x.is_empty() {
                    m.insert(x.replace('ㆍ', "·"), y.to_string());
                }
            }
        } else if truthy(Some(subs)) {
            return Err(format!("TypeError: subs 가 목록이 아닙니다: {subs}"));
        }
        let mut pairs: Vec<(String, String, bool)> = m
            .into_iter()
            .map(|(a, b)| {
                let h = ends_hangul(&a);
                (a, b, h)
            })
            .collect();
        pairs.sort_by_key(|p| std::cmp::Reverse(p.0.chars().count()));
        Ok(Subst { pairs })
    }

    /// `rx.sub(rep, x)` (대안 순서대로 시도하는 글자 그대로의 식; 중점 `ㆍ`/`·` 변이 동치)
    fn sub_str(&self, x: &str, tag: Option<&str>, audit: &mut Vec<Map<String, Value>>) -> String {
        if self.pairs.is_empty() {
            return x.to_string();
        }
        let mut out = String::with_capacity(x.len());
        let mut pos = 0;
        'outer: while pos < x.len() {
            let rest = &x[pos..];
            for (a, b, la) in &self.pairs {
                if let Some(mlen) = starts_with_dot_eq(rest, a.as_str()) {
                    if *la {
                        if let Some(c) = rest[mlen..].chars().next() {
                            if BLOCK.contains(&c) {
                                continue;
                            }
                        }
                    }
                    if let Some(t) = tag {
                        let mut e = Map::new();
                        e.insert("field".into(), Value::String(t.into()));
                        e.insert("before".into(), Value::String(x.into()));
                        e.insert("match".into(), Value::String(a.clone()));
                        e.insert("replaced".into(), Value::String(b.clone()));
                        audit.push(e);
                    }
                    out.push_str(b);
                    pos += mlen;
                    continue 'outer;
                }
            }
            let c = rest.chars().next().unwrap();
            out.push(c);
            pos += c.len_utf8();
        }
        out
    }

    /// `sub(x, subs, tag)`: 목록은 원소마다, 객체는 값마다, 글은 바꾸고, 그 밖은 그대로.
    /// 목록 안 객체의 글도 치환한다 (#760).
    fn sub(&self, x: &Value, tag: Option<&str>, audit: &mut Vec<Map<String, Value>>) -> Value {
        match x {
            Value::Array(a) => Value::Array(a.iter().map(|i| self.sub(i, tag, audit)).collect()),
            Value::Object(o) => {
                let mut m = Map::new();
                for (k, v) in o {
                    m.insert(k.clone(), self.sub(v, tag, audit));
                }
                Value::Object(m)
            }
            Value::String(s) => Value::String(self.sub_str(s, tag, audit)),
            other => other.clone(),
        }
    }
}

pub struct JunyongEnv<'a> {
    pub out: &'a Path,
    pub style: Style,
    pub chains: Option<&'a Map<String, Value>>,
    pub ord_deleg: Option<&'a std::sync::Arc<klaw_rec::rec::OrdDeleg>>,
    pub knp: Option<&'a KnpTable>,
    /// 간선별 준용 전파 캐시 루트 (`#388` Part 3 비국소 계약 2). `None` 이면 기존 비캐시 동작과 100% 동일.
    pub cache_dir: Option<&'a Path>,
    /// 명사구 층(`knp`) 서명 솔트 (파일 해시 또는 모델 식별자).
    pub knp_sig: &'a str,
}

/// 준용 전파 결과: 옮긴 규범 수, 간선 캐시 히트·미스(`#388`), 버린 것 보고(#760).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct JunyongStats {
    pub moved: u64,
    pub edge_hits: usize,
    pub edge_misses: usize,
    /// 대상 줄을 고르지 못한 간선 (#760)
    pub edges_without_rows: usize,
    /// 알 수 없는 `unit` 이라 빠뜨린 피준용 줄 (#760)
    pub unknown_unit_rows: usize,
}

/// develop 쪽 이름 (#760). 같은 구조체다.
pub type PropReport = JunyongStats;

impl JunyongStats {
    pub fn warn(&self) {
        if self.edges_without_rows > 0 || self.unknown_unit_rows > 0 {
            eprintln!(
                "klaw-sem: 준용 전파에서 대상 줄이 없는 간선 {}개, 모르는 단위라 빠뜨린 줄 {}개",
                self.edges_without_rows, self.unknown_unit_rows
            );
        }
    }
}

/// 준용 간선 중복 제거 키 — 치환쌍을 정렬된 `{앞 값: 뒤 값}` JSON 으로 만든다.
///
/// - 앞 값(패턴)만 가운뎃점 변이를 정규화한다(`sub_str` 매칭과 같은 규칙, #19). 뒤 값은 실제 치환이
///   글자 그대로 출력하므로 정규화하지 않는다 (#633).
/// - 가드는 뒤 값이 아니라 앞 값 기준이다: 빈 패턴 쌍은 `Subst::new` 처럼 키에서 빠지고, 앞 값이
///   비어 있지 않으면 뒤 값이 빈 글 `""` 여도 키에 남는다.
/// - 앞·뒤 값이 없거나 글이 아니면 빈 글 `""` 로 본다(`edges_reported` 는 먼저 `check_subs` 로 거른다).
/// - 같은 패턴 쌍이 둘이면 `BTreeMap::insert` 가 뒤에 들어온 값으로 덮어쓴다(마지막 쌍이 남는다).
fn canonical_subs_key(subs: Option<&Value>) -> R<String> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    if let Some(arr) = subs.and_then(|v| v.as_array()) {
        for p in arr {
            // 앞 값(패턴)은 `sub_str` 이 가운뎃점 변이를 동치로 매칭하므로 정규화하지만,
            // 뒤 값은 실제 치환이 글자 그대로 출력하므로 정규화하지 않는다 (#19).
            let x = p
                .get(0)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .replace('ㆍ', "·");
            let y = p.get(1).and_then(|v| v.as_str()).unwrap_or("");
            if !x.is_empty() {
                map.insert(x, y.to_string());
            }
        }
    }
    serde_json::to_string(&map).map_err(|e| e.to_string())
}

/// 정수가 아닌 호·목 값은 0(전체)으로 넓히지 않고 오류로 돌려준다 (#760).
fn gi_opt(j: &Value, k: &str) -> R<i64> {
    match j.get(k) {
        None | Some(Value::Null) => Ok(0),
        Some(v) => match v.as_i64() {
            Some(x) => Ok(x),
            None => Err(format!("TypeError: junyong {k} 가 정수가 아닙니다: {v}")),
        },
    }
}

/// 간선 목록 (정렬 순서). `byid` 는 문맥 전용이 아닌 법령 id 의 집합.
pub fn edges(junyong: &[Value], byid: &HashSet<String>) -> R<Vec<Value>> {
    Ok(edges_reported(junyong, byid)?.0)
}

/// 간선 목록과 버린 간선 보고 (#760)
pub fn edges_reported(junyong: &[Value], byid: &HashSet<String>) -> R<(Vec<Value>, EdgeReport)> {
    let mut report = EdgeReport::default();
    let mut g: HashMap<Node, BTreeSet<Node>> = HashMap::new();
    for j in junyong {
        if truthy(j.get("dst")) {
            g.entry(node_of(
                &gs(j, "src")?,
                gi(j, "src_art")?,
                gi(j, "src_para")?,
                gi_opt(j, "src_item")?,
            ))
            .or_default()
            .insert(node_of(
                &gs(j, "dst")?,
                gi(j, "dst_art")?,
                gi(j, "dst_para")?,
                gi_opt(j, "dst_item")?,
            ));
        }
    }
    let comp = cyclic_comp(&g);
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    struct EdgeKey {
        src: String,
        src_art: i64,
        src_para: i64,
        src_item: i64,
        dst: String,
        dst_art: i64,
        dst_para: i64,
        dst_item: i64,
        dst_mok: i64,
        subs_key: String,
    }
    // 같은 EdgeKey(`subs_key` 포함) 간선이 겹치면 `BTreeMap::insert` 가 뒤에 들어온 값으로 덮어쓴다 —
    // 입력 순서상 마지막 간선이 남는다 (#19 후속, issue_19_dedup_keeps_last_edge_on_duplicate_key 로 고정).
    let mut edges: BTreeMap<EdgeKey, &Value> = BTreeMap::new();
    for j in junyong {
        if !(truthy(j.get("subs")) && truthy(j.get("dst"))) {
            if truthy(j.get("dst")) {
                report.no_subs += 1;
            }
            continue;
        }
        let (src, dst) = (gs(j, "src")?, gs(j, "dst")?);
        if !(byid.contains(&src) && byid.contains(&dst)) {
            report.outside += 1;
            continue;
        }
        let a: Node = node_of(
            &src,
            gi(j, "src_art")?,
            gi(j, "src_para")?,
            gi_opt(j, "src_item")?,
        );
        let b: Node = node_of(
            &dst,
            gi(j, "dst_art")?,
            gi(j, "dst_para")?,
            gi_opt(j, "dst_item")?,
        );
        if let (Some(x), Some(y)) = (comp.get(&a), comp.get(&b)) {
            if x == y {
                report.cyclic += 1;
                continue;
            }
        }
        let src_item = gi_opt(j, "src_item")?;
        let dst_item = gi_opt(j, "dst_item")?;
        let dst_mok = gi_opt(j, "dst_mok")?;
        check_subs(j.get("subs").unwrap_or(&Value::Null))?;
        let subs_key = canonical_subs_key(j.get("subs"))?;
        edges.insert(
            EdgeKey {
                src,
                src_art: a.1,
                src_para: a.2,
                src_item,
                dst,
                dst_art: b.1,
                dst_para: b.2,
                dst_item,
                dst_mok,
                subs_key,
            },
            j,
        );
    }
    Ok((edges.into_values().cloned().collect(), report))
}

/// 피준용 sem 파일에서 읽은 줄과, 알 수 없어 빠뜨린 단위 수 (#760)
struct DstLoad {
    rows: Vec<Value>,
    unknown_unit: usize,
}

const KNOWN_UNITS: [&str; 5] = ["article", "para", "item", "mok", "subitem"];

/// 피준용 법령의 줄 가운데 간선이 고를 수 있는 것만 (ok, 조 번호가 맞음, 조·항 단위).
///
/// 첫 줄은 메타일 때만 건너뛴다(메타 없는 파일의 첫 데이터 행을 잃지 않게). `ok` 는 리터럴 `true` 만
/// 받고, 모르는 `unit` 행은 세어서 보고한다 (#760).
fn load_dst(path: &Path, arts: &HashSet<i64>) -> R<Option<DstLoad>> {
    let f = match File::open(path) {
        Ok(f) => {
            crate::sem::record_sem_file_open();
            f
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut rd = BufReader::new(f);
    let mut line = Vec::new();
    rd.read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
    let mut out = DstLoad {
        rows: vec![],
        unknown_unit: 0,
    };
    let mut pending: Option<Value> = None;
    if !line.is_empty() {
        // 첫 줄이 객체이고 `_meta` 열쇠를 가지면 메타다. 아니면 데이터로 쓴다.
        if let Ok(v) = serde_json::from_slice::<Value>(&line) {
            if v.get("_meta").is_none() {
                pending = Some(v);
            }
        } else {
            return Err(format!("JSONDecodeError: {}:1", path.display()));
        }
    }
    loop {
        let r: Value = match pending.take() {
            Some(v) => v,
            None => {
                line.clear();
                if rd.read_until(b'\n', &mut line).map_err(|e| e.to_string())? == 0 {
                    break;
                }
                if line.iter().all(|b| b.is_ascii_whitespace()) {
                    continue;
                }
                serde_json::from_slice(&line).map_err(|e| format!("JSONDecodeError: {e}"))?
            }
        };
        if r.get("ok") != Some(&Value::Bool(true)) {
            continue;
        }
        let art = r.get("art").and_then(|v| v.as_i64());
        let unit = r.get("unit").and_then(|v| v.as_str());
        if !art.map(|a| arts.contains(&a)).unwrap_or(false) {
            continue;
        }
        match unit {
            Some(u) if KNOWN_UNITS.contains(&u) => out.rows.push(r),
            _ => out.unknown_unit += 1,
        }
    }
    Ok(Some(out))
}

fn gc_junyong_cache_versions(cache_root: &Path, current_name: &str, keep: usize) {
    let Ok(rd) = fs::read_dir(cache_root) else {
        return;
    };
    let mut entries: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.starts_with("jy_v_") {
            continue;
        }
        if !ent.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let mtime = ent
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        entries.push((mtime, name, ent.path()));
    }
    entries.sort_by(|a, b| {
        let a_cur = a.1 == current_name;
        let b_cur = b.1 == current_name;
        b_cur
            .cmp(&a_cur)
            .then_with(|| b.0.cmp(&a.0))
            .then_with(|| b.1.cmp(&a.1))
    });
    for (_, _, path) in entries.into_iter().skip(keep) {
        let _ = fs::remove_dir_all(path);
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_edge_cache_key(
    j: &Value,
    matching_dst_rows: &[&Value],
    dst_exp_for_art: &[klaw_rec::rec::ExpRow],
    src_ast_sig: &str,
    src_chain: Option<&Value>,
    src_expired: Option<&Value>,
    knp_sig: &str,
    ord_sig: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw.junyong.edge.v2\0");
    h.update(JUNYONG_SRC_HASH.as_bytes());
    h.update([0xff]);
    h.update(knp_sig.as_bytes());
    h.update([0xff]);
    h.update(ord_sig.as_bytes());
    h.update([0xff]);
    h.update(pyjson::sorted_std_bytes(j));
    h.update([0xff]);
    h.update((matching_dst_rows.len() as u32).to_le_bytes());
    for r in matching_dst_rows {
        let rb = pyjson::sorted_std_bytes(r);
        h.update((rb.len() as u32).to_le_bytes());
        h.update(&rb);
    }
    h.update([0xff]);
    h.update((dst_exp_for_art.len() as u32).to_le_bytes());
    for &(a, p, it, d, passed) in dst_exp_for_art {
        h.update(a.to_le_bytes());
        h.update(p.to_le_bytes());
        h.update(it.to_le_bytes());
        h.update(d[0].to_le_bytes());
        h.update(d[1].to_le_bytes());
        h.update(d[2].to_le_bytes());
        h.update([passed as u8]);
    }
    h.update([0xff]);
    h.update(src_ast_sig.as_bytes());
    h.update([0xff]);
    let ctx_bytes = pyjson::sorted_std_bytes(&json!([src_chain, src_expired]));
    h.update(&ctx_bytes);
    let dig = h.finalize();
    let mut hex = String::with_capacity(64);
    for b in dig {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn read_cached_edge(cpath: &Path) -> Option<(Vec<Value>, Vec<Map<String, Value>>)> {
    let bytes = fs::read(cpath).ok()?;
    let Value::Array(mut top) = serde_json::from_slice::<Value>(&bytes).ok()? else {
        return None;
    };
    if top.len() != 2 {
        return None;
    }
    let Value::Array(aud_vals) = top.pop()? else {
        return None;
    };
    let Value::Array(norms) = top.pop()? else {
        return None;
    };
    let mut aud = Vec::with_capacity(aud_vals.len());
    for v in aud_vals {
        let Value::Object(m) = v else { return None };
        aud.push(m);
    }
    Some((norms, aud))
}

fn write_cached_edge(cpath: &Path, norms: &[Value], aud: &[Map<String, Value>]) {
    if cpath.exists() {
        return;
    }
    let Some(parent) = cpath.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let payload = Value::Array(vec![
        Value::Array(norms.to_vec()),
        Value::Array(aud.iter().cloned().map(Value::Object).collect()),
    ]);
    let Ok(bytes) = serde_json::to_vec(&payload) else {
        return;
    };
    let seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut tmp_os = cpath.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_os);
    if fs::write(&tmp, &bytes).is_ok() && fs::rename(&tmp, cpath).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

/// `propagate_junyong`. `src_laws` 는 간선의 src 법령(문맥 전용 아님, 같은 id 가 여럿이면 마지막).
pub fn propagate(
    edges: &[Value],
    src_laws: &HashMap<String, Value>,
    dst_expired: &HashMap<String, Vec<klaw_rec::rec::ExpRow>>,
    env: &JunyongEnv,
) -> R<u64> {
    Ok(propagate_with_stats(edges, src_laws, dst_expired, env)?.moved)
}

#[derive(Debug, Clone)]
pub struct JunyongSnapshotOut {
    pub stats: JunyongStats,
    pub shard_appends: Vec<(u32, Vec<u8>)>,
    pub audit_bytes: Vec<u8>,
}

/// 캐시된 준용 전파 스냅샷(`norm-NN.jsonl` 추가 바이트 + `junyong_audit.jsonl`)을 롤백 안전하게 반영한다 (#36).
pub fn apply_cached_junyong_snapshot(
    out: &Path,
    shard_appends: &[(u32, Vec<u8>)],
    audit_bytes: &[u8],
) -> R<()> {
    let shard_buf: BTreeMap<u32, Vec<u8>> = shard_appends.iter().cloned().collect();
    commit_junyong_outputs(out, &shard_buf, audit_bytes)
}

fn commit_junyong_outputs(
    out_dir: &Path,
    shard_buf: &BTreeMap<u32, Vec<u8>>,
    audit_body: &[u8],
) -> R<()> {
    let audit_path = out_dir.join("junyong_audit.jsonl");
    let mut undo: Vec<(std::path::PathBuf, Option<u64>)> = vec![];
    let write_all = |undo: &mut Vec<(std::path::PathBuf, Option<u64>)>| -> R<()> {
        for (sk, body) in shard_buf {
            let p = out_dir.join("shards").join(format!("norm-{sk:02}.jsonl"));
            let existed = match std::fs::metadata(&p) {
                Ok(_) => true,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => return Err(format!("{}: {e}", p.display())),
            };
            let mut f = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .open(&p)
                .map_err(|e| format!("{}: {e}", p.display()))?;
            let mut existing = Vec::new();
            if !existed {
                undo.push((p.clone(), None));
            } else if let Err(e) = f.read_to_end(&mut existing) {
                return Err(e.to_string());
            } else {
                let cut = existing
                    .iter()
                    .rposition(|&b| b == b'\n')
                    .map(|i| i + 1)
                    .unwrap_or(0);
                if cut != existing.len() {
                    f.set_len(cut as u64).map_err(|e| e.to_string())?;
                    existing.truncate(cut);
                }
                undo.push((p.clone(), Some(cut as u64)));
            }
            let cut = existing.len();
            let have: HashSet<&[u8]> = existing
                .split(|&b| b == b'\n')
                .filter(|l| !l.is_empty())
                .collect();
            let mut add = Vec::new();
            for line in body.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
                if !have.contains(line) {
                    add.extend_from_slice(line);
                    add.push(b'\n');
                }
            }
            if !add.is_empty() {
                use std::io::Seek;
                f.seek(std::io::SeekFrom::Start(cut as u64))
                    .map_err(|e| e.to_string())?;
                f.write_all(&add).map_err(|e| e.to_string())?;
                f.sync_all().map_err(|e| e.to_string())?;
            }
            f.flush().map_err(|e| e.to_string())?;
        }
        if !audit_body.is_empty() {
            static AUDIT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let seq = AUDIT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let tmp = out_dir.join(format!(
                "junyong_audit.jsonl.tmp-{}-{seq}",
                std::process::id()
            ));
            let staged = (|| -> R<()> {
                let f = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp)
                    .map_err(|e| format!("{}: {e}", tmp.display()))?;
                let mut f = BufWriter::new(f);
                f.write_all(audit_body).map_err(|e| e.to_string())?;
                f.flush().map_err(|e| e.to_string())?;
                f.get_ref().sync_all().map_err(|e| e.to_string())?;
                std::fs::rename(&tmp, &audit_path)
                    .map_err(|e| format!("{}: {e}", audit_path.display()))?;
                if let Ok(df) = std::fs::File::open(out_dir) {
                    let _ = df.sync_all();
                }
                Ok(())
            })();
            if let Err(e) = staged {
                return Err(match std::fs::remove_file(&tmp) {
                    Ok(()) => e,
                    Err(e2) if e2.kind() == std::io::ErrorKind::NotFound => e,
                    Err(e2) => format!("{e}; 임시 파일 {} 삭제 실패: {e2}", tmp.display()),
                });
            }
        } else if std::fs::symlink_metadata(&audit_path).is_ok() {
            std::fs::remove_file(&audit_path).map_err(|e| e.to_string())?;
        }
        Ok(())
    };
    if let Err(e) = write_all(&mut undo) {
        let mut notes: Vec<String> = vec![];
        for (p, prev) in undo.iter().rev() {
            let restored = match prev {
                Some(len) => OpenOptions::new()
                    .write(true)
                    .open(p)
                    .and_then(|f| f.set_len(*len)),
                None => std::fs::remove_file(p),
            };
            if let Err(e2) = restored {
                notes.push(format!("{} 롤백 실패: {e2}", p.display()));
            }
        }
        if notes.is_empty() {
            return Err(e);
        }
        return Err(format!("{e}; {}", notes.join("; ")));
    }
    Ok(())
}

/// develop 쪽 이름 (#760). 같은 전파다.
pub fn propagate_reported(
    edges: &[Value],
    src_laws: &HashMap<String, Value>,
    dst_expired: &HashMap<String, Vec<klaw_rec::rec::ExpRow>>,
    env: &JunyongEnv,
) -> R<PropReport> {
    propagate_with_stats(edges, src_laws, dst_expired, env)
}

pub fn propagate_with_stats(
    edges: &[Value],
    src_laws: &HashMap<String, Value>,
    dst_expired: &HashMap<String, Vec<klaw_rec::rec::ExpRow>>,
    env: &JunyongEnv,
) -> R<JunyongStats> {
    Ok(propagate_reported_with_snapshot(edges, src_laws, dst_expired, env)?.stats)
}

/// `#388` Part 3 비국소 계약 2:
/// - 전역 64K Tarjan SCC(`edges()`), 1-hop `dst` 조·항 sem 줄, `dst_expired`, `src` AST·`chains`·`expired`·`ord_deleg`, `knp` 서명을
///   간선별 내용주소 키로 검증해 미변경 준용 간선의 치환·`law_records` 재계산을 생략하고,
/// - 간선 정렬 순서대로 `serial` (`10,000,001..`) 을 결정적으로 재부여해 클린 실행과 바이트 0-Diff 를 보장한다.
///
/// 샤드에 쓰는 일은 모든 간선이 끝난 뒤 한 번에 한다: 도중에 오류가 나면 이전 실행이 남긴
/// 규범도, 이번에 덧붙인 규범도 남지 않는다 (#760).
pub fn propagate_reported_with_snapshot(
    edges: &[Value],
    src_laws: &HashMap<String, Value>,
    dst_expired: &HashMap<String, Vec<klaw_rec::rec::ExpRow>>,
    env: &JunyongEnv,
) -> R<JunyongSnapshotOut> {
    let caching_allowed = klaw_rec::rec::KNP_COLLECT.get().is_none();
    let bucket_dir = if caching_allowed {
        env.cache_dir.and_then(|root| {
            let vname = format!("jy_v_{JUNYONG_SRC_HASH}");
            let bdir = root.join(&vname);
            fs::create_dir_all(&bdir).ok()?;
            gc_junyong_cache_versions(root, &vname, 2);
            Some(bdir)
        })
    } else {
        None
    };
    let ord_sig: &str = env.ord_deleg.map(|d| d.sig.as_str()).unwrap_or("");

    let mut need: HashMap<String, HashSet<i64>> = HashMap::new();
    for j in edges {
        need.entry(gs(j, "dst")?)
            .or_default()
            .insert(gi(j, "dst_art")?);
    }
    let mut report = JunyongStats::default();
    let mut dst_cache: HashMap<String, DstLoad> = HashMap::new();
    let mut missing: Vec<String> = vec![];
    let mut need_ids: Vec<&String> = need.keys().collect();
    need_ids.sort();
    for id in need_ids {
        let p = env.out.join("sem").join(format!("{id}.jsonl"));
        match load_dst(&p, &need[id])? {
            Some(l) => {
                report.unknown_unit_rows += l.unknown_unit;
                dst_cache.insert(id.clone(), l);
            }
            None => missing.push(id.clone()),
        }
    }
    if !missing.is_empty() {
        // 피준용 sem 파일 부재는 조용히 옮긴 수 0 으로 성공하지 않는다 (#760)
        return Err(format!(
            "피준용 sem 파일이 없습니다({}건): {}",
            missing.len(),
            missing
                .iter()
                .take(10)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let mut src_sig_cache: HashMap<String, String> = HashMap::new();
    let mut shard_buf: BTreeMap<u32, Vec<u8>> = BTreeMap::new();
    let mut audit: Vec<Map<String, Value>> = vec![];
    let (mut n_moved, mut serial) = (0u64, 10_000_000i64);
    let (mut edge_hits, mut edge_misses) = (0usize, 0usize);

    for j in edges {
        let dst_id = gs(j, "dst")?;
        let dl = dst_cache.get(&dst_id).expect("dst 는 미리 읽었다");
        let (dst_art, dst_para) = (gi(j, "dst_art")?, gi(j, "dst_para")?);
        let dst_item = gi_opt(j, "dst_item")?;
        let dst_mok = gi_opt(j, "dst_mok")?;
        let src_item = gi_opt(j, "src_item")?;
        let matching_dst_rows: Vec<&Value> = dl
            .rows
            .iter()
            .filter(|r| {
                r.get("art").and_then(|v| v.as_i64()) == Some(dst_art)
                    && (dst_para == 0 || r.get("para") == Some(&Value::from(dst_para)))
                    && (dst_item == 0 || r.get("item") == Some(&Value::from(dst_item)))
                    && (dst_mok == 0 || r.get("mok") == Some(&Value::from(dst_mok)))
            })
            .collect();
        if matching_dst_rows.is_empty() {
            report.edges_without_rows += 1;
            continue;
        }

        let src_id = gs(j, "src")?;
        let src = src_laws.get(&src_id).ok_or("src law missing")?;
        let dst_exp_all = dst_expired
            .get(&dst_id)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        // 치환쌍 모양 검증은 캐시 히트여도 건너뛰지 않는다 (#760)
        let sb = Subst::new(j.get("subs").unwrap_or(&Value::Null))?;

        let cache_target = bucket_dir.as_ref().map(|bdir| {
            let src_ast_sig = src_sig_cache
                .entry(src_id.clone())
                .or_insert_with(|| crate::sem::law_input_sig(src));
            let dst_exp_art: Vec<klaw_rec::rec::ExpRow> = dst_exp_all
                .iter()
                .copied()
                .filter(|row| row.0 == dst_art)
                .collect();
            let ckey = compute_edge_cache_key(
                j,
                &matching_dst_rows,
                &dst_exp_art,
                src_ast_sig,
                env.chains.and_then(|c| c.get(&src_id)),
                src.get("expired"),
                env.knp_sig,
                ord_sig,
            );
            bdir.join(&ckey[0..2]).join(format!("{ckey}.json"))
        });

        let norms = if let Some((cached_norms, cached_aud)) =
            cache_target.as_deref().and_then(read_cached_edge)
        {
            edge_hits += 1;
            if cached_norms.is_empty() {
                // 규범을 만들지 못한 간선의 치환은 감사 기록에 남기지 않는다 (#760)
                continue;
            }
            audit.extend(cached_aud);
            cached_norms
        } else {
            edge_misses += 1;
            let mut subres = Vec::with_capacity(matching_dst_rows.len());
            let mut edge_aud: Vec<Map<String, Value>> = Vec::new();
            for r in &matching_dst_rows {
                let mut irs = vec![];
                if let Some(ir_list) = r.get("ir") {
                    for ir in ir_list.as_array().ok_or("ir is not a list")? {
                        let mut o = ir.as_object().ok_or("ir is not a dict")?.clone();
                        for k in ["subj", "obj", "verb", "conds", "args", "excs"] {
                            if let Some(v) = o.get(k) {
                                let nv = sb.sub(v, Some(k), &mut edge_aud);
                                o.insert(k.into(), nv);
                            }
                        }
                        irs.push(Value::Object(o));
                    }
                }
                let mut o = r.as_object().unwrap().clone();
                let ra = r.get("art").and_then(|v| v.as_i64()).unwrap_or(0);
                let rp = r.get("para").and_then(|v| v.as_i64()).unwrap_or(0);
                let ri = r.get("item").and_then(|v| v.as_i64()).unwrap_or(0);
                if let Some(xp) = klaw_rec::rec::expiry_of(dst_exp_all, ra, rp, ri) {
                    o.insert("expired".into(), serde_json::json!(xp));
                }
                o.insert("art".into(), j["src_art"].clone());
                o.insert("para".into(), j["src_para"].clone());
                // 좌표 정규화는 규범을 만든 뒤에 한다. 여기서 item 을 먼저 지우면 `fold_items` 가
                // 접힌 줄의 호 번호를 잃는다(#639). 줄의 피준용 좌표는 `fold_items` 가 쓰고,
                // src 단위로의 정규화는 아래 norm 단계에서 한 번만 한다.
                if src_item != 0 {
                    o.insert("item".into(), Value::from(src_item));
                }
                if (dst_item != 0 || dst_mok != 0)
                    && matches!(
                        r.get("unit").and_then(|v| v.as_str()),
                        Some("item" | "mok" | "subitem")
                    )
                {
                    o.insert("junyong_unit".into(), Value::Bool(true));
                    o.entry("sent".to_string())
                        .or_insert_with(|| Value::from(0));
                    o.entry("role".to_string())
                        .or_insert_with(|| Value::String("main".into()));
                }
                o.insert("ir".into(), Value::Array(irs));
                let t = sb.sub(
                    r.get("text").unwrap_or(&Value::String(String::new())),
                    Some("text"),
                    &mut edge_aud,
                );
                o.insert("text".into(), t);
                subres.push(Value::Object(o));
            }
            let ctx = law_ctx(src, env.chains, env.ord_deleg)?;
            let computed_norms = law_records(src, &subres, &ctx, env.knp)?.norms;
            if computed_norms.is_empty() {
                // 규범을 만들지 못한 간선의 치환은 감사 기록에 남기지 않는다 (#760)
                continue;
            }
            for e in &mut edge_aud {
                for k in ["src", "src_art", "src_para", "dst", "dst_art", "dst_para"] {
                    e.insert(k.into(), j[k].clone());
                }
                if src_item != 0 {
                    e.insert("src_item".into(), Value::from(src_item));
                }
                if dst_item != 0 {
                    e.insert("dst_item".into(), Value::from(dst_item));
                }
                if dst_mok != 0 {
                    e.insert("dst_mok".into(), Value::from(dst_mok));
                }
            }
            if let Some(cpath) = cache_target.as_deref() {
                write_cached_edge(cpath, &computed_norms, &edge_aud);
            }
            audit.extend(edge_aud);
            computed_norms
        };

        let mut jf = Map::new();
        jf.insert("law".into(), j["dst"].clone());
        jf.insert("art".into(), j["dst_art"].clone());
        jf.insert("para".into(), j["dst_para"].clone());
        if dst_item != 0 {
            jf.insert("item".into(), Value::from(dst_item));
        }
        if dst_mok != 0 {
            jf.insert("mok".into(), Value::from(dst_mok));
        }
        jf.insert("subs".into(), j["subs"].clone());
        let jf = Value::Object(jf);
        for mut n in norms {
            serial += 1;
            let o = n.as_object_mut().ok_or("norm is not a dict")?;
            // `law_records` 의 `fold_items` 는 접힌 줄마다 피준용 호 번호를 `item` 으로 넣는다.
            // 준용으로 옮긴 규범은 src 단위가 정본이므로 다시 맞추고, 옮긴 줄의 원래 좌표는 `junyong_from` 에 남긴다 (#639).
            let row_item = o.get("item").and_then(|v| v.as_i64()).unwrap_or(0);
            let row_mok = o.get("mok").and_then(|v| v.as_i64()).unwrap_or(0);
            o.insert("item".into(), Value::from(src_item));
            if row_mok != 0 {
                o.insert("mok".into(), Value::from(0));
            }
            let mut jf = jf.clone();
            if row_item != src_item || row_mok != 0 {
                if let Some(m) = jf.as_object_mut() {
                    if row_item != src_item {
                        m.insert("row_item".into(), Value::from(row_item));
                    }
                    if row_mok != 0 {
                        m.insert("row_mok".into(), Value::from(row_mok));
                    }
                }
            }
            o.insert("idx".into(), Value::from(serial));
            o.insert("junyong_from".into(), jf);
            let g = |k: &str| klaw_rec::text::py_str(o.get(k).unwrap_or(&Value::Null));
            let fam = g("fam");
            let sk = klaw_rec::shard_of(&format!(
                "{}|{}|{}",
                klaw_rec::fam_shard_base(&fam),
                g("subj"),
                g("act")
            ));
            shard_buf
                .entry(sk)
                .or_default()
                .extend(pyjson::line(&n, env.style));
            n_moved += 1;
        }
    }
    let audit_body: Vec<u8> = audit
        .iter()
        .flat_map(|e| pyjson::line(&Value::Object(e.clone()), env.style))
        .collect();
    commit_junyong_outputs(env.out, &shard_buf, &audit_body)?;
    report.moved = n_moved;
    report.edge_hits = edge_hits;
    report.edge_misses = edge_misses;
    Ok(JunyongSnapshotOut {
        stats: report,
        shard_appends: shard_buf.into_iter().collect(),
        audit_bytes: audit_body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sem_row(unit: &str, text: &str) -> Value {
        json!({
            "ok": true, "law": "L2", "art": 3000, "para": 1, "item": 0, "mok": 0,
            "unit": unit, "text": text,
            "ir": [{"mod": "OBL", "subj": "위원장", "obj": "", "verb": "지급하여야 한다", "conds": [], "args": [], "excs": []}]
        })
    }

    fn src_law() -> Value {
        json!({
            "id": "L1", "name": "시험법", "kind": "법률", "org": "", "level": 1,
            "articles": [{"code": 10000, "title": "", "text": "", "deleted": false,
                "paras": [{"no": 1, "text": "준용한다", "items": [], "deleted": false}]}]
        })
    }

    fn edge(v: Value) -> Value {
        let mut base = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 0, "dst_mok": 0,
            "subs": [["위원장", "시장"]]
        });
        for (k, val) in v.as_object().unwrap() {
            base[k] = val.clone();
        }
        base
    }

    fn byid() -> HashSet<String> {
        ["L1".to_string(), "L2".to_string()].into_iter().collect()
    }

    /// #760: `subs` 가 배열이 아닌 참값이면 치환쌍이 빈 채로 규범이 그대로 복사됐다.
    #[test]
    fn issue_760_subs_non_list_is_error() {
        assert!(
            edges(&[edge(json!({"subs": "위원장=시장"}))], &byid()).is_err(),
            "비배열 subs 는 오류여야 함"
        );
    }

    /// #760: 치환쌍의 뒤 값이 문자열이 아니면 빈 문자열로 바뀌고, 앞 값이 문자열이 아닌 쌍은 조용히 빠졌다.
    #[test]
    fn issue_760_subs_pair_must_be_two_strings() {
        assert!(
            edges(&[edge(json!({"subs": [["위원장", 1]]}))], &byid()).is_err(),
            "비문자 뒤 값은 오류여야 함"
        );
        assert!(
            edges(&[edge(json!({"subs": [[1, "시장"]]}))], &byid()).is_err(),
            "비문자 앞 값은 오류여야 함"
        );
        assert!(
            edges(&[edge(json!({"subs": [["위원장"]]}))], &byid()).is_err(),
            "한 원소 쌍(뒤 값 없음)은 오류여야 함"
        );
        assert!(
            edges(&[edge(json!({"subs": [["위원장", null]]}))], &byid()).is_err(),
            "null 뒤 값은 오류여야 함"
        );
    }

    /// #760: `src_item`·`dst_item`·`dst_mok` 이 정수가 아니면 0(전체)으로 침묵 변환돼 대상이 넓어졌다.
    #[test]
    fn issue_760_non_integer_item_fields_are_errors() {
        assert!(
            edges(&[edge(json!({"dst_item": "1000"}))], &byid()).is_err(),
            "비정수 dst_item 은 오류여야 함"
        );
        assert!(
            edges(&[edge(json!({"src_item": "abc"}))], &byid()).is_err(),
            "비정수 src_item 은 오류여야 함"
        );
        assert!(
            edges(&[edge(json!({"dst_mok": 1.5}))], &byid()).is_err(),
            "비정수 dst_mok 은 오류여야 함"
        );
    }

    /// #760: 순환 판정이 조 단위 노드라 같은 조의 다른 항을 준용하는 간선도 제 고리로 보고 버려졌다.
    #[test]
    fn issue_760_cycle_detection_uses_unit_node() {
        let a = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 0,
            "subs": [["위원장", "시장"]]
        });
        let b = json!({
            "src": "L2", "src_art": 3000, "src_para": 2, "src_item": 0,
            "dst": "L1", "dst_art": 10000, "dst_para": 1, "dst_item": 0,
            "subs": [["시장", "위원장"]]
        });
        let kept = edges(&[a, b], &byid()).unwrap();
        assert_eq!(
            kept.len(),
            2,
            "같은 조의 다른 항끼리 준용하는 간선은 순환이 아님: {kept:?}"
        );
    }

    /// #760: `load_dst` 는 첫 줄을 메타인지 보지 않고 무조건 건너뛰었고, `ok:\"false\"` 를 참으로 읽었다.
    #[test]
    fn issue_760_load_dst_reads_meta_less_first_line_and_rejects_string_false() {
        let dir = std::env::temp_dir().join(format!("klaw_junyong_760_dst_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("L2.jsonl");
        let first = sem_row("para", "").to_string();
        let ok_false = sem_row("para", "")
            .to_string()
            .replace("\"ok\":true", "\"ok\":\"false\"");
        let weird = sem_row("chapter", "").to_string();
        std::fs::write(&p, format!("{first}\n{ok_false}\n{weird}\n")).unwrap();
        let arts: HashSet<i64> = [3000].into_iter().collect();
        let load = load_dst(&p, &arts).unwrap().unwrap();
        assert_eq!(
            load.rows.len(),
            1,
            "메타 없는 파일의 첫 줄을 데이터로 읽어야 함: {:?}",
            load.rows
        );
        assert_eq!(load.unknown_unit, 1, "모르는 unit 행은 집계되어야 함");
        // 메타가 있으면 첫 줄을 데이터로 읽지 않는다.
        std::fs::write(&p, format!("{}\n{first}\n", json!({"_meta": true}))).unwrap();
        let load2 = load_dst(&p, &arts).unwrap().unwrap();
        assert_eq!(load2.rows.len(), 1);
        assert_eq!(load2.unknown_unit, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #760: 피준용 sem 파일이 없으면 간선을 건너뛰고 옮긴 수 0 으로 성공했다.
    #[test]
    fn issue_760_missing_dst_sem_file_is_error() {
        let dir =
            std::env::temp_dir().join(format!("klaw_junyong_760_missing_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        let src_laws: HashMap<String, Value> =
            [("L1".to_string(), src_law())].into_iter().collect();
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let r = propagate(&[edge(json!({}))], &src_laws, &HashMap::new(), &env);
        assert!(r.is_err(), "피준용 sem 파일 부재는 오류여야 함: {r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #760: 전파 도중 오류가 나면 이미 덧붙인 샤드 규범이 남았다.
    #[test]
    fn issue_760_propagation_failure_leaves_no_shard_rows() {
        let dir =
            std::env::temp_dir().join(format!("klaw_junyong_760_atomic_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        std::fs::write(
            dir.join("sem").join("L2.jsonl"),
            format!("{}\n", sem_row("para", "위원장은 지급하여야 한다")),
        )
        .unwrap();
        std::fs::write(
            dir.join("sem").join("L3.jsonl"),
            format!("{}\n", sem_row("para", "위원장은 지급하여야 한다")),
        )
        .unwrap();
        let mut bad_src = src_law();
        bad_src["articles"] = json!("not_a_list");
        bad_src["id"] = json!("L3");
        let src_laws: HashMap<String, Value> =
            [("L1".to_string(), src_law()), ("L3".to_string(), bad_src)]
                .into_iter()
                .collect();
        let dir2 = dir.clone();
        let _ = dir2;
        let first = edge(json!({}));
        let second = json!({
            "src": "L3", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 0, "dst_mok": 0,
            "subs": [["위원장", "시장"]]
        });
        let mut by = byid();
        by.insert("L3".to_string());
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let r = propagate(&[first, second], &src_laws, &HashMap::new(), &env);
        assert!(
            r.is_err(),
            "두 번째 간선의 src 법령 오류는 오류여야 함: {r:?}"
        );
        let rows: usize = std::fs::read_dir(dir.join("shards"))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| {
                std::fs::read_to_string(e.path())
                    .unwrap_or_default()
                    .lines()
                    .count()
            })
            .sum();
        assert_eq!(rows, 0, "전파가 실패하면 샤드에 아무 줄도 남기면 안 됨");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #760: `Subst` 가 목록 안 객체의 문자열은 치환하지 않았다.
    #[test]
    fn issue_760_subst_substitutes_strings_in_nested_objects() {
        let sb = Subst::new(&json!([["법원", "위원회"]])).unwrap();
        let mut au = vec![];
        let v = json!([{"text": "법원은 결정한다"}, ["법원"]]);
        assert_eq!(
            serde_json::to_string(&sb.sub(&v, Some("args"), &mut au)).unwrap(),
            serde_json::to_string(&json!([{"text": "위원회은 결정한다"}, ["위원회"]])).unwrap()
        );
        assert_eq!(au.len(), 2, "중첩 안 치환도 감사 기록에 남아야 함");
    }

    /// #760: 감사 기록이 규범을 만들지 못한 행의 치환까지 남았다.
    #[test]
    fn issue_760_audit_dropped_when_edge_makes_no_norms() {
        let dir =
            std::env::temp_dir().join(format!("klaw_junyong_760_audit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        // 양상이 ITEM 뿐인 행은 규범을 만들지 않는다(호 라벨).
        std::fs::write(
            dir.join("sem").join("L2.jsonl"),
            format!(
                "{}\n",
                json!({"ok": true, "law": "L2", "art": 3000, "para": 1, "item": 0, "mok": 0, "unit": "para", "role": "main", "sent": 1, "readings": 1, "refs": [], "text": "위원장", "ir": [{"mod": "ITEM", "np": "위원장"}]})
            ),
        )
        .unwrap();
        let src_laws: HashMap<String, Value> =
            [("L1".to_string(), src_law())].into_iter().collect();
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let moved = propagate(&[edge(json!({}))], &src_laws, &HashMap::new(), &env).unwrap();
        assert_eq!(moved, 0);
        assert!(
            !dir.join("junyong_audit.jsonl").exists(),
            "규범을 만들지 못한 간선의 치환은 감사 기록에 남기지 않아야 함"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
    /// #760 리뷰: 최종 쓰기(감사 기록)에서 실패하면 이미 덧붙인 샤드 규범이 남아 재실행에서 중복됐다.
    #[test]
    fn issue_760_final_write_failure_rolls_back_shards() {
        let dir =
            std::env::temp_dir().join(format!("klaw_junyong_760_rollback_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        // 감사 기록 자리에 디렉터리를 놓아 이름 바꾸기를 실패시킨다
        std::fs::create_dir_all(dir.join("junyong_audit.jsonl")).unwrap();
        std::fs::write(
            dir.join("sem").join("L2.jsonl"),
            format!("{}\n", sem_row("para", "위원장은 지급하여야 한다")),
        )
        .unwrap();
        let src_laws: HashMap<String, Value> =
            [("L1".to_string(), src_law())].into_iter().collect();
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let r = propagate(&[edge(json!({}))], &src_laws, &HashMap::new(), &env);
        assert!(r.is_err(), "감사 기록 쓰기 실패는 오류여야 함: {r:?}");
        for e in std::fs::read_dir(dir.join("shards")).unwrap() {
            let body = std::fs::read_to_string(e.unwrap().path()).unwrap();
            assert!(body.is_empty(), "롤백되지 않은 샤드 규범이 남음: {body}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #911: 첫 append 뒤 중단되고 재실행되면 같은 규범이 중복되거나, 잘린 마지막 줄에
    /// 다음 append 가 붙어 깨진 JSONL 이 남았다.
    #[test]
    fn issue_911_rerun_after_partial_append_is_idempotent_and_repairs_tail() {
        let dir = std::env::temp_dir().join(format!("klaw_junyong_911_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        std::fs::write(
            dir.join("sem").join("L2.jsonl"),
            format!(
                "{}\n",
                json!({"ok": true, "law": "L2", "art": 3000, "para": 1, "item": 0, "mok": 0, "unit": "para", "role": "main", "sent": 1, "readings": 1, "refs": [], "text": "위원장은 지급하여야 한다", "ir": [{"mod": "OBL", "subj": "위원장", "obj": "", "verb": "지급하여야 한다", "conds": [], "args": [], "excs": []}]})
            ),
        )
        .unwrap();
        let src_laws: HashMap<String, Value> =
            [("L1".to_string(), src_law())].into_iter().collect();
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let e = edge(json!({}));
        assert_eq!(
            propagate(&[e.clone()], &src_laws, &HashMap::new(), &env).unwrap(),
            1
        );
        let shard = std::fs::read_dir(dir.join("shards"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let first = std::fs::read_to_string(&shard).unwrap();
        assert_eq!(first.lines().count(), 1);
        // 중단으로 마지막 줄 일부가 잘린 상황을 만든다
        std::fs::OpenOptions::new()
            .append(true)
            .open(&shard)
            .unwrap()
            .write_all(b"{\"partial\":")
            .unwrap();
        // 감사 파일 자리에 디렉터리를 두어 후반부 단계 실패·롤백을 유도해도 NUL 바이트가 남지 않아야 한다
        let audit_blocker = dir.join("junyong_audit.jsonl");
        let _ = std::fs::remove_file(&audit_blocker);
        std::fs::create_dir_all(&audit_blocker).unwrap();
        let e_with_sub = edge(json!({"subs": [["위원장", "청장"]]}));
        assert!(propagate(&[e_with_sub], &src_laws, &HashMap::new(), &env).is_err());
        let after_rollback = std::fs::read(&shard).unwrap();
        assert!(
            !after_rollback.contains(&0),
            "롤백이 잘린 꼬리 길이로 NUL 패딩을 만들면 안 됨"
        );
        std::fs::remove_dir_all(&audit_blocker).unwrap();

        std::fs::OpenOptions::new()
            .append(true)
            .open(&shard)
            .unwrap()
            .write_all(b"{\"partial\":")
            .unwrap();
        assert_eq!(
            propagate(&[e], &src_laws, &HashMap::new(), &env).unwrap(),
            1
        );
        let second = std::fs::read_to_string(&shard).unwrap();
        let lines: Vec<&str> = second.lines().collect();
        assert_eq!(
            lines.len(),
            1,
            "재실행에서 규범이 중복되거나 조각이 남으면 안 됨: {second}"
        );
        serde_json::from_str::<Value>(lines[0]).expect("샤드 줄이 완전한 JSON 이어야 함");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn subst_like_python() {
        let sb = Subst::new(&json!([
            ["법원", "위원회"],
            ["법", "규칙"],
            ["", "x"],
            ["법", "영"]
        ]))
        .unwrap();
        let mut au = vec![];
        // "법원" 이 먼저(길이), "법" 은 뒤에 "원" 이 오면 안 됨 → "법원장"의 "법원" 은 바꾸고, "법관"의 "법"은 그대로
        assert_eq!(
            sb.sub_str("법원장과 법관과 법", Some("t"), &mut au),
            "위원회장과 법관과 영"
        );
        assert_eq!(au.len(), 2);
        assert!(ends_hangul("가\n"));
        assert!(!ends_hangul("a"));
    }

    #[test]
    fn propagate_removes_stale_junyong_audit_when_empty() {
        let dir = std::env::temp_dir().join(format!("klaw_junyong_stale_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audit_p = dir.join("junyong_audit.jsonl");
        std::fs::write(&audit_p, "{\"stale\":true}\n").unwrap();
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let moved = propagate(&[], &HashMap::new(), &HashMap::new(), &env).unwrap();
        assert_eq!(moved, 0);
        assert!(
            !audit_p.exists(),
            "치환 0건일 때 잔류 junyong_audit.jsonl 이 제거되어야 함"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_dst_includes_item_mok_subitem_units() {
        let dir = std::env::temp_dir().join(format!("klaw_junyong_units_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("000100.jsonl");
        std::fs::write(
            &p,
            concat!(
                r#"{"version":"v","sha":"s"}"#,
                "\n",
                r#"{"ok":true,"art":1000,"para":1,"item":1,"unit":"item","text":"1호 조건"}"#,
                "\n",
                r#"{"ok":true,"art":1000,"para":1,"item":1,"unit":"mok","text":"가목 조건"}"#,
                "\n",
                r#"{"ok":true,"art":1000,"para":1,"item":1,"unit":"subitem","text":"세목 조건"}"#,
                "\n",
                r#"{"ok":true,"art":1000,"para":1,"unit":"para","text":"1항 본문"}"#,
                "\n"
            ),
        )
        .unwrap();
        let arts: HashSet<i64> = [1000].into_iter().collect();
        let rows = load_dst(&p, &arts).unwrap().unwrap();
        assert_eq!(
            rows.rows.len(),
            4,
            "article/para 외 item/mok/subitem 도 모두 로드되어야 함 (#534)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_edges_preserves_distinct_dst_mok() {
        let base = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 1000,
            "subs": [["위원장", "시장"]]
        });
        let mut j1 = base.clone();
        j1["dst_mok"] = json!(1);
        let mut j2 = base;
        j2["dst_mok"] = json!(2);
        let byid: HashSet<String> = ["L1".to_string(), "L2".to_string()].into_iter().collect();
        let selected = edges(&[j1, j2], &byid).unwrap();
        assert_eq!(
            selected.len(),
            2,
            "dst_mok만 다른 준용 간선이 모두 보존되어야 한다 (#586)"
        );
        assert_eq!(selected[0]["dst_mok"], json!(1));
        assert_eq!(selected[1]["dst_mok"], json!(2));
    }

    #[test]
    fn propagate_mok_edge_only_moves_matching_mok_rows() {
        let dir = std::env::temp_dir().join(format!("klaw_junyong_mok_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        let row = |mok: i64, text: &str| {
            json!({
                "ok": true, "law": "L2", "art": 3000, "para": 1, "item": 1000, "mok": mok,
                "unit": "mok", "text": text,
                "ir": [{"mod": "OBL", "subj": "위원장", "obj": "", "verb": "지급하여야 한다", "conds": [], "args": [], "excs": []}]
            })
            .to_string()
        };
        std::fs::write(
            dir.join("sem").join("L2.jsonl"),
            format!(
                "{{\"version\":\"v\",\"sha\":\"s\"}}\n{}\n{}\n{}\n",
                json!({
                    "ok": true, "law": "L2", "art": 3000, "para": 1, "item": 1000, "mok": 0,
                    "unit": "item", "text": "위원장은 지급하여야 한다",
                    "ir": [{"mod": "OBL", "subj": "위원장", "obj": "", "verb": "지급하여야 한다", "conds": [], "args": [], "excs": []}]
                }),
                row(1, "위원장은 가목 금액을 지급하여야 한다"),
                row(2, "위원장은 나목 금액을 지급하여야 한다")
            ),
        )
        .unwrap();
        let src = json!({
            "id": "L1", "name": "시험법", "kind": "법률", "org": "", "level": 1,
            "articles": [{"code": 10000, "title": "", "text": "", "deleted": false,
                "paras": [{"no": 1, "text": "준용한다", "items": [], "deleted": false}]}]
        });
        let src_laws: HashMap<String, Value> = [("L1".to_string(), src)].into_iter().collect();
        let edge = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 1000, "dst_mok": 1,
            "subs": [["위원장", "시장"]]
        });
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let moved = propagate(&[edge], &src_laws, &HashMap::new(), &env).unwrap();
        assert_eq!(
            moved, 1,
            "목 단위 준용 규범이 실제 샤드로 1건 전파되어야 한다 (#629)"
        );
        let shard_text: String = std::fs::read_dir(dir.join("shards"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .collect();
        assert!(
            shard_text.contains("시장은 가목 금액을 지급하여야 한다"),
            "치환된 목 규범이 샤드에 기록되어야 한다 (#629): {shard_text}"
        );
        assert!(
            !shard_text.contains("나목"),
            "다른 목 규범이 섞이면 안 된다: {shard_text}"
        );
        let audit_text = std::fs::read_to_string(dir.join("junyong_audit.jsonl")).unwrap();
        assert!(audit_text.contains("가목"), "{audit_text}");
        assert!(
            !audit_text.contains("나목"),
            "나목 행이 전파되면 안 된다 (#586): {audit_text}"
        );
        assert!(
            audit_text.contains("\"dst_mok\": 1"),
            "감사 기록에 목이 남아야 한다 (#586): {audit_text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #639: 조·항 단위 준용(src_item=0)이 호를 `fold_items` 로 접은 조·항을 준용할 때,
    /// 접힌 줄의 호 좌표가 그대로 전파되어 유령 호가 생기면 안 된다. 원래 좌표는 `junyong_from` 에 남긴다.
    #[test]
    fn propagate_normalizes_folded_item_coordinates_to_src_units() {
        let dir =
            std::env::temp_dir().join(format!("klaw_junyong_units_norm_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        let base = |unit: &str, item: i64, mok: i64, text: &str, ir: Value| {
            json!({
                "ok": true, "law": "L2", "art": 5000, "para": 1, "item": item, "mok": mok,
                "unit": unit, "role": "main", "sent": 1, "readings": 1, "refs": [],
                "text": text, "ir": [ir]
            })
            .to_string()
        };
        let para = base(
            "para",
            0,
            0,
            "위원장은 다음 각 호의 금원을 지급하여야 한다",
            json!({"mod": "OBL", "subj": "위원장", "obj": "다음 각 호", "verb": "지급하여야 한다", "conds": [], "args": [], "excs": []}),
        );
        let item = |no: i64, np: &str| base("item", no, 0, np, json!({"mod": "ITEM", "np": np}));
        std::fs::write(
            dir.join("sem").join("L2.jsonl"),
            format!(
                "{{\"version\":\"v\",\"sha\":\"s\"}}\n{}\n{}\n{}\n",
                para,
                item(1000, "정착지원금"),
                item(2000, "특별장려금")
            ),
        )
        .unwrap();
        let src = json!({
            "id": "L1", "name": "시험법 시행령", "kind": "대통령령", "org": "", "level": 2,
            "articles": [
                {"code": 14000, "title": "", "text": "", "deleted": false,
                 "paras": [{"no": 1, "text": "「시험법」 제5조제1항을 준용한다", "items": [], "deleted": false}]}
            ]
        });
        let src_laws: HashMap<String, Value> = [("L1".to_string(), src)].into_iter().collect();
        let edge = json!({
            "src": "L1", "src_art": 14000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 5000, "dst_para": 1, "dst_item": 0, "dst_mok": 0,
            "subs": [["위원장", "시장"]]
        });
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let moved = propagate(&[edge], &src_laws, &HashMap::new(), &env).unwrap();
        assert_eq!(moved, 3, "본문 1줄 + 접힌 줄 2개가 전파되어야 함");
        let mut norms: Vec<Value> = vec![];
        for e in std::fs::read_dir(dir.join("shards")).unwrap() {
            let p = e.unwrap().path();
            let body = std::fs::read_to_string(&p).unwrap();
            for line in body.lines().filter(|l| !l.trim().is_empty()) {
                norms.push(serde_json::from_str(line).unwrap());
            }
        }
        assert_eq!(norms.len(), 3, "{norms:?}");
        let zi = |n: &Value, k: &str| n.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
        for n in &norms {
            assert_eq!(zi(n, "art"), 14000);
            assert_eq!(zi(n, "para"), 1);
            assert_eq!(
                zi(n, "item"),
                0,
                "src_item=0 이면 피준용 호 좌표를 물려받으면 안 됨 (#639): {n}"
            );
            assert_eq!(
                zi(n, "mok"),
                0,
                "src 에 목 단위가 없으면 목 좌표를 물려받으면 안 됨 (#639): {n}"
            );
        }
        let mut row_items: Vec<i64> = norms
            .iter()
            .map(|n| zi(&n["junyong_from"], "row_item"))
            .collect();
        row_items.sort_unstable();
        assert_eq!(
            row_items,
            vec![0, 1000, 2000],
            "옮긴 줄의 원래 호 좌표는 junyong_from 에 남아야 함 (#639): {norms:?}"
        );
        assert!(norms
            .iter()
            .any(|n| n["text"].as_str().unwrap_or("").contains("⟨정착지원금⟩")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_edges_deduplicates_reordered_subs_and_propagates_item_unit() {
        let j1 = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 1000, "dst_mok": 0,
            "subs": [["위원장", "시장"], ["법원", "위원회"]]
        });
        let j2 = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 1000, "dst_mok": 0,
            "subs": [["법원", "위원회"], ["위원장", "시장"]]
        });
        let byid: HashSet<String> = ["L1".to_string(), "L2".to_string()].into_iter().collect();
        let selected = edges(&[j1, j2], &byid).unwrap();
        assert_eq!(
            selected.len(),
            1,
            "치환쌍 순서만 다른 준용 간선은 하나로 중복 제거되어야 한다 (#629)"
        );

        // 호(item) 단위 준용에서 sent/role 없는 analyze_item 행도 규범으로 전파되어야 한다
        let dir =
            std::env::temp_dir().join(format!("klaw_junyong_item_629_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        std::fs::write(
            dir.join("sem").join("L2.jsonl"),
            format!(
                "{{\"version\":\"v\",\"sha\":\"s\"}}\n{}\n",
                json!({
                    "ok": true, "law": "L2", "art": 3000, "para": 1, "item": 1000, "mok": 0,
                    "unit": "item", "text": "위원장은 서류를 제출하여야 한다",
                    "ir": [{"mod": "OBL", "subj": "위원장", "obj": "서류", "verb": "제출하여야 한다", "conds": [], "args": [], "excs": []}]
                })
            ),
        )
        .unwrap();
        let src = json!({
            "id": "L1", "name": "시험법", "kind": "법률", "org": "", "level": 1,
            "articles": [{"code": 10000, "title": "", "text": "", "deleted": false,
                "paras": [{"no": 1, "text": "준용한다", "items": [], "deleted": false}]}]
        });
        let src_laws: HashMap<String, Value> = [("L1".to_string(), src)].into_iter().collect();
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let moved = propagate(&selected, &src_laws, &HashMap::new(), &env).unwrap();
        assert_eq!(moved, 1, "호 단위 준용 규범이 1건 전파되어야 한다 (#629)");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_edges_preserves_distinct_items_and_subs_in_same_para() {
        let j1 = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 1000,
            "dst": "L2", "dst_art": 3000, "dst_para": 0, "dst_item": 0,
            "subs": [["위원장", "시장"]]
        });
        let j2 = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 2000,
            "dst": "L2", "dst_art": 3000, "dst_para": 0, "dst_item": 0,
            "subs": [["위원장", "군수"]]
        });
        let mut byid = HashSet::new();
        byid.insert("L1".to_string());
        byid.insert("L2".to_string());
        let selected = edges(&[j1, j2], &byid).unwrap();
        assert_eq!(
            selected.len(),
            2,
            "같은 조·항의 서로 다른 호(src_item)/치환(subs) 준용 간선이 모두 보존되어야 한다"
        );
    }

    /// #19: 간선 dedup 키는 뒤 값(치환문)의 가운뎃점 변이까지 정규화하지만 실제 치환은 뒤 값을
    /// 글자 그대로 출력한다. 뒤 값만 `ㆍ`/`·`로 다른 두 간선은 서로 다른 규칙을 만들므로 하나로 접히면 안 된다.
    #[test]
    fn issue_19_dedup_does_not_collapse_literal_replacement_middle_dot() {
        let byid: HashSet<String> = ["L1".to_string(), "L2".to_string()].into_iter().collect();
        // 양성 대조: 앞 값(패턴)의 가운뎃점 변이와 쌍 순서 차이는 매칭 동치이므로 한 간선으로 접힌다.
        let p1 = edge(json!({"subs": [["시ㆍ도지사", "시장"], ["위원장", "시장"]]}));
        let p2 = edge(json!({"subs": [["위원장", "시장"], ["시·도지사", "시장"]]}));
        let same = edges(&[p1, p2], &byid).unwrap();
        assert_eq!(
            same.len(),
            1,
            "패턴 가운뎃점 변이·쌍 순서만 다른 간선은 하나로 중복 제거되어야 함: {same:?}"
        );

        // 음성 대조: 뒤 값의 가운뎃점 변이는 실제 출력 글이 달라지므로 별개 간선으로 남아야 한다.
        let d1 = edge(json!({"subs": [["위원장", "시장ㆍ군수"]]}));
        let d2 = edge(json!({"subs": [["위원장", "시장·군수"]]}));
        let kept = edges(&[d1, d2], &byid).unwrap();
        assert_eq!(
            kept.len(),
            2,
            "뒤 값만 가운뎃점 변이로 다른 간선은 둘 다 보존되어야 함: {kept:?}"
        );
        let mut repl: Vec<String> = kept
            .iter()
            .map(|e| e["subs"][0][1].as_str().unwrap().to_string())
            .collect();
        repl.sort();
        assert_eq!(
            repl,
            vec!["시장·군수".to_string(), "시장ㆍ군수".to_string()]
        );
    }

    /// #19: 위에서 보존된 두 간선이 실제로 서로 다른 치환 결과를 내는지 전파까지 고정한다.
    #[test]
    fn issue_19_propagate_keeps_distinct_replacement_middle_dot_outputs() {
        let dir = std::env::temp_dir().join(format!("klaw_junyong_19_dot_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        std::fs::write(dir.join("sem").join("L2.jsonl"), format!(
            "{}\n{}\n",
            json!({"_meta": true}),
            json!({
                "ok": true, "law": "L2", "art": 3000, "para": 1, "item": 0, "mok": 0,
                "unit": "para", "role": "main", "sent": 1, "readings": 1, "refs": [],
                "text": "위원장은 지급하여야 한다",
                "ir": [{"mod": "OBL", "subj": "위원장", "obj": "", "verb": "지급하여야 한다", "conds": [], "args": [], "excs": []}]
            })
        )).unwrap();
        let src_laws: HashMap<String, Value> =
            [("L1".to_string(), src_law())].into_iter().collect();
        let d1 = edge(json!({"subs": [["위원장", "시장ㆍ군수"]]}));
        let d2 = edge(json!({"subs": [["위원장", "시장·군수"]]}));
        let selected = edges(&[d1, d2], &byid()).unwrap();
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let moved = propagate(&selected, &src_laws, &HashMap::new(), &env).unwrap();
        assert_eq!(
            moved, 2,
            "가운뎃점 변이만 다른 두 치환문이 각각 규범으로 전파되어야 함"
        );
        let shard_text: String = std::fs::read_dir(dir.join("shards"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter_map(|e| std::fs::read_to_string(e.path()).ok())
            .collect();
        assert!(
            shard_text.contains("시장ㆍ군수은 지급하여야 한다"),
            "ㆍ 치환문 규범 누락: {shard_text}"
        );
        assert!(
            shard_text.contains("시장·군수은 지급하여야 한다"),
            "· 치환문 규범 누락: {shard_text}"
        );
        let audit_text = std::fs::read_to_string(dir.join("junyong_audit.jsonl")).unwrap();
        assert!(
            audit_text.contains("\"replaced\": \"시장ㆍ군수\""),
            "ㆍ 치환 감사 기록 누락: {audit_text}"
        );
        assert!(
            audit_text.contains("\"replaced\": \"시장·군수\""),
            "· 치환 감사 기록 누락: {audit_text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #19 후속(qwen #39930 비차단 1·2): `canonical_subs_key` 의 가드는 뒤 값이 아니라 앞 값 기준이고,
    /// 없거나 글이 아닌 앞·뒤 값의 기본값은 빈 글 `""` 다. 기존 PR 시험은 모두 비어 있지 않은
    /// 앞·뒤 값만 써서 이 두 분기를 못 잡았다.
    #[test]
    fn issue_19_canonical_subs_key_guard_and_default_branches() {
        let key = |subs: Value| canonical_subs_key(Some(&subs)).unwrap();
        // 가드(!x.is_empty())가 앞 값 기준임을 고정: 빈 패턴 쌍은 빠지고, 빈 치환문 쌍은 남는다.
        assert_eq!(
            key(json!([["", "시장"]])),
            "{}",
            "빈 패턴 쌍은 키에서 빠져야 함"
        );
        assert_eq!(
            key(json!([["위원장", ""]])),
            r#"{"위원장":""}"#,
            "빈 치환문 쌍은 키에 남아야 함"
        );
        // 앞 값·뒤 값이 null 이면 빈 글로 본다.
        assert_eq!(
            key(json!([[null, "시장"]])),
            "{}",
            "앞 값 기본값은 빈 글(빈 패턴이라 빠짐)"
        );
        assert_eq!(
            key(json!([["위원장", null]])),
            r#"{"위원장":""}"#,
            "뒤 값 기본값은 빈 글"
        );
        // 빈 목록·None.
        assert_eq!(key(json!([])), "{}");
        assert_eq!(canonical_subs_key(None).unwrap(), "{}");
        // 빈 패턴 쌍만 다른 두 간선은 같은 키라 실제로 1건으로 접힌다.
        let e1 = edge(json!({"subs": [["", "시장"]]}));
        let e2 = edge(json!({"subs": [["", ""]]}));
        let folded = edges(&[e1, e2], &byid()).unwrap();
        assert_eq!(
            folded.len(),
            1,
            "빈 패턴 쌍만 다른 간선은 같은 키로 접혀야 함: {folded:?}"
        );
    }

    /// #19 후속(qwen #39930 비차단 3): 같은 dedup 키(`EdgeKey`) 간선 둘이면 `BTreeMap::insert` 가
    /// 덮어써 입력 순서상 마지막 간선이 남는다. 이 순서 의존을 양방향으로 회귀 고정한다.
    #[test]
    fn issue_19_dedup_keeps_last_edge_on_duplicate_key() {
        let p1 = edge(json!({"subs": [["시ㆍ도지사", "시장"], ["위원장", "시장"]]}));
        let p2 = edge(json!({"subs": [["위원장", "시장"], ["시·도지사", "시장"]]}));
        let kept = edges(&[p1.clone(), p2.clone()], &byid()).unwrap();
        assert_eq!(
            kept.len(),
            1,
            "패턴 가운뎃점 변이·쌍 순서만 다른 간선은 하나로 접혀야 함: {kept:?}"
        );
        assert_eq!(
            kept[0], p2,
            "같은 dedup 키면 입력 순서상 마지막 간선이 남아야 함"
        );
        let kept_rev = edges(&[p2, p1.clone()], &byid()).unwrap();
        assert_eq!(kept_rev.len(), 1);
        assert_eq!(
            kept_rev[0], p1,
            "순서를 뒤집으면 마지막이 된 p1 이 남아야 함"
        );
    }

    #[test]
    fn subst_matches_middle_dot_variants_equivalently() {
        // #633: 치환표의 'ㆍ'(U+318D)와 IR/본문의 '·'(U+00B7) 변이가 서로 매칭되어야 한다
        let sub_a = Subst::new(&json!([["시ㆍ도지사", "시장ㆍ군수"]])).unwrap();
        let mut audit = vec![];
        assert_eq!(
            sub_a.sub_str("시·도지사는 신고하여야 한다.", Some("text"), &mut audit),
            "시장ㆍ군수는 신고하여야 한다."
        );
        assert_eq!(audit.len(), 1);

        let sub_b = Subst::new(&json!([["시·도지사", "시장·군수"]])).unwrap();
        let mut audit2 = vec![];
        assert_eq!(
            sub_b.sub_str("시ㆍ도지사는 신고하여야 한다.", Some("text"), &mut audit2),
            "시장·군수는 신고하여야 한다."
        );
        assert_eq!(audit2.len(), 1);
    }

    fn write_sem_for_law(sem_dir: &Path, law: &Value) {
        fs::create_dir_all(sem_dir).unwrap();
        let lid = law["id"].as_str().unwrap();
        let rows = crate::sem::sem_law(law).unwrap();
        let mut f = BufWriter::new(File::create(sem_dir.join(format!("{lid}.jsonl"))).unwrap());
        writeln!(f, "{{\"_meta\":true}}").unwrap();
        for r in rows {
            f.write_all(&pyjson::line(&r, Style::Orjson)).unwrap();
        }
        f.flush().unwrap();
    }

    fn collect_dir_bytes(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        if let Ok(rd) = fs::read_dir(dir) {
            for ent in rd.flatten() {
                if ent.path().is_file() {
                    let nm = ent.file_name().to_string_lossy().into_owned();
                    out.insert(nm, fs::read(ent.path()).unwrap());
                }
            }
        }
        out
    }

    #[test]
    fn propagate_cache_tracks_scc_dst_sem_expiry_and_renumbers_serials_zero_diff() {
        let root = std::env::temp_dir().join(format!("klaw_junyong_incr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cache_dir = root.join("jy_cache");

        let mk_law = |id: &str, name: &str, text: &str| -> Value {
            json!({
                "id": id,
                "sha256": format!("sha_{id}_{}", text.len()),
                "name": name,
                "kind": "법률",
                "effective": "20260101",
                "org": "행정안전부",
                "articles": [
                    {"code": 1000, "title": "의무", "text": text, "deleted": false, "paras": []}
                ]
            })
        };

        let dst1 = mk_law(
            "000100",
            "피준용갑법",
            "제1조(의무) 장관은 기록을 3년간 보존하여야 한다.",
        );
        let dst2 = mk_law(
            "000200",
            "피준용을법",
            "제1조(의무) 시장은 실적을 매년 보고하여야 한다.",
        );
        let src1 = mk_law(
            "000300",
            "호출병법",
            "제1조(준용) 피준용갑법 제1조를 준용한다.",
        );
        let src2 = mk_law(
            "000400",
            "호출정법",
            "제1조(준용) 피준용을법 제1조를 준용한다.",
        );

        let raw_jy = vec![
            json!({"src": "000300", "src_art": 1000, "src_para": 0, "dst": "000100", "dst_art": 1000, "dst_para": 0, "subs": [["장관", "위원장"]]}),
            json!({"src": "000400", "src_art": 1000, "src_para": 0, "dst": "000200", "dst_art": 1000, "dst_para": 0, "subs": [["시장", "구청장"]]}),
        ];
        let byid: HashSet<String> = ["000100", "000200", "000300", "000400"]
            .into_iter()
            .map(String::from)
            .collect();
        let ed1 = edges(&raw_jy, &byid).unwrap();

        let mut src_laws = HashMap::new();
        src_laws.insert("000300".into(), src1.clone());
        src_laws.insert("000400".into(), src2.clone());

        let run_in = |tag: &str,
                      laws: &[&Value],
                      ed: &[Value],
                      srcs: &HashMap<String, Value>,
                      exp: &HashMap<String, Vec<klaw_rec::rec::ExpRow>>,
                      cdir: Option<&Path>|
         -> (PathBuf, JunyongStats) {
            let d = root.join(tag);
            fs::create_dir_all(d.join("shards")).unwrap();
            for l in laws {
                write_sem_for_law(&d.join("sem"), l);
            }
            let env = JunyongEnv {
                out: &d,
                style: Style::Orjson,
                chains: None,
                ord_deleg: None,
                knp: None,
                cache_dir: cdir,
                knp_sig: "none",
            };
            let st = propagate_with_stats(ed, srcs, exp, &env).unwrap();
            (d, st)
        };

        let empty_exp = HashMap::new();
        let (d_clean1, st_c1) =
            run_in("clean1", &[&dst1, &dst2], &ed1, &src_laws, &empty_exp, None);
        assert!(st_c1.moved >= 2);
        let (_, st_w1) = run_in(
            "warm1",
            &[&dst1, &dst2],
            &ed1,
            &src_laws,
            &empty_exp,
            Some(&cache_dir),
        );
        assert_eq!((st_w1.edge_hits, st_w1.edge_misses), (0, 2));

        // 1) 무변경 재실행: 2개 간선 모두 캐시 히트 + 샤드·감사 파일 바이트 0-Diff
        let (d_hit1, st_h1) = run_in(
            "hit1",
            &[&dst1, &dst2],
            &ed1,
            &src_laws,
            &empty_exp,
            Some(&cache_dir),
        );
        assert_eq!((st_h1.edge_hits, st_h1.edge_misses), (2, 0));
        assert_eq!(
            collect_dir_bytes(&d_clean1.join("shards")),
            collect_dir_bytes(&d_hit1.join("shards"))
        );
        assert_eq!(
            fs::read(d_clean1.join("junyong_audit.jsonl")).unwrap(),
            fs::read(d_hit1.join("junyong_audit.jsonl")).unwrap()
        );

        // 2) 1-hop dst sem 변이(dst1 본문 수정) + 앞번호 새 간선 추가로 serial 이 밀리는 상황에서도
        //    미변경 간선(000400 -> 000200)은 캐시 적중하고 serial 이 클린 실행과 바이트 0-Diff 로 재부여됨
        let dst1_v2 = mk_law(
            "000100",
            "피준용갑법",
            "제1조(의무) 장관은 기록을 5년간 보존하여야 한다.",
        );
        let src0_new = mk_law(
            "000050",
            "선두신설법",
            "제1조(준용) 피준용을법 제1조를 준용한다.",
        );
        let mut srcs2 = src_laws.clone();
        srcs2.insert("000050".into(), src0_new);
        let mut byid2 = byid.clone();
        byid2.insert("000050".into());
        let mut raw_jy2 = raw_jy.clone();
        raw_jy2.push(json!({"src": "000050", "src_art": 1000, "src_para": 0, "dst": "000200", "dst_art": 1000, "dst_para": 0, "subs": [["시장", "도지사"]]}));
        let ed2 = edges(&raw_jy2, &byid2).unwrap();

        let (d_clean2, _) = run_in("clean2", &[&dst1_v2, &dst2], &ed2, &srcs2, &empty_exp, None);
        let (d_inc2, st_i2) = run_in(
            "inc2",
            &[&dst1_v2, &dst2],
            &ed2,
            &srcs2,
            &empty_exp,
            Some(&cache_dir),
        );
        assert_eq!(
            st_i2.edge_hits, 1,
            "미변경 간선 000400->000200 1개는 캐시 히트해야 함"
        );
        assert_eq!(
            st_i2.edge_misses, 2,
            "신설 선두 간선 + dst1 변경 간선 2개만 재계산"
        );
        assert_eq!(
            collect_dir_bytes(&d_clean2.join("shards")),
            collect_dir_bytes(&d_inc2.join("shards"))
        );
        assert_eq!(
            fs::read(d_clean2.join("junyong_audit.jsonl")).unwrap(),
            fs::read(d_inc2.join("junyong_audit.jsonl")).unwrap()
        );

        // 3) dst_expired 변이 및 전역 Tarjan 순환 고리 생성 시에도 0-Diff 보장
        let mut exp3 = HashMap::new();
        exp3.insert("000200".into(), vec![(1000, 0, 0, [2024, 12, 31], true)]);
        let mut raw_jy3 = raw_jy2.clone();
        raw_jy3.push(json!({"src": "000100", "src_art": 1000, "src_para": 0, "dst": "000300", "dst_art": 1000, "dst_para": 0, "subs": [["위원장", "장관"]]}));
        let ed3 = edges(&raw_jy3, &byid2).unwrap();
        assert_eq!(ed3.len(), 2);

        let (d_clean3, _) = run_in("clean3", &[&dst1_v2, &dst2], &ed3, &srcs2, &exp3, None);
        let (d_inc3, st_i3) = run_in(
            "inc3",
            &[&dst1_v2, &dst2],
            &ed3,
            &srcs2,
            &exp3,
            Some(&cache_dir),
        );
        assert_eq!(
            st_i3.edge_misses, 2,
            "dst_expired 변경이 감지되어 두 간선 모두 무효화되어야 함 (0-FN)"
        );
        assert_eq!(
            collect_dir_bytes(&d_clean3.join("shards")),
            collect_dir_bytes(&d_inc3.join("shards"))
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// 자치법규(`fam@지자체명`) 준용 규범도 모법 base fam 으로 샤드 번호를 계산해야 한다.
    /// 원본 fam 을 쓰면 소비자 `fam_group_key` 가 모으는 base fam 샤드가 아닌 다른 샤드로 빠진다.
    #[test]
    fn propagate_ordinance_norm_shards_by_base_fam() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_junyong_ord_basefam_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sem")).unwrap();
        std::fs::create_dir_all(dir.join("shards")).unwrap();
        std::fs::write(
            dir.join("sem").join("L2.jsonl"),
            format!(
                "{{\"_meta\":true}}\n{}\n",
                json!({
                    "ok": true, "law": "L2", "art": 3000, "para": 1, "item": 0, "mok": 0,
                    "unit": "para", "role": "main", "sent": 1, "readings": 1, "refs": [],
                    "text": "위원장은 서류를 제출하여야 한다",
                    "ir": [{"mod": "OBL", "subj": "위원장", "obj": "서류", "verb": "제출하여야 한다", "conds": [], "args": [], "excs": []}]
                })
            ),
        )
        .unwrap();
        // 모법이 서울특별시 조례다: fam 은 `시험조례@서울특별시`.
        let src = json!({
            "id": "L1", "name": "시험조례", "kind": "조례", "org": "서울특별시", "level": 5,
            "articles": [{"code": 10000, "title": "", "text": "", "deleted": false,
                "paras": [{"no": 1, "text": "준용한다", "items": [], "deleted": false}]}]
        });
        assert_eq!(
            klaw_rec::rec::law_ctx(&src, None, None).unwrap().fam,
            "시험조례@서울특별시",
            "픽스처의 조례 fam"
        );
        let src_laws: HashMap<String, Value> = [("L1".to_string(), src)].into_iter().collect();
        let e = json!({
            "src": "L1", "src_art": 10000, "src_para": 1, "src_item": 0,
            "dst": "L2", "dst_art": 3000, "dst_para": 1, "dst_item": 0, "dst_mok": 0,
            "subs": [["위원장", "시장"]]
        });
        let env = JunyongEnv {
            out: &dir,
            style: Style::Std,
            chains: None,
            ord_deleg: None,
            knp: None,
            cache_dir: None,
            knp_sig: "",
        };
        let moved = propagate(&[e], &src_laws, &HashMap::new(), &env).unwrap();
        assert_eq!(moved, 1, "조례 준용 규범 1건이 전파되어야 한다");

        let mut files: Vec<String> = std::fs::read_dir(dir.join("shards"))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(files.len(), 1, "샤드 파일 1개: {files:?}");
        let body = std::fs::read_to_string(dir.join("shards").join(&files[0])).unwrap();
        let norm: Value = serde_json::from_str(body.lines().next().unwrap()).unwrap();
        assert_eq!(
            norm["fam"], "시험조례@서울특별시",
            "전파 규범의 fam 은 원본 조례 fam 이다: {norm}"
        );
        let (subj, act) = (
            norm["subj"].as_str().unwrap(),
            norm["act"].as_str().unwrap(),
        );
        let base_sk = klaw_rec::shard_of(&format!("시험조례|{subj}|{act}"));
        let raw_sk = klaw_rec::shard_of(&format!("시험조례@서울특별시|{subj}|{act}"));
        assert_ne!(
            base_sk, raw_sk,
            "픽스처가 base fam 샤드와 원본 fam 샤드를 구분해야 한다: {subj}/{act}"
        );
        assert_eq!(
            files[0],
            format!("norm-{base_sk:02}.jsonl"),
            "base fam 샤드에 기록되어야 한다"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
