//! `ksemcheck.sem_law(law)` 와 `_worker(job)` 의 sem 캐시 처리.

use crate::pyjson::{self, Style};
use klaw_rec::rec::KnpTable;
use klaw_rec::util::R;
use ksem_front::V;
use num_traits::ToPrimitive;
use rayon::prelude::*;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

/// 문장층 캐시·직렬화 I/O 누적 타이머(나노초) 및 샤드 내 정규화 문장 캐시 히트·미스 카운터.
pub static CACHE_IO_NS: AtomicU64 = AtomicU64::new(0);
pub static NORM_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
pub static NORM_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
pub static UNIT_PARSE_CALLS: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
thread_local! {
    static THREAD_UNIT_PARSE_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
pub static UNIT_CAS_HITS: AtomicU64 = AtomicU64::new(0);
pub static UNIT_CAS_MISSES: AtomicU64 = AtomicU64::new(0);
static SEM_FILE_OPENS: AtomicU64 = AtomicU64::new(0);
static LAWS_FILE_OPENS: AtomicU64 = AtomicU64::new(0);

/// 이번 프로세스 구간에서 개별 `sem/<id>.jsonl` 파일을 디스크에서 연 총 횟수 (#36 INV-10).
pub fn sem_file_open_count() -> u64 {
    SEM_FILE_OPENS.load(Ordering::Relaxed) + klaw_rec::read_sem_open_count()
}

pub fn reset_sem_file_open_count() {
    SEM_FILE_OPENS.store(0, Ordering::Relaxed);
    klaw_rec::reset_read_sem_open_count();
}

pub(crate) fn record_sem_file_open() {
    SEM_FILE_OPENS.fetch_add(1, Ordering::Relaxed);
}

/// 이번 프로세스 구간에서 `laws.jsonl` 입력 파일을 디스크에서 연 총 횟수 (#36).
pub fn laws_file_open_count() -> u64 {
    LAWS_FILE_OPENS.load(Ordering::Relaxed)
}

pub fn reset_laws_file_open_count() {
    LAWS_FILE_OPENS.store(0, Ordering::Relaxed);
}

pub fn record_laws_file_open() {
    LAWS_FILE_OPENS.fetch_add(1, Ordering::Relaxed);
}

/// 문장층 6개 세부 구간 누적 시간(나노초) 및 정규화 문장 캐시 집계 (`#456` Track `GPU-A`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SemPhaseStats {
    pub tagging_ns: u64,
    pub libkiwi_ns: u64,
    pub np_cyk_ns: u64,
    pub sent_earley_ns: u64,
    pub kbest_eval_ns: u64,
    pub cache_io_ns: u64,
    pub norm_cache_hits: u64,
    pub norm_cache_misses: u64,
}

impl SemPhaseStats {
    pub fn to_json_ms(&self) -> Value {
        let ms = |ns: u64| ((ns as f64 / 1_000_000.0) * 100.0).round() / 100.0;
        json!({
            "tagging_ms": ms(self.tagging_ns),
            "libkiwi_ms": ms(self.libkiwi_ns),
            "np_cyk_ms": ms(self.np_cyk_ns),
            "sent_earley_ms": ms(self.sent_earley_ns),
            "kbest_eval_ms": ms(self.kbest_eval_ns),
            "cache_io_ms": ms(self.cache_io_ns),
        })
    }
}

pub fn phase_stats() -> SemPhaseStats {
    SemPhaseStats {
        tagging_ns: ksem_front::grammar::TAGGING_NS.load(Ordering::Relaxed),
        libkiwi_ns: klaw_knp::LIBKIWI_NS.load(Ordering::Relaxed),
        np_cyk_ns: klaw_knp::NP_CYK_NS.load(Ordering::Relaxed),
        sent_earley_ns: ksem_front::grammar::SENT_EARLEY_NS.load(Ordering::Relaxed),
        kbest_eval_ns: ksem_front::grammar::KBEST_EVAL_NS.load(Ordering::Relaxed),
        cache_io_ns: CACHE_IO_NS.load(Ordering::Relaxed),
        norm_cache_hits: NORM_CACHE_HITS.load(Ordering::Relaxed),
        norm_cache_misses: NORM_CACHE_MISSES.load(Ordering::Relaxed),
    }
}

pub fn reset_phase_stats() {
    ksem_front::grammar::TAGGING_NS.store(0, Ordering::Relaxed);
    klaw_knp::LIBKIWI_NS.store(0, Ordering::Relaxed);
    klaw_knp::NP_CYK_NS.store(0, Ordering::Relaxed);
    ksem_front::grammar::SENT_EARLEY_NS.store(0, Ordering::Relaxed);
    ksem_front::grammar::KBEST_EVAL_NS.store(0, Ordering::Relaxed);
    CACHE_IO_NS.store(0, Ordering::Relaxed);
    NORM_CACHE_HITS.store(0, Ordering::Relaxed);
    NORM_CACHE_MISSES.store(0, Ordering::Relaxed);
    UNIT_PARSE_CALLS.store(0, Ordering::Relaxed);
    UNIT_CAS_HITS.store(0, Ordering::Relaxed);
    UNIT_CAS_MISSES.store(0, Ordering::Relaxed);
    reset_sem_file_open_count();
    reset_laws_file_open_count();
}

const NORM_SHARDS: usize = 64;
const NORM_SHARD_CAP: usize = 1024;

struct BoundedMap<V> {
    map: HashMap<String, Arc<V>>,
    order: VecDeque<String>,
}

impl<V> BoundedMap<V> {
    fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn get(&self, k: &str) -> Option<Arc<V>> {
        self.map.get(k).cloned()
    }

    fn insert(&mut self, k: String, v: Arc<V>) -> Arc<V> {
        if let Some(existing) = self.map.get(&k) {
            return existing.clone();
        }
        if self.map.len() >= NORM_SHARD_CAP {
            if let Some(old) = self.order.pop_front() {
                self.map.remove(&old);
            }
        }
        self.order.push_back(k.clone());
        self.map.insert(k, v.clone());
        v
    }
}

struct ShardedNormCache<V> {
    shards: [Mutex<BoundedMap<V>>; NORM_SHARDS],
}

impl<V> ShardedNormCache<V> {
    fn new() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::new(BoundedMap::new())),
        }
    }

    fn shard_idx(k: &str) -> usize {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        k.hash(&mut h);
        (h.finish() as usize) & (NORM_SHARDS - 1)
    }

    fn get(&self, k: &str) -> Option<Arc<V>> {
        self.shards[Self::shard_idx(k)].lock().unwrap().get(k)
    }

    fn insert(&self, k: String, v: Arc<V>) -> Arc<V> {
        self.shards[Self::shard_idx(&k)]
            .lock()
            .unwrap()
            .insert(k, v)
    }

    fn clear(&self) {
        for s in &self.shards {
            let mut g = s.lock().unwrap();
            g.map.clear();
            g.order.clear();
        }
    }
}

pub fn clear_in_memory_norm_caches() {
    NORM_TEXT_CACHE.clear();
    NORM_ITEM_CACHE.clear();
}

pub fn begin_unit_cas_batch(sem_dir: &Path) -> crate::unit_cas::UnitCasBatchGuard {
    crate::unit_cas::begin_batch(sem_dir)
}

/// 실행 컨텍스트별 격리 계측 카운터 (병렬 테스트·다중 워커 간 전역 원자 카운터 간섭 방지, `#37`).
#[derive(Default, Debug)]
pub struct SemExecStats {
    pub parse_calls: AtomicU64,
    pub cas_hits: AtomicU64,
    pub cas_misses: AtomicU64,
}

pub use crate::unit_cas::{BoundCodeDeltaSpec, BoundDeltaRuleFilter};

/// 문장층 실행 컨텍스트 (`#37` / `#54`): 커스텀 `TermTable`, 축 바인딩된 `BoundDeltaRuleFilter`/`BoundCodeDeltaSpec`, 영속 256-샤드 `UnitCas` 연동.
///
/// 캐시 격리 및 축 바인딩 계약 (`#54` N2 / Round 2 B-B1 / Round 3 B-R3-1 / Round 4 A-B1, B-B1, B-B2, A-N1, A-N3):
/// - 커스텀 `term_table: Some(tbl)` 은 프로세스 전역 `NORM_*_CACHE` 를 항상 우회하고, 기본 표(`term_table: None`, `kterm::TABLE`)도
///   `rules_ver` 가 활성 기본 규칙 해시(`active_default_rules_ver()`) 또는 그에 바인딩된 스냅샷과 일치할 때만 공유 캐시 계층을 사용한다.
/// - `UnitCas` 및 법령별 `sem/<id>.jsonl`/`_rec` 캐시는 `sem_dir/_rules_snap_<rules_ver>.json` 원문(단일 읽기 원문 바이트 `memcmp` 재검증)에서
///   재구성한 기준 표(`ref_tbl`)와 호출 표(`tbl` 또는 `kterm::TABLE`)가 명사 집합 및 실제 분석 대상 유닛/법령 표면(`apply`·`match_nouns`)에서
///   동치임이 검증될 때만 허용된다(가변 공개 필드 `report.loaded_subs` 변조에 의존하지 않음).
/// - 비바인딩 표(또는 스냅샷과 불일치하는 기본 표) 실행은 `UnitCas`·법령 캐시·`main::rec_hit` 재사용을 모두 우회하며,
///   산출물 교체 전 원자적 fail-closed 방식으로 `_unbound_tbl_<id>.marker` 사이드카를 기록(`symlink_metadata` 기반 감지)해 후속 오염 재사용을 원천 차단한다.
/// - 명시 `delta_filter`(`BoundDeltaRuleFilter`)와 `code_delta`(`BoundCodeDeltaSpec`)는 타입 수준에서 `(old_*, new_*)` 축을 필수 보유하며,
///   CAS 레코드(또는 법령 파일 `_meta`)의 실제 축이 `old_*` 와 일치하고 목표 축이 `new_*` 와 일치할 때만 적용된다.
///   축이 다른 혼합 연령 레코드는 오버라이드를 무시하고 레코드 자신의 축 기준 디스크 명세·스냅샷으로만 해소한다.
/// - 다수 법령을 연속 처리할 때는 `cmd_run` 과 동일하게 `begin_unit_cas_batch(sem_dir)` 가드를 유지해야
///   법령별 `owned_cas` 재디코드·재인코딩 I/O 증폭 없이 256-샤드를 단일 배치 플러시로 수렴시킨다 (`#54` B-N4).
pub struct SemExecCtx<'a> {
    pub version: &'a str,
    pub term_table: Option<&'a ksem_front::kterm::TermTable>,
    pub delta_filter: Option<BoundDeltaRuleFilter<'a>>,
    pub code_delta: Option<BoundCodeDeltaSpec<'a>>,
    pub unit_cas: Option<&'a crate::unit_cas::UnitCas>,
    pub stats: Option<&'a SemExecStats>,
}

static NORM_TEXT_CACHE: LazyLock<ShardedNormCache<Vec<Value>>> =
    LazyLock::new(ShardedNormCache::new);
static NORM_ITEM_CACHE: LazyLock<ShardedNormCache<(bool, Value)>> =
    LazyLock::new(ShardedNormCache::new);

#[inline]
fn norm_unit_cache_enabled() -> bool {
    static ENABLED: LazyLock<bool> =
        LazyLock::new(|| std::env::var("KLAW_SEM_UNIT_CACHE").ok().as_deref() != Some("0"));
    *ENABLED
}

#[inline]
fn disk_unit_cas_enabled() -> bool {
    static ENABLED: LazyLock<bool> =
        LazyLock::new(|| std::env::var("KLAW_SEM_UNIT_CAS").ok().as_deref() != Some("0"));
    *ENABLED
}

/// 단일 정규화 텍스트 유닛(원문·절·`knorm` 적용 결과)이 `ΔR` 리터럴 어간에 매칭될 가능성이 있는지 판정한다 (`0-FN`).
pub fn unit_may_be_affected_by_delta(text: &str, filter: &ksem_front::DeltaRuleFilter) -> bool {
    if filter.is_empty() || text.is_empty() {
        return false;
    }
    if filter.may_affect(text) {
        return true;
    }
    let (normed, _) = ksem_front::knorm::TABLE.apply(text);
    if normed != text && filter.may_affect(&normed) {
        return true;
    }
    for sent in ksem_front::lexer::sentences(text) {
        let body = ksem_front::lexer::strip_proviso(&sent).unwrap_or(sent.as_str());
        for cl in ksem_front::lexer::clauses(body) {
            if filter.may_affect(&cl) {
                return true;
            }
            let (ncl, _) = ksem_front::knorm::TABLE.apply(&cl);
            if ncl != cl && filter.may_affect(&ncl) {
                return true;
            }
        }
    }
    false
}

/// 조문 전체(조 본문·항·호·목 및 `clean(..., true/false)`·`knorm` 표면)에 대해 `ΔR` 매칭 가능성을 보수적으로 검사한다 (`0-FN`).
pub fn article_may_be_affected_by_delta(art: &Value, filter: &ksem_front::DeltaRuleFilter) -> bool {
    if flag_on(art.get("deleted")) || art_future(art) {
        return false;
    }
    if filter.is_empty() {
        return false;
    }
    let Some(at) = art.get("text").and_then(|v| v.as_str()) else {
        return true;
    };
    if !flag_on(art.get("no_sem")) {
        if unit_may_be_affected_by_delta(at, filter) {
            return true;
        }
        let ct = ksem_front::clean(at, true);
        if unit_may_be_affected_by_delta(&ct, filter) {
            return true;
        }
    }
    if art_no_sem_paras(art) {
        // #103: 제외되는 항이 ΔR 거짓 미스를 만들지 않는다 (조 본문은 위에서 검사).
        return false;
    }
    let Some(paras) = art.get("paras").and_then(|v| v.as_array()) else {
        return true;
    };
    for para in paras {
        if flag_on(para.get("deleted")) || klaw_rec::util::unit_future(para) {
            continue;
        }
        let Some(pt) = para.get("text").and_then(|v| v.as_str()) else {
            return true;
        };
        if !pt.is_empty() {
            if unit_may_be_affected_by_delta(pt, filter) {
                return true;
            }
            let ct = ksem_front::clean(pt, false);
            if unit_may_be_affected_by_delta(&ct, filter) {
                return true;
            }
        }
        let Some(items) = para.get("items").and_then(|v| v.as_array()) else {
            return true;
        };
        for it in items {
            let Some(itext) = it.get("text").and_then(|v| v.as_str()) else {
                return true;
            };
            let t = ksem_front::clean(itext, false);
            let ideleted =
                flag_on(it.get("deleted")) || klaw_rec::util::unit_future(it) || t == "삭제";
            if !ideleted && !t.is_empty() {
                if unit_may_be_affected_by_delta(itext, filter)
                    || unit_may_be_affected_by_delta(&t, filter)
                {
                    return true;
                }
            }
            if ideleted {
                continue;
            }
            match it.get("subs") {
                None => {}
                Some(Value::Array(subs)) => {
                    for sub in subs {
                        let Some(stext) = sub.get("text").and_then(|v| v.as_str()) else {
                            return true;
                        };
                        let st = ksem_front::clean(stext, false);
                        if !flag_on(sub.get("deleted"))
                            && !klaw_rec::util::unit_future(sub)
                            && !st.is_empty()
                            && st != "삭제"
                            && (unit_may_be_affected_by_delta(stext, filter)
                                || unit_may_be_affected_by_delta(&st, filter))
                        {
                            return true;
                        }
                    }
                }
                Some(_) => return true,
            }
        }
    }
    false
}

fn mem_cache_key(ctx: Option<&SemExecCtx<'_>>, cleaned: &str) -> String {
    match ctx {
        None => format!("default\0{cleaned}"),
        Some(c) => format!("{}\0global\0{cleaned}", c.version),
    }
}

fn parse_text_raw_with_prov(
    cleaned: &str,
    term_table: Option<&ksem_front::kterm::TermTable>,
) -> R<(Vec<Value>, Vec<ksem_front::Provenance12>)> {
    UNIT_PARSE_CALLS.fetch_add(1, Ordering::Relaxed);
    #[cfg(test)]
    THREAD_UNIT_PARSE_CALLS.with(|c| c.set(c.get() + 1));
    let pairs: Vec<(V, ksem_front::Provenance12)> = match term_table {
        Some(tbl) => ksem_front::analyze_text_with_prov_table(cleaned, false, tbl),
        None => ksem_front::analyze_cleaned_text(cleaned)
            .into_iter()
            .map(|v| {
                let p = ksem_front::prov::provenance_of_result(&v, "", None, false);
                (v, p)
            })
            .collect(),
    };
    let mut vals = Vec::with_capacity(pairs.len());
    let mut provs = Vec::with_capacity(pairs.len());
    for (v, p) in pairs {
        vals.push(v_to_json(v)?);
        provs.push(p);
    }
    Ok((vals, provs))
}

fn parse_item_raw_with_prov(
    cleaned: &str,
    term_table: Option<&ksem_front::kterm::TermTable>,
) -> R<(bool, Value, ksem_front::Provenance12)> {
    UNIT_PARSE_CALLS.fetch_add(1, Ordering::Relaxed);
    #[cfg(test)]
    THREAD_UNIT_PARSE_CALLS.with(|c| c.set(c.get() + 1));
    let (ok, r, p) = match term_table {
        Some(tbl) => ksem_front::analyze_item_with_prov_table(cleaned, tbl),
        None => {
            let (ok, r) = ksem_front::analyze_cleaned_item(cleaned);
            let p = ksem_front::prov::provenance_of_result(&r, cleaned, Some(ok), true);
            (ok, r, p)
        }
    };
    Ok((ok, v_to_json(r)?, p))
}

fn active_default_rules_ver() -> &'static str {
    static RV: LazyLock<String> = LazyLock::new(|| {
        ksem_front::kterm::active_rules_bytes()
            .map(|b| crate::rules_ver_from_kb_bytes(&b))
            .unwrap_or_default()
    });
    RV.as_str()
}

fn active_default_kb_str() -> Option<&'static str> {
    static KB: LazyLock<Option<String>> = LazyLock::new(|| {
        ksem_front::kterm::active_rules_bytes().and_then(|b| String::from_utf8(b).ok())
    });
    KB.as_deref()
}

struct SnapExpectedTable {
    kb_sha16: String,
    ref_tbl: ksem_front::kterm::TermTable,
    subs_count: usize,
    probe_corpus: String,
    expected_probe: (String, Vec<String>),
    fallback_singles: Vec<(String, String, String)>,
}

#[derive(Clone, PartialEq, Eq)]
struct SnapFileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
    created: Option<std::time::SystemTime>,
    #[cfg(unix)]
    unix_id: (u64, u64, i64, i64),
}

impl SnapFileStamp {
    fn from_symlink_meta(md: &std::fs::Metadata) -> Option<Self> {
        if md.file_type().is_symlink() || !md.is_file() {
            return None;
        }
        #[cfg(unix)]
        let unix_id = {
            use std::os::unix::fs::MetadataExt;
            (md.dev(), md.ino(), md.ctime(), md.ctime_nsec())
        };
        Some(Self {
            len: md.len(),
            modified: md.modified().ok(),
            created: md.created().ok(),
            #[cfg(unix)]
            unix_id,
        })
    }
}

type SnapExpectedCacheMap =
    HashMap<(std::path::PathBuf, String), (SnapFileStamp, Arc<SnapExpectedTable>)>;

static SNAP_EXPECTED_TABLE_CACHE: LazyLock<Mutex<SnapExpectedCacheMap>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 스냅샷 부재·손상 시 축출+재바인딩을 프로세스 내에서 직렬화한다 (`#54` Round 5 B2).
static RULES_REBIND_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn read_bytes_capped_no_hash(path: &Path, max_bytes: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if let Ok(md) = f.metadata() {
        if md.len() > max_bytes {
            return Err(format!("file exceeds cap ({} > {max_bytes})", md.len()));
        }
    }
    let mut buf = Vec::new();
    std::io::Read::take(f, max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > max_bytes {
        return Err(format!("file exceeds cap ({} > {max_bytes})", buf.len()));
    }
    Ok(buf)
}

fn load_snap_expected_table(sem_dir: &Path, rules_ver: &str) -> Option<Arc<SnapExpectedTable>> {
    if rules_ver.is_empty() || !crate::unit_cas::is_safe_ver_token(rules_ver) {
        return None;
    }
    let p = rules_snapshot_path(sem_dir, rules_ver)?;
    let key = (sem_dir.to_path_buf(), rules_ver.to_string());
    let Ok(md) = std::fs::symlink_metadata(&p) else {
        SNAP_EXPECTED_TABLE_CACHE.lock().unwrap().remove(&key);
        return None;
    };
    let stamp = SnapFileStamp::from_symlink_meta(&md);
    if let Some(st) = &stamp {
        if let Some((cached_st, arc)) = SNAP_EXPECTED_TABLE_CACHE.lock().unwrap().get(&key).cloned()
        {
            if &cached_st == st {
                return Some(arc);
            }
        }
    }
    let bytes = read_bytes_capped_no_hash(&p, MAX_RULES_SNAPSHOT_BYTES).ok()?;
    parse_and_verify_rules_snapshot_bytes(&bytes, rules_ver).ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    let obj = v.as_object()?;
    match obj.get("norm_json") {
        None | Some(Value::Null) => {}
        _ => return None,
    }
    let exp = match obj.get("kb_json") {
        None | Some(Value::Null) => SnapExpectedTable {
            kb_sha16: String::new(),
            ref_tbl: ksem_front::kterm::TermTable::empty(),
            subs_count: 0,
            probe_corpus: String::new(),
            expected_probe: (String::new(), Vec::new()),
            fallback_singles: Vec::new(),
        },
        Some(Value::String(kb_str)) => {
            let kb_sha16 = crate::rules_ver_from_kb_bytes(kb_str.as_bytes());
            let ref_tbl = ksem_front::kterm::TermTable::from_json(kb_str).ok()?;
            let kb_val: Value =
                serde_json::from_str(kb_str.strip_prefix('\u{feff}').unwrap_or(kb_str)).ok()?;
            let subs_count = ref_tbl.report.loaded_subs;
            let mut valid_pairs = Vec::with_capacity(subs_count);
            let mut seen_f = std::collections::HashSet::new();
            if let Some(arr) = kb_val.get("substitutions").and_then(|x| x.as_array()) {
                for item in arr {
                    let Some(io) = item.as_object() else { continue };
                    let (Some(f), Some(t)) = (
                        io.get("find").and_then(|x| x.as_str()),
                        io.get("to").and_then(|x| x.as_str()),
                    ) else {
                        continue;
                    };
                    if !seen_f.insert(f.to_string()) {
                        continue;
                    }
                    let want_lbl = format!("S:{f}->{t}");
                    let (got_t, got_lbls) = ref_tbl.apply(f);
                    if got_t == t && got_lbls.len() == 1 && got_lbls[0] == want_lbl {
                        valid_pairs.push((f.to_string(), t.to_string(), want_lbl));
                    }
                }
            }
            if valid_pairs.len() != subs_count {
                return None;
            }
            let probe_corpus = valid_pairs
                .iter()
                .map(|(f, _, _)| f.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let expected_probe = ref_tbl.apply(&probe_corpus);
            let covered: std::collections::HashSet<&str> =
                expected_probe.1.iter().map(String::as_str).collect();
            let fallback_singles: Vec<(String, String, String)> = valid_pairs
                .into_iter()
                .filter(|(_, _, lbl)| !covered.contains(lbl.as_str()))
                .collect();
            SnapExpectedTable {
                kb_sha16,
                ref_tbl,
                subs_count,
                probe_corpus,
                expected_probe,
                fallback_singles,
            }
        }
        _ => return None,
    };
    let arc = Arc::new(exp);
    let post_stamp = std::fs::symlink_metadata(&p)
        .ok()
        .and_then(|m| SnapFileStamp::from_symlink_meta(&m));
    // 읽기 전후 스탬프가 일치할 때만 캐시에 넣어 동시 파일 교체 TOCTOU 경합을 원천 차단한다 (`#54` Round 5 B-N2).
    if let (Some(pre_st), Some(post_st)) = (&stamp, post_stamp) {
        if pre_st == &post_st {
            let mut cache = SNAP_EXPECTED_TABLE_CACHE.lock().unwrap();
            if cache.len() >= 1024 {
                cache.clear();
            }
            cache.insert(key, (post_st, arc.clone()));
        }
    }
    Some(arc)
}

#[inline]
fn surface_equiv_one(
    s: &str,
    tbl: &ksem_front::kterm::TermTable,
    ref_tbl: &ksem_front::kterm::TermTable,
) -> bool {
    if s.is_empty() {
        return true;
    }
    let (ta, ua) = tbl.apply(s);
    let (tb, ub) = ref_tbl.apply(s);
    ta == tb && ua == ub && tbl.match_nouns(&ta) == ref_tbl.match_nouns(&tb)
}

/// 가변 공개 필드 `tbl.report.loaded_subs` 에 의존하지 않고, `ksem-front` 가 `TermTable` 을 호출하는
/// 모든 유닛 표면(원문·`knorm`·문장·단서·절·쉼표/세미콜론 분할 조각)에서 `tbl` 과 스냅샷 기준 표(`ref_tbl`)의
/// `apply` 및 `match_nouns` 결과가 100% 동일한지 O(|cleaned|) 에 직접 검증한다 (`#54` Round 4 A-N1 / A-N3).
fn unit_surfaces_equiv(
    cleaned: &str,
    tbl: &ksem_front::kterm::TermTable,
    ref_tbl: &ksem_front::kterm::TermTable,
) -> bool {
    if std::ptr::eq(tbl, ref_tbl) {
        return true;
    }
    if tbl.nouns.len() != ref_tbl.nouns.len() {
        return false;
    }
    if !surface_equiv_one(cleaned, tbl, ref_tbl) {
        return false;
    }
    let (normed, _) = ksem_front::knorm::TABLE.apply(cleaned);
    if normed != cleaned && !surface_equiv_one(&normed, tbl, ref_tbl) {
        return false;
    }
    for sent in ksem_front::lexer::sentences(cleaned) {
        let body = ksem_front::lexer::strip_proviso(&sent).unwrap_or(sent.as_str());
        for cl in ksem_front::lexer::clauses(body) {
            if !surface_equiv_one(&cl, tbl, ref_tbl) {
                return false;
            }
            let (ncl, _) = ksem_front::knorm::TABLE.apply(&cl);
            if ncl != cl && !surface_equiv_one(&ncl, tbl, ref_tbl) {
                return false;
            }
            if cl.contains([',', ';']) {
                for seg in cl.split([',', ';']) {
                    let seg = seg.trim();
                    if !seg.is_empty() {
                        if !surface_equiv_one(seg, tbl, ref_tbl) {
                            return false;
                        }
                        let (nseg, _) = ksem_front::knorm::TABLE.apply(seg);
                        if nseg != seg && !surface_equiv_one(&nseg, tbl, ref_tbl) {
                            return false;
                        }
                    }
                }
            }
        }
    }
    true
}

fn law_surfaces_equiv(
    law: &Value,
    tbl: &ksem_front::kterm::TermTable,
    ref_tbl: &ksem_front::kterm::TermTable,
) -> bool {
    let Some(arts) = law.get("articles").and_then(|v| v.as_array()) else {
        return true;
    };
    for art in arts {
        if art_no_sem_paras(art) {
            // #103: 분석에서 제외되는 이유·전문 표면이 TermTable 동치를 오격리하지 않는다.
            continue;
        }
        if let Some(at) = art.get("text").and_then(|v| v.as_str()) {
            let ct = ksem_front::clean(at, true);
            if !unit_surfaces_equiv(&ct, tbl, ref_tbl) {
                return false;
            }
        }
        if let Some(paras) = art.get("paras").and_then(|v| v.as_array()) {
            for p in paras {
                if let Some(pt) = p.get("text").and_then(|v| v.as_str()) {
                    let ct = ksem_front::clean(pt, false);
                    if !unit_surfaces_equiv(&ct, tbl, ref_tbl) {
                        return false;
                    }
                }
                if let Some(items) = p.get("items").and_then(|v| v.as_array()) {
                    for it in items {
                        if let Some(itx) = it.get("text").and_then(|v| v.as_str()) {
                            let ct = ksem_front::clean(itx, false);
                            if !unit_surfaces_equiv(&ct, tbl, ref_tbl) {
                                return false;
                            }
                        }
                        if let Some(subs) = it.get("subs").and_then(|v| v.as_array()) {
                            for sb in subs {
                                if let Some(stx) = sb.get("text").and_then(|v| v.as_str()) {
                                    let ct = ksem_front::clean(stx, false);
                                    if !unit_surfaces_equiv(&ct, tbl, ref_tbl) {
                                        return false;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    true
}

/// 법령 단위(1회/법령)에서 커스텀 `TermTable` 이 `_rules_snap_<rules_ver>.json` 과 전역 일치하고
/// 대상 법령의 모든 유닛 표면에서도 기준 표(`ref_tbl`)와 100% 동일하게 동작하는지 검증한다 (`#54` Round 3/4 B-R3-1, A-N3).
fn term_table_matches_rules_snapshot_for_law(
    sem_dir: &Path,
    rules_ver: &str,
    tbl: &ksem_front::kterm::TermTable,
    law: &Value,
) -> bool {
    let Some(exp) = load_snap_expected_table(sem_dir, rules_ver) else {
        return false;
    };
    if std::ptr::eq(tbl, &*ksem_front::kterm::TABLE) {
        return exp.kb_sha16 == active_default_rules_ver();
    }
    if tbl.nouns.len() != exp.ref_tbl.nouns.len()
        || tbl.report.loaded_subs != exp.subs_count
        || tbl.nouns != exp.ref_tbl.nouns
    {
        return false;
    }
    if !exp.probe_corpus.is_empty() && tbl.apply(&exp.probe_corpus) != exp.expected_probe {
        return false;
    }
    if !exp.fallback_singles.iter().all(|(f, want_t, want_lbl)| {
        let (got_t, got_lbls) = tbl.apply(f);
        &got_t == want_t && got_lbls.len() == 1 && &got_lbls[0] == want_lbl
    }) {
        return false;
    }
    law_surfaces_equiv(law, tbl, &exp.ref_tbl)
}

/// 디스크 부작용 없이 현재 `sem_dir` 의 스냅샷 기준으로 기본 표(`kterm::TABLE`)가 `version` 의 `rules_ver` 축과 호환되는지 검사한다 (`#54` Round 4 A-B1 / B-B1).
pub fn default_table_matches_version(sem_dir: &Path, version: &str) -> bool {
    let Some((_, rules_ver)) = split_version_axes_checked(version) else {
        return false;
    };
    default_table_matches_rules_ver_readonly(sem_dir, rules_ver)
}

/// `sem/<lid>.jsonl` 첫 줄 메타에 `version` 이 기록돼 있을 때 그 `rules_ver` 스냅샷이 활성 기본 표(`kterm::TABLE`)와 호환되는지 검사한다 (`#54` Round 4 A-B1 / B-B1).
pub fn sem_file_matches_default_table(sem_dir: &Path, lid: &str) -> bool {
    let p = sem_dir.join(format!("{lid}.jsonl"));
    match peek_cached_file_version_axes(&p) {
        Some((_, rules_ver)) => default_table_matches_rules_ver_readonly(sem_dir, &rules_ver),
        // 법령 파일이 아예 없으면 호출자(`rec_hit`)의 존재 검사에 맡긴다. 파일이 존재하는데
        // 첫 줄 `_meta` 를 읽을 수 없으면(손상·절단·상한 초과) 어느 `rules_ver` 축의 산출물인지
        // 단정할 수 없으므로 기본 표 호환으로 보지 않는다(fail-closed, `#54` Round 6 B-B1).
        None => matches!(
            std::fs::symlink_metadata(&p),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound
        ),
    }
}

fn sem_dir_has_any_artifact_for_rules_ver(sem_dir: &Path, rules_ver: &str) -> bool {
    if crate::unit_cas::cas_has_any_record_for_rules_ver(sem_dir, rules_ver) {
        return true;
    }
    let seg_m = sem_dir.join(klaw_rec::segpack::SEM_REC_MANIFEST_FILE);
    if std::fs::symlink_metadata(&seg_m).is_ok() {
        let matches_or_corrupt = match klaw_rec::segpack::SemRecManifest::try_load_pair(sem_dir) {
            Ok(Some((m, _))) => split_version_axes(&m.sem_version).1 == rules_ver,
            Ok(None) | Err(_) => true,
        };
        if matches_or_corrupt {
            return true;
        }
    }
    if let Ok(rd) = std::fs::read_dir(sem_dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            // 첫 줄 메타를 파싱할 수 없는 `*.jsonl` 도 활성 축출 경로(`purge_all_artifacts_for_rules_ver`,
            // `map_or(true, ..)`)와 같은 기준으로 산출물 증거에 포함해 과잉 무효화(미스) 방향으로만
            // 떨어뜨린다 (`#54` Round 6 B-B1, INV-03/INV-05).
            if !name.starts_with('_')
                && name.ends_with(".jsonl")
                && peek_cached_file_version_axes(&p).map_or(true, |(_, rv)| rv == rules_ver)
            {
                return true;
            }
        }
    }
    false
}

fn purge_all_artifacts_for_rules_ver(sem_dir: &Path, rules_ver: &str) {
    crate::unit_cas::cas_purge_rules_ver(sem_dir, rules_ver);
    let rec_dir = sem_dir.join("_rec");
    let mut removed_any_law = false;
    if let Ok(rd) = std::fs::read_dir(sem_dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with('_')
                && name.ends_with(".jsonl")
                && peek_cached_file_version_axes(&p).map_or(true, |(_, rv)| rv == rules_ver)
            {
                let _ = std::fs::remove_file(&p);
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(&rec_dir, stem));
                }
                removed_any_law = true;
            }
        }
    }
    let seg_m = sem_dir.join(klaw_rec::segpack::SEM_REC_MANIFEST_FILE);
    let manifest_matches_or_corrupt = if std::fs::symlink_metadata(&seg_m).is_ok() {
        match klaw_rec::segpack::SemRecManifest::try_load_pair(sem_dir) {
            Ok(Some((m, _))) => split_version_axes(&m.sem_version).1 == rules_ver,
            Ok(None) | Err(_) => true,
        }
    } else {
        false
    };
    if removed_any_law || manifest_matches_or_corrupt {
        let _ = std::fs::remove_file(sem_dir.join("_rec_index.pkl"));
        let _ = std::fs::remove_file(seg_m);
        let _ = std::fs::remove_file(sem_dir.join(klaw_rec::segpack::REC_BLOBS_PACK_FILE));
    }
}

fn default_table_matches_rules_ver_readonly(sem_dir: &Path, rules_ver: &str) -> bool {
    if rules_ver.is_empty() {
        return true;
    }
    let active_rv = active_default_rules_ver();
    if !active_rv.is_empty() && rules_ver == active_rv {
        return true;
    }
    if is_16_lower_hex(rules_ver) {
        return false;
    }
    if !crate::unit_cas::is_safe_ver_token(rules_ver) {
        return false;
    }
    let Some(snap_p) = rules_snapshot_path(sem_dir, rules_ver) else {
        return false;
    };
    if let Some(exp) = load_snap_expected_table(sem_dir, rules_ver) {
        return !active_rv.is_empty() && exp.kb_sha16 == active_rv;
    }
    // 스냅샷 파일이 손상/깨진 링크로 존재하거나, 스냅샷이 삭제된 상태에서 이미 해당 `rules_ver` 산출물이 남아 있으면
    // 읽기 전용 검사(`rec_hit` 등)에서는 절대 기본 표 호환으로 단정하지 않고 미스(과잉 무효화)로 떨어뜨린다 (`#54` Round 5 A-B2 / B-B1).
    if std::fs::symlink_metadata(&snap_p).is_ok() {
        return false;
    }
    !sem_dir_has_any_artifact_for_rules_ver(sem_dir, rules_ver)
}

/// 기본 표(`term_table: None`, `kterm::TABLE`)가 지정한 `(sem_dir, rules_ver)` 캐시 축과 일치하는지 검증하고,
/// 심볼릭 `rules_ver` 스냅샷이 부재·손상일 때는 해당 `rules_ver` 의 기존 CAS·법령·`_rec` 잔재를 먼저 전수 축출한 뒤
/// 활성 기본 표 스냅샷을 원자적으로 바인딩한다 (`#54` Round 4/5 A-B1, A-B2, B-B1).
fn default_table_matches_rules_ver(sem_dir: &Path, rules_ver: &str) -> bool {
    if rules_ver.is_empty() {
        return true;
    }
    let active_rv = active_default_rules_ver();
    if !active_rv.is_empty() && rules_ver == active_rv {
        return true;
    }
    if is_16_lower_hex(rules_ver) || !crate::unit_cas::is_safe_ver_token(rules_ver) {
        return false;
    }
    if let Some(exp) = load_snap_expected_table(sem_dir, rules_ver) {
        return !active_rv.is_empty() && exp.kb_sha16 == active_rv;
    }
    // 락 획득 후 스냅샷을 다시 확인해, 다른 작업자가 이미 바인딩한 스냅샷과 새로 쓴 법령 파일을
    // 뒤늦게 축출하는 병렬 작업자 경합을 막는다 (`#54` Round 5 B2).
    let _g = RULES_REBIND_LOCK.lock().unwrap();
    if let Some(exp) = load_snap_expected_table(sem_dir, rules_ver) {
        return !active_rv.is_empty() && exp.kb_sha16 == active_rv;
    }
    // 스냅샷이 부재하거나 손상된 경우: 이전 바인딩 커스텀 표가 남겼을 수 있는 동일 `rules_ver` 산출물을 무조건 축출한다.
    purge_all_artifacts_for_rules_ver(sem_dir, rules_ver);
    if sem_dir.is_dir() {
        let Some(kb_s) = active_default_kb_str() else {
            return false;
        };
        if let Some(snap_p) = rules_snapshot_path(sem_dir, rules_ver) {
            if std::fs::symlink_metadata(&snap_p).is_ok() {
                let _ = std::fs::remove_file(&snap_p);
            }
        }
        return persist_rules_snapshot(sem_dir, rules_ver, None, Some(kb_s)).is_ok();
    }
    true
}

fn unbound_table_marker_path(sem_dir: &Path, law_id: &str) -> std::path::PathBuf {
    sem_dir.join(format!("_unbound_tbl_{law_id}.marker"))
}

/// 깨진 심볼릭 링크를 포함해 비바인딩 커스텀 표 사이드카 마커가 파일시스템 엔트리로 존재하는지 확인한다 (`#54` Round 4 B-B1 / B-B2).
pub fn has_unbound_table_marker(sem_dir: &Path, law_id: &str) -> bool {
    std::fs::symlink_metadata(unbound_table_marker_path(sem_dir, law_id)).is_ok()
}

fn unsynced_dir_marker_path(sem_dir: &Path, law_id: &str) -> std::path::PathBuf {
    sem_dir.join(format!("_unsynced_dir_{law_id}.marker"))
}

/// `rename` 직후 부모 디렉터리 `fsync` 에 실패한 산출물의 미확정 사이드카 마커 존재 여부 (`#81` blk2).
/// 마커가 남아 있으면 증분 재시도가 `Exact`/`_rec`/`pack` 캐시 히트로 건너뛰지 않고 재게시 및 디렉터리 동기화를 강제한다.
pub fn has_unsynced_dir_marker(sem_dir: &Path, law_id: &str) -> bool {
    std::fs::symlink_metadata(unsynced_dir_marker_path(sem_dir, law_id)).is_ok()
}

fn mark_unsynced_dir_or_unlink_published(sem_dir: &Path, published_path: &Path) {
    if let Some(stem) = published_path.file_stem().and_then(|s| s.to_str()) {
        let marker = unsynced_dir_marker_path(sem_dir, stem);
        // 고유 임시 파일에 쓴 뒤 `rename` 으로 교체한다. 미리 놓인 심링크가 있으면 `rename` 이 심링크
        // 자체를 바꿔치기하므로 심링크가 가리키는 대상 파일을 덮어쓰지 않는다 (`#81` validNB).
        if crate::unit_cas::atomic_write_bytes(&marker, b"1").is_ok() {
            return;
        }
    }
    let _ = std::fs::remove_file(published_path);
}

fn cas_allowed_for_unit(
    cleaned: &str,
    c: &SemExecCtx<'_>,
    cas: &crate::unit_cas::UnitCas,
    rules_ver: &str,
) -> bool {
    match c.term_table {
        None => default_table_matches_rules_ver(cas.sem_dir(), rules_ver),
        Some(tbl) => {
            let Some(exp) = load_snap_expected_table(cas.sem_dir(), rules_ver) else {
                return false;
            };
            if std::ptr::eq(tbl, &*ksem_front::kterm::TABLE) {
                return exp.kb_sha16 == active_default_rules_ver();
            }
            if tbl.nouns.len() != exp.ref_tbl.nouns.len()
                || tbl.report.loaded_subs != exp.subs_count
            {
                return false;
            }
            if exp.subs_count <= 64 {
                if tbl.nouns != exp.ref_tbl.nouns {
                    return false;
                }
                if !exp.probe_corpus.is_empty()
                    && tbl.apply(&exp.probe_corpus) != exp.expected_probe
                {
                    return false;
                }
                if !exp.fallback_singles.iter().all(|(f, want_t, want_lbl)| {
                    let (got_t, got_lbls) = tbl.apply(f);
                    &got_t == want_t && got_lbls.len() == 1 && &got_lbls[0] == want_lbl
                }) {
                    return false;
                }
            }
            unit_surfaces_equiv(cleaned, tbl, &exp.ref_tbl)
        }
    }
}

fn mem_cache_allowed_for_ctx(ctx: Option<&SemExecCtx<'_>>) -> bool {
    if !norm_unit_cache_enabled() {
        return false;
    }
    match ctx {
        None => true,
        Some(c) => {
            if c.term_table.is_some() {
                return false;
            }
            let (_, rv) = split_version_axes(c.version);
            rv.is_empty() || rv == active_default_rules_ver()
        }
    }
}

fn analyze_text_cached_with_ctx(cleaned: &str, ctx: Option<&SemExecCtx<'_>>) -> R<Arc<Vec<Value>>> {
    let use_mem = mem_cache_allowed_for_ctx(ctx);
    let mkey = if use_mem {
        let k = mem_cache_key(ctx, cleaned);
        if let Some(hit) = NORM_TEXT_CACHE.get(&k) {
            NORM_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
            return Ok(hit);
        }
        Some(k)
    } else {
        None
    };

    let mut allow_cas_store = false;
    if let Some(c) = ctx {
        if let Some(cas) = c.unit_cas {
            let (want_code, want_rules) = split_version_axes(c.version);
            if !want_code.is_empty() && cas_allowed_for_unit(cleaned, c, cas, want_rules) {
                allow_cas_store = true;
                if let Some(rows) = cas.lookup_text(
                    cleaned,
                    want_code,
                    want_rules,
                    c.delta_filter,
                    c.code_delta,
                    unit_may_be_affected_by_delta,
                    resolve_delta_filter_for_sem_dir,
                ) {
                    UNIT_CAS_HITS.fetch_add(1, Ordering::Relaxed);
                    if let Some(st) = c.stats {
                        st.cas_hits.fetch_add(1, Ordering::Relaxed);
                    }
                    NORM_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
                    let arc = Arc::new(rows);
                    return Ok(match mkey {
                        Some(k) => NORM_TEXT_CACHE.insert(k, arc),
                        None => arc,
                    });
                }
                UNIT_CAS_MISSES.fetch_add(1, Ordering::Relaxed);
                if let Some(st) = c.stats {
                    st.cas_misses.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    if use_mem {
        NORM_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    }
    if let Some(st) = ctx.and_then(|c| c.stats) {
        st.parse_calls.fetch_add(1, Ordering::Relaxed);
    }
    let (vals, provs) = parse_text_raw_with_prov(cleaned, ctx.and_then(|c| c.term_table))?;
    if allow_cas_store {
        if let Some(c) = ctx {
            if let Some(cas) = c.unit_cas {
                let (code_ver, rules_ver) = split_version_axes(c.version);
                if !code_ver.is_empty() {
                    cas.store_text(cleaned, code_ver, rules_ver, &provs, &vals);
                }
            }
        }
    }
    let arc = Arc::new(vals);
    Ok(match mkey {
        Some(k) => NORM_TEXT_CACHE.insert(k, arc),
        None => arc,
    })
}

fn analyze_item_cached_with_ctx(
    cleaned: &str,
    ctx: Option<&SemExecCtx<'_>>,
) -> R<Arc<(bool, Value)>> {
    let use_mem = mem_cache_allowed_for_ctx(ctx);
    let mkey = if use_mem {
        let k = mem_cache_key(ctx, cleaned);
        if let Some(hit) = NORM_ITEM_CACHE.get(&k) {
            NORM_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
            return Ok(hit);
        }
        Some(k)
    } else {
        None
    };

    let mut allow_cas_store = false;
    if let Some(c) = ctx {
        if let Some(cas) = c.unit_cas {
            let (want_code, want_rules) = split_version_axes(c.version);
            if !want_code.is_empty() && cas_allowed_for_unit(cleaned, c, cas, want_rules) {
                allow_cas_store = true;
                if let Some(pair) = cas.lookup_item(
                    cleaned,
                    want_code,
                    want_rules,
                    c.delta_filter,
                    c.code_delta,
                    unit_may_be_affected_by_delta,
                    resolve_delta_filter_for_sem_dir,
                ) {
                    UNIT_CAS_HITS.fetch_add(1, Ordering::Relaxed);
                    if let Some(st) = c.stats {
                        st.cas_hits.fetch_add(1, Ordering::Relaxed);
                    }
                    NORM_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
                    let arc = Arc::new(pair);
                    return Ok(match mkey {
                        Some(k) => NORM_ITEM_CACHE.insert(k, arc),
                        None => arc,
                    });
                }
                UNIT_CAS_MISSES.fetch_add(1, Ordering::Relaxed);
                if let Some(st) = c.stats {
                    st.cas_misses.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }

    if use_mem {
        NORM_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
    }
    if let Some(st) = ctx.and_then(|c| c.stats) {
        st.parse_calls.fetch_add(1, Ordering::Relaxed);
    }
    let (ok, val, prov) = parse_item_raw_with_prov(cleaned, ctx.and_then(|c| c.term_table))?;
    if allow_cas_store {
        if let Some(c) = ctx {
            if let Some(cas) = c.unit_cas {
                let (code_ver, rules_ver) = split_version_axes(c.version);
                if !code_ver.is_empty() {
                    cas.store_item(cleaned, code_ver, rules_ver, prov, ok, &val);
                }
            }
        }
    }
    let arc = Arc::new((ok, val));
    Ok(match mkey {
        Some(k) => NORM_ITEM_CACHE.insert(k, arc),
        None => arc,
    })
}

pub fn rules_snapshot_path(sem_dir: &Path, rules_ver: &str) -> Option<std::path::PathBuf> {
    if !crate::unit_cas::is_safe_ver_token(rules_ver) {
        return None;
    }
    Some(sem_dir.join(format!("_rules_snap_{rules_ver}.json")))
}

fn is_16_lower_hex(s: &str) -> bool {
    s.len() == 16
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub fn rules_snapshot_content_sha256(
    rules_ver: &str,
    norm_json: Option<&str>,
    kb_json: Option<&str>,
) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-rules-snap-v2\0");
    h.update((rules_ver.len() as u32).to_le_bytes());
    h.update(rules_ver.as_bytes());
    match norm_json {
        Some(n) => {
            h.update([1u8]);
            h.update((n.len() as u64).to_le_bytes());
            h.update(n.as_bytes());
        }
        None => h.update([0u8]),
    }
    match kb_json {
        Some(k) => {
            h.update([1u8]);
            h.update((k.len() as u64).to_le_bytes());
            h.update(k.as_bytes());
        }
        None => h.update([0u8]),
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn clear_delta_filter_cache() {
    let mut g = DELTA_FILTER_CACHE.lock().unwrap();
    g.map.clear();
    g.order.clear();
}

fn parse_and_verify_rules_snapshot_bytes(
    bytes: &[u8],
    rules_ver: &str,
) -> Result<(ksem_front::RuleTableSnapshot, String), String> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let obj = v
        .as_object()
        .ok_or_else(|| "snapshot must be JSON object".to_string())?;
    if obj.get("schema").and_then(|x| x.as_u64()) != Some(2) {
        return Err("snapshot schema != 2".into());
    }
    if obj.get("rules_ver").and_then(|x| x.as_str()) != Some(rules_ver) {
        return Err("snapshot rules_ver mismatch".into());
    }
    let stored_sha = obj
        .get("content_sha256")
        .and_then(|x| x.as_str())
        .ok_or_else(|| "missing content_sha256".to_string())?;
    let norm_opt = match obj.get("norm_json") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return Err("norm_json must be string or null".into()),
    };
    let kb_opt = match obj.get("kb_json") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return Err("kb_json must be string or null".into()),
    };
    let want_sha = rules_snapshot_content_sha256(rules_ver, norm_opt, kb_opt);
    if stored_sha != want_sha {
        return Err("snapshot content_sha256 mismatch".into());
    }
    // 프로덕션 16자리 소문자 hex `rules_ver`(`rules_ver_from_kb_bytes`)에 대해서는
    // `norm_json` 추가 우회를 금지(`norm_opt.is_none()` 강제)하고 `kb_json` 원문 해시와 `rules_ver` 의 직접 일치를 강제한다 (#54 A-B2).
    if is_16_lower_hex(rules_ver) {
        if norm_opt.is_some() {
            return Err("16-hex rules_ver prohibits non-null norm_json".into());
        }
        let kb_s =
            kb_opt.ok_or_else(|| "16-hex rules_ver requires non-null kb_json".to_string())?;
        let actual_rv = crate::rules_ver_from_kb_bytes(kb_s.as_bytes());
        if actual_rv != rules_ver {
            return Err(format!(
                "kb_json hash mismatch ({actual_rv} != {rules_ver})"
            ));
        }
    }
    let snap = ksem_front::RuleTableSnapshot::from_json_pair(norm_opt, kb_opt)?;
    Ok((snap, want_sha))
}

const MAX_RULES_SNAPSHOT_BYTES: u64 = 32 * 1024 * 1024;

/// 지정한 `rules_ver` 의 규칙표 원문(`norm_json`, `kb_json`)을 원자적으로 `sem_dir/_rules_snap_<rules_ver>.json` 에 영속화한다 (#37 / #54).
/// 기존 파일이 있더라도 무결성 및 `content_sha256` 대조에 실패하면 즉시 원자적으로 재기록한다 (`INV-03`/`INV-07`).
pub fn persist_rules_snapshot(
    sem_dir: &Path,
    rules_ver: &str,
    norm_json: Option<&str>,
    kb_json: Option<&str>,
) -> Result<std::path::PathBuf, String> {
    if is_16_lower_hex(rules_ver) {
        if norm_json.is_some() {
            return Err(
                "persist_rules_snapshot: 16-hex rules_ver prohibits non-null norm_json".into(),
            );
        }
        let kb_s =
            kb_json.ok_or_else(|| "16-hex rules_ver requires non-null kb_json".to_string())?;
        let actual_rv = crate::rules_ver_from_kb_bytes(kb_s.as_bytes());
        if actual_rv != rules_ver {
            return Err(format!(
                "persist_rules_snapshot kb_json hash mismatch ({actual_rv} != {rules_ver})"
            ));
        }
    }
    let _ = ksem_front::RuleTableSnapshot::from_json_pair(norm_json, kb_json)?;
    let dst = rules_snapshot_path(sem_dir, rules_ver)
        .ok_or_else(|| format!("유효하지 않은 rules_ver 토큰: {rules_ver:?}"))?;
    let want_sha = rules_snapshot_content_sha256(rules_ver, norm_json, kb_json);
    if dst.is_file() {
        if let Ok((existing_bytes, _)) =
            crate::unit_cas::read_file_capped(&dst, MAX_RULES_SNAPSHOT_BYTES)
        {
            if let Ok((_, existing_sha)) =
                parse_and_verify_rules_snapshot_bytes(&existing_bytes, rules_ver)
            {
                if existing_sha == want_sha {
                    return Ok(dst);
                }
            }
        }
    }
    // 기존 스냅샷과 해시가 다르거나 기존 스냅샷이 삭제·손상된 뒤 새로 바인딩할 때는 해당 `rules_ver` 의 기존 CAS·법령·`_rec` 잔재를 전수 축출한다 (`#54` Round 4/5 A-B1, A-B2, B-B1).
    if !is_16_lower_hex(rules_ver) {
        purge_all_artifacts_for_rules_ver(sem_dir, rules_ver);
    }
    SNAP_EXPECTED_TABLE_CACHE
        .lock()
        .unwrap()
        .remove(&(sem_dir.to_path_buf(), rules_ver.to_string()));
    let payload = serde_json::to_vec(&json!({
        "schema": 2,
        "rules_ver": rules_ver,
        "norm_json": norm_json,
        "kb_json": kb_json,
        "content_sha256": want_sha,
    }))
    .map_err(|e| e.to_string())?;
    crate::unit_cas::atomic_write_bytes(&dst, &payload)?;
    clear_delta_filter_cache();
    Ok(dst)
}

/// 현재 프로세스의 활성 지식베이스 규칙(`kterm::active_rules_bytes()`) 해시가 `version` 의 `rules_ver` 와 일치할 때만
/// 스냅샷을 자동 기록한다 (#37).
pub fn persist_active_rules_snapshot(sem_dir: &Path, version: &str) {
    let Some((_, want_rules_ver)) = split_version_axes_checked(version) else {
        return;
    };
    if want_rules_ver.is_empty() {
        return;
    }
    let Some(kb_bytes) = ksem_front::kterm::active_rules_bytes() else {
        return;
    };
    if crate::rules_ver_from_kb_bytes(&kb_bytes) != want_rules_ver {
        return;
    }
    let Ok(kb_str) = std::str::from_utf8(&kb_bytes) else {
        return;
    };
    if let Err(e) = persist_rules_snapshot(sem_dir, want_rules_ver, None, Some(kb_str)) {
        eprintln!(
            "klaw-sem: 경고: 규칙 스냅샷 기록 실패({}): {e}",
            sem_dir.display()
        );
    }
}

pub fn load_rules_snapshot(
    sem_dir: &Path,
    rules_ver: &str,
) -> Option<ksem_front::RuleTableSnapshot> {
    let p = rules_snapshot_path(sem_dir, rules_ver)?;
    if !p.exists() {
        return None;
    }
    let (bytes, _) = match crate::unit_cas::read_file_capped(&p, MAX_RULES_SNAPSHOT_BYTES) {
        Ok(pair) => pair,
        Err(why) => {
            eprintln!(
                "klaw-sem: 경고: 규칙 스냅샷 읽기/상한 검증 실패({}) — 폐기 후 폴백합니다: {why}",
                p.display()
            );
            let _ = std::fs::remove_file(&p);
            clear_delta_filter_cache();
            return None;
        }
    };
    match parse_and_verify_rules_snapshot_bytes(&bytes, rules_ver) {
        Ok((snap, _)) => Some(snap),
        Err(why) => {
            eprintln!(
                "klaw-sem: 경고: 규칙 스냅샷 손상({}) — 폐기 후 비-A 조문 전체 재파싱으로 폴백합니다: {why}",
                p.display()
            );
            let _ = std::fs::remove_file(&p);
            clear_delta_filter_cache();
            None
        }
    }
}

const MAX_SEEN_CODE_VERS: usize = 512;

#[derive(Debug, Clone)]
struct ActiveSemState {
    code_ver: String,
    rules_ver: String,
    unit_core_hash: String,
    auto_zero_epoch: String,
    seen_code_vers: Vec<String>,
}

impl ActiveSemState {
    fn compute_sha256(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"klaw-active-sem-state-v2\0");
        for f in [
            self.code_ver.as_str(),
            self.rules_ver.as_str(),
            self.unit_core_hash.as_str(),
            self.auto_zero_epoch.as_str(),
        ] {
            h.update((f.len() as u32).to_le_bytes());
            h.update(f.as_bytes());
        }
        if !self.seen_code_vers.is_empty() {
            h.update((self.seen_code_vers.len() as u32).to_le_bytes());
            for cv in &self.seen_code_vers {
                h.update((cv.len() as u32).to_le_bytes());
                h.update(cv.as_bytes());
            }
        }
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }
}

fn active_sem_state_path(sem_dir: &Path) -> std::path::PathBuf {
    sem_dir.join("_active_sem_state.json")
}

fn read_active_sem_state(sem_dir: &Path) -> Option<ActiveSemState> {
    let p = active_sem_state_path(sem_dir);
    if !p.exists() {
        return None;
    }
    let parsed = crate::unit_cas::read_file_capped(&p, crate::unit_cas::MAX_SMALL_SPEC_BYTES)
        .and_then(|(bytes, _)| {
            let v: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            let obj = v
                .as_object()
                .ok_or_else(|| "active_sem_state must be object".to_string())?;
            if obj.get("schema").and_then(|x| x.as_u64()) != Some(2) {
                return Err("active_sem_state schema != 2".into());
            }
            let code_ver = obj
                .get("code_ver")
                .and_then(|x| x.as_str())
                .filter(|s| crate::unit_cas::is_safe_ver_token(s))
                .ok_or_else(|| "invalid code_ver".to_string())?
                .to_string();
            let rules_ver = obj
                .get("rules_ver")
                .and_then(|x| x.as_str())
                .ok_or_else(|| "missing rules_ver".to_string())?;
            if !rules_ver.is_empty() && !crate::unit_cas::is_safe_ver_token(rules_ver) {
                return Err("invalid rules_ver".into());
            }
            let unit_core_hash = obj
                .get("unit_core_hash")
                .and_then(|x| x.as_str())
                .filter(|s| crate::unit_cas::is_safe_ver_token(s))
                .ok_or_else(|| "invalid unit_core_hash".to_string())?
                .to_string();
            let auto_zero_epoch = obj
                .get("auto_zero_epoch")
                .and_then(|x| x.as_str())
                .filter(|s| crate::unit_cas::is_safe_ver_token(s))
                .ok_or_else(|| "invalid auto_zero_epoch".to_string())?
                .to_string();
            let mut seen_code_vers = Vec::new();
            if let Some(sv) = obj.get("seen_code_vers") {
                let arr = sv
                    .as_array()
                    .ok_or_else(|| "seen_code_vers must be array".to_string())?;
                if arr.len() > MAX_SEEN_CODE_VERS {
                    return Err("seen_code_vers exceeds MAX_SEEN_CODE_VERS".into());
                }
                for item in arr {
                    let s = item
                        .as_str()
                        .filter(|s| crate::unit_cas::is_safe_ver_token(s))
                        .ok_or_else(|| "invalid token in seen_code_vers".to_string())?;
                    if !seen_code_vers.iter().any(|x| x == s) {
                        seen_code_vers.push(s.to_string());
                    }
                }
            }
            let st = ActiveSemState {
                code_ver,
                rules_ver: rules_ver.to_string(),
                unit_core_hash,
                auto_zero_epoch,
                seen_code_vers,
            };
            let stored_sha = obj
                .get("state_sha256")
                .and_then(|x| x.as_str())
                .ok_or_else(|| "missing state_sha256".to_string())?;
            if stored_sha != st.compute_sha256() {
                return Err("active_sem_state state_sha256 mismatch".into());
            }
            Ok(st)
        });
    match parsed {
        Ok(st) => Some(st),
        Err(why) => {
            eprintln!(
                "klaw-sem: 경고: _active_sem_state.json 손상({}) — 폐기합니다: {why}",
                p.display()
            );
            let _ = std::fs::remove_file(&p);
            None
        }
    }
}

fn mint_epoch_token(seed: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-auto-zero-epoch-v2\0");
    h.update(seed.as_bytes());
    let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    format!("ep_{}", &hex[..32])
}

/// `_code_layers_<cur>.json` 손상·유실 상태에서 과거 등장 증거가 발견되거나 비명시 중단 복구가 필요할 때
/// 기존 어느 세대 에포크와도 절대 충돌하지 않는 고유 복구 에포크를 발급해 과잉 무효화(미스)로만 수렴시킨다 (`#54` Round 3 B-R3-2).
fn mint_unique_recovery_epoch(cur_unit_core: &str, cur_code_ver: &str) -> String {
    static RECOVERY_SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = RECOVERY_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    mint_epoch_token(&format!(
        "recovery:{cur_unit_core}:{cur_code_ver}:{}:{nanos}:{seq}",
        std::process::id()
    ))
}

/// 지정한 도착 세대(`cur_code_ver`)를 목표로 하는 기존 디스크 `_code_delta_*_to_<cur>.json` 중
/// 비-영(non-zero) 명세가 하나라도 존재하는지 검사한다 (`#54` Round 2 B-N2 중단 복구 보호).
fn has_any_nonzero_incoming_code_delta(sem_dir: &Path, cur_code_ver: &str) -> bool {
    let suffix = format!("_to_{cur_code_ver}.json");
    let Ok(rd) = std::fs::read_dir(sem_dir) else {
        return false;
    };
    for ent in rd.flatten() {
        let fname = ent.file_name();
        let Some(s) = fname.to_str() else { continue };
        let Some(old_cv) = s
            .strip_prefix("_code_delta_")
            .and_then(|rest| rest.strip_suffix(&suffix))
        else {
            continue;
        };
        if let Some(sp) = crate::unit_cas::load_code_delta_spec(sem_dir, old_cv, cur_code_ver) {
            if sp != crate::unit_cas::CodeDeltaSpec::default() {
                return true;
            }
        }
    }
    false
}

/// `_code_layers_<cur_code_ver>.json` 이 부재/손상일 때 디스크(`_active_sem_state.json`, 입·출력 `_code_delta_*`,
/// 법령별 `*.jsonl` 첫 줄 메타 전수, `_unit_cas/b_*.pack` 원장/무할당 오프셋 스캔)에 `cur_code_ver` 가 이미 등장했던 흔적이 있는지 검사한다 (`#54` Round 3..5).
fn has_prior_generation_evidence(
    sem_dir: &Path,
    cur_code_ver: &str,
    prev: Option<&ActiveSemState>,
) -> bool {
    if prev.is_some_and(|p| {
        p.code_ver == cur_code_ver || p.seen_code_vers.iter().any(|x| x == cur_code_ver)
    }) {
        return true;
    }
    let out_prefix = format!("_code_delta_{cur_code_ver}_to_");
    let in_suffix = format!("_to_{cur_code_ver}.json");
    if let Ok(rd) = std::fs::read_dir(sem_dir) {
        for ent in rd.flatten() {
            let fname = ent.file_name();
            let Some(s) = fname.to_str() else { continue };
            if (s.starts_with(&out_prefix) && s.ends_with(".json"))
                || (s.starts_with("_code_delta_") && s.ends_with(&in_suffix))
            {
                return true;
            }
            if !s.starts_with('_')
                && s.ends_with(".jsonl")
                && peek_cached_file_version_axes(&ent.path())
                    .is_some_and(|(cv, _)| cv == cur_code_ver)
            {
                return true;
            }
        }
    }
    crate::unit_cas::cas_has_any_record_for_code_ver(sem_dir, cur_code_ver)
}

fn prepare_sem_dir_for_run_inner(
    sem_dir: &Path,
    version: &str,
    code_delta_json_path: Option<&Path>,
    cur_unit_core: &str,
) -> Result<(), String> {
    std::fs::create_dir_all(sem_dir).map_err(|e| format!("mkdir {}: {e}", sem_dir.display()))?;
    persist_active_rules_snapshot(sem_dir, version);
    let (cur_code_ver, cur_rules_ver) = split_version_axes_checked(version)
        .ok_or_else(|| format!("유효하지 않은 version 형식: {version:?}"))?;
    if cur_code_ver.is_empty() {
        if code_delta_json_path.is_some() {
            return Err("명시 --code-delta 는 비어 있지 않은 code_ver 축을 요구합니다".into());
        }
        return Ok(());
    }
    if !crate::unit_cas::is_safe_ver_token(cur_code_ver) {
        return Err(format!("안전하지 않은 code_ver 토큰: {cur_code_ver:?}"));
    }
    let prev = read_active_sem_state(sem_dir);
    let (existing_cur_layers, layers_was_corrupt) =
        match crate::unit_cas::load_code_layers_state(sem_dir, cur_code_ver) {
            crate::unit_cas::CodeLayersLoad::Valid(rec) => (Some(rec), false),
            crate::unit_cas::CodeLayersLoad::CorruptOrUnreadable => (None, true),
            crate::unit_cas::CodeLayersLoad::Absent => (None, false),
        };

    // 1. 디스크 상태를 변경하기 전에 명시 `--code-delta` 입력을 먼저 검증한다 (`A-B3`/`A-N1`/`B-N2`).
    let pending_explicit = if let Some(spec_path) = code_delta_json_path {
        let (raw, _) =
            crate::unit_cas::read_file_capped(spec_path, crate::unit_cas::MAX_SMALL_SPEC_BYTES)
                .map_err(|e| format!("{} 읽기 실패: {e}", spec_path.display()))?;
        let val: Value = serde_json::from_slice(&raw)
            .map_err(|e| format!("{} JSON 파싱 실패: {e}", spec_path.display()))?;
        let (spec, explicit_old) =
            crate::unit_cas::CodeDeltaSpec::from_cli_json_value(&val, Some(cur_code_ver))?;
        let old_cv = match explicit_old {
            Some(oc) => {
                if let Some(p) = &prev {
                    if p.code_ver != cur_code_ver && p.code_ver != oc {
                        eprintln!(
                            "klaw-sem: 경고: 명시 --code-delta 의 old_code_ver({oc})가 직전 활성 상태({})와 다릅니다 — {oc} -> {cur_code_ver} 전이에만 바인딩합니다",
                            p.code_ver
                        );
                    }
                }
                oc
            }
            None => prev
                .as_ref()
                .map(|p| p.code_ver.clone())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    "명시 --code-delta 에 old_code_ver 가 없고 직전 _active_sem_state.json 도 없습니다"
                        .to_string()
                })?,
        };
        if old_cv == cur_code_ver {
            return Err(format!(
                "명시 --code-delta 의 old_code_ver({old_cv})가 현재 code_ver({cur_code_ver})와 동일합니다"
            ));
        }
        Some((old_cv, spec))
    } else {
        None
    };

    let lost_prior_layers = existing_cur_layers.is_none()
        && (layers_was_corrupt
            || has_prior_generation_evidence(sem_dir, cur_code_ver, prev.as_ref()));
    let explicit_nonzero = pending_explicit
        .as_ref()
        .filter(|(_, sp)| *sp != crate::unit_cas::CodeDeltaSpec::default());
    let crash_nonzero_recovery = pending_explicit.is_none()
        && existing_cur_layers.is_none()
        && has_any_nonzero_incoming_code_delta(sem_dir, cur_code_ver);

    // 2. 에포크 결정, 손상·유실 롤백 보호 및 명시 델타 멱등성 (`#54` Round 2/3 A-B1, B-R3-2, N-R3-1):
    // - 명시 비-영 `--code-delta` 는 `(old_cv -> cur_code_ver, spec_sha256, old_epoch)` 기반 결정적 에포크를 발급하고,
    //   동일 전이를 재실행하면 기존 분리 에포크를 그대로 유지해 후속 세대 동치를 흔들지 않는다 (`N-R3-1`).
    // - `_code_layers_<cur>.json` 이 손상·삭제되었으나 과거 등장 흔적(`seen_code_vers`, 입·출력 `_code_delta_*`,
    //   법령 `*.jsonl`, CAS 샤드)이 존재하는 롤백에서는 직전 에포크 승계·자동 영-델타를 금지하고 고유 복구 에포크를 발급해
    //   항상 과잉 무효화(미스)로만 수렴시킨다 (`B-R3-2`).
    // - 정상 기존 `_code_layers_<cur>.json` 존재 시 에포크를 보존하고, 처음 등장한 신규 세대는 무재해시 승계한다.
    let (epoch_tok, allow_auto_zero_from_prev) = if let Some((old_cv, spec)) = explicit_nonzero {
        let old_ep = crate::unit_cas::load_code_layers(sem_dir, old_cv).map(|l| l.auto_zero_epoch);
        let spec_sha = crate::unit_cas::compute_code_delta_sha256(old_cv, cur_code_ver, spec);
        let det_tok = mint_epoch_token(&format!(
            "exp:{cur_unit_core}:{old_cv}->{cur_code_ver}:{spec_sha}:{}",
            old_ep.as_deref().unwrap_or("none")
        ));
        if let Some(ex) = &existing_cur_layers {
            let persisted = crate::unit_cas::load_code_delta_spec(sem_dir, old_cv, cur_code_ver);
            let same_transition_rerun = ex.unit_core_hash == cur_unit_core
                && old_ep.as_deref() != Some(ex.auto_zero_epoch.as_str())
                && (persisted.as_ref() == Some(spec)
                    || (persisted.is_none() && ex.auto_zero_epoch == det_tok));
            if same_transition_rerun {
                (ex.auto_zero_epoch.clone(), false)
            } else {
                (
                    mint_epoch_token(&format!(
                        "exp_rot:{cur_unit_core}:{old_cv}->{cur_code_ver}:{spec_sha}:{}",
                        ex.auto_zero_epoch
                    )),
                    false,
                )
            }
        } else if lost_prior_layers {
            (
                mint_unique_recovery_epoch(cur_unit_core, cur_code_ver),
                false,
            )
        } else {
            (det_tok, false)
        }
    } else if crash_nonzero_recovery || lost_prior_layers {
        (
            mint_unique_recovery_epoch(cur_unit_core, cur_code_ver),
            false,
        )
    } else if let Some(ex) = &existing_cur_layers {
        if ex.unit_core_hash == cur_unit_core {
            let same_ep_as_prev = pending_explicit.is_none()
                && prev.as_ref().is_some_and(|p| {
                    p.code_ver != cur_code_ver
                        && p.unit_core_hash == cur_unit_core
                        && p.auto_zero_epoch == ex.auto_zero_epoch
                });
            (ex.auto_zero_epoch.clone(), same_ep_as_prev)
        } else {
            (
                mint_epoch_token(&format!(
                    "rehash:{cur_unit_core}:{cur_code_ver}:{}",
                    ex.auto_zero_epoch
                )),
                false,
            )
        }
    } else if let Some(p) = &prev {
        let explicit_matches_prev = pending_explicit
            .as_ref()
            .is_none_or(|(oc, _)| oc == &p.code_ver);
        if p.unit_core_hash == cur_unit_core
            && explicit_matches_prev
            && crate::unit_cas::is_safe_ver_token(&p.auto_zero_epoch)
        {
            (p.auto_zero_epoch.clone(), pending_explicit.is_none())
        } else {
            (
                mint_epoch_token(&format!("base:{cur_unit_core}:{cur_code_ver}")),
                false,
            )
        }
    } else {
        (
            mint_epoch_token(&format!("base:{cur_unit_core}:{cur_code_ver}")),
            false,
        )
    };

    // 3. 중단 안전 기록 순서 (`B-N2`): `_code_layers` 와 `_active_sem_state` 에 분리된 에포크를 먼저 기록한 뒤
    //    마지막에 `_code_delta_<old>_to_<cur>.json` 을 기록해 중간 중단 시에도 에포크 오염이 발생하지 않게 한다.
    let layers = crate::unit_cas::CodeLayersRecord {
        code_ver: cur_code_ver.to_string(),
        unit_core_hash: cur_unit_core.to_string(),
        worker_hash: env!("KLAW_SEM_SUB_WORKER_HASH").to_string(),
        rec_hash: env!("KLAW_SEM_SUB_REC_HASH").to_string(),
        junyong_hash: env!("KLAW_SEM_SUB_JUNYONG_HASH").to_string(),
        chains_hash: env!("KLAW_SEM_SUB_CHAINS_HASH").to_string(),
        penalty_hash: env!("KLAW_SEM_SUB_PENALTY_HASH").to_string(),
        auto_zero_epoch: epoch_tok.clone(),
    };
    crate::unit_cas::persist_code_layers(sem_dir, &layers)?;

    let mut seen_code_vers = prev
        .as_ref()
        .map(|p| p.seen_code_vers.clone())
        .unwrap_or_default();
    let mut push_seen = |tok: &str| {
        if !crate::unit_cas::is_safe_ver_token(tok) {
            return;
        }
        if let Some(pos) = seen_code_vers.iter().position(|x| x == tok) {
            seen_code_vers.remove(pos);
        }
        seen_code_vers.push(tok.to_string());
        if seen_code_vers.len() > MAX_SEEN_CODE_VERS {
            let overflow = seen_code_vers.len() - MAX_SEEN_CODE_VERS;
            seen_code_vers.drain(0..overflow);
        }
    };
    if let Some(p) = &prev {
        push_seen(&p.code_ver);
    }
    push_seen(cur_code_ver);

    let new_state = ActiveSemState {
        code_ver: cur_code_ver.to_string(),
        rules_ver: cur_rules_ver.to_string(),
        unit_core_hash: cur_unit_core.to_string(),
        auto_zero_epoch: epoch_tok,
        seen_code_vers,
    };
    let seen_vec: Vec<&str> = new_state
        .seen_code_vers
        .iter()
        .map(String::as_str)
        .collect();
    let state_payload = serde_json::to_vec(&json!({
        "schema": 2,
        "code_ver": new_state.code_ver,
        "rules_ver": new_state.rules_ver,
        "unit_core_hash": new_state.unit_core_hash,
        "auto_zero_epoch": new_state.auto_zero_epoch,
        "seen_code_vers": seen_vec,
        "state_sha256": new_state.compute_sha256(),
    }))
    .map_err(|e| e.to_string())?;
    crate::unit_cas::atomic_write_bytes(&active_sem_state_path(sem_dir), &state_payload)?;

    if let Some((old_cv, spec)) = pending_explicit {
        crate::unit_cas::persist_code_delta_spec(sem_dir, &old_cv, cur_code_ver, &spec)?;
    } else if allow_auto_zero_from_prev {
        if let Some(p) = &prev {
            if !p.code_ver.is_empty()
                && p.code_ver != cur_code_ver
                && crate::unit_cas::code_delta_path(sem_dir, &p.code_ver, cur_code_ver)
                    .is_some_and(|dp| !dp.is_file())
            {
                let zero_delta = crate::unit_cas::CodeDeltaSpec::default();
                crate::unit_cas::persist_code_delta_spec(
                    sem_dir,
                    &p.code_ver,
                    cur_code_ver,
                    &zero_delta,
                )?;
            }
        }
    }
    Ok(())
}

/// 프로덕션 `klaw-sem run` 시작 시 활성 규칙 스냅샷, `_code_layers_<code_ver>.json`, `_active_sem_state.json`,
/// 그리고 `code_ver` 델타 명세를 원자적으로 준비한다 (`#37` AC (d) / `#54` AC 3).
pub fn prepare_sem_dir_for_run(
    sem_dir: &Path,
    version: &str,
    code_delta_json_path: Option<&Path>,
) -> Result<(), String> {
    prepare_sem_dir_for_run_inner(
        sem_dir,
        version,
        code_delta_json_path,
        env!("KLAW_SEM_UNIT_CORE_HASH"),
    )
}

type DigestedDeltaFilter = (
    crate::unit_cas::RawFileDigest,
    crate::unit_cas::RawFileDigest,
    Arc<ksem_front::DeltaRuleFilter>,
);
static DELTA_FILTER_CACHE: LazyLock<Mutex<BoundedMap<DigestedDeltaFilter>>> =
    LazyLock::new(|| Mutex::new(BoundedMap::new()));

pub fn resolve_delta_filter_for_sem_dir(
    sem_dir: &Path,
    old_rules_ver: &str,
    new_rules_ver: &str,
) -> Option<Arc<ksem_front::DeltaRuleFilter>> {
    if old_rules_ver.is_empty() || new_rules_ver.is_empty() || old_rules_ver == new_rules_ver {
        return None;
    }
    let old_p = rules_snapshot_path(sem_dir, old_rules_ver)?;
    let new_p = rules_snapshot_path(sem_dir, new_rules_ver)?;
    if !old_p.exists() || !new_p.exists() {
        return None;
    }
    let read_or_quarantine = |p: &Path| -> Option<(Vec<u8>, crate::unit_cas::RawFileDigest)> {
        match crate::unit_cas::read_file_capped(p, MAX_RULES_SNAPSHOT_BYTES) {
            Ok(pair) => Some(pair),
            Err(why) => {
                eprintln!(
                    "klaw-sem: 경고: 규칙 스냅샷 읽기/상한 검증 실패({}) — 폐기 후 폴백합니다: {why}",
                    p.display()
                );
                let _ = std::fs::remove_file(p);
                clear_delta_filter_cache();
                None
            }
        }
    };
    let (old_bytes, old_digest) = read_or_quarantine(&old_p)?;
    let (new_bytes, new_digest) = read_or_quarantine(&new_p)?;
    let cache_key = format!(
        "{}\0{}\0{}",
        sem_dir.display(),
        old_rules_ver,
        new_rules_ver
    );
    if let Some(hit) = DELTA_FILTER_CACHE.lock().unwrap().get(&cache_key) {
        if hit.0 == old_digest && hit.1 == new_digest {
            return Some(hit.2.clone());
        }
        DELTA_FILTER_CACHE.lock().unwrap().map.remove(&cache_key);
    }
    let verify_or_quarantine = |p: &Path,
                                bytes: &[u8],
                                rv: &str|
     -> Option<ksem_front::RuleTableSnapshot> {
        match parse_and_verify_rules_snapshot_bytes(bytes, rv) {
            Ok((snap, _)) => Some(snap),
            Err(why) => {
                eprintln!(
                        "klaw-sem: 경고: 규칙 스냅샷 손상({}) — 폐기 후 비-A 조문 전체 재파싱으로 폴백합니다: {why}",
                        p.display()
                    );
                let _ = std::fs::remove_file(p);
                clear_delta_filter_cache();
                None
            }
        }
    };
    let old_snap = verify_or_quarantine(&old_p, &old_bytes, old_rules_ver)?;
    let new_snap = verify_or_quarantine(&new_p, &new_bytes, new_rules_ver)?;
    let filter = Arc::new(ksem_front::DeltaRuleFilter::between(&old_snap, &new_snap));
    let entry = Arc::new((old_digest, new_digest, filter.clone()));
    let _ = DELTA_FILTER_CACHE.lock().unwrap().insert(cache_key, entry);
    Some(filter)
}

/// `ksemcheck.law_input_sig(law)`: `file`·`expired` 를 뺀 법령 AST 의 sha256 앞 16자 (#300).
/// 단독 `klaw-rec` 캐시 검사도 같은 서명을 쓰므로 구현은 `klaw_rec::util::law_input_sig` 에 있다.
pub fn law_input_sig(law: &Value) -> String {
    klaw_rec::util::law_input_sig(law)
}

/// ksem-front 의 값(삽입 순서 dict) → serde 값. orjson 은 64비트(부호 있는 i64 와 u64)를 넘는 정수에서
/// `JSONEncodeError: Integer exceeds 64-bit range` 를 낸다. 이 판은 두 꼴 모두에서 그 오류를 낸다
/// (`json.dumps` 꼴은 큰 정수를 그대로 쓰지만 serde 값이 담지 못한다: README "남은 것").
pub fn v_to_json(v: V) -> R<Value> {
    v_to_json_at(v, 0)
}

/// 깊은 중첩은 스택을 터뜨리므로 한계를 둔다 (#760)
const MAX_JSON_DEPTH: usize = 200;

fn v_to_json_at(v: V, depth: usize) -> R<Value> {
    if depth > MAX_JSON_DEPTH {
        return Err(format!(
            "RecursionError: 중첩이 {MAX_JSON_DEPTH}단을 넘습니다"
        ));
    }
    Ok(match v {
        V::Null => Value::Null,
        V::Bool(b) => Value::Bool(b),
        V::Int(i) => {
            if let Some(x) = i.to_i64() {
                Value::from(x)
            } else if let Some(x) = i.to_u64() {
                Value::from(x)
            } else {
                return Err("JSONEncodeError: Integer exceeds 64-bit range".into());
            }
        }
        V::Str(s) => Value::String(s),
        V::List(xs) => Value::Array(
            xs.into_iter()
                .map(|x| v_to_json_at(x, depth + 1))
                .collect::<R<Vec<_>>>()?,
        ),
        V::Dict(es) => {
            let mut m = Map::with_capacity(es.len());
            for (k, x) in es {
                // 같은 열쇠가 둘이면 앞의 값이 조용히 덮어써진다 (#760)
                if m.insert(k.clone(), v_to_json_at(x, depth + 1)?).is_some() {
                    return Err(format!("ValueError: dict 열쇠가 중복됩니다: {k}"));
                }
            }
            Value::Object(m)
        }
    })
}

fn key<'a>(d: &'a Value, k: &str) -> R<&'a Value> {
    d.get(k).ok_or_else(|| format!("KeyError: '{k}'"))
}

fn text_of(d: &Value) -> R<&str> {
    key(d, "text")?
        .as_str()
        .ok_or_else(|| "TypeError: text is not a str".to_string())
}

fn list_of<'a>(d: &'a Value, k: &str) -> R<&'a Vec<Value>> {
    key(d, k)?
        .as_array()
        .ok_or_else(|| format!("TypeError: {k} is not a list"))
}

#[cfg(test)]
/// `put(res, a, p, i, m, unit)`: `res.update({"law", "art", "para", "item", "mok", "unit"})`
fn put(
    out: &mut Vec<Value>,
    res: V,
    law_id: &Value,
    a: &Value,
    p: &Value,
    i: &Value,
    m: &Value,
    unit: &str,
) -> R<()> {
    let mut r = v_to_json(res)?;
    let o = r.as_object_mut().ok_or("analyze 결과가 dict 가 아님")?;
    o.insert("law".into(), law_id.clone());
    o.insert("art".into(), a.clone());
    o.insert("para".into(), p.clone());
    o.insert("item".into(), i.clone());
    o.insert("mok".into(), m.clone());
    o.insert("unit".into(), Value::String(unit.into()));
    out.push(r);
    Ok(())
}

/// 조문 단위의 미래 시행 여부(`art.get("future")`).
pub fn art_future(art: &Value) -> bool {
    flag_on(art.get("future"))
}

fn sha256_hex16(bytes: &[u8]) -> String {
    let d = Sha256::digest(bytes);
    let mut hex = String::with_capacity(16);
    for byte in &d[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// 조문 내용 서명: `(law_id, art)` 의 정규 정렬 JSON 바이트 sha256 앞 16자.
/// `code`(`PInt`), `deleted`, `future`, `no_sem`, `text`, `paras` 가 모두 포함되므로
/// 조문 삽입·삭제·순서 이동이 일어나도 내용이 같은 조문은 슬라이스를 0-Diff 로 재사용할 수 있다.
pub fn art_content_sig(law_id: &Value, art: &Value) -> String {
    let b = pyjson::sorted_std_bytes(&json!([law_id, art]));
    sha256_hex16(&b)
}

/// 조문 슬롯 서명 (`#388` Part 3: `art_pos` 및 조문 `code` 포함).
pub fn art_input_sig(law_id: &Value, art_pos: usize, art: &Value) -> String {
    let code = art.get("code").cloned().unwrap_or_else(|| Value::from(0));
    let b = pyjson::sorted_std_bytes(&json!([law_id, art_pos, code, art]));
    sha256_hex16(&b)
}

fn put_json(
    out: &mut Vec<Value>,
    mut r: Value,
    law_id: &Value,
    a: &Value,
    p: &Value,
    i: &Value,
    m: &Value,
    unit: &str,
) -> R<()> {
    let o = r.as_object_mut().ok_or("analyze 결과가 dict 가 아님")?;
    o.insert("law".into(), law_id.clone());
    o.insert("art".into(), a.clone());
    o.insert("para".into(), p.clone());
    o.insert("item".into(), i.clone());
    o.insert("mok".into(), m.clone());
    o.insert("unit".into(), Value::String(unit.into()));
    out.push(r);
    Ok(())
}

/// 단일 조문(`art`)을 분석해 `sem_law` 와 바이트 단위로 동일한 IR 행 목록을 만든다.
/// 삭제·미래 판정은 develop 의 `flag_on`(`"false"` 문자열 거부, #760)을 쓰고,
/// 분석 자체는 정규화 문장 캐시(`analyze_*_cached`)를 거친다.
pub fn sem_article(id: &Value, art: &Value) -> R<Vec<Value>> {
    sem_article_with_ctx(id, art, None)
}

pub fn sem_article_with_ctx(
    id: &Value,
    art: &Value,
    ctx: Option<&SemExecCtx<'_>>,
) -> R<Vec<Value>> {
    let mut out = vec![];
    if flag_on(art.get("deleted")) || art_future(art) {
        return Ok(out);
    }
    let zero = Value::from(0);
    let a = key(art, "code")?;
    let at = text_of(art)?;
    if !flag_on(art.get("no_sem")) {
        let ct = ksem_front::clean(at, true);
        if !ct.is_empty() {
            let rows = analyze_text_cached_with_ctx(&ct, ctx)?;
            for r in rows.iter() {
                put_json(&mut out, r.clone(), id, a, &zero, &zero, &zero, "article")?;
            }
        }
    }
    let paras = list_of(art, "paras")?;
    if art_no_sem_paras(art) {
        // #103: 이유·전문 항 전체 제외. list_of 형검증은 위에서 유지한다.
        return Ok(out);
    }
    for para in paras {
        if flag_on(para.get("deleted")) || klaw_rec::util::unit_future(para) {
            continue;
        }
        let pt = text_of(para)?;
        let pno = key(para, "no")?;
        if !pt.is_empty() {
            let ct = ksem_front::clean(pt, false);
            if !ct.is_empty() {
                let rows = analyze_text_cached_with_ctx(&ct, ctx)?;
                for r in rows.iter() {
                    put_json(&mut out, r.clone(), id, a, pno, &zero, &zero, "para")?;
                }
            }
        }
        for it in list_of(para, "items")? {
            let itext = text_of(it)?;
            let t = ksem_front::clean(itext, false);
            // 삭제된 호는 그 목도 보내지 않는다(본문이 `삭제` 인 경우 포함, #760)
            let ideleted =
                flag_on(it.get("deleted")) || klaw_rec::util::unit_future(it) || t == "삭제";
            if !ideleted && !t.is_empty() {
                let cached = analyze_item_cached_with_ctx(&t, ctx)?;
                let mut r = cached.1.clone();
                if let Some(o) = r.as_object_mut() {
                    o.insert("ok".into(), Value::Bool(cached.0));
                    o.insert("text".into(), Value::String(t));
                }
                put_json(&mut out, r, id, a, pno, key(it, "no")?, &zero, "item")?;
            }
            if ideleted {
                continue;
            }
            let subs = match it.get("subs") {
                None => continue,
                Some(Value::Array(s)) => s,
                Some(_) => return Err("TypeError: subs is not a list".into()),
            };
            for sub in subs {
                let stext = text_of(sub)?;
                let t = ksem_front::clean(stext, false);
                if !flag_on(sub.get("deleted"))
                    && !klaw_rec::util::unit_future(sub)
                    && !t.is_empty()
                    && t != "삭제"
                {
                    let cached = analyze_item_cached_with_ctx(&t, ctx)?;
                    let mut r = cached.1.clone();
                    if let Some(o) = r.as_object_mut() {
                        o.insert("ok".into(), Value::Bool(cached.0));
                        o.insert("text".into(), Value::String(t));
                    }
                    put_json(
                        &mut out,
                        r,
                        id,
                        a,
                        pno,
                        key(it, "no")?,
                        key(sub, "no")?,
                        "mok",
                    )?;
                }
            }
        }
    }
    Ok(out)
}

/// 표지 칸(`deleted`·`future`·`expired`·`no_sem` 등)의 참 판정.
/// 기준은 `klaw_rec::util::flag_on` 하나로 통일한다 (#760, #19): 거짓 표기
/// 문자열(`"False"`·`" false "`·`"0"`·`"no"` 등)을 참으로 읽으면 삭제·만료가 뒤집힌다.
pub fn flag_on(v: Option<&Value>) -> bool {
    klaw_rec::util::flag_on(v)
}

/// 항(paras)까지 의미 분석에서 제외하는 조인가 (#103, INV-05).
///
/// 생산자(klaw-xml `Art.no_sem_paras`)가 명시하면 그 값을 `flag_on` 으로 읽는다
/// (`"false"` 문자열 오판 방지, 명시 false 는 음성 대조로 존중).
/// 키가 없는 구 생산자 JSONL 은 폴백으로 판정한다: `no_sem` 이면서 코드가
/// 이유(19*SEC)..전문(20*SEC) 구간이면 항까지 제외해 반대의견 누수를 막고,
/// 별표·서식·부록(6..8*SEC)은 기존대로 항을 분석한다.
pub fn art_no_sem_paras(art: &Value) -> bool {
    match art.get("no_sem_paras") {
        Some(v) => flag_on(Some(v)),
        None => {
            flag_on(art.get("no_sem"))
                && art
                    .get("code")
                    .and_then(|c| c.as_i64())
                    .is_some_and(|code| (1_900_000_000..=2_099_999_999).contains(&code))
        }
    }
}

/// `sem_law(law)`: 조·항·호·목을 기존 파이프라인과 같은 순서·조건으로 ksem 에 보낸다.
pub fn sem_law(law: &Value) -> R<Vec<Value>> {
    let (rows, _, _, _) = sem_law_incremental(law, None)?;
    Ok(rows)
}

/// 조문 의존성 비트 플래그 (`#37` 8-튜플 `_meta`).
/// - `0`: 부류 A (1차 파싱 직접 성공 유닛만 포함 — `rules_ver` 단독 변경 시 `O(1)` 슬라이스 재사용 가능)
/// - `1`: 부류 C (폴백 `norm`/`kb_term` 구제 규칙 의존 유닛 포함)
/// - `2`: 부류 B (미해결 실패 `!ok`, `ok` 미표지, 또는 0행 조문)
pub const ART_DEP_CLASS_A: u8 = 0;
pub const ART_DEP_FALLBACK_HIT: u8 = 1;
pub const ART_DEP_HAS_FAIL: u8 = 2;
pub const ART_DEP_KNOWN_MASK: u8 = ART_DEP_FALLBACK_HIT | ART_DEP_HAS_FAIL;

/// 8-튜플 8번째 원소(`art_used_rules_hash`) 봉인 표식.
/// - `"none"`: 1개 이상의 행이 모두 명시적 `ok: true` 이고 `norm`/`kb_term` 폴백 표지가 전혀 없는 검증된 부류 A.
/// - `"sha256:<16hex>"`: 사용된 `norm`/`kb_term` 규칙 라벨 집합의 정렬 SHA-256 요약.
/// - `"unsealed"`: `!ok` 행 포함 또는 규칙 목록이 없는 비-A 조문(구 플레이스홀더 `""` 도 미봉인으로 취급해 재파싱).
pub const ART_USED_RULES_NONE: &str = "none";
pub const ART_USED_RULES_UNSEALED: &str = "unsealed";

fn has_producer_fallback_marker(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Array(a)) => !a.is_empty(),
        // 스키마 밖 비배열 타입은 보수적으로 폴백 의존(비-A)으로 판정해 과소 무효화를 차단한다.
        Some(_) => true,
    }
}

/// 조문 행들에서 보수적 의존성 비트 플래그를 계산한다 (`#37`).
/// 실제 `ksem-front` 생산자가 방출하는 `"norm"` / `"kb_term"` 폴백 배열을 우선 검사하고,
/// 빈 행 집합이나 명시적 `"ok": true` 가 없는 행은 모두 `ART_DEP_HAS_FAIL` 로 분류한다.
pub fn classify_art_dep_flags(rows: &[Value]) -> u8 {
    if rows.is_empty() {
        return ART_DEP_HAS_FAIL;
    }
    let mut flags = ART_DEP_CLASS_A;
    for r in rows {
        if r.get("ok") != Some(&Value::Bool(true)) {
            flags |= ART_DEP_HAS_FAIL;
        }
        if has_producer_fallback_marker(r.get("norm"))
            || has_producer_fallback_marker(r.get("kb_term"))
            || flag_on(r.get("via_fallback"))
            || flag_on(r.get("kb_rule"))
            || flag_on(r.get("rescued"))
        {
            flags |= ART_DEP_FALLBACK_HIT;
        }
    }
    flags
}

/// 조문 행들에 기록된 실제 폴백 규칙(`norm`, `kb_term`) 집합의 결정적 해시 표식을 계산한다 (`#37`).
pub fn compute_art_used_rules_hash(rows: &[Value], dep_flags: u8) -> String {
    let mut used: Vec<String> = Vec::new();
    for r in rows {
        for (field, tag) in [("norm", "norm"), ("kb_term", "kb_term")] {
            if let Some(Value::Array(arr)) = r.get(field) {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        used.push(format!("{tag}:{s}"));
                    } else {
                        used.push(format!("{tag}:{item}"));
                    }
                }
            }
        }
        if let Some(s) = r.get("kb_rule").and_then(|v| v.as_str()) {
            if !s.is_empty() && s != "false" {
                used.push(format!("kb_rule:{s}"));
            }
        }
    }
    if !used.is_empty() {
        used.sort();
        used.dedup();
        let mut h = Sha256::new();
        h.update(b"klaw-art-used-rules-v1\n");
        for u in &used {
            h.update(u.as_bytes());
            h.update(b"\n");
        }
        let hex: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
        return format!("sha256:{}", &hex[..16]);
    }
    if dep_flags == ART_DEP_CLASS_A {
        ART_USED_RULES_NONE.to_string()
    } else {
        ART_USED_RULES_UNSEALED.to_string()
    }
}

/// `version` 문자열을 `(code_ver, rules_ver)` 2축으로 검증·분리한다 (`#37`).
/// 빈 문자열이나 한쪽 축이 빈 `"::r1"` / `"c1::"` / 다중 `"::"` 형식은 `None` 으로 거부한다.
pub fn split_version_axes_checked(version: &str) -> Option<(&str, &str)> {
    if version.is_empty() {
        return None;
    }
    match version.split_once("::") {
        Some((c, r)) => {
            if c.is_empty() || r.is_empty() || r.contains("::") {
                None
            } else {
                Some((c, r))
            }
        }
        None => Some((version, "")),
    }
}

/// 단일 `version` 문자열을 `(code_ver, rules_ver)` 2축으로 분리한다 (`#37`).
/// 유효하지 않은 빈 축 형식은 `("", "")` 를 돌려줘 우연한 축 일치를 막는다.
pub fn split_version_axes(version: &str) -> (&str, &str) {
    split_version_axes_checked(version).unwrap_or(("", ""))
}

/// 이전 `sem/<id>.jsonl` 의 조문별 캐시 슬라이스(`prev_arts`)가 있으면 미변경 조문을 재사용하고
/// 변경·신규·`future` 해제 조문만 재파싱한다 (`#388` Part 3, `#37` 8-튜플 메타 확장).
pub fn sem_law_incremental(
    law: &Value,
    prev_arts: Option<&HashMap<String, Vec<Value>>>,
) -> R<(Vec<Value>, Vec<Value>, usize, usize)> {
    sem_law_incremental_with_ctx(law, prev_arts, None)
}

pub fn sem_law_incremental_with_ctx(
    law: &Value,
    prev_arts: Option<&HashMap<String, Vec<Value>>>,
    ctx: Option<&SemExecCtx<'_>>,
) -> R<(Vec<Value>, Vec<Value>, usize, usize)> {
    let mut out = vec![];
    let id = key(law, "id")?;
    let arts = list_of(law, "articles")?;
    let mut arts_meta = Vec::with_capacity(arts.len());
    let mut reused_arts = 0usize;
    let mut parsed_arts = 0usize;

    for (pos, art) in arts.iter().enumerate() {
        let csig = art_content_sig(id, art);
        let ssig = art_input_sig(id, pos, art);
        let code = art.get("code").cloned().unwrap_or_else(|| Value::from(0));
        let fut = klaw_rec::util::art_has_future(art);
        let (n_rows, dep_flags, used_hash) =
            if let Some(cached_rows) = prev_arts.and_then(|m| m.get(&csig)) {
                reused_arts += 1;
                let df = classify_art_dep_flags(cached_rows);
                let uh = compute_art_used_rules_hash(cached_rows, df);
                out.extend(cached_rows.iter().cloned());
                (cached_rows.len(), df, uh)
            } else {
                parsed_arts += 1;
                let rows = sem_article_with_ctx(id, art, ctx)?;
                let df = classify_art_dep_flags(&rows);
                let uh = compute_art_used_rules_hash(&rows, df);
                let len = rows.len();
                out.extend(rows);
                (len, df, uh)
            };
        // 8-튜플: [pos, code, csig, ssig, fut, n_rows, art_dep_flags, art_used_rules_hash]
        arts_meta.push(json!([
            pos, code, csig, ssig, fut, n_rows, dep_flags, used_hash
        ]));
    }
    Ok((out, arts_meta, reused_arts, parsed_arts))
}

/// 미래 시행 단위(조·항·호·목)가 하나라도 있는 법령인지 (#19).
/// 하위 단위 `future`를 빼면 미래 규범이 든 법령이 레코드 캐시에 굳는다.
pub fn volatile(law: &Value) -> bool {
    klaw_rec::util::law_has_future(law)
}

enum SemCacheState {
    Exact(Vec<Value>),
    Partial(HashMap<String, Vec<Value>>),
    Miss,
}

/// 법령 단위 완전 일치(`Exact`) 또는 조문 단위 슬라이스(`Partial`) 캐시를 읽는다.
/// `ast`(`law_input_sig`)가 각 조문의 `future` 플래그를 포함하므로 `future` 조문이 있는 법령도
/// 동일 `--date` 재실행에서는 `Exact` 히트하고, `--date` 변경이나 일부 조문 수정 시에는 미변경 조문을 `Partial` 로 재사용한다.
///
/// `_meta` 는 참 거짓이 아니라 **리터럴 `true`** 여야 하고(`"false"` 문자열 거부), 쓰인 행 수(`rows`)와
/// 마지막 줄바꿈으로 절단을 가른다 (#760). 행 내용 해시(`rows_sha256`)가 없거나 어긋나면
/// 같은 행 수로 교체된 캐시로 보고 받지 않는다 (#19).
/// 조문 색인(`arts`)이 없는 옛 `volatile` 캐시는 받지 않는다.
#[cfg(test)]
fn read_cache_state(path: &Path, law: &Value, version: &str, sig: &str) -> R<SemCacheState> {
    read_cache_state_with_filter(path, law, version, sig, None)
}

fn read_cache_state_with_filter(
    path: &Path,
    law: &Value,
    version: &str,
    sig: &str,
    explicit_filter: Option<BoundDeltaRuleFilter<'_>>,
) -> R<SemCacheState> {
    if let (Some(parent), Some(stem)) = (path.parent(), path.file_stem().and_then(|s| s.to_str())) {
        if has_unbound_table_marker(parent, stem) || has_unsynced_dir_marker(parent, stem) {
            return Ok(SemCacheState::Miss);
        }
    }
    let f = match std::fs::File::open(path) {
        Ok(f) => {
            record_sem_file_open();
            f
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(SemCacheState::Miss),
        Err(e) => return Err(format!("OSError: {e}")),
    };
    let mut rd = BufReader::new(f);
    let mut line = Vec::new();
    rd.read_until(b'\n', &mut line)
        .map_err(|e| format!("OSError: {e}"))?;
    if line.last() != Some(&b'\n') {
        return Ok(SemCacheState::Miss); // 메타 줄도 끝나지 않은 잘린 파일
    }
    let meta: Value = match serde_json::from_slice(&line) {
        Ok(v) => v,
        Err(_) => return Ok(SemCacheState::Miss),
    };
    let Some(mo) = meta.as_object() else {
        return Ok(SemCacheState::Miss);
    };
    let Some((want_code_ver, want_rules_ver)) = split_version_axes_checked(version) else {
        return Ok(SemCacheState::Miss);
    };
    if mo.get("_meta") != Some(&Value::Bool(true)) {
        return Ok(SemCacheState::Miss);
    }

    let Some(meta_ver_str) = mo.get("version").and_then(|v| v.as_str()) else {
        return Ok(SemCacheState::Miss);
    };
    let Some((ver_code, ver_rules)) = split_version_axes_checked(meta_ver_str) else {
        return Ok(SemCacheState::Miss);
    };
    // `_meta` 의 `code_ver` / `rules_ver` 필드가 있을 때는 `version` 문자열에서 분리한 축과 반드시 일치해야 한다.
    if let Some(cv) = mo.get("code_ver") {
        if cv.as_str() != Some(ver_code) {
            return Ok(SemCacheState::Miss);
        }
    }
    if let Some(rv) = mo.get("rules_ver") {
        if rv.as_str() != Some(ver_rules) {
            return Ok(SemCacheState::Miss);
        }
    }
    let exact_ver = meta_ver_str == version;
    let rules_only_diff = !exact_ver
        && !want_rules_ver.is_empty()
        && !ver_rules.is_empty()
        && ver_code == want_code_ver
        && ver_rules != want_rules_ver;

    if !exact_ver && !rules_only_diff {
        return Ok(SemCacheState::Miss);
    }
    let has_arts_index = mo.get("arts").and_then(|v| v.as_array()).is_some();
    if !has_arts_index && flag_on(mo.get("volatile")) {
        return Ok(SemCacheState::Miss);
    }
    // `rows` 가 없거나 정수가 아니면(구버전·손상 메타) 행 수 대조를 건너뛰지 않고 다시 분석한다 (#760 리뷰)
    let Some(expect_rows) = mo.get("rows").and_then(|v| v.as_u64()) else {
        return Ok(SemCacheState::Miss);
    };
    // 행 내용 해시가 없는 옛 캐시는 행 수만으로 믿지 않고 다시 분석한다 (#19).
    let Some(expect_rows_sha) = mo.get("rows_sha256").and_then(|v| v.as_str()) else {
        return Ok(SemCacheState::Miss);
    };
    let mut rows_sha = klaw_rec::util::SemRowsSha256::new();
    let mut rows = vec![];
    let mut truncated = false;
    loop {
        line.clear();
        let n = rd
            .read_until(b'\n', &mut line)
            .map_err(|e| format!("OSError: {e}"))?;
        if n == 0 {
            break;
        }
        if line.last() != Some(&b'\n') {
            truncated = true;
            break;
        }
        rows_sha.update_line(&line);
        match serde_json::from_slice::<Value>(&line) {
            Ok(v) => rows.push(v),
            Err(_) => return Ok(SemCacheState::Miss),
        }
    }
    // 줄 경계에서 잘린 캐시는 행 수가 메타와 다르다(메타만 남은 경우 포함, #760)
    if truncated || expect_rows != rows.len() as u64 {
        return Ok(SemCacheState::Miss);
    }
    // 같은 행 수로 다른 행이 들어간 캐시는 내용 해시가 어긋난다 (#19).
    if rows_sha.finish_hex() != expect_rows_sha {
        return Ok(SemCacheState::Miss);
    }
    let sha = key(law, "sha256")?;
    if exact_ver
        && mo.get("sha256") == Some(sha)
        && mo.get("ast").and_then(|v| v.as_str()) == Some(sig)
    {
        return Ok(SemCacheState::Exact(rows));
    }

    if let Some(arts_arr) = mo.get("arts").and_then(|v| v.as_array()) {
        let mut cursor = 0usize;
        let mut slices: Vec<(String, usize, usize, Option<u64>, Option<String>)> =
            Vec::with_capacity(arts_arr.len());
        let mut valid_index = true;
        for entry in arts_arr {
            let Some(arr) = entry.as_array() else {
                valid_index = false;
                break;
            };
            if arr.len() != 6 && arr.len() != 8 {
                valid_index = false;
                break;
            }
            let Some(csig) = arr[2].as_str() else {
                valid_index = false;
                break;
            };
            let Some(cnt) = arr[5].as_u64() else {
                valid_index = false;
                break;
            };
            let cnt = cnt as usize;
            if cursor + cnt > rows.len() {
                valid_index = false;
                break;
            }
            // 8-튜플이면 dep_flags(arr[6]) 범위와 art_used_rules_hash(arr[7]) 문자열 타입을 엄격히 검증하고,
            // 구버전 6-튜플은 (None, None) 으로 보수적 폴백 처리한다 (#37).
            let (dep_flags, used_hash) = if arr.len() == 8 {
                let Some(df) = arr[6].as_u64() else {
                    valid_index = false;
                    break;
                };
                if df > ART_DEP_KNOWN_MASK as u64 {
                    valid_index = false;
                    break;
                }
                let Some(uh) = arr[7].as_str() else {
                    valid_index = false;
                    break;
                };
                (Some(df), Some(uh.to_string()))
            } else {
                (None, None)
            };
            slices.push((csig.to_string(), cursor, cnt, dep_flags, used_hash));
            cursor += cnt;
        }
        if valid_index && cursor == rows.len() {
            let matched_explicit = explicit_filter
                .filter(|bf| bf.old_rules_ver == ver_rules && bf.new_rules_ver == want_rules_ver)
                .map(|bf| bf.filter);
            let auto_filter = if rules_only_diff && matched_explicit.is_none() {
                path.parent()
                    .and_then(|sd| resolve_delta_filter_for_sem_dir(sd, ver_rules, want_rules_ver))
            } else {
                None
            };
            let active_filter = matched_explicit.or_else(|| auto_filter.as_deref());
            let mut curr_arts_by_csig: HashMap<String, &Value> = HashMap::new();
            if rules_only_diff && active_filter.is_some() {
                if let (Ok(law_id), Ok(curr_arts)) = (key(law, "id"), list_of(law, "articles")) {
                    for cart in curr_arts {
                        curr_arts_by_csig
                            .entry(art_content_sig(law_id, cart))
                            .or_insert(cart);
                    }
                }
            }

            let mut by_csig = HashMap::with_capacity(slices.len());
            for (csig, start, cnt, dep_flags, used_hash) in slices {
                let slice_rows = &rows[start..start + cnt];
                if rules_only_diff {
                    // `_meta` 자기신고 값을 그대로 믿지 않고 슬라이스 행에서 실제 `dep_flags`·`used_hash` 를
                    // 재계산해 일치할 때만 부류 A 또는 ΔR 재사용을 허용한다 (`INV-03`, `#54` B2).
                    let actual_df = classify_art_dep_flags(slice_rows);
                    let actual_uh = compute_art_used_rules_hash(slice_rows, actual_df);
                    if dep_flags != Some(actual_df as u64)
                        || used_hash.as_deref() != Some(actual_uh.as_str())
                    {
                        continue;
                    }
                    let is_sealed_class_a =
                        actual_df == ART_DEP_CLASS_A && actual_uh == ART_USED_RULES_NONE;
                    if !is_sealed_class_a {
                        let reusable_via_delta = active_filter.is_some_and(|flt| {
                            curr_arts_by_csig
                                .get(&csig)
                                .is_some_and(|cart| !article_may_be_affected_by_delta(cart, flt))
                        });
                        if !reusable_via_delta {
                            continue;
                        }
                    }
                }
                by_csig.entry(csig).or_insert_with(|| slice_rows.to_vec());
            }
            if !by_csig.is_empty() {
                return Ok(SemCacheState::Partial(by_csig));
            }
        }
    }
    Ok(SemCacheState::Miss)
}

/// `sem/<lid>.jsonl` 첫 줄 `_meta` 읽기 상한. 정상 메타는 수백 바이트고, 이 상한을 넘는
/// 첫 줄은 개행 없는 손상·절단 파일로 간주해 메타 없음(`None`)으로 처리한다 (`#54` Round 6 N1, INV-07).
const MAX_META_FIRST_LINE_BYTES: u64 = 64 * 1024;

#[allow(dead_code)]
fn peek_cached_file_version_axes(path: &Path) -> Option<(String, String)> {
    use std::io::Read;
    let f = std::fs::File::open(path).ok()?;
    record_sem_file_open();
    let mut rd = BufReader::new(Read::take(f, MAX_META_FIRST_LINE_BYTES + 1));
    let mut line = String::new();
    if rd.read_line(&mut line).ok()? == 0 {
        return None;
    }
    if line.len() as u64 > MAX_META_FIRST_LINE_BYTES {
        return None;
    }
    let v: Value = serde_json::from_str(line.trim_end()).ok()?;
    let mo = v.as_object()?;
    if mo.get("_meta") != Some(&Value::Bool(true)) {
        return None;
    }
    let ver_s = mo.get("version")?.as_str()?;
    let (cv, rv) = split_version_axes_checked(ver_s)?;
    Some((cv.to_string(), rv.to_string()))
}

/// 작업자 하나의 결과 (`_worker` 가 돌려주는 것에서 부모가 쓰는 것)
pub struct WorkOut {
    pub st: Option<Value>,
    pub shard_lines: Vec<(&'static str, u32, Vec<u8>)>,
    pub typing: Vec<Value>,
    pub expired: [(&'static str, i64); 5],
    pub cached: bool,
    pub penalty: Option<(Vec<Value>, crate::total::Counter)>,
    pub sem_meta: Option<crate::manifest::SemManifestEntry>,
    pub sem_stamp: Option<klaw_rec::segpack::SemFileStamp>,
    pub knp_sig: klaw_rec::rec::LawKnpSig,
    pub err: Option<String>,
}

impl WorkOut {
    fn failed(err: String) -> Self {
        WorkOut {
            st: None,
            shard_lines: vec![],
            typing: vec![],
            expired: [
                ("norm", 0),
                ("qty", 0),
                ("def", 0),
                ("deadline", 0),
                ("typing", 0),
            ],
            cached: false,
            penalty: None,
            sem_meta: None,
            sem_stamp: None,
            knp_sig: klaw_rec::rec::LawKnpSig::default(),
            err: Some(err),
        }
    }
}

/// `absorb` 의 샤드 줄: norms → qtys → defs → dls.
/// 효력 기한이 지난 조항(#214, #643): 규범은 표지를 단 채 보내고, 수치·정의·기한·법률유보(typing)는 여기서 빼고 집계한다.
pub fn shard_lines(
    r: &klaw_rec::rec::Records,
    style: Style,
) -> R<(Vec<(&'static str, u32, Vec<u8>)>, [(&'static str, i64); 5])> {
    let g = |v: &Value, k: &str| -> R<String> { Ok(klaw_rec::text::py_str(key(v, k)?)) };
    // `expired: false`·`null` 은 만료가 아니다: 키의 존재가 아니라 참값으로 가른다 (#760)
    let is_exp = |x: &Value| flag_on(x.get("expired"));
    let count_exp = |rows: &[Value]| rows.iter().filter(|x| is_exp(x)).count() as i64;
    let exp = [
        ("norm", count_exp(&r.norms)),
        ("qty", count_exp(&r.qtys)),
        ("def", count_exp(&r.defs)),
        ("deadline", count_exp(&r.dls)),
        ("typing", count_exp(&r.typing)),
    ];
    let mut out = Vec::with_capacity(r.norms.len() + r.qtys.len() + r.defs.len() + r.dls.len());
    for n in &r.norms {
        let fam = g(n, "fam")?;
        out.push((
            "norm",
            klaw_rec::shard_of(&format!(
                "{}|{}|{}",
                klaw_rec::fam_shard_base(&fam),
                g(n, "subj")?,
                g(n, "act")?
            )),
            pyjson::line(n, style),
        ));
    }
    for q in &r.qtys {
        if !is_exp(q) {
            let fam = g(q, "fam")?;
            out.push((
                "qty",
                klaw_rec::shard_of(&format!(
                    "{}|{}|{}|{}",
                    klaw_rec::fam_shard_base(&fam),
                    g(q, "subj")?,
                    g(q, "act")?,
                    g(q, "kind")?
                )),
                pyjson::line(q, style),
            ));
        }
    }
    for d in &r.defs {
        if !is_exp(d) {
            let fam = g(d, "fam")?;
            out.push((
                "def",
                klaw_rec::shard_of(&format!(
                    "{}|{}",
                    klaw_rec::fam_shard_base_ordinance(&fam, klaw_rec::record_ordinance(d)),
                    g(d, "term")?
                )),
                pyjson::line(d, style),
            ));
        }
    }
    for d in &r.dls {
        if !is_exp(d) {
            let fam = g(d, "fam")?;
            out.push((
                "dl",
                klaw_rec::shard_of(&klaw_rec::fam_shard_base_ordinance(
                    &fam,
                    klaw_rec::record_ordinance(d),
                )),
                pyjson::line(d, style),
            ));
        }
    }
    Ok((out, exp))
}

pub struct Env<'a> {
    pub sem_dir: &'a Path,
    pub version: &'a str,
    pub style: Style,
    pub chains: Option<&'a Map<String, Value>>,
    pub knp: Option<&'a KnpTable>,
    pub ord_deleg: Option<&'a std::sync::Arc<klaw_rec::rec::OrdDeleg>>,
    /// 법령별 레코드 캐시(#180): 다시 분석한 법령(todo) 중 volatile(미래 시행 단위 있음)이
    /// 아닌 법령의 (st, recs) 를 sem/_rec/<법령>.pkl 로 쓴다 (#19 후속 NB-3a)
    pub rec: Option<RecOut<'a>>,
    /// 워커 분석 시점에 벌칙·과태료 후보를 함께 계산해 `run_penalty` 의 사후 재스캔을 생략한다 (#36).
    pub compute_penalty: bool,
}

pub struct RecOut<'a> {
    pub dir: &'a Path,
    pub ver: &'a klaw_rec::recpkl::P,
    pub todo: &'a std::collections::HashSet<String>,
}

fn normalized_law_name(law: &Value) -> Value {
    law.get("name")
        .and_then(|v| v.as_str())
        .map(|s| Value::String(s.to_string()))
        .unwrap_or(Value::Null)
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfirmOrderEvent {
    MarkerTempSynced {
        marker_dst: PathBuf,
        tmp_exists: bool,
        dst_exists: bool,
    },
    MarkerPublished {
        marker_dst: PathBuf,
        dst_exists: bool,
    },
    MarkerDirSynced {
        marker_dst: PathBuf,
        dst_exists: bool,
    },
    LawTempCreated {
        law_path: PathBuf,
        marker_exists: bool,
        law_exists: bool,
    },
    LawDeferredStaged {
        law_path: PathBuf,
        marker_exists: bool,
        law_exists: bool,
    },
    LawImmediateSynced {
        law_path: PathBuf,
        marker_exists: bool,
        law_exists: bool,
    },
    LawImmediatePublished {
        law_path: PathBuf,
        marker_exists: bool,
        law_exists: bool,
    },
    LawStagedSynced {
        law_path: PathBuf,
        marker_exists: bool,
        law_exists: bool,
    },
    LawStagedPublished {
        law_path: PathBuf,
        marker_exists: bool,
        law_exists: bool,
    },
    MarkerCleared {
        marker_dst: PathBuf,
        law_exists: bool,
        marker_exists: bool,
    },
}

#[cfg(test)]
static CONFIRM_EVENT_LOG: LazyLock<Mutex<HashMap<PathBuf, Vec<ConfirmOrderEvent>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(test)]
pub(crate) fn record_confirm_event(sem_dir: &Path, ev: ConfirmOrderEvent) {
    if let Ok(mut map) = CONFIRM_EVENT_LOG.lock() {
        if let Some(log) = map.get_mut(sem_dir) {
            log.push(ev);
        }
    }
}

#[cfg(all(unix, test))]
static FORCE_FLOCK_FAIL_DIRS: LazyLock<Mutex<std::collections::HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

#[cfg(all(target_os = "linux", test))]
static FORCE_FLOCK_ENOLCK_ONCE_DIRS: LazyLock<Mutex<std::collections::HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

#[cfg(all(unix, test))]
static FORCE_LEASE_METADATA_ERROR_DIRS: LazyLock<Mutex<std::collections::HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

#[cfg(all(unix, test))]
static FORCE_LEASE_OPEN_ERROR_DIRS: LazyLock<Mutex<std::collections::HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

#[cfg(all(unix, test))]
static FORCE_LEASE_FMETA_ERROR_DIRS: LazyLock<Mutex<std::collections::HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

/// `SemWriterLease::lock` 의 `symlink_metadata` 결과를 실제 호출 뒤 비-NotFound 오류로 바꿔치기한다.
#[cfg(all(unix, test))]
static FORCE_WRITER_LEASE_METADATA_ERROR_DIRS: LazyLock<Mutex<std::collections::HashSet<PathBuf>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

/// `SemWriterLease::lock` 의 `symlink_metadata` 와 `open` 사이 경로 교체(TOCTOU)를 재현한다.
/// `sem_dir -> 교체할 FIFO 경로` 를 담아 두면 조회 뒤 열기 직전에 그 FIFO 를 리스 경로로 rename 한다.
#[cfg(all(unix, test))]
static SWAP_WRITER_LEASE_TO_FIFO_BEFORE_OPEN: LazyLock<Mutex<HashMap<PathBuf, PathBuf>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 실제 `sync_all` 호출을 한곳으로 모은 경계 (`#81` validNB: fsync 생략 민감도).
/// 마커 임시 파일·법령 파일(즉시/배치)·마커 디렉터리 엔트리 동기화가 모두 이 경계를 거치므로,
/// 어느 한곳에서 동기화를 빼먹으면 테스트 failpoint 가 발동하지 않아 게시가 진행되고 테스트가 실패한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum DurableSyncKind {
    File,
    Dir,
}

#[cfg(test)]
static FORCE_SYNC_FAIL: LazyLock<Mutex<std::collections::HashSet<(PathBuf, DurableSyncKind)>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

#[cfg(test)]
static SYNC_CALL_COUNTS: LazyLock<Mutex<HashMap<(PathBuf, DurableSyncKind), usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn durable_sync_all(
    file: &std::fs::File,
    dir: &Path,
    kind: DurableSyncKind,
) -> std::io::Result<()> {
    #[cfg(not(test))]
    let _ = (dir, kind);
    #[cfg(test)]
    if FORCE_SYNC_FAIL
        .lock()
        .ok()
        .is_some_and(|s| s.contains(&(dir.to_path_buf(), kind)))
    {
        return Err(std::io::Error::other("injected sync failure"));
    }
    file.sync_all()?;
    #[cfg(test)]
    if let Ok(mut counts) = SYNC_CALL_COUNTS.lock() {
        *counts.entry((dir.to_path_buf(), kind)).or_insert(0) += 1;
    }
    Ok(())
}

#[cfg(unix)]
fn unix_nofollow_nonblock_flags() -> i32 {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        0o400000 | 0o4000
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        0o100000 | 0o4000
    }
    #[cfg(target_os = "macos")]
    {
        0x0100 | 0x0004
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
        target_os = "macos"
    )))]
    {
        0
    }
}

#[cfg(unix)]
fn try_flock_exclusive_nonblocking(
    sem_dir: &Path,
    file: &std::fs::File,
) -> Result<bool, std::io::Error> {
    #[cfg(test)]
    if FORCE_FLOCK_FAIL_DIRS
        .lock()
        .ok()
        .is_some_and(|s| s.contains(sem_dir))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "injected flock unsupported",
        ));
    }
    #[cfg(all(test, target_os = "linux"))]
    if FORCE_FLOCK_ENOLCK_ONCE_DIRS
        .lock()
        .ok()
        .is_some_and(|mut dirs| dirs.remove(sem_dir))
    {
        return Err(std::io::Error::from_raw_os_error(37));
    }
    #[cfg(not(test))]
    let _ = sem_dir;
    use std::os::raw::c_int;
    use std::os::unix::io::AsRawFd;
    extern "C" {
        fn flock(fd: c_int, operation: c_int) -> c_int;
    }
    const LOCK_EX: c_int = 2;
    const LOCK_NB: c_int = 4;
    // SAFETY: `file` 은 유효한 열린 디스크립터이며 `flock` 은 커널 자문 잠금만 설정한다.
    let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
    if rc == 0 {
        return Ok(true);
    }
    let err = std::io::Error::last_os_error();
    if err.kind() == std::io::ErrorKind::WouldBlock {
        Ok(false)
    } else {
        Err(err)
    }
}

fn sync_dir_entry_durable(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        // 디렉터리를 열지 못하면 엔트리 내구성을 보장할 수 없으므로 조용히 성공으로 치지 않는다.
        let d = std::fs::File::open(dir)
            .map_err(|e| format!("dir sync open {}: {e}", dir.display()))?;
        if let Err(e) = durable_sync_all(&d, dir, DurableSyncKind::Dir) {
            // 일부 가상/네트워크 파일시스템의 디렉터리 fsync 미지원(`EINVAL`/`EBADF`/`EROFS`)만 허용한다.
            if !matches!(e.raw_os_error(), Some(22 | 9 | 30)) {
                return Err(format!("dir sync {}: {e}", dir.display()));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// 살아 있는 배치 작성자를 `sem_dir` 당 잠금 파일 하나(`_sem_writer_<pid>.lock`)로 표시한다 (`#81` blk1).
///
/// 임시 파일마다 디스크립터를 열어 두면 배치 크기(최대 1,024)만큼 한꺼번에 열려, 열린 파일 한도가 낮은
/// 환경에서 `Too many open files` 로 법령이 실패한다. 그래서 배치 동안 여는 파일은 이 잠금 하나뿐이다.
struct SemWriterLease {
    sem_dir: PathBuf,
    lock_path: PathBuf,
    /// 잠금을 잡았을 때만 `Some`. 놓을 때 잠금 파일도 지운다.
    file: Option<std::fs::File>,
    /// 다른 실행의 [`sweep_stale_tmp`] 가 이 작성자의 임시 파일을 지우지 않는다고 볼 수 있는지.
    /// 실제 잠금을 잡았거나, 비-Unix 환경처럼 정리 자체가 항상 fail-closed 인 경우다.
    protects: bool,
}

static ACTIVE_WRITER_LEASES: LazyLock<Mutex<HashMap<PathBuf, std::sync::Weak<SemWriterLease>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

impl SemWriterLease {
    fn acquire(sem_dir: &Path) -> Arc<Self> {
        let mut map = loop {
            let map = ACTIVE_WRITER_LEASES
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match map.get(sem_dir).map(|w| w.upgrade()) {
                Some(Some(existing)) => return existing,
                // 다른 스레드가 마지막 리스를 놓는 중이다. 그 `Drop` 이 잠금 파일을 지운 뒤에 새로 만들어야
                // 방금 만든 잠금 파일이 지워지지 않는다.
                Some(None) => {
                    drop(map);
                    std::thread::yield_now();
                }
                None => break map,
            }
        };
        let lock_path = sem_dir.join(format!("_sem_writer_{}.lock", std::process::id()));
        let (file, protects) = Self::lock(sem_dir, &lock_path);
        let lease = Arc::new(SemWriterLease {
            sem_dir: sem_dir.to_path_buf(),
            lock_path,
            file,
            protects,
        });
        map.insert(sem_dir.to_path_buf(), Arc::downgrade(&lease));
        lease
    }

    #[cfg(unix)]
    fn lock(sem_dir: &Path, lock_path: &Path) -> (Option<std::fs::File>, bool) {
        use std::os::unix::fs::OpenOptionsExt;
        // 리스 경로는 정규 파일이어야 한다. 심링크·FIFO·디렉터리 등 비정규 경로에 `flock` 이 성공하더라도
        // 그것을 작성자 잠금으로 채택하면 `sweep_stale_tmp` 가 임시 파일을 살아 있는 작성자로 보지 못한다 (`#81` validNB).
        let lmeta_res = std::fs::symlink_metadata(lock_path);
        #[cfg(test)]
        let lmeta_res = if FORCE_WRITER_LEASE_METADATA_ERROR_DIRS
            .lock()
            .ok()
            .is_some_and(|dirs| dirs.contains(sem_dir))
        {
            Err(std::io::Error::from_raw_os_error(13))
        } else {
            lmeta_res
        };
        match lmeta_res {
            Ok(m) if m.is_file() => {}
            Ok(_) => return (None, false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return (None, false),
        }
        // 시험용: 실제 조회가 정규 파일을 본 뒤 열기 전에 경로를 FIFO 로 바꿔 TOCTOU 창을 재현한다.
        #[cfg(test)]
        if let Some(src) = SWAP_WRITER_LEASE_TO_FIFO_BEFORE_OPEN
            .lock()
            .ok()
            .and_then(|map| map.get(sem_dir).cloned())
        {
            if std::fs::rename(&src, lock_path).is_err() {
                return (None, false);
            }
        }
        let Ok(f) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(unix_nofollow_nonblock_flags())
            .open(lock_path)
        else {
            return (None, false);
        };
        // 조회와 열기 사이에 경로가 비정규 파일로 바뀌었을 수 있으므로 열린 FD 로 다시 확인한다.
        let Ok(fmeta) = f.metadata() else {
            return (None, false);
        };
        if !fmeta.is_file() {
            return (None, false);
        }
        match try_flock_exclusive_nonblocking(sem_dir, &f) {
            Ok(true) => (Some(f), true),
            Ok(false) => (None, false),
            // 일시적 오류(`ENOLCK`/`EINTR`)는 잠금 획득이 아니므로 임시 파일 FD·flock 폴백을 유지한다.
            Err(_) => (None, false),
        }
    }

    /// 비-Unix 의 [`sweep_stale_tmp`] 는 아무것도 지우지 않으므로 잠금이 필요 없다.
    #[cfg(not(unix))]
    fn lock(_sem_dir: &Path, _lock_path: &Path) -> (Option<std::fs::File>, bool) {
        (None, true)
    }
}

impl Drop for SemWriterLease {
    fn drop(&mut self) {
        // 잠금 파일을 지우고 닫을 때까지 지도를 잠가, 새 리스가 그 사이에 같은 파일을 잡지 못하게 한다.
        let mut map = ACTIVE_WRITER_LEASES
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(f) = self.file.take() {
            let _ = std::fs::remove_file(&self.lock_path);
            drop(f);
        }
        // 잠금 FD를 쥐지 못한 리스는 소유권을 확립하지 않았으므로 다른 프로세스의 잠금 파일을 건드리지 않는다.
        map.remove(&self.sem_dir);
    }
}

/// 내용을 다 썼지만 아직 최종 이름으로 바꾸지 않은 `sem/<법령>.jsonl` 임시 파일.
/// [`commit_staged`] 가 배치 전체를 한 번에 디스크에 확정한 뒤에만 `rename` 한다 (`INV-07`, #66).
/// 확정될 때까지 [`SemWriterLease`] 를 함께 쥐어, 다른 실행의 정리에서 보호받는다 (`#81` blk1).
/// 확정하지 않고 버리면 임시 파일을 지운다.
pub struct StagedSem {
    tmp: PathBuf,
    path: PathBuf,
    /// 확정 뒤 지울 비바인딩 표식(직전 실행이 커스텀 용어표였을 때)
    clear_marker: Option<PathBuf>,
    /// 직전 게시에서 부모 디렉터리 `fsync` 가 실패해 남긴 미확정 표식
    clear_unsynced_dir: Option<PathBuf>,
    /// 리스가 보호하지 못할 때만 `rename` 직후까지 열어 두는 `flock(LOCK_EX)` 핸들
    file: Option<std::fs::File>,
    _writer_lease: Arc<SemWriterLease>,
}

impl Drop for StagedSem {
    fn drop(&mut self) {
        drop(self.file.take());
        // 확정되면 `tmp` 는 이미 옮겨져 없다.
        let _ = std::fs::remove_file(&self.tmp);
    }
}

fn work_inner_with_ctx(
    law: &Value,
    env: &Env,
    explicit_ctx: Option<&SemExecCtx<'_>>,
    mut staged: Option<&mut Option<StagedSem>>,
) -> R<WorkOut> {
    let id = klaw_rec::text::py_str(key(law, "id")?);
    // id 는 캐시 파일 이름이 된다: 경로를 벗어나는 id 는 법령 오류로 돌려준다 (#760)
    crate::check_law_id(&id)?;
    let path = env.sem_dir.join(format!("{id}.jsonl"));
    let vol = volatile(law);
    let run_ctx_ver = explicit_ctx.map(|c| c.version).unwrap_or(env.version);
    persist_active_rules_snapshot(env.sem_dir, env.version);
    let (_, env_rules_ver) = split_version_axes(env.version);
    let (_, ctx_rules_ver) = split_version_axes(run_ctx_ver);
    let has_custom_table = match explicit_ctx.and_then(|c| c.term_table) {
        Some(tbl) => {
            let ok_env =
                term_table_matches_rules_snapshot_for_law(env.sem_dir, env_rules_ver, tbl, law);
            let ok_ctx = if ctx_rules_ver == env_rules_ver {
                ok_env
            } else {
                term_table_matches_rules_snapshot_for_law(env.sem_dir, ctx_rules_ver, tbl, law)
            };
            !(ok_env && ok_ctx)
        }
        None => {
            let ok_env = default_table_matches_rules_ver(env.sem_dir, env_rules_ver);
            let ok_ctx = if ctx_rules_ver == env_rules_ver {
                ok_env
            } else {
                default_table_matches_rules_ver(env.sem_dir, ctx_rules_ver)
            };
            !(ok_env && ok_ctx)
        }
    };
    let unbound_marker = unbound_table_marker_path(env.sem_dir, &id);
    let prev_was_unbound = has_unbound_table_marker(env.sem_dir, &id);
    let unsynced_dir_marker = unsynced_dir_marker_path(env.sem_dir, &id);
    let prev_dir_unsynced = has_unsynced_dir_marker(env.sem_dir, &id);
    // 레코드 캐시 히트(#383): !vol 이고 todo 에 없으며 비바인딩 커스텀 표나 미확정 디렉터리 엔트리가 아닐 때만 즉시 복원한다.
    if !vol && !has_custom_table && !prev_was_unbound && !prev_dir_unsynced {
        if let Some(r) = &env.rec {
            if !r.todo.contains(&id) {
                let t_io = std::time::Instant::now();
                let cs = klaw_rec::recpkl::ctx_sig(law, env.chains, env.ord_deleg)?;
                match crate::manifest::hash_sem_file(&id, &path) {
                    Ok(sm) => {
                        if let Some((st, recs)) =
                            klaw_rec::recpkl::read_rec(r.dir, r.ver, law, &cs)?
                        {
                            let (lines, exp) = shard_lines(&recs, env.style)?;
                            CACHE_IO_NS
                                .fetch_add(t_io.elapsed().as_nanos() as u64, Ordering::Relaxed);
                            // 만료된 typing 은 복원된 레코드에서도 결과로 내지 않는다 (#490).
                            let active_typing = recs
                                .typing
                                .into_iter()
                                .filter(|t| !flag_on(t.get("expired")))
                                .collect();
                            return Ok(WorkOut {
                                st: Some(st),
                                shard_lines: lines,
                                typing: active_typing,
                                expired: exp,
                                cached: true,
                                penalty: None,
                                sem_meta: Some(sm),
                                sem_stamp: klaw_rec::segpack::SemFileStamp::from_path(&path),
                                knp_sig: klaw_rec::rec::LawKnpSig::default(),
                                err: None,
                            });
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "klaw-sem: 경고: _rec 히트 대상 sem 캐시 무결성 확인 실패({}) — 재분석합니다: {e}",
                            path.display()
                        );
                    }
                }
                CACHE_IO_NS.fetch_add(t_io.elapsed().as_nanos() as u64, Ordering::Relaxed);
            }
        }
    }
    let t_rd = std::time::Instant::now();
    let sig = law_input_sig(law);
    let cache_state = if has_custom_table || prev_was_unbound || prev_dir_unsynced {
        SemCacheState::Miss
    } else {
        read_cache_state_with_filter(
            &path,
            law,
            env.version,
            &sig,
            explicit_ctx.and_then(|c| c.delta_filter),
        )?
    };
    CACHE_IO_NS.fetch_add(t_rd.elapsed().as_nanos() as u64, Ordering::Relaxed);
    let mut cached = false;
    let mut processed = None;
    let mut pre_penalty: Option<(Vec<Value>, crate::total::Counter)> = None;
    let mut sem_meta: Option<crate::manifest::SemManifestEntry> = None;
    let mut sem_stamp: Option<klaw_rec::segpack::SemFileStamp> = None;
    match &cache_state {
        SemCacheState::Exact(res) => {
            match (
                klaw_rec::process_rows_with_knp_sig(law, res, env.chains, env.knp, env.ord_deleg),
                crate::manifest::hash_sem_file(&id, &path),
                klaw_rec::segpack::SemFileStamp::from_path(&path),
            ) {
                (Ok(triple), Ok(sm), Some(stmp)) => {
                    let pen = if env.compute_penalty {
                        let name_v = normalized_law_name(law);
                        Some(crate::penalty::law_targets_from_rows(
                            res,
                            &Value::String(id.clone()),
                            &name_v,
                        )?)
                    } else {
                        None
                    };
                    cached = true;
                    pre_penalty = pen;
                    sem_meta = Some(sm);
                    sem_stamp = Some(stmp);
                    processed = Some(triple);
                }
                (r_res, h_res, s_opt) => {
                    let why = r_res
                        .err()
                        .or_else(|| h_res.err())
                        .or_else(|| {
                            if s_opt.is_none() {
                                Some("sem 파일 메타데이터 스탬프 조회 실패".to_string())
                            } else {
                                None
                            }
                        })
                        .unwrap_or_else(|| "unknown".to_string());
                    eprintln!(
                        "klaw-sem: 경고: 오염·손상된 sem 캐시 폐기 후 재분석합니다 ({}): {why}",
                        path.display()
                    );
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        SemCacheState::Partial(_) => {}
        SemCacheState::Miss => {
            // 버전·해시 불일치 또는 손상된 기존 캐시 파일이 재분석 실패 뒤에도 남지 않도록 미리 제거한다 (#490).
            let _ = std::fs::remove_file(&path);
        }
    }
    let (st, recs, knp_sig) = match processed {
        Some(triple) => triple,
        None => {
            let prev_map = match &cache_state {
                SemCacheState::Partial(m) => Some(m),
                _ => None,
            };
            let batch_cas = if !has_custom_table
                && explicit_ctx.and_then(|c| c.unit_cas).is_none()
                && disk_unit_cas_enabled()
            {
                crate::unit_cas::lookup_active_batch(env.sem_dir)
            } else {
                None
            };
            let owned_cas = if !has_custom_table
                && explicit_ctx.and_then(|c| c.unit_cas).is_none()
                && batch_cas.is_none()
                && disk_unit_cas_enabled()
            {
                Some(crate::unit_cas::UnitCas::open(env.sem_dir))
            } else {
                None
            };
            let eff_cas = if has_custom_table {
                None
            } else {
                explicit_ctx
                    .and_then(|c| c.unit_cas)
                    .or(batch_cas.as_deref())
                    .or(owned_cas.as_ref())
            };
            // 주의(`#54` A-B1 / B-B1 / B-B2): 법령 캐시 파일(`prev_file_axes`)의 이전 버전 축을
            // `UnitCas` 전체에 일괄 주입하면 더 오래된 세대(`rec.code_ver` / `rec.rules_ver`)에서 저장된
            // 혼합 연령 CAS 레코드가 중간 세대의 코드·규칙 변경을 건너뛰는 과소 무효화가 발생한다.
            // 따라서 `explicit_ctx` 에 명시 오버라이드가 없을 때는 `None` 을 전달해 `UnitCas::lookup_raw` 가
            // 반드시 각 CAS 레코드 자신의 `(rec.code_ver -> want_code_ver)` 및 `(rec.rules_ver -> want_rules_ver)` 로만 해소하게 한다.
            let run_ctx = SemExecCtx {
                version: run_ctx_ver,
                term_table: explicit_ctx.and_then(|c| c.term_table),
                delta_filter: explicit_ctx.and_then(|c| c.delta_filter),
                code_delta: explicit_ctx.and_then(|c| c.code_delta),
                unit_cas: eff_cas,
                stats: explicit_ctx.and_then(|c| c.stats),
            };
            let (res, arts_meta, _, _) =
                sem_law_incremental_with_ctx(law, prev_map, Some(&run_ctx))?;
            if let Some(cas) = owned_cas.as_ref() {
                if let Err(e) = cas.flush_dirty() {
                    eprintln!(
                        "klaw-sem: 경고: unit_cas 샤드 플러시 실패({}): {e}",
                        cas.cas_dir().display()
                    );
                }
            }
            let t_wr = std::time::Instant::now();
            let mut meta = Map::new();
            meta.insert("_meta".into(), Value::Bool(true));
            meta.insert("sha256".into(), key(law, "sha256")?.clone());
            let (code_ver, rules_ver) = split_version_axes(env.version);
            meta.insert("version".into(), Value::String(env.version.into()));
            meta.insert("code_ver".into(), Value::String(code_ver.into()));
            meta.insert("rules_ver".into(), Value::String(rules_ver.into()));
            meta.insert("ast".into(), Value::String(sig));
            // 행 수를 적어 두면 줄 경계에서 잘린 캐시를 다음 실행이 알아챈다 (#760)
            meta.insert("rows".into(), Value::from(res.len() as u64));
            // 행 내용 해시: 실제로 쓸 행 줄 바이트(스타일 포함) 기준으로 계산한다 (#19).
            let rows_sha = {
                let mut h = klaw_rec::util::SemRowsSha256::new();
                let mut buf = Vec::with_capacity(512);
                for r in &res {
                    buf.clear();
                    pyjson::write(&mut buf, r, env.style);
                    buf.push(b'\n');
                    h.update_line(&buf);
                }
                h.finish_hex()
            };
            meta.insert("rows_sha256".into(), Value::String(rows_sha));
            if vol {
                meta.insert("has_future".into(), Value::Bool(true));
            }
            meta.insert("arts".into(), Value::Array(arts_meta));
            // 임시 파일 이름은 실행·호출마다 고유하다(같은 id 동시 실행 경합과 미리 놓은 심볼릭 링크 회피, #760)
            let mut tmp = path.clone().into_os_string();
            tmp.push(format!(".tmp-{}-{}", std::process::id(), next_tmp_seq()));
            let mut hasher = Sha256::new();
            let mut byte_len: u64 = 0;
            let write_res = (|| -> R<()> {
                if has_custom_table {
                    // `B-B2`: 산출물 교체 전에 고유 임시 파일 기반 원자적 쓰기 + 부모 디렉터리 엔트리 동기화로
                    // 마커를 먼저 확정하고, 실패하면 법령 파일 교체를 중단하고 기존 산출물을 제거해 fail-closed 를 보장한다.
                    crate::unit_cas::atomic_write_bytes(&unbound_marker, b"1")
                        .map_err(|e| format!("OSError: unbound marker write failed: {e}"))?;
                    sync_dir_entry_durable(env.sem_dir)
                        .map_err(|e| format!("OSError: unbound marker dir sync failed: {e}"))?;
                    #[cfg(test)]
                    record_confirm_event(
                        env.sem_dir,
                        ConfirmOrderEvent::MarkerDirSynced {
                            marker_dst: unbound_marker.clone(),
                            dst_exists: unbound_marker.exists(),
                        },
                    );
                    if let Some(r) = &env.rec {
                        let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(r.dir, &id));
                    }
                }
                let writer_lease = SemWriterLease::acquire(env.sem_dir);
                let f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&tmp)
                    .map_err(|e| format!("OSError: {e}"))?;
                #[cfg(unix)]
                let _ = try_flock_exclusive_nonblocking(env.sem_dir, &f);
                #[cfg(test)]
                record_confirm_event(
                    env.sem_dir,
                    ConfirmOrderEvent::LawTempCreated {
                        law_path: path.clone(),
                        marker_exists: has_unbound_table_marker(env.sem_dir, &id),
                        law_exists: path.exists(),
                    },
                );
                let mut f = std::io::BufWriter::new(f);
                let meta_line = pyjson::line(&Value::Object(meta), env.style);
                hasher.update(&meta_line);
                byte_len += meta_line.len() as u64;
                f.write_all(&meta_line).map_err(|e| e.to_string())?;
                let mut buf = Vec::with_capacity(512);
                for r in &res {
                    buf.clear();
                    pyjson::write(&mut buf, r, env.style);
                    buf.push(b'\n');
                    hasher.update(&buf);
                    byte_len += buf.len() as u64;
                    f.write_all(&buf).map_err(|e| e.to_string())?;
                }
                f.flush().map_err(|e| e.to_string())?;
                let file = f.into_inner().map_err(|e| e.to_string())?;
                // 비바인딩 표식과 파일 교체의 순서가 중요한 커스텀 용어표는 미루지 않는다.
                if let (false, Some(slot)) = (has_custom_table, staged.as_deref_mut()) {
                    #[cfg(test)]
                    record_confirm_event(
                        env.sem_dir,
                        ConfirmOrderEvent::LawDeferredStaged {
                            law_path: path.clone(),
                            marker_exists: has_unbound_table_marker(env.sem_dir, &id),
                            law_exists: path.exists(),
                        },
                    );
                    *slot = Some(StagedSem {
                        tmp: PathBuf::from(&tmp),
                        path: path.clone(),
                        clear_marker: prev_was_unbound.then(|| unbound_marker.clone()),
                        clear_unsynced_dir: prev_dir_unsynced.then(|| unsynced_dir_marker.clone()),
                        file: (!writer_lease.protects).then_some(file),
                        _writer_lease: writer_lease,
                    });
                    return Ok(());
                }
                durable_sync_all(&file, env.sem_dir, DurableSyncKind::File)
                    .map_err(|e| format!("OSError: {e}"))?;
                #[cfg(test)]
                record_confirm_event(
                    env.sem_dir,
                    ConfirmOrderEvent::LawImmediateSynced {
                        law_path: path.clone(),
                        marker_exists: has_unbound_table_marker(env.sem_dir, &id),
                        law_exists: path.exists(),
                    },
                );
                #[cfg(windows)]
                drop(file);
                std::fs::rename(&tmp, &path).map_err(|e| format!("OSError: {e}"))?;
                if prev_dir_unsynced {
                    let _ = std::fs::remove_file(&unsynced_dir_marker);
                }
                #[cfg(not(windows))]
                drop(file);
                #[cfg(test)]
                record_confirm_event(
                    env.sem_dir,
                    ConfirmOrderEvent::LawImmediatePublished {
                        law_path: path.clone(),
                        marker_exists: has_unbound_table_marker(env.sem_dir, &id),
                        law_exists: path.exists(),
                    },
                );
                if !has_custom_table && prev_was_unbound {
                    std::fs::remove_file(&unbound_marker)
                        .map_err(|e| format!("OSError: unbound marker cleanup failed: {e}"))?;
                    #[cfg(test)]
                    record_confirm_event(
                        env.sem_dir,
                        ConfirmOrderEvent::MarkerCleared {
                            marker_dst: unbound_marker.clone(),
                            law_exists: path.exists(),
                            marker_exists: has_unbound_table_marker(env.sem_dir, &id),
                        },
                    );
                }
                if let Err(e) = sync_dir_entry_durable(env.sem_dir) {
                    mark_unsynced_dir_or_unlink_published(env.sem_dir, &path);
                    return Err(format!("OSError: sem directory sync failed: {e}"));
                }
                drop(writer_lease);
                Ok(())
            })();
            if let Err(e) = write_res {
                let _ = std::fs::remove_file(&tmp);
                if has_custom_table {
                    let _ = std::fs::remove_file(&path);
                }
                return Err(e);
            }
            sem_meta = Some(crate::manifest::SemManifestEntry {
                law_id: id.clone(),
                sem_sha256: crate::manifest::sha256_hex_digest(&hasher.finalize()),
                rows: res.len() as u64,
                byte_len,
            });
            // 미룬 파일은 아직 최종 이름이 없으므로 `commit_staged` 가 스탬프를 채운다.
            if staged.as_deref().is_none_or(|s| s.is_none()) {
                sem_stamp = klaw_rec::segpack::SemFileStamp::from_path(&path);
            }
            CACHE_IO_NS.fetch_add(t_wr.elapsed().as_nanos() as u64, Ordering::Relaxed);
            if env.compute_penalty {
                let name_v = normalized_law_name(law);
                pre_penalty = Some(crate::penalty::law_targets_from_rows(
                    &res,
                    &Value::String(id.clone()),
                    &name_v,
                )?);
            }
            klaw_rec::process_rows_with_knp_sig(law, &res, env.chains, env.knp, env.ord_deleg)?
        }
    };
    let t_out = std::time::Instant::now();
    if !has_custom_table {
        if let Some(r) = &env.rec {
            // #19 후속(NB-3a): volatile(조·항·호·목 어디든 future) 법령은 레코드 캐시에
            // 쓰지 않는다. 읽기 경로(:3179)의 `!vol` 과 대칭을 맞춰, 미래 규범 레코드가
            // 캐시에 굳는 경로 자체를 없앤다.
            if !vol && r.todo.contains(&id) {
                let cs = klaw_rec::recpkl::ctx_sig(law, env.chains, env.ord_deleg)?;
                klaw_rec::recpkl::write_rec(r.dir, r.ver, law, cs, &st, &recs)?;
            }
        }
    }
    let (lines, exp) = shard_lines(&recs, env.style)?;
    CACHE_IO_NS.fetch_add(t_out.elapsed().as_nanos() as u64, Ordering::Relaxed);
    let active_typing = recs
        .typing
        .into_iter()
        .filter(|t| !flag_on(t.get("expired")))
        .collect();
    Ok(WorkOut {
        st: Some(st),
        shard_lines: lines,
        typing: active_typing,
        expired: exp,
        cached,
        penalty: pre_penalty,
        sem_meta,
        sem_stamp,
        knp_sig,
        err: None,
    })
}

/// 캐시 임시 파일 이름에 붙일 실행 안 순번 (#760)
fn next_tmp_seq() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

/// `_worker((law, out, ctx))`. 실패한 법령은 err 만 채운다(파이썬은 `f"{type(e).__name__}: {e}"`).
///
/// 캐시 삭제는 데이터 오류일 때만 한다. 일시적인 입출력 오류로 캐시를 잃지 않게 하기 위해서다 (#760).
pub fn worker(law: &Value, env: &Env) -> WorkOut {
    worker_with_ctx(law, env, None)
}

pub fn worker_with_ctx(law: &Value, env: &Env, ctx: Option<&SemExecCtx<'_>>) -> WorkOut {
    worker_impl(law, env, ctx, None)
}

/// [`worker`] 와 같되 새로 쓴 `sem/<법령>.jsonl` 의 동기화와 `rename` 을 미룬다.
/// 돌려준 [`StagedSem`] 은 반드시 [`commit_staged`] 로 확정해야 한다.
/// 단, 커스텀 용어표(`has_custom_table`) 법령은 비바인딩 마커 선행 확정을 위해 미루지 않고 즉시 확정하며 `(w, None)` 을 돌려준다.
pub fn worker_staged(law: &Value, env: &Env) -> (WorkOut, Option<StagedSem>) {
    worker_staged_with_ctx(law, env, None)
}

pub fn worker_staged_with_ctx(
    law: &Value,
    env: &Env,
    ctx: Option<&SemExecCtx<'_>>,
) -> (WorkOut, Option<StagedSem>) {
    let mut staged = None;
    let w = worker_impl(law, env, ctx, Some(&mut staged));
    if w.err.is_some() {
        staged = None;
    }
    (w, staged)
}

/// 쓰기를 미리 시작시킨다. 배치의 파일을 모두 시작시켜 두면 뒤이은 파일별 `sync_all` 이 저널 커밋을
/// 나눠 써서, 파일마다 커밋을 기다리지 않는다. 힌트일 뿐이라 실패해도 되고 확정은 `sync_all` 이 한다.
fn start_writeback(path: &Path) {
    #[cfg(target_os = "linux")]
    {
        use std::os::raw::{c_int, c_uint};
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn sync_file_range(fd: c_int, offset: i64, nbytes: i64, flags: c_uint) -> c_int;
        }
        const SYNC_FILE_RANGE_WRITE: c_uint = 2;
        if let Ok(f) = std::fs::File::open(path) {
            // SAFETY: `f` 는 호출 동안 열려 있고 `sync_file_range` 는 메모리를 건드리지 않는다.
            unsafe { sync_file_range(f.as_raw_fd(), 0, 0, SYNC_FILE_RANGE_WRITE) };
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = path;
}

fn sync_file(path: &Path) -> std::io::Result<()> {
    let f = std::fs::OpenOptions::new().write(true).open(path)?;
    durable_sync_all(
        &f,
        path.parent().unwrap_or_else(|| Path::new(".")),
        DurableSyncKind::File,
    )
}

/// 배치의 임시 파일을 모두 디스크에 확정한 뒤 최종 이름으로 바꾸고 스탬프를 채운다 (`INV-07`, #66).
///
/// 파일마다 쓰자마자 `sync_all` 하던 때와 보장이 같다: 최종 이름의 파일은 언제나 내용이 이미 확정된
/// 파일이다. 확정에 실패한 법령은 이름을 바꾸지 않고 그 법령만 오류로 남긴다.
/// `syncfs` 는 같은 파일시스템에 쓰는 다른 프로그램의 데이터까지 기다리므로 쓰지 않는다.
pub fn commit_staged(batch: Vec<(&mut WorkOut, StagedSem)>) {
    commit_staged_with(batch, sync_file)
}

fn commit_staged_with(
    mut batch: Vec<(&mut WorkOut, StagedSem)>,
    sync_one: impl Fn(&Path) -> std::io::Result<()> + Sync,
) {
    let t0 = std::time::Instant::now();
    if batch.len() > 1 {
        batch.par_iter().for_each(|(_, s)| start_writeback(&s.tmp));
    }
    let item_outcomes: Vec<std::io::Result<()>> = batch
        .par_iter_mut()
        .map(|(_, s)| {
            let file_guard = s.file.take();
            #[cfg(windows)]
            drop(file_guard);
            sync_one(&s.tmp)?;
            #[cfg(test)]
            if let Some(sem_dir) = s.path.parent() {
                let marker_exists = s
                    .clear_marker
                    .as_ref()
                    .is_some_and(|m| std::fs::symlink_metadata(m).is_ok());
                record_confirm_event(
                    sem_dir,
                    ConfirmOrderEvent::LawStagedSynced {
                        law_path: s.path.clone(),
                        marker_exists,
                        law_exists: s.path.exists(),
                    },
                );
            }
            std::fs::rename(&s.tmp, &s.path)?;
            if let Some(um) = &s.clear_unsynced_dir {
                let _ = std::fs::remove_file(um);
            }
            #[cfg(not(windows))]
            drop(file_guard);
            #[cfg(test)]
            if let Some(sem_dir) = s.path.parent() {
                let marker_exists = s
                    .clear_marker
                    .as_ref()
                    .is_some_and(|m| std::fs::symlink_metadata(m).is_ok());
                record_confirm_event(
                    sem_dir,
                    ConfirmOrderEvent::LawStagedPublished {
                        law_path: s.path.clone(),
                        marker_exists,
                        law_exists: s.path.exists(),
                    },
                );
            }
            if let Some(m) = &s.clear_marker {
                std::fs::remove_file(m)?;
                #[cfg(test)]
                if let Some(sem_dir) = s.path.parent() {
                    record_confirm_event(
                        sem_dir,
                        ConfirmOrderEvent::MarkerCleared {
                            marker_dst: m.clone(),
                            law_exists: s.path.exists(),
                            marker_exists: std::fs::symlink_metadata(m).is_ok(),
                        },
                    );
                }
            }
            Ok(())
        })
        .collect();

    let mut dir_sync_results: HashMap<PathBuf, Result<(), String>> = HashMap::new();
    for ((_, s), outcome) in batch.iter().zip(item_outcomes.iter()) {
        if outcome.is_ok() {
            let parent = s
                .path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf();
            dir_sync_results
                .entry(parent)
                .or_insert_with_key(|dir| sync_dir_entry_durable(dir));
        }
    }

    for ((w, s), outcome) in batch.into_iter().zip(item_outcomes) {
        match outcome {
            Ok(()) => {
                let parent = s
                    .path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                match dir_sync_results.get(parent) {
                    Some(Ok(())) => {
                        w.sem_stamp = klaw_rec::segpack::SemFileStamp::from_path(&s.path);
                    }
                    Some(Err(e)) => {
                        mark_unsynced_dir_or_unlink_published(parent, &s.path);
                        *w = WorkOut::failed(format!("OSError: sem directory sync failed: {e}"));
                    }
                    None => unreachable!("renamed staged item parent must have dir sync result"),
                }
            }
            Err(e) => *w = WorkOut::failed(format!("OSError: {e}")),
        }
    }
    CACHE_IO_NS.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
}

#[cfg(target_os = "linux")]
fn collect_open_inodes_for_targets(
    targets: &std::collections::HashSet<(u64, u64)>,
) -> std::collections::HashSet<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let mut open_set = std::collections::HashSet::new();
    if targets.is_empty() {
        return open_set;
    }
    let Ok(proc_rd) = std::fs::read_dir("/proc") else {
        // `/proc` 자체를 읽을 수 없는 비표준 환경에서는 열림 여부를 단정해 지우지 않는다.
        return targets.clone();
    };
    for p_ent in proc_rd.flatten() {
        let fname = p_ent.file_name();
        let Some(pid_s) = fname.to_str() else {
            continue;
        };
        if pid_s.is_empty() || !pid_s.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(fd_rd) = std::fs::read_dir(p_ent.path().join("fd")) else {
            continue;
        };
        for fd_ent in fd_rd.flatten() {
            if let Ok(meta) = std::fs::metadata(fd_ent.path()) {
                let key = (meta.dev(), meta.ino());
                if targets.contains(&key) {
                    open_set.insert(key);
                    if open_set.len() == targets.len() {
                        return open_set;
                    }
                }
            }
        }
    }
    open_set
}

#[cfg(target_os = "linux")]
fn inode_open_elsewhere_in_proc(
    want_dev: u64,
    want_ino: u64,
    ignore_self_fd: std::os::raw::c_int,
) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(proc_rd) = std::fs::read_dir("/proc") else {
        return true;
    };
    let self_pid_s = std::process::id().to_string();
    let self_fd_s = ignore_self_fd.to_string();
    for p_ent in proc_rd.flatten() {
        let fname = p_ent.file_name();
        let Some(pid_s) = fname.to_str() else {
            continue;
        };
        if pid_s.is_empty() || !pid_s.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(fd_rd) = std::fs::read_dir(p_ent.path().join("fd")) else {
            continue;
        };
        for fd_ent in fd_rd.flatten() {
            if pid_s == self_pid_s && fd_ent.file_name().to_str() == Some(self_fd_s.as_str()) {
                continue;
            }
            if let Ok(meta) = std::fs::metadata(fd_ent.path()) {
                if (meta.dev(), meta.ino()) == (want_dev, want_ino) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(unix)]
fn pid_blocks_stale_cleanup_without_open_fd(pid_s: &str) -> bool {
    use std::os::raw::c_int;
    extern "C" {
        fn kill(pid: c_int, sig: c_int) -> c_int;
    }
    const ESRCH: i32 = 3;
    let Ok(pid) = pid_s.parse::<c_int>() else {
        // `i32` 범위를 넘는 비정상 PID 문자열은 보수적으로 삭제하지 않는다.
        return true;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: `sig == 0` 은 시그널을 보내지 않고 커널 프로세스 테이블 존재·권한만 조회한다.
    let rc = unsafe { kill(pid, 0) };
    if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(ESRCH) {
        return false;
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(stat_bytes) = std::fs::read(format!("/proc/{pid}/stat")) {
            if let Some(rparen) = stat_bytes.iter().rposition(|&b| b == b')') {
                if let Some(&state_b) = stat_bytes
                    .get(rparen + 1..)
                    .and_then(|s| s.iter().find(|&&b| b != b' '))
                {
                    if matches!(state_b, b'Z' | b'X' | b'x') {
                        return false;
                    }
                }
            }
        }
        // 커널 스레드(`kthreadd`/`kworker`, 예: PID 12)나 좀비(`Z`)는 `/proc/<pid>/cmdline` 이 0바이트이다.
        if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) {
            if cmdline.is_empty() {
                return false;
            }
        }
        // `/proc/<pid>/fd` 를 직접 읽을 수 있는 동일 사용자 프로세스라면, 열린 FD·flock·리스 잠금이 모두 없는
        // 경우는 죽은 고아 임시 파일의 `<pid>` 가 무관한 새 프로세스에 재사용된 경우이므로 보존하지 않는다.
        // 반대로 타 UID 권한 제한(`EACCES`) 등으로 `/proc/<pid>/fd` 를 볼 수 없으면 fail-closed 로 보존한다.
        if std::fs::read_dir(format!("/proc/{pid}/fd")).is_ok() {
            return false;
        }
    }
    true
}

/// 작성자 리스 잠금 상태. `flock` 자체가 실패한 경우(`FlockError`, 예: 미지원 파일시스템)는
/// 잠금 보유(`Locked`)와 구분해 호출자가 fail-closed 건수로 드러낼 수 있게 한다 (`#81` validNB).
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LeaseLockState {
    Unlocked,
    Locked,
    FlockError,
}

#[cfg(unix)]
fn writer_lease_lock_state(sem_dir: &Path, pid_s: &str) -> LeaseLockState {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if pid_s == std::process::id().to_string()
        && ACTIVE_WRITER_LEASES
            .lock()
            .ok()
            .and_then(|m| m.get(sem_dir).and_then(|w| w.upgrade()))
            .is_some()
    {
        return LeaseLockState::Locked;
    }
    let lock_path = sem_dir.join(format!("_sem_writer_{pid_s}.lock"));
    // 아래 시험용 오류 주입은 실제 시스템 호출을 수행한 뒤 그 결과를 오류로 바꿔치기한다.
    // 주입이 시스템 호출 앞에서 조기 반환하면 실제 오류 분기를 검증하지 못하므로(변이 생존),
    // 늘 실제 오류 처리 분기를 그대로 거치게 한다 (`#81` validNB).
    let lmeta_res = std::fs::symlink_metadata(&lock_path);
    #[cfg(test)]
    let lmeta_res = if FORCE_LEASE_METADATA_ERROR_DIRS
        .lock()
        .ok()
        .is_some_and(|dirs| dirs.contains(sem_dir))
    {
        Err(std::io::Error::from_raw_os_error(13))
    } else {
        lmeta_res
    };
    let lmeta = match lmeta_res {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return LeaseLockState::Unlocked;
        }
        Err(_) => return LeaseLockState::FlockError,
    };
    if !lmeta.is_file() {
        // 심링크·FIFO 등 비정규 리스 경로는 잠금 보유 여부를 판정할 수 없으므로 fail-closed 로 보존한다.
        return LeaseLockState::FlockError;
    }
    let open_res = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(unix_nofollow_nonblock_flags())
        .open(&lock_path);
    #[cfg(test)]
    let open_res = if FORCE_LEASE_OPEN_ERROR_DIRS
        .lock()
        .ok()
        .is_some_and(|dirs| dirs.contains(sem_dir))
    {
        Err(std::io::Error::from_raw_os_error(13))
    } else {
        open_res
    };
    let f = match open_res {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return LeaseLockState::Unlocked,
        // 열어 볼 수 없으면(권한, 열린 파일 한도) 잠금 상태 불명으로 fail-closed 집계한다.
        Err(_) => return LeaseLockState::FlockError,
    };
    let fmeta_res = f.metadata();
    #[cfg(test)]
    let fmeta_res = if FORCE_LEASE_FMETA_ERROR_DIRS
        .lock()
        .ok()
        .is_some_and(|dirs| dirs.contains(sem_dir))
    {
        Err(std::io::Error::from_raw_os_error(5))
    } else {
        fmeta_res
    };
    let Ok(fmeta) = fmeta_res else {
        return LeaseLockState::FlockError;
    };
    if (lmeta.dev(), lmeta.ino()) != (fmeta.dev(), fmeta.ino()) {
        return LeaseLockState::Locked;
    }
    match try_flock_exclusive_nonblocking(sem_dir, &f) {
        Ok(true) => LeaseLockState::Unlocked,
        Ok(false) => LeaseLockState::Locked,
        Err(_) => LeaseLockState::FlockError,
    }
}

/// 임시 파일 수거 결과. `flock` 실패로 보존한 경우(`KeptFlockError`)를 일반 보존(`Kept`)과
/// 구분해 fail-closed 누적이 조용히 묻히지 않게 한다 (`#81` validNB).
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoveOutcome {
    Removed,
    Kept,
    KeptFlockError,
}

#[cfg(unix)]
fn remove_unlocked_same_inode(
    sem_dir: &Path,
    path: &Path,
    want_dev: u64,
    want_ino: u64,
    want_mtime: Option<std::time::SystemTime>,
    min_age: std::time::Duration,
) -> RemoveOutcome {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let Ok(f) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(unix_nofollow_nonblock_flags())
        .open(path)
    else {
        return RemoveOutcome::Kept;
    };
    let Ok(fmeta) = f.metadata() else {
        return RemoveOutcome::Kept;
    };
    if !fmeta.is_file() || (fmeta.dev(), fmeta.ino()) != (want_dev, want_ino) {
        return RemoveOutcome::Kept;
    }
    match try_flock_exclusive_nonblocking(sem_dir, &f) {
        Ok(true) => {}
        Ok(false) => return RemoveOutcome::Kept,
        Err(_) => return RemoveOutcome::KeptFlockError,
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        if inode_open_elsewhere_in_proc(want_dev, want_ino, f.as_raw_fd()) {
            return RemoveOutcome::Kept;
        }
    }
    let Ok(cur) = std::fs::symlink_metadata(path) else {
        return RemoveOutcome::Kept;
    };
    let cur_mtime = cur.modified().ok();
    let still_old = cur_mtime
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age >= min_age);
    if cur.file_type().is_symlink()
        || !cur.is_file()
        || (cur.dev(), cur.ino()) != (want_dev, want_ino)
        || (want_mtime.is_some() && cur_mtime != want_mtime)
        || !still_old
    {
        return RemoveOutcome::Kept;
    }
    if std::fs::remove_file(path).is_ok() {
        RemoveOutcome::Removed
    } else {
        RemoveOutcome::Kept
    }
}

/// [`sweep_stale_tmp`] 결과. `flock` 미지원/오류로 fail-closed 보존한 건수를 따로 돌려줘
/// 시작 시점 호출자가 stale 임시 파일 누적을 로그로 드러낼 수 있게 한다 (`#81` validNB).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StaleTmpSweep {
    pub removed: usize,
    pub flock_fail_closed: usize,
}

/// 강제 종료된 실행이 남긴 `<법령>.jsonl.tmp-<pid>-<seq>` 를 지운다 (`INV-07`, `#81` blk1).
/// 같은 폴더를 함께 쓰는 살아 있는 프로세스(배치 스테이징 리스 보유·임시 파일 inode `flock` 보유·
/// 열린 파일 디스크립터 보유·FD 비가시 생존 프로세스)의 임시 파일은 `min_age` 가 지났더라도 절대 지우지 않는다.
pub fn sweep_stale_tmp(sem_dir: &Path, min_age: std::time::Duration) -> StaleTmpSweep {
    let rd = match std::fs::read_dir(sem_dir) {
        Ok(rd) => rd,
        Err(e) => {
            eprintln!(
                "klaw-sem: 경고: 오래된 임시 파일 정리 대상 폴더를 읽지 못했습니다({}): {e}",
                sem_dir.display()
            );
            return StaleTmpSweep::default();
        }
    };

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let is_num = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        type Cand = (PathBuf, String, (u64, u64), Option<std::time::SystemTime>);
        let mut candidates: Vec<Cand> = Vec::new();
        let mut stale_leases: Vec<Cand> = Vec::new();

        for ent in rd.flatten() {
            let name = ent.file_name();
            let Some(n) = name.to_str() else {
                continue;
            };
            if let Some((_, rest)) = n.rsplit_once(".jsonl.tmp-") {
                if let Some((pid, seq)) = rest.split_once('-') {
                    if is_num(pid) && is_num(seq) {
                        let p = ent.path();
                        if let Ok(m) = std::fs::symlink_metadata(&p) {
                            let mtime = m.modified().ok();
                            if !m.file_type().is_symlink()
                                && m.is_file()
                                && mtime
                                    .and_then(|t| t.elapsed().ok())
                                    .is_some_and(|age| age >= min_age)
                            {
                                candidates.push((p, pid.to_string(), (m.dev(), m.ino()), mtime));
                            }
                        }
                    }
                }
            } else if let Some(pid) = n
                .strip_prefix("_sem_writer_")
                .and_then(|r| r.strip_suffix(".lock"))
            {
                if is_num(pid) {
                    let p = ent.path();
                    if let Ok(m) = std::fs::symlink_metadata(&p) {
                        let mtime = m.modified().ok();
                        if !m.file_type().is_symlink()
                            && m.is_file()
                            && mtime
                                .and_then(|t| t.elapsed().ok())
                                .is_some_and(|age| age >= min_age)
                        {
                            stale_leases.push((p, pid.to_string(), (m.dev(), m.ino()), mtime));
                        }
                    }
                }
            }
        }

        if candidates.is_empty() && stale_leases.is_empty() {
            return StaleTmpSweep::default();
        }

        #[cfg(target_os = "linux")]
        let open_inodes = {
            let mut targets =
                std::collections::HashSet::with_capacity(candidates.len() + stale_leases.len());
            for (_, _, key, _) in &candidates {
                targets.insert(*key);
            }
            for (_, _, key, _) in &stale_leases {
                targets.insert(*key);
            }
            collect_open_inodes_for_targets(&targets)
        };
        #[cfg(not(target_os = "linux"))]
        let open_inodes: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();

        let mut removed = 0usize;
        let mut flock_fail_closed = 0usize;
        let mut surviving_pids: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for (p, pid_s, (dev, ino), mtime) in candidates {
            if open_inodes.contains(&(dev, ino)) || pid_blocks_stale_cleanup_without_open_fd(&pid_s)
            {
                surviving_pids.insert(pid_s);
                continue;
            }
            match writer_lease_lock_state(sem_dir, &pid_s) {
                LeaseLockState::Locked => {
                    surviving_pids.insert(pid_s);
                    continue;
                }
                LeaseLockState::FlockError => {
                    flock_fail_closed += 1;
                    surviving_pids.insert(pid_s);
                    continue;
                }
                LeaseLockState::Unlocked => {}
            }
            match remove_unlocked_same_inode(sem_dir, &p, dev, ino, mtime, min_age) {
                RemoveOutcome::Removed => removed += 1,
                RemoveOutcome::Kept => {
                    surviving_pids.insert(pid_s);
                }
                RemoveOutcome::KeptFlockError => {
                    flock_fail_closed += 1;
                    surviving_pids.insert(pid_s);
                }
            }
        }

        let self_pid = std::process::id().to_string();
        for (lp, pid_s, (dev, ino), mtime) in stale_leases {
            if pid_s == self_pid
                || surviving_pids.contains(&pid_s)
                || open_inodes.contains(&(dev, ino))
                || pid_blocks_stale_cleanup_without_open_fd(&pid_s)
            {
                continue;
            }
            if remove_unlocked_same_inode(sem_dir, &lp, dev, ino, mtime, min_age)
                == RemoveOutcome::KeptFlockError
            {
                flock_fail_closed += 1;
            }
        }
        StaleTmpSweep {
            removed,
            flock_fail_closed,
        }
    }

    #[cfg(not(unix))]
    {
        let _ = (rd, min_age);
        // 비-Unix 환경에서는 임시 파일 소유자 생존 여부를 표준 라이브러리만으로 단정할 수 없으므로
        // fail-closed 로 삭제하지 않는다.
        StaleTmpSweep::default()
    }
}

fn worker_impl(
    law: &Value,
    env: &Env,
    ctx: Option<&SemExecCtx<'_>>,
    staged: Option<&mut Option<StagedSem>>,
) -> WorkOut {
    match work_inner_with_ctx(law, env, ctx, staged) {
        Ok(w) => w,
        Err(e) => {
            if let Ok(id_v) = key(law, "id") {
                let id = klaw_rec::text::py_str(id_v);
                if !e.starts_with("OSError") && crate::check_law_id(&id).is_ok() {
                    let _ = std::fs::remove_file(env.sem_dir.join(format!("{id}.jsonl")));
                    if let Some(r) = &env.rec {
                        let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(r.dir, &id));
                    }
                }
            }
            WorkOut::failed(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::{HashMap, HashSet};

    fn tmp_dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "klaw_sem_760_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("sem")).unwrap();
        d
    }

    fn good_law() -> Value {
        json!({
            "id": "C760",
            "name": "캐시시험법",
            "kind": "법률",
            "sha256": "sha760",
            "articles": [{"code": 1000, "text": "제1조(목적) 시장은 계획을 수립하여야 한다.", "paras": []}]
        })
    }

    fn env_of<'a>(sem_dir: &'a Path, version: &'a str) -> Env<'a> {
        Env {
            sem_dir,
            version,
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: None,
            compute_penalty: false,
        }
    }

    /// #760: 캐시 메타의 `_meta` 가 `"false"` 문자열이여도 참으로 읽혔다.
    #[test]
    fn issue_760_cache_meta_string_false_is_not_accepted() {
        let d = tmp_dir("meta_false");
        let sem = d.join("sem");
        let law = good_law();
        let sig = law_input_sig(&law);
        let body = format!(
            "{}\n{}\n",
            json!({"_meta": "false", "sha256": "sha760", "version": "v1", "ast": sig}),
            json!({"law": "C760", "art": 1000, "para": 0, "item": 0, "mok": 0, "unit": "article", "ok": true, "readings": 1, "ir": []})
        );
        std::fs::write(sem.join("C760.jsonl"), body).unwrap();
        let w = worker(&law, &env_of(&sem, "v1"));
        assert!(w.err.is_none(), "{:?}", w.err);
        assert!(!w.cached, "`_meta: \"false\"` 캐시를 히트로 치면 안 됨");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: 행 수·완결성 대조가 없어 줄 경계에서 절단된 캐시가 그대로 수용되었다.
    #[test]
    fn issue_760_truncated_cache_is_reanalyzed() {
        let d = tmp_dir("trunc");
        let sem = d.join("sem");
        let law = good_law();
        std::fs::write(sem.join("C760.jsonl"), "").unwrap();
        let first = worker(&law, &env_of(&sem, "v1"));
        assert!(first.err.is_none(), "{:?}", first.err);
        assert!(!first.cached, "첫 실행은 분석해야 함");
        let body = std::fs::read_to_string(sem.join("C760.jsonl")).unwrap();
        let mut lines: Vec<&str> = body.lines().collect();
        assert!(lines.len() > 1, "캐시에 데이터 줄이 있어야 함: {body}");
        let meta: Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(
            meta["rows"],
            json!((lines.len() - 1) as u64),
            "메타에 행 수가 적혀야 함: {body}"
        );

        let hit = worker(&law, &env_of(&sem, "v1"));
        assert!(hit.err.is_none(), "{:?}", hit.err);
        assert!(hit.cached, "행 수가 맞는 캐시는 히트여야 함");

        // 줄 경계에서 한 줄이 잘린 캐시는 다시 분석해야 한다.
        lines.pop();
        std::fs::write(sem.join("C760.jsonl"), format!("{}\n", lines.join("\n"))).unwrap();
        let miss = worker(&law, &env_of(&sem, "v1"));
        assert!(miss.err.is_none(), "{:?}", miss.err);
        assert!(!miss.cached, "절단된 캐시를 받아들이면 안 됨");

        // 메타만 남은 캐시도 마찬가지다.
        std::fs::write(sem.join("C760.jsonl"), format!("{}\n", lines[0])).unwrap();
        let miss2 = worker(&law, &env_of(&sem, "v1"));
        assert!(!miss2.cached, "메타만 있는 캐시를 받아들이면 안 됨");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: `sem_law` 는 호의 `deleted` 를 보지 않아 본문이 `삭제`인 호의 목이 그대로 분석되었다.
    #[test]
    fn issue_760_deleted_item_skips_its_subitems() {
        let law = json!({
            "id": "D760",
            "name": "삭제시험법",
            "kind": "법률",
            "articles": [{
                "code": 1000,
                "text": "",
                "paras": [{
                    "no": 1,
                    "text": "① 다음 각 호의 어느 하나에 해당하는 자는 신고하여야 한다.",
                    "items": [
                        {"no": 1000, "text": "1. 삭제", "deleted": true, "subs": [{"no": 1, "text": "가. 시장은 신고하여야 한다."}]},
                        {"no": 2000, "text": "2. 시장은 등록하여야 한다."}
                    ]
                }]
            }]
        });
        let rows = sem_law(&law).expect("sem_law");
        let items: Vec<i64> = rows
            .iter()
            .filter(|r| r.get("unit").and_then(|v| v.as_str()) == Some("mok"))
            .map(|r| r.get("item").and_then(|v| v.as_i64()).unwrap_or(-1))
            .collect();
        assert!(
            items.is_empty(),
            "삭제된 호의 목이 분석되면 안 됨: {rows:?}"
        );
    }

    /// verify#3 M1: 생산자 샤드 열쇠가 자치법규(`ordinance: true`)의 `@지자체` 접미를 떼어 국가법령과
    /// 같은 샤드 번호로 모으고, 자치법규가 아닌 `fam@부처`(행정규칙) def·dl 은 원본 fam 샤드를 지킨다.
    #[test]
    fn m1_shard_lines_group_national_and_ordinance_by_base_fam() {
        let rec = |fam: &str, ordinance: bool| {
            let def = if ordinance {
                json!({"fam": fam, "term": "공직자", "ordinance": true})
            } else {
                json!({"fam": fam, "term": "공직자"})
            };
            let dl = if ordinance {
                json!({"fam": fam, "ordinance": true})
            } else {
                json!({"fam": fam})
            };
            klaw_rec::rec::Records {
                norms: vec![json!({"fam": fam, "subj": "장관", "act": "허가"})],
                qtys: vec![
                    json!({"fam": fam, "subj": "심의위원회 위원", "act": "임기", "kind": "년"}),
                ],
                defs: vec![def],
                typing: vec![],
                dls: vec![dl],
                qty_dropped: 0,
                local_reserve: indexmap::IndexMap::new(),
            }
        };
        let a = shard_lines(&rec("임기시험법", false), Style::Std)
            .unwrap()
            .0;
        let b = shard_lines(&rec("임기시험법@서울특별시", true), Style::Std)
            .unwrap()
            .0;
        assert_eq!(a.len(), 4, "norm+qty+def+dl");
        assert_eq!(a[0].1, b[0].1, "norm 샤드 번호가 같아야 한다");
        assert_eq!(a[1].1, b[1].1, "qty 샤드 번호가 같아야 한다");
        assert_eq!(a[2].1, b[2].1, "def 샤드 번호가 같아야 한다");
        assert_eq!(a[3].1, b[3].1, "dl 샤드 번호가 같아야 한다");
        let admin = shard_lines(&rec("임기시험법@재외동포청", false), Style::Std)
            .unwrap()
            .0;
        assert_eq!(
            admin[2].1,
            klaw_rec::shard_of("임기시험법@재외동포청|공직자"),
            "행정규칙 def 는 원본 fam 샤드"
        );
        assert_eq!(
            admin[3].1,
            klaw_rec::shard_of("임기시험법@재외동포청"),
            "행정규칙 dl 은 원본 fam 샤드"
        );
        assert_ne!(admin[2].1, a[2].1);
        assert_ne!(admin[3].1, a[3].1);
    }

    /// #760: 샤드 단계는 `expired` 키의 존재만으로 만료를 판정해 `expired: false` 행을 뺐다.
    #[test]
    fn issue_760_expired_false_row_is_not_expired() {
        let recs = klaw_rec::rec::Records {
            norms: vec![],
            qtys: vec![
                json!({"fam": "가", "subj": "을", "act": "병", "kind": "수치", "expired": false}),
                json!({"fam": "가", "subj": "을", "act": "병", "kind": "수치", "expired": null}),
                json!({"fam": "가", "subj": "을", "act": "병", "kind": "수치", "expired": [2020, 1, 1]}),
            ],
            defs: vec![],
            typing: vec![],
            dls: vec![],
            qty_dropped: 0,
            local_reserve: indexmap::IndexMap::new(),
        };
        let (lines, exp) = shard_lines(&recs, Style::Std).unwrap();
        let qty = lines.iter().filter(|(k, _, _)| *k == "qty").count();
        assert_eq!(
            qty, 2,
            "`expired: false`·`null` 행은 샤드로 나가야 함: {lines:?}"
        );
        let exp_qty = exp
            .iter()
            .find(|(k, _)| *k == "qty")
            .map(|(_, n)| *n)
            .unwrap_or(0);
        assert_eq!(exp_qty, 1, "실제로 만료된 행만 집계해야 함");
    }

    /// #760: 캐시 임시 파일 이름이 고정이라 미리 놓은 심볼릭 링크를 따라 밖 파일을 절삭할 수 있었다.
    #[cfg(unix)]
    #[test]
    fn issue_760_cache_write_does_not_follow_preexisting_tmp_symlink() {
        let d = tmp_dir("symlink");
        let sem = d.join("sem");
        let outside = d.join("outside.txt");
        std::fs::write(&outside, "보존되어야 하는 내용\n").unwrap();
        std::os::unix::fs::symlink(&outside, sem.join("C760.jsonl.tmp")).unwrap();
        let w = worker(&good_law(), &env_of(&sem, "v1"));
        assert!(w.err.is_none(), "{:?}", w.err);
        assert_eq!(
            std::fs::read_to_string(&outside).unwrap(),
            "보존되어야 하는 내용\n",
            "심볼릭 링크 너머 파일이 절삭됨"
        );
        assert!(sem.join("C760.jsonl").is_file(), "캐시가 쓰이지 않음");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: 워커 오류 시 sem 캐시를 무조건 지워 일시적 입출력 오류에도 캐시가 사라졌다.
    #[cfg(unix)]
    #[test]
    fn issue_760_transient_io_error_keeps_existing_cache() {
        let d = tmp_dir("ioerr");
        let sem = d.join("sem");
        let law = good_law();
        let sig = law_input_sig(&law);
        let cached = format!(
            "{}\n{}\n",
            json!({"_meta": true, "sha256": "sha760", "version": "v1", "ast": sig, "rows": 1}),
            json!({"law": "C760", "art": 1000, "para": 0, "item": 0, "mok": 0, "unit": "article", "ok": true, "readings": 1, "ir": []})
        );
        let p = sem.join("C760.jsonl");
        std::fs::write(&p, &cached).unwrap();
        // 다른 버전으로 돌려 캐시가 무효가 되게 하고, 디렉터리를 읽기 전용으로 만들어 쓰기를 실패시킨다.
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&sem).unwrap().permissions();
        perms.set_mode(0o555);
        std::fs::set_permissions(&sem, perms).unwrap();
        let w = worker(&law, &env_of(&sem, "v2"));
        let mut perms = std::fs::metadata(&sem).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&sem, perms).unwrap();
        assert!(w.err.is_some(), "쓰기 실패는 오류로 보고되어야 함");
        assert!(p.exists(), "일시적 입출력 오류로 기존 캐시를 지우면 안 됨");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), cached);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760: `v_to_json` 이 중복 dict 열쇠를 덮어썼다.
    #[test]
    fn issue_760_v_to_json_rejects_duplicate_dict_keys() {
        let v = V::Dict(vec![
            ("a".into(), V::Int(1.into())),
            ("a".into(), V::Int(2.into())),
        ]);
        assert!(v_to_json(v).is_err(), "중복 dict 열쇠는 오류여야 함");
    }

    /// #760: `law_input_sig` 가 객체 아닌 법령을 빈 객체로 해시해 서로 다른 입력이 같은 서명이 되었다.
    #[test]
    fn issue_760_law_input_sig_distinguishes_non_object() {
        assert_ne!(
            law_input_sig(&json!("x")),
            law_input_sig(&json!({})),
            "비객체 입력이 빈 객체와 같은 서명"
        );
        assert_ne!(law_input_sig(&json!([])), law_input_sig(&json!({})));
    }

    #[test]
    fn issue_643_expired_typing_excluded_and_counted_in_fresh_and_cached() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_sem_643_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sem_dir = dir.join("sem");
        let rec_dir = sem_dir.join("_rec");
        std::fs::create_dir_all(&rec_dir).unwrap();

        let law = json!({
            "id": "E643",
            "name": "테스트법 시행령",
            "kind": "대통령령",
            "sha256": "abc643",
            "expired": [[1000, 0, 0, [2020, 1, 1], true]],
            "articles": [
                {
                    "code": 1000,
                    "text": "제1조(만료 의무) 사업자는 영업비밀을 신고하여야 한다.",
                    "paras": []
                },
                {
                    "code": 2000,
                    "text": "제2조(현행 의무) 사업자는 시설현황을 보고하여야 한다.",
                    "paras": []
                }
            ]
        });

        let rec_ver = klaw_rec::recpkl::P::Int(1);
        let mut todo_all = HashSet::new();
        todo_all.insert("E643".to_string());
        let env_fresh = Env {
            sem_dir: &sem_dir,
            version: "test-v1",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: Some(RecOut {
                dir: &rec_dir,
                ver: &rec_ver,
                todo: &todo_all,
            }),
            compute_penalty: false,
        };
        let w1 = worker(&law, &env_fresh);
        assert!(w1.err.is_none(), "fresh err: {:?}", w1.err);
        assert_eq!(
            w1.typing.len(),
            1,
            "만료 조문은 typing에서 제외돼야 함: {:?}",
            w1.typing
        );
        assert_eq!(w1.typing[0]["art"], json!(2000));
        assert!(w1.typing[0].get("expired").is_none());
        let exp1: HashMap<&str, i64> = w1.expired.into_iter().collect();
        assert_eq!(
            exp1.get("typing"),
            Some(&1),
            "expired_records[typing] 누락: {:?}",
            exp1
        );

        // 2차 실행: recpkl 캐시 히트 경로에서도 동일하게 만료 typing 제외·집계
        let empty_todo = HashSet::new();
        let env_cached = Env {
            sem_dir: &sem_dir,
            version: "test-v1",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: Some(RecOut {
                dir: &rec_dir,
                ver: &rec_ver,
                todo: &empty_todo,
            }),
            compute_penalty: false,
        };
        let w2 = worker(&law, &env_cached);
        assert!(w2.err.is_none(), "cached err: {:?}", w2.err);
        assert!(w2.cached, "recpkl 캐시 히트 기대");
        assert_eq!(
            w2.typing.len(),
            1,
            "캐시 히트에서도 만료 typing 제외돼야 함: {:?}",
            w2.typing
        );
        assert_eq!(w2.typing[0]["art"], json!(2000));
        let exp2: HashMap<&str, i64> = w2.expired.into_iter().collect();
        assert_eq!(exp2.get("typing"), Some(&1));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_640_sem_law_to_records_end_to_end() {
        let law = json!({
            "id": "L640",
            "name": "전력망법",
            "kind": "법률",
            "org": "",
            "articles": [
                {
                    "code": 2000,
                    "text": "",
                    "paras": [
                        {
                            "no": 1,
                            "text": "① 이 항에서 사용하는 용어의 뜻은 다음과 같다.",
                            "items": [
                                {"no": 1000, "text": "1. \"전용구역\"이란 제1항의 관할 구역을 말한다."},
                                {"no": 2000, "text": "2. \"단서시설\"이란 토지에 정착하는 영구 구조물을 말한다. 다만, 임시천막은 제외한다."}
                            ]
                        },
                        {
                            "no": 2,
                            "text": "② 이 법에서 \"전역용어\"란 국가 전력망 설비를 말한다.",
                            "items": []
                        },
                        {
                            "no": 3,
                            "text": "③ 이 법에서 무인용어란 지역 배전망 설비를 말한다.",
                            "items": []
                        }
                    ]
                }
            ]
        });
        let rows = sem_law(&law).expect("sem_law");
        let (_st, recs) =
            klaw_rec::process_rows(&law, &rows, None, None, None).expect("process_rows");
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
            Some(&("항", "L640:2000:1")),
            "defs: {:?}",
            recs.defs
        );
        assert_eq!(
            by_term.get("단서시설"),
            Some(&("항", "L640:2000:1")),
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
    }

    fn sample_law(sha: &str, art2_text: &str, art3_future: bool) -> Value {
        json!({
            "id": "007777",
            "sha256": sha,
            "name": "시험증분법",
            "kind": "법률",
            "effective": "20260101",
            "org": "행정안전부",
            "articles": [
                {
                    "code": 1000,
                    "title": "목적",
                    "text": "제1조(목적) 이 법은 안전 관리에 필요한 사항을 규정함을 목적으로 한다.",
                    "deleted": false,
                    "paras": []
                },
                {
                    "code": 2000,
                    "title": "의무",
                    "text": "",
                    "deleted": false,
                    "paras": [
                        {
                            "no": 1,
                            "text": art2_text,
                            "deleted": false,
                            "items": [
                                {"no": 1, "text": "안전점검 기록부", "subs": []}
                            ]
                        }
                    ]
                },
                {
                    "code": 3000,
                    "title": "보고",
                    "text": "제3조(보고) 관리자는 매년 실적을 장관에게 보고하여야 한다.",
                    "deleted": false,
                    "future": art3_future,
                    "paras": []
                }
            ]
        })
    }

    #[test]
    fn partial_article_cache_reuses_unchanged_articles_with_zero_diff() {
        let dir = std::env::temp_dir().join(format!("klaw_sem_art_cache_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let env = Env {
            sem_dir: &dir,
            version: "v-art-test",
            style: Style::Orjson,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: None,
            compute_penalty: false,
        };

        let l1 = sample_law(
            "sha_v1",
            "① 관리자는 다음 각 호의 서류를 3년간 보존하여야 한다.",
            false,
        );
        let w1 = worker(&l1, &env);
        assert!(w1.err.is_none());
        assert!(!w1.cached);

        // 동일 법령 재실행: 완전 일치 히트
        let w1_hit = worker(&l1, &env);
        assert!(w1_hit.cached);
        assert_eq!(w1.shard_lines, w1_hit.shard_lines);

        // 제2조만 수정: 제1조·제3조는 캐시 슬라이스 재사용, 제2조만 재분석 → 클린 sem_law 와 바이트 0-Diff
        let l2 = sample_law(
            "sha_v2",
            "① 관리자는 다음 각 호의 서류를 5년간 보존하여야 한다.",
            false,
        );
        let sig2 = law_input_sig(&l2);
        let state = read_cache_state(&dir.join("007777.jsonl"), &l2, "v-art-test", &sig2).unwrap();
        let SemCacheState::Partial(ref pmap) = state else {
            panic!("expected Partial article cache hit");
        };
        let (_, _, reused, parsed) = sem_law_incremental(&l2, Some(pmap)).unwrap();
        assert_eq!(reused, 2);
        assert_eq!(parsed, 1);

        let w2 = worker(&l2, &env);
        assert!(w2.err.is_none());
        let clean_rows = sem_law(&l2).unwrap();
        let disk_rows = klaw_rec::read_sem(&dir.join("007777.jsonl"), &l2, "v-art-test").unwrap();
        assert_eq!(disk_rows, clean_rows);

        // 중간 조문 삽입·삭제 시에도 art_content_sig 기반으로 미변경 조문 재사용 및 0-Diff 보장
        let mut l3 = l2.clone();
        l3["sha256"] = json!("sha_v3");
        let arts = l3["articles"].as_array_mut().unwrap();
        arts.insert(
            1,
            json!({
                "code": 1002,
                "title": "정의",
                "text": "제1조의2(정의) 관리자란 시설 운영자를 말한다.",
                "deleted": false,
                "paras": []
            }),
        );
        arts.pop(); // 제3조 삭제
        let w3 = worker(&l3, &env);
        assert!(w3.err.is_none());
        let disk_rows3 = klaw_rec::read_sem(&dir.join("007777.jsonl"), &l3, "v-art-test").unwrap();
        assert_eq!(disk_rows3, sem_law(&l3).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn future_article_law_hits_exact_cache_and_parses_only_flipped_article_on_date_advance() {
        let dir =
            std::env::temp_dir().join(format!("klaw_sem_future_cache_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let env = Env {
            sem_dir: &dir,
            version: "v-fut-test",
            style: Style::Orjson,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: None,
            compute_penalty: false,
        };

        // 제3조가 future=true 인 volatile 법령
        let l_before = sample_law(
            "sha_same",
            "① 관리자는 다음 각 호의 서류를 3년간 보존하여야 한다.",
            true,
        );
        assert!(volatile(&l_before));
        let w_first = worker(&l_before, &env);
        assert!(!w_first.cached);

        // 동일 기준일 재실행 시 기존에는 volatile 이라 전수 재파싱했으나 이제 Exact 캐시 히트한다
        let w_second = worker(&l_before, &env);
        assert!(w_second.cached);
        assert_eq!(w_first.shard_lines, w_second.shard_lines);

        // 기준일(--date) 경과로 sha256 은 그대로인 채 제3조 future 만 false 로 전환
        let l_after = sample_law(
            "sha_same",
            "① 관리자는 다음 각 호의 서류를 3년간 보존하여야 한다.",
            false,
        );
        let sig_after = law_input_sig(&l_after);
        let st = read_cache_state(
            &dir.join("007777.jsonl"),
            &l_after,
            "v-fut-test",
            &sig_after,
        )
        .unwrap();
        let SemCacheState::Partial(ref pmap) = st else {
            panic!("expected Partial cache hit when future flag flips");
        };
        let (inc_rows, _, reused, parsed) = sem_law_incremental(&l_after, Some(pmap)).unwrap();
        assert_eq!(reused, 2); // 제1조·제2조 재사용
        assert_eq!(parsed, 1); // 시행 도래한 제3조 1개만 파싱
        assert_eq!(inc_rows, sem_law(&l_after).unwrap());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn norm_unit_cache_and_six_phase_timers_preserve_zero_diff() {
        reset_phase_stats();
        let law_a = json!({
            "id": "009001",
            "sha256": "sha_a",
            "name": "가자치구 조례",
            "kind": "조례",
            "effective": "20260101",
            "org": "가자치구",
            "articles": [
                {
                    "code": 1000,
                    "title": "시행규칙",
                    "text": "제10조(시행규칙) 이 조례의 시행에 필요한 사항은 규칙으로 정한다.",
                    "deleted": false,
                    "paras": [
                        {
                            "no": 1,
                            "text": "① 위원회의 회의는 재적위원 과반수의 출석으로 개의한다.",
                            "deleted": false,
                            "items": [
                                {"no": 1, "text": "1. 2. 안전점검 기록부", "subs": []}
                            ]
                        }
                    ]
                }
            ]
        });
        let mut law_b = law_a.clone();
        law_b["id"] = json!("009002");
        law_b["sha256"] = json!("sha_b");
        law_b["articles"][0]["code"] = json!(1500);
        law_b["articles"][0]["text"] =
            json!("제15조(시행규칙) 이 조례의 시행에 필요한 사항은 규칙으로 정한다.");

        let rows_a = sem_law(&law_a).unwrap();
        let hits_before = NORM_CACHE_HITS.load(Ordering::Relaxed);
        let rows_b = sem_law(&law_b).unwrap();
        let hits_after = NORM_CACHE_HITS.load(Ordering::Relaxed);
        assert!(
            hits_after >= hits_before + 3,
            "상용 구문 캐시 히트 누락: {hits_before} -> {hits_after}"
        );

        // 비캐시 직접 ksem_front 호출과 바이트(Value) 100% 동치 확인 (특히 "1. 2. ..." 비멱등 clean 포함)
        let mut direct_b = Vec::new();
        let zero = Value::from(0);
        for r in ksem_front::analyze_text(
            "제15조(시행규칙) 이 조례의 시행에 필요한 사항은 규칙으로 정한다.",
            true,
        ) {
            put(
                &mut direct_b,
                r,
                &json!("009002"),
                &json!(1500),
                &zero,
                &zero,
                &zero,
                "article",
            )
            .unwrap();
        }
        for r in ksem_front::analyze_text(
            "① 위원회의 회의는 재적위원 과반수의 출석으로 개의한다.",
            false,
        ) {
            put(
                &mut direct_b,
                r,
                &json!("009002"),
                &json!(1500),
                &json!(1),
                &zero,
                &zero,
                "para",
            )
            .unwrap();
        }
        let it_raw = "1. 2. 안전점검 기록부";
        let it_clean = ksem_front::clean(it_raw, false);
        let (ok, mut ir) = ksem_front::analyze_item(it_raw);
        ir.set("ok", V::Bool(ok));
        ir.set("text", V::Str(it_clean));
        put(
            &mut direct_b,
            ir,
            &json!("009002"),
            &json!(1500),
            &json!(1),
            &json!(1),
            &zero,
            "item",
        )
        .unwrap();

        assert_eq!(rows_b, direct_b);
        assert_eq!(rows_a.len(), rows_b.len());

        let ps = phase_stats();
        assert!(ps.tagging_ns > 0);
        assert!(ps.sent_earley_ns > 0);
        assert!(ps.kbest_eval_ns > 0);
        let j = ps.to_json_ms();
        assert!(j.get("tagging_ms").is_some());
        assert!(j.get("libkiwi_ms").is_some());
        assert!(j.get("np_cyk_ms").is_some());
        assert!(j.get("sent_earley_ms").is_some());
        assert!(j.get("kbest_eval_ms").is_some());
        assert!(j.get("cache_io_ms").is_some());
    }

    /// #19: `read_cache` 는 행 수만 대조해 같은 행 수로 교체된 다른 행이
    /// 그대로 수용됐다. 행 내용 해시(`rows_sha256`)로 가려야 한다.
    #[test]
    fn issue_19_same_row_count_tampered_cache_is_reanalyzed() {
        let d = tmp_dir("rows_sha");
        let sem = d.join("sem");
        let law = good_law();
        let first = worker(&law, &env_of(&sem, "v1"));
        assert!(first.err.is_none(), "{:?}", first.err);
        assert!(!first.cached);
        // 양성: 생산자가 쓴 캐시는 히트하고 메타에 행 내용 해시가 있다
        let body = std::fs::read_to_string(sem.join("C760.jsonl")).unwrap();
        let meta: Value = serde_json::from_str(body.lines().next().unwrap()).unwrap();
        assert!(
            meta["rows_sha256"].as_str().is_some_and(|h| h.len() == 64),
            "메타에 rows_sha256 이 있어야 함: {meta}"
        );
        let hit = worker(&law, &env_of(&sem, "v1"));
        assert!(hit.cached, "내용 해시가 맞는 캐시는 히트여야 함");
        // 음성: 행 수를 유지한 채 행 내용만 바꾸면 다시 분석해야 한다
        let mut lines: Vec<String> = body.lines().map(str::to_string).collect();
        assert!(lines.len() > 1);
        // 원래 행 모양은 유지하고 내용만 바꾼다: 모양 검사로는 못 거르고
        // 내용 해시로만 걸러지는 교체여야 한다.
        let mut row: Value = serde_json::from_str(&lines[1]).unwrap();
        row["text"] = json!("같은 행 수로 교체된 다른 내용이다.");
        lines[1] = row.to_string();
        std::fs::write(sem.join("C760.jsonl"), format!("{}\n", lines.join("\n"))).unwrap();
        let miss = worker(&law, &env_of(&sem, "v1"));
        assert!(miss.err.is_none(), "{:?}", miss.err);
        assert!(!miss.cached, "같은 행 수로 교체된 캐시를 받아들이면 안 됨");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #760 리뷰: 캐시 메타 `rows` 가 없거나 비정수면 행 수 대조를 건너뛰어 절단 캐시가 수용됐다.
    #[test]
    fn issue_760_cache_rows_must_be_integer() {
        for rows in [json!("1"), json!(1.0), json!(-1), Value::Null] {
            let d = tmp_dir("rows_bad");
            let sem = d.join("sem");
            let law = good_law();
            let sig = law_input_sig(&law);
            let mut meta = json!({"_meta": true, "sha256": "sha760", "version": "v1", "ast": sig});
            if !rows.is_null() {
                meta["rows"] = rows.clone();
            }
            let body = format!(
                "{}\n{}\n",
                meta,
                json!({"law": "C760", "art": 1000, "para": 0, "item": 0, "mok": 0, "unit": "article", "ok": true, "readings": 1, "ir": []})
            );
            std::fs::write(sem.join("C760.jsonl"), body).unwrap();
            let w = worker(&law, &env_of(&sem, "v1"));
            assert!(w.err.is_none(), "rows={rows}: {:?}", w.err);
            assert!(!w.cached, "rows={rows} 인 캐시를 히트로 치면 안 됨");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// #760 리뷰: `deleted: "false"`·`expired: "false"` 문자열이 참으로 읽혀 삭제·만료가 뒤집혔다.
    #[test]
    fn issue_760_string_false_flags_are_not_true() {
        assert!(!flag_on(Some(&json!("false"))));
        assert!(flag_on(Some(&json!(true))));
        assert!(
            flag_on(Some(&json!([2020, 1, 1]))),
            "만료 날짜 배열은 참이어야 함"
        );
        let law = json!({
            "id": "F760", "sha256": "x",
            "articles": [{"code": 1000, "deleted": "false", "future": "false",
                "text": "제1조(목적) 시장은 계획을 수립하여야 한다.", "paras": []}]
        });
        let rows = sem_law(&law).expect("sem_law");
        assert!(
            !rows.is_empty(),
            "`deleted: \"false\"` 조문이 분석에서 빠지면 안 됨"
        );
        assert!(!volatile(&law));
    }

    /// #19 잔여: 거짓 표기 변이(`False`·`FALSE`·` false`·`0`·`no`)가 참으로 읽혀
    /// 삭제·만료가 뒤집히고, `no_sem: "false"` 가 truthy 로 읽혀 조문이 빠졌다.
    #[test]
    fn issue_19_false_spelling_flags_are_not_true() {
        for v in [
            "false", "False", "FALSE", " false ", "0", "0.0", "no", "No", "off", "null", "None",
            "none", "",
        ] {
            assert!(!flag_on(Some(&json!(v))), "flag_on({v:?}) 는 거짓이어야 함");
        }
        // 양성 대조: 참 표기·날짜 문자열·날짜 배열은 그대로 참이다.
        for v in ["true", "True", "1", "yes", "2020-01-01"] {
            assert!(flag_on(Some(&json!(v))), "flag_on({v:?}) 는 참이어야 함");
        }
        assert!(flag_on(Some(&json!([2020, 1, 1]))));
        assert!(!flag_on(Some(&json!(false))));
        assert!(!flag_on(None));
        // no_sem 거짓 표기 조문은 분석에서 빠지지 않고, 참 표기는 빠진다.
        let mk = |no_sem: Value| {
            json!({
                "id": "F19", "sha256": "x",
                "articles": [{"code": 1000, "deleted": "False", "future": " no ",
                    "no_sem": no_sem,
                    "text": "제1조(목적) 시장은 계획을 수립하여야 한다.", "paras": []}]
            })
        };
        let rows = sem_law(&mk(json!("false"))).expect("sem_law no_sem=false");
        assert!(
            !rows.is_empty(),
            "`no_sem: \"false\"` 조문이 분석에서 빠지면 안 됨"
        );
        assert!(!volatile(&mk(json!("false"))));
        let rows = sem_law(&mk(json!("true"))).expect("sem_law no_sem=true");
        assert!(
            rows.is_empty(),
            "`no_sem: \"true\"` 조문은 분석에서 빠져야 함"
        );
    }

    /// #19 잔여: `future`는 조에서만 봐서 항·호·목의 미래 규범이 분석 행으로
    /// 새고 `volatile` 판정에서도 빠져 캐시에 굳을 수 있었다.
    #[test]
    fn issue_19_subunit_future_units_are_excluded_and_volatile() {
        let law = json!({
            "id": "F19S", "sha256": "x",
            "articles": [{"code": 1000, "text": "", "paras": [
                {"no": 1, "text": "시장은 계획을 수립하여야 한다.", "items": [
                    {"no": 1, "text": "1. 현행 호", "subs": []},
                    {"no": 2, "future": true, "text": "2. 미래 호", "subs": [
                        {"no": 1, "text": "가. 미래 호의 목"}
                    ]},
                    {"no": 3, "text": "3. 현행 호", "subs": [
                        {"no": 1, "future": "true", "text": "가. 미래 목"},
                        {"no": 2, "future": "false", "text": "나. 현행 목"}
                    ]}
                ]},
                {"no": 2, "future": true, "text": "시장은 미래 계획을 수립하여야 한다.", "items": [
                    {"no": 1, "text": "1. 미래 항의 호", "subs": []}
                ]}
            ]}]
        });
        assert!(volatile(&law), "하위 단위 future 법령은 volatile이어야 함");
        let rows = sem_law(&law).expect("sem_law subunit future");
        let coords: Vec<(i64, i64, i64)> = rows
            .iter()
            .map(|r| {
                (
                    r["para"].as_i64().unwrap(),
                    r["item"].as_i64().unwrap(),
                    r["mok"].as_i64().unwrap(),
                )
            })
            .collect();
        assert!(coords.contains(&(1, 0, 0)), "현행 항 행 유지: {coords:?}");
        assert!(coords.contains(&(1, 1, 0)), "현행 호 행 유지: {coords:?}");
        assert!(
            coords.contains(&(1, 3, 2)),
            "future:\"false\" 목 행 유지: {coords:?}"
        );
        assert!(
            !coords.iter().any(|c| c.0 == 2),
            "미래 항 행 누수: {coords:?}"
        );
        assert!(!coords.contains(&(1, 2, 0)), "미래 호 행 누수: {coords:?}");
        assert!(
            !coords.contains(&(1, 2, 1)),
            "미래 호의 목 행 누수: {coords:?}"
        );
        assert!(!coords.contains(&(1, 3, 1)), "미래 목 행 누수: {coords:?}");
        let law2 = json!({
            "id": "F19S2", "sha256": "x",
            "articles": [{"code": 1000, "text": "", "paras": [
                {"no": 1, "future": "false", "text": "시장은 계획을 수립하여야 한다.", "items": []}
            ]}]
        });
        assert!(!volatile(&law2));
        assert!(!sem_law(&law2).expect("sem_law false future").is_empty());
        // 모양이 깨진 하위 목록은 volatile 순회가 건너뛰어도 분석 형검증이
        // 명시 오류로 드러내 침묵 통과하지 않는다.
        let law3 = json!({
            "id": "F19S3", "sha256": "x",
            "articles": [{"code": 1000, "text": "", "paras": "not_a_list"}]
        });
        assert!(sem_law(&law3).is_err());
    }

    #[test]
    fn issue_19_item_only_and_sub_only_future_set_volatile_and_arts_meta_fut() {
        // #19 후속(M6): 항·호·목 중 한 수준에만 future가 있을 때도 각각 독립으로
        // volatile 및 조문 색인(arts_meta[..][4])의 fut 플래그가 켜져야 한다.
        let law_para_only = json!({
            "id": "F19P", "sha256": "x",
            "articles": [{"code": 1000, "text": "", "paras": [
                {"no": 1, "future": true, "text": "시장은 계획을 수립하여야 한다.", "items": []}
            ]}]
        });
        let law_item_only = json!({
            "id": "F19I", "sha256": "x",
            "articles": [{"code": 1000, "text": "", "paras": [
                {"no": 1, "text": "시장은 계획을 수립하여야 한다.", "items": [
                    {"no": 1, "future": true, "text": "1. 미래 호", "subs": []}
                ]}
            ]}]
        });
        let law_sub_only = json!({
            "id": "F19M", "sha256": "x",
            "articles": [{"code": 1000, "text": "", "paras": [
                {"no": 1, "text": "시장은 계획을 수립하여야 한다.", "items": [
                    {"no": 1, "text": "1. 현행 호", "subs": [
                        {"no": 1, "future": "true", "text": "가. 미래 목"}
                    ]}
                ]}
            ]}]
        });
        for (label, l) in [
            ("para-only", &law_para_only),
            ("item-only", &law_item_only),
            ("sub-only", &law_sub_only),
        ] {
            assert!(volatile(l), "{label} future 법령은 volatile이어야 함");
            let (_, arts_meta, _, _) = sem_law_incremental(l, None).unwrap();
            assert_eq!(
                arts_meta[0][4],
                json!(true),
                "{label} arts_meta fut 표지 누락"
            );
        }

        // 거짓 표기("false"·"0"·"no")만 있는 법령은 volatile도 arts_meta fut도 거짓이어야 한다.
        let law_false = json!({
            "id": "F19N", "sha256": "x",
            "articles": [{"code": 1000, "future": "false", "text": "", "paras": [
                {"no": 1, "future": "0", "text": "시장은 계획을 수립하여야 한다.", "items": [
                    {"no": 1, "future": "no", "text": "1. 현행 호", "subs": [
                        {"no": 1, "future": "false", "text": "가. 현행 목"}
                    ]}
                ]}
            ]}]
        });
        assert!(!volatile(&law_false));
        let (rows_false, meta_false, _, _) = sem_law_incremental(&law_false, None).unwrap();
        assert!(!rows_false.is_empty());
        assert_eq!(meta_false[0][4], json!(false));
    }

    #[test]
    fn issue_19_delta_filter_ignores_future_subunits_and_matches_when_current() {
        // #19 후속(M8): ΔR 토큰이 미래 항·호·목(및 미래 호의 현행 목)에만 있으면
        // 재분석 대상이 아니어야 하고, future를 거짓으로 바꾸면 즉시 적중해야 한다.
        let old_snap = ksem_front::RuleTableSnapshot::from_json_pair(
            None,
            Some(r#"{"version":1,"nouns":[],"substitutions":[]}"#),
        )
        .unwrap();
        let new_snap = ksem_front::RuleTableSnapshot::from_json_pair(
            None,
            Some(
                r#"{"version":1,"nouns":[],"substitutions":[{"find":"특례점검","to":"정기점검"}]}"#,
            ),
        )
        .unwrap();
        let flt = ksem_front::DeltaRuleFilter::between(&old_snap, &new_snap);
        assert!(!flt.is_empty());

        // 1) 미래 항
        let mut art_para = json!({
            "code": 1000, "text": "시장은 기본계획을 수립하여야 한다.", "paras": [
                {"no": 1, "future": true, "text": "시장은 특례점검을 실시하여야 한다.", "items": []}
            ]
        });
        assert!(!article_may_be_affected_by_delta(&art_para, &flt));
        art_para["paras"][0]["future"] = json!("false");
        assert!(article_may_be_affected_by_delta(&art_para, &flt));

        // 2) 미래 호
        let mut art_item = json!({
            "code": 1000, "text": "", "paras": [
                {"no": 1, "text": "다음 각 호를 따른다.", "items": [
                    {"no": 1, "future": true, "text": "1. 특례점검의 절차", "subs": []}
                ]}
            ]
        });
        assert!(!article_may_be_affected_by_delta(&art_item, &flt));
        art_item["paras"][0]["items"][0]["future"] = json!(false);
        assert!(article_may_be_affected_by_delta(&art_item, &flt));

        // 3) 미래 호 아래의 현행 목
        let mut art_fut_item_sub = json!({
            "code": 1000, "text": "", "paras": [
                {"no": 1, "text": "다음 각 호를 따른다.", "items": [
                    {"no": 1, "future": true, "text": "1. 점검 사항", "subs": [
                        {"no": 1, "future": false, "text": "가. 특례점검 세부 기준"}
                    ]}
                ]}
            ]
        });
        assert!(!article_may_be_affected_by_delta(&art_fut_item_sub, &flt));
        art_fut_item_sub["paras"][0]["items"][0]["future"] = json!(false);
        assert!(article_may_be_affected_by_delta(&art_fut_item_sub, &flt));

        // 4) 현행 호 아래의 미래 목
        let mut art_sub = json!({
            "code": 1000, "text": "", "paras": [
                {"no": 1, "text": "다음 각 호를 따른다.", "items": [
                    {"no": 1, "text": "1. 점검 사항", "subs": [
                        {"no": 1, "future": "true", "text": "가. 특례점검 세부 기준"}
                    ]}
                ]}
            ]
        });
        assert!(!article_may_be_affected_by_delta(&art_sub, &flt));
        art_sub["paras"][0]["items"][0]["subs"][0]["future"] = json!("0");
        assert!(article_may_be_affected_by_delta(&art_sub, &flt));
    }

    #[test]
    fn issue_19_sem_article_excludes_article_level_future_and_keeps_false_spelling() {
        // #19 후속(NB-1): sem_article 의 조 단위 future 가드도 고정한다.
        // 조 단위 future:true 조문은 본문이 있어도 행을 내지 않고, 거짓 표기는 현행으로 분석된다.
        let mut law = json!({
            "id": "A19", "sha256": "x",
            "articles": [
                {"code": 1000, "future": true, "text": "제1조(목적) 시장은 계획을 수립하여야 한다.", "paras": []},
                {"code": 2000, "text": "제2조(의무) 시장은 시설현황을 보고하여야 한다.", "paras": []}
            ]
        });
        let rows = sem_law(&law).expect("sem_law article future");
        let arts: Vec<i64> = rows.iter().map(|r| r["art"].as_i64().unwrap()).collect();
        assert!(
            arts.iter().all(|&a| a == 2000),
            "미래 시행 조문 행이 새면 안 됨: {arts:?}"
        );
        assert!(!rows.is_empty(), "현행 조문 행은 남아야 함");
        // 양성 대조: 조 단위 future 를 거짓 표기로 바꾸면 현행으로 분석된다.
        for off in [json!(false), json!("false"), json!("no")] {
            law["articles"][0]["future"] = off;
            let rows = sem_law(&law).expect("sem_law article false future");
            let arts: Vec<i64> = rows.iter().map(|r| r["art"].as_i64().unwrap()).collect();
            assert!(
                arts.contains(&1000),
                "조 단위 future 거짓 표기는 현행으로 분석돼야 함: {arts:?}"
            );
        }
        // 참 표기 문자열은 다시 제외된다.
        law["articles"][0]["future"] = json!("true");
        let rows = sem_law(&law).expect("sem_law article true future");
        let arts: Vec<i64> = rows.iter().map(|r| r["art"].as_i64().unwrap()).collect();
        assert!(
            !arts.contains(&1000),
            "조 단위 future: \"true\" 조문은 제외돼야 함: {arts:?}"
        );
    }

    #[test]
    fn issue_19_delta_filter_ignores_article_future_and_matches_when_current() {
        // #19 후속(NB-1, M-G): 조 단위 `future` 도 ΔR 재분석 대상에서 빼야 한다.
        // 조 단위 `art_future` 가드를 지우면 아래 음성 케이스가 참을 내어 죽는다.
        let old_snap = ksem_front::RuleTableSnapshot::from_json_pair(
            None,
            Some(r#"{"version":1,"nouns":[],"substitutions":[]}"#),
        )
        .unwrap();
        let new_snap = ksem_front::RuleTableSnapshot::from_json_pair(
            None,
            Some(
                r#"{"version":1,"nouns":[],"substitutions":[{"find":"특례점검","to":"정기점검"}]}"#,
            ),
        )
        .unwrap();
        let flt = ksem_front::DeltaRuleFilter::between(&old_snap, &new_snap);
        assert!(!flt.is_empty());

        // 조 단위 future:true → 본문이 ΔR 토큰을 포함해도 재분석 대상 아님
        let mut art_future_true = json!({
            "code": 1000, "future": true,
            "text": "시장은 특례점검을 실시하여야 한다.", "paras": []
        });
        assert!(!article_may_be_affected_by_delta(&art_future_true, &flt));
        // 양성 대조: future 를 거짓 표기로 바꾸면 즉시 적중한다.
        for off in [json!(false), json!("false"), json!("no"), json!("0")] {
            art_future_true["future"] = off;
            assert!(
                article_may_be_affected_by_delta(&art_future_true, &flt),
                "조 단위 future 거짓 표기는 ΔR 적중이어야 함"
            );
        }
        // 거짓 표기 `"no"` 조도 적중하고, 참 표기 `"true"` 조는 다시 제외된다.
        let art_no = json!({
            "code": 1000, "future": "no",
            "text": "시장은 특례점검을 실시하여야 한다.", "paras": []
        });
        assert!(article_may_be_affected_by_delta(&art_no, &flt));
        let art_true_str = json!({
            "code": 1000, "future": "true",
            "text": "시장은 특례점검을 실시하여야 한다.", "paras": []
        });
        assert!(!article_may_be_affected_by_delta(&art_true_str, &flt));
    }

    #[test]
    fn issue_19_sem_rec_cache_skips_volatile_law_and_writes_current() {
        // #19 후속(NB-3a): klaw-sem 의 레코드 캐시 쓰기 경로에도 volatile 게이트를 건다.
        // 하위 단위 future 만 있는 법령도 레코드 캐시에 쓰이면 안 되고(음성),
        // `future` 거짓 표기 현행 법령은 그대로 쓰여야 한다(양성 대조).
        let dir = tmp_dir("issue19_rec_volatile");
        let sem_dir = dir.join("sem");
        let rec_dir = sem_dir.join("_rec");
        std::fs::create_dir_all(&rec_dir).unwrap();

        let volatile_law = json!({
            "id": "V19", "name": "시험법", "kind": "법률", "sha256": "sha_v19",
            "articles": [{"code": 1000, "text": "제1조(목적) 시장은 계획을 수립하여야 한다.", "paras": [
                {"no": 1, "future": true, "text": "시장은 특례점검을 실시하여야 한다.", "items": []}
            ]}]
        });
        let current_law = json!({
            "id": "C19", "name": "시험법", "kind": "법률", "sha256": "sha_c19",
            "articles": [{"code": 1000, "future": "false", "text": "제1조(목적) 시장은 계획을 수립하여야 한다.", "paras": [
                {"no": 1, "future": "no", "text": "시장은 정기점검을 실시하여야 한다.", "items": []}
            ]}]
        });
        let rec_ver = klaw_rec::recpkl::P::Int(1);
        let mut todo = HashSet::new();
        todo.insert("V19".to_string());
        todo.insert("C19".to_string());
        let env = Env {
            sem_dir: &sem_dir,
            version: "test-v1",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: Some(RecOut {
                dir: &rec_dir,
                ver: &rec_ver,
                todo: &todo,
            }),
            compute_penalty: false,
        };
        let wv = worker(&volatile_law, &env);
        assert!(wv.err.is_none(), "volatile law err: {:?}", wv.err);
        let wc = worker(&current_law, &env);
        assert!(wc.err.is_none(), "current law err: {:?}", wc.err);
        assert!(
            !klaw_rec::recpkl::rec_path(&rec_dir, "V19").exists(),
            "하위 단위 future 법령은 sem/_rec 에 쓰이면 안 됨"
        );
        assert!(
            klaw_rec::recpkl::rec_path(&rec_dir, "C19").exists(),
            "future 거짓 표기 현행 법령은 sem/_rec 에 쓰여야 함"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_two_axis_rules_ver_change_reuses_only_class_a_articles() {
        let dir = tmp_dir("inv10_two_axis_pos");
        let path = dir.join("sem").join("L1.jsonl");
        let law = json!({"id": "L1", "sha256": "s1", "articles": []});
        let meta = json!({
            "_meta": true,
            "sha256": "s1",
            "version": "c1::r1",
            "code_ver": "c1",
            "rules_ver": "r1",
            "ast": "ast1",
            "rows": 4,
            "rows_sha256": klaw_rec::util::sem_rows_sha256([
                format!("{}\n", json!({"art": "a", "ok": true})).as_bytes(),
                format!("{}\n", json!({"art": "b", "ok": false})).as_bytes(),
                format!("{}\n", json!({"art": "c", "ok": true, "kb_term": ["N:상호"]})).as_bytes(),
                format!("{}\n", json!({"art": "d", "ok": true})).as_bytes(),
            ]),
            "arts": [
                [0, 1000, "csig_a", "ssig_a", false, 1, ART_DEP_CLASS_A, ART_USED_RULES_NONE],
                [1, 2000, "csig_b", "ssig_b", false, 1, ART_DEP_HAS_FAIL, ART_USED_RULES_UNSEALED],
                [2, 3000, "csig_c", "ssig_c", false, 1, ART_DEP_FALLBACK_HIT, "sha256:0123456789abcdef"],
                [3, 4000, "csig_unsealed", "ssig_unsealed", false, 1, ART_DEP_CLASS_A, ""]
            ]
        });
        let body = format!(
            "{}\n{}\n{}\n{}\n{}\n",
            meta,
            json!({"art": "a", "ok": true}),
            json!({"art": "b", "ok": false}),
            json!({"art": "c", "ok": true, "kb_term": ["N:상호"]}),
            json!({"art": "d", "ok": true})
        );
        std::fs::write(&path, body).unwrap();

        match read_cache_state(&path, &law, "c1::r2", "ast1").unwrap() {
            SemCacheState::Partial(map) => {
                assert!(
                    map.contains_key("csig_a"),
                    "봉인된 부류 A 조문만 rules_ver 변경 시 재사용되어야 함"
                );
                assert!(
                    !map.contains_key("csig_b"),
                    "부류 B 조문은 rules_ver 변경 시 재파싱되어야 함"
                );
                assert!(
                    !map.contains_key("csig_c"),
                    "부류 C 조문은 rules_ver 변경 시 재파싱되어야 함"
                );
                assert!(
                    !map.contains_key("csig_unsealed"),
                    "미봉인 빈 해시('') 조문은 rules_ver 변경 시 재파싱되어야 함"
                );
                assert_eq!(map.len(), 1);
            }
            _ => panic!("rules_ver 단독 변경 시 Partial 반환이어야 함"),
        }
        // code_ver 변경 시 전면 Miss
        assert!(matches!(
            read_cache_state(&path, &law, "c2::r1", "ast1").unwrap(),
            SemCacheState::Miss
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_two_axis_legacy_six_tuple_meta_falls_back_on_rules_change() {
        let dir = tmp_dir("inv10_two_axis_leg");
        let path = dir.join("sem").join("L2.jsonl");
        let law = json!({"id": "L2", "sha256": "s2", "articles": []});
        let meta = json!({
            "_meta": true,
            "sha256": "s2",
            "version": "c1::r1",
            "ast": "ast2",
            "rows": 1,
            "rows_sha256": klaw_rec::util::sem_rows_sha256([
                format!("{}\n", json!({"art": "legacy", "ok": true})).as_bytes(),
            ]),
            "arts": [
                [0, 1000, "csig_legacy", "ssig_legacy", false, 1]
            ]
        });
        let body = format!("{}\n{}\n", meta, json!({"art": "legacy", "ok": true}));
        std::fs::write(&path, body).unwrap();

        // 동일 version이면 구버전 6-튜플도 Exact/Partial 로 정상 호환
        assert!(matches!(
            read_cache_state(&path, &law, "c1::r1", "ast2").unwrap(),
            SemCacheState::Exact(_)
        ));
        // rules_ver가 바뀌면 dep_flags가 없는 구버전 6-튜플은 보수적으로 재파싱(Miss)
        assert!(matches!(
            read_cache_state(&path, &law, "c1::r2", "ast2").unwrap(),
            SemCacheState::Miss
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage0_repro_real_producer_fallback_markers_and_empty_axis_rejection() {
        // 반례 1: 실제 ksem-front(v0.1.0/develop)가 폴백 구제 시 방출하는 `"norm": [...]`, `"kb_term": [...]` 행이
        // ART_DEP_CLASS_A(0)로 오분류되면 rules_ver 변경 시 구제 행이 stale 재사용됨.
        let kb_rescued_row = json!({
            "ok": true,
            "kb_term": ["N:임차자->임차인"],
            "text": "임차자는 차임을 지급하여야 한다."
        });
        let df_kb = classify_art_dep_flags(std::slice::from_ref(&kb_rescued_row));
        assert_eq!(df_kb, ART_DEP_FALLBACK_HIT);
        assert!(compute_art_used_rules_hash(&[kb_rescued_row], df_kb).starts_with("sha256:"));

        let knorm_rescued_row = json!({
            "ok": true,
            "norm": ["S:할수있다->할 수 있다"],
            "text": "시장은 지원할 수 있다."
        });
        let df_norm = classify_art_dep_flags(std::slice::from_ref(&knorm_rescued_row));
        assert_eq!(df_norm, ART_DEP_FALLBACK_HIT);
        assert!(compute_art_used_rules_hash(&[knorm_rescued_row], df_norm).starts_with("sha256:"));

        // 반례 2: `ok` 필드가 빠진 행이나 빈 조문은 성공(부류 A)으로 침묵 간주하지 말고 보수적으로 비-A 판정해야 함
        assert_ne!(
            classify_art_dep_flags(&[json!({"text": "missing ok field"})]),
            ART_DEP_CLASS_A,
            "row without explicit `ok: true` must not be trusted as Class A"
        );
        assert_ne!(classify_art_dep_flags(&[]), ART_DEP_CLASS_A);

        // 반례 3: 빈 축(`"::r2"`, `"c1::"`, `"c1::r1::x"`)이나 `_meta.version` 과 `code_ver`/`rules_ver` 불일치 메타는 거부(Miss)해야 함
        assert!(split_version_axes_checked("::r2").is_none());
        assert!(split_version_axes_checked("c1::").is_none());
        assert!(split_version_axes_checked("c1::r1::x").is_none());
        assert!(crate::two_axis_version("", "r1").is_err());
        assert!(crate::two_axis_version("c1", "r1::r2").is_err());

        let dir = tmp_dir("stage0_inconsistent_meta");
        let path = dir.join("sem").join("L_inconsistent.jsonl");
        let law = json!({"id": "L_inconsistent", "sha256": "s_inc", "articles": []});
        let inconsistent_meta = json!({
            "_meta": true,
            "sha256": "s_inc",
            "version": "cOLD::r1",
            "code_ver": "c1",
            "rules_ver": "r1",
            "ast": "ast1",
            "rows": 1,
            "arts": [[0, 1000, "csig_a", "ssig_a", false, 1, ART_DEP_CLASS_A, ART_USED_RULES_NONE]]
        });
        std::fs::write(
            &path,
            format!("{}\n{}\n", inconsistent_meta, json!({"ok": true})),
        )
        .unwrap();
        assert!(matches!(
            read_cache_state(&path, &law, "c1::r2", "ast1").unwrap(),
            SemCacheState::Miss
        ));
        assert!(matches!(
            read_cache_state(&path, &law, "::r2", "ast1").unwrap(),
            SemCacheState::Miss
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_two_axis_worker_cold_vs_incremental_zero_diff_and_real_fallback() {
        let dir = tmp_dir("inv10_two_axis_e2e");
        let inc_sem = dir.join("inc_sem");
        let cold_sem = dir.join("cold_sem");
        std::fs::create_dir_all(&inc_sem).unwrap();
        std::fs::create_dir_all(&cold_sem).unwrap();

        // 실제 version_from_dir 2축 방출 확인
        let ksem_dir = dir.join("ksem_stub");
        std::fs::create_dir_all(&ksem_dir).unwrap();
        std::fs::write(ksem_dir.join("ksem.py"), "# stub ksem\n").unwrap();
        let prod_ver = crate::version_from_dir(&ksem_dir).expect("version_from_dir");
        if ksem_front::kterm::active_rules_bytes().is_some() {
            assert!(
                split_version_axes_checked(&prod_ver)
                    .map(|(c, r)| !c.is_empty() && !r.is_empty())
                    .unwrap_or(false),
                "active KB rules must emit validated `code_ver::rules_ver`: {prod_ver}"
            );
        }

        // 실제 ksem-front 파서를 통과하는 3개 조문:
        // - 제1조: 1차 파싱 직접 성공(부류 A)
        // - 제2조: 실제 norm_rules.json(`기재사항외에` -> `기재사항 외에`) 폴백 구제(부류 C, `norm` 필드 방출)
        // - 제3조: 미해결 비문(부류 B, `ok: false`)
        let law = json!({
            "id": "LE2E",
            "sha256": "sha_le2e",
            "name": "이축검증법",
            "kind": "법률",
            "articles": [
                {
                    "code": 1000,
                    "text": "제1조(의무) 사업자는 안전기준을 준수하여야 한다.",
                    "paras": []
                },
                {
                    "code": 2000,
                    "text": "제2조(신고) 경찰공무원은 휴무일 또는 근무시간외에 2시간 이내에 직무에 복귀하기 어려운 지역으로 여행을 하고자 할 때에는 소속 경찰기관의 장에게 신고를 하여야 한다.",
                    "paras": []
                },
                {
                    "code": 3000,
                    "text": format!("제3조(미결) {}준수하여야 한다.", "기준 ".repeat(130)),
                    "paras": []
                }
            ]
        });

        fn mk_env<'a>(sd: &'a Path, ver: &'a str) -> Env<'a> {
            Env {
                sem_dir: sd,
                version: ver,
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            }
        }

        // 1) 초기 `c1::r1` 실행
        let w1 = worker(&law, &mk_env(&inc_sem, "c1::r1"));
        assert!(w1.err.is_none(), "w1 err: {:?}", w1.err);
        assert!(!w1.cached);

        // 기록된 실제 `_meta` 의 부류 플래그와 봉인 해시 확인
        let cached_file = inc_sem.join("LE2E.jsonl");
        let first_line = std::fs::read_to_string(&cached_file)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .to_string();
        let meta_v: Value = serde_json::from_str(&first_line).unwrap();
        let arts_v = meta_v["arts"].as_array().unwrap();
        assert_eq!(arts_v.len(), 3);
        assert_eq!(arts_v[0][6].as_u64(), Some(ART_DEP_CLASS_A as u64));
        assert_eq!(arts_v[0][7].as_str(), Some(ART_USED_RULES_NONE));
        assert_eq!(
            arts_v[1][6].as_u64(),
            Some(ART_DEP_FALLBACK_HIT as u64),
            "실제 ksem-front norm 폴백 조문이 부류 C로 기록돼야 함"
        );
        assert!(arts_v[1][7].as_str().unwrap_or("").starts_with("sha256:"));
        assert_eq!(arts_v[2][6].as_u64(), Some(ART_DEP_HAS_FAIL as u64));

        // 2) 동일 버전(`c1::r1`) 재실행: Exact 히트 (재파싱 0건)
        let w_exact = worker(&law, &mk_env(&inc_sem, "c1::r1"));
        assert!(w_exact.err.is_none());
        assert!(w_exact.cached);

        // 3) `rules_ver` 단독 변경(`c1::r2`): 제1조(부류 A)만 슬라이스 재사용(`reused_arts == 1`, `parsed_arts == 2`)되고
        //    제2조(부류 C)·제3조(부류 B)는 재파싱되며, 콜드 빌드 산출물과 바이트 단위로 0-Diff 일치해야 함.
        let sig = law_input_sig(&law);
        match read_cache_state(&cached_file, &law, "c1::r2", &sig).unwrap() {
            SemCacheState::Partial(map) => {
                assert_eq!(map.len(), 1, "부류 A 인 제1조만 재사용 맵에 남아야 함");
                let (_, _, reused, parsed) = sem_law_incremental(&law, Some(&map)).unwrap();
                assert_eq!(reused, 1);
                assert_eq!(parsed, 2);
            }
            _ => panic!("rules_ver 단독 변경 시 Partial 이어야 함"),
        }

        let w_inc = worker(&law, &mk_env(&inc_sem, "c1::r2"));
        let w_cold = worker(&law, &mk_env(&cold_sem, "c1::r2"));
        assert!(w_inc.err.is_none() && w_cold.err.is_none());
        assert!(!w_inc.cached);
        assert_eq!(
            std::fs::read(inc_sem.join("LE2E.jsonl")).unwrap(),
            std::fs::read(cold_sem.join("LE2E.jsonl")).unwrap(),
            "INV-10: rules_ver 변경 증분 빌드와 콜드 빌드 산출물이 바이트 단위로 0-Diff 일치해야 함"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage0_repro_precomputed_penalty_name_normalization_and_error_propagation() {
        let dir = tmp_dir("stage0_pen_norm");
        let sem_dir = dir.join("sem");

        // 반례 1: 비문자열 law["name"](123)은 normalized_law_name 에서 Value::Null 로 정규화되어
        // 디스크 경로(LawBrief)와 0-Diff 여야 함. (klaw_rec::process_rows 는 자체 계약대로 name: str 필수.)
        assert_eq!(normalized_law_name(&json!({"name": 123})), Value::Null);
        assert_eq!(normalized_law_name(&json!({})), Value::Null);
        assert_eq!(
            normalized_law_name(&json!({"name": "벌칙정규화시험법"})),
            json!("벌칙정규화시험법")
        );

        let law = json!({
            "id": "P001",
            "sha256": "sha_p001",
            "name": "벌칙정규화시험법",
            "kind": "법률",
            "articles": [
                {
                    "code": 1000,
                    "text": "제1조(목적) 이 법은 안전관리에 관한 사항을 규정함을 목적으로 한다.",
                    "paras": []
                },
                {
                    "code": 2000,
                    "text": "제2조(벌칙) 제1조를 위반한 자는 1년 이하의 징역 또는 1천만원 이하의 벌금에 처한다.",
                    "paras": []
                }
            ]
        });
        let env = Env {
            sem_dir: &sem_dir,
            version: "pen-v1",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: None,
            compute_penalty: true,
        };
        let w = worker(&law, &env);
        assert!(w.err.is_none(), "worker err: {:?}", w.err);
        assert!(!w.cached);
        let (pre_rows, pre_cnt) = w.penalty.expect("precomputed penalty must be Some");
        assert!(
            !pre_rows.is_empty(),
            "비공허(INV-03): 실제 penalty 후보 행이 방출돼야 함"
        );
        assert_eq!(pre_rows[0]["law_name"], json!("벌칙정규화시험법"));
        let sem_file = sem_dir.join("P001.jsonl");
        let (disk_rows, disk_cnt) =
            crate::penalty::law_targets(&sem_file, &json!("P001"), &json!("벌칙정규화시험법"))
                .expect("disk law_targets");
        assert_eq!(pre_rows, disk_rows);
        assert_eq!(pre_cnt.m, disk_cnt.m);

        // 비문자열 name 정규화 값이 디스크 경로(Value::Null)와 0-Diff 인지 직접 대조
        let (null_disk_rows, null_disk_cnt) =
            crate::penalty::law_targets(&sem_file, &json!("P001"), &Value::Null)
                .expect("disk law_targets null");
        let bad_name_law = json!({"name": 123});
        let norm_name = normalized_law_name(&bad_name_law);
        let (null_norm_rows, null_norm_cnt) =
            crate::penalty::law_targets(&sem_file, &json!("P001"), &norm_name)
                .expect("norm law_targets null");
        assert_eq!(
            null_norm_rows[0]["law_name"],
            Value::Null,
            "비문자열 name 은 null 로 정규화돼야 함"
        );
        assert_eq!(null_norm_rows, null_disk_rows);
        assert_eq!(null_norm_cnt.m, null_disk_cnt.m);

        // 양성 2: Exact 캐시 적중 경로도 디스크 경로와 바이트/값 단위로 일치해야 함.
        let w_hit = worker(&law, &env);
        assert!(w_hit.err.is_none(), "exact hit err: {:?}", w_hit.err);
        assert!(w_hit.cached, "두 번째 실행은 Exact 캐시 적중이어야 함");
        let (hit_rows, hit_cnt) = w_hit.penalty.expect("Exact hit penalty must be Some");
        assert_eq!(hit_rows, disk_rows);
        assert_eq!(hit_cnt.m, disk_cnt.m);

        // 반례 2(음성): 비문자열 ref 오염 행은 law_targets_from_rows 가 침묵 폴백 없이 명시 오류로 반환해야 하며(INV-05),
        // worker 는 오염된 Exact 캐시를 폐기하고 재분석해(!cached) 정상 복구해야 함(#490).
        let raw = std::fs::read_to_string(&sem_file).unwrap();
        let mutated = raw.replace("\"제1조\"", "999");
        assert_ne!(raw, mutated, "Exact 캐시 변이가 실제로 적용돼야 함");
        let mutated_rows: Vec<Value> = mutated
            .lines()
            .skip(1)
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let direct_err = crate::penalty::law_targets_from_rows(
            &mutated_rows,
            &json!("P001"),
            &json!("벌칙정규화시험법"),
        )
        .expect_err("비문자열 ref 오염은 law_targets_from_rows 에서 명시 오류로 전파돼야 함");
        assert!(
            direct_err.contains("ref is not a str"),
            "unexpected error: {direct_err}"
        );
        std::fs::write(&sem_file, mutated).unwrap();
        let w_bad = worker(&law, &env);
        assert!(
            w_bad.err.is_none(),
            "오염 캐시 재분석 오류: {:?}",
            w_bad.err
        );
        assert!(!w_bad.cached, "오염된 Exact 캐시는 폐기 후 재분석돼야 함");
        let healed = std::fs::read_to_string(&sem_file).unwrap();
        assert!(
            !healed.contains("999"),
            "재분석된 캐시에 오염 값이 남아 있으면 안 됨"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn staged_law(id: &str, body: &str) -> Value {
        json!({
            "id": id, "sha256": format!("sha_{id}"), "name": "배치동기화법", "kind": "법률",
            "articles": [{"code": 1000, "text": body, "paras": []}]
        })
    }

    fn staged_env(sem_dir: &Path) -> Env<'_> {
        Env {
            sem_dir,
            version: "test-v1",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: None,
            compute_penalty: false,
        }
    }

    fn staged_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("klaw-sem-staged-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn tmp_names(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.contains(".tmp-"))
            .collect()
    }

    /// 양성: 미뤄 쓴 결과가 즉시 쓴 결과와 바이트까지 같고, 확정 전에는 최종 이름이 없으며,
    /// 모든 파일이 이름을 바꾸기 전에 동기화된다 (`INV-07`, #66).
    #[test]
    fn staged_batch_matches_immediate_write_and_syncs_before_rename() {
        let (now, later) = (staged_dir("now"), staged_dir("later"));
        let laws: Vec<Value> = (0..5)
            .map(|i| {
                staged_law(
                    &format!("S{i:03}"),
                    "제1조(목적) 시장은 계획을 수립하여야 한다.",
                )
            })
            .collect();
        let direct: Vec<WorkOut> = laws.iter().map(|l| worker(l, &staged_env(&now))).collect();
        let mut outs: Vec<(WorkOut, Option<StagedSem>)> = laws
            .iter()
            .map(|l| worker_staged(l, &staged_env(&later)))
            .collect();
        for (i, (w, st)) in outs.iter().enumerate() {
            assert!(w.err.is_none() && st.is_some() && w.sem_stamp.is_none());
            assert!(!later.join(format!("S{i:03}.jsonl")).exists());
        }
        let synced = Mutex::new(Vec::new());
        let batch = outs
            .iter_mut()
            .filter_map(|(w, st)| st.take().map(|s| (w, s)))
            .collect();
        commit_staged_with(batch, |p| {
            let name = p.file_name().unwrap().to_str().unwrap();
            let id = name.split(".jsonl").next().unwrap().to_string();
            assert!(p.exists(), "임시 파일을 동기화해야 한다");
            assert!(
                !later.join(format!("{id}.jsonl")).exists(),
                "동기화하기 전에 이름을 바꾸면 안 된다"
            );
            synced.lock().unwrap().push(id);
            sync_file(p)
        });
        let mut synced = synced.into_inner().unwrap();
        synced.sort();
        assert_eq!(synced, ["S000", "S001", "S002", "S003", "S004"]);
        assert!(tmp_names(&later).is_empty());
        for (i, (w, _)) in outs.iter().enumerate() {
            let f = format!("S{i:03}.jsonl");
            assert_eq!(
                std::fs::read(now.join(&f)).unwrap(),
                std::fs::read(later.join(&f)).unwrap()
            );
            assert_eq!(w.sem_meta, direct[i].sem_meta);
            assert_eq!(
                w.sem_stamp,
                klaw_rec::segpack::SemFileStamp::from_path(&later.join(&f))
            );
        }
        for d in [now, later] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// 음성: 동기화에 실패한 법령은 최종 이름을 얻지 못하고, 나머지 법령은 그대로 확정된다.
    #[test]
    fn staged_batch_never_publishes_a_file_that_was_not_synced() {
        let dir = staged_dir("fail");
        let laws: Vec<Value> = ["F001", "F002", "F003"]
            .iter()
            .map(|id| staged_law(id, "제1조(목적) 시장은 계획을 수립하여야 한다."))
            .collect();
        let mut outs: Vec<(WorkOut, Option<StagedSem>)> = laws
            .iter()
            .map(|l| worker_staged(l, &staged_env(&dir)))
            .collect();
        let batch = outs
            .iter_mut()
            .filter_map(|(w, st)| st.take().map(|s| (w, s)))
            .collect();
        commit_staged_with(batch, |p| {
            if p.to_string_lossy().contains("F002") {
                Err(std::io::Error::other("파일 동기화 실패"))
            } else {
                sync_file(p)
            }
        });
        for (id, (w, _)) in ["F001", "F002", "F003"].iter().zip(&outs) {
            let ok = *id != "F002";
            assert_eq!(dir.join(format!("{id}.jsonl")).exists(), ok, "{id}");
            assert_eq!(w.err.is_none(), ok, "{id}");
            assert_eq!(w.sem_stamp.is_some(), ok, "{id}");
        }
        assert!(
            tmp_names(&dir).is_empty(),
            "실패한 임시 파일도 남지 않아야 한다"
        );

        // 확정하지 않고 버린 임시 파일도 남지 않는다.
        let (_, st) = worker_staged(
            &staged_law("F004", "제1조(목적) 이 법은 목적을 정한다."),
            &staged_env(&dir),
        );
        assert_eq!(tmp_names(&dir).len(), 1);
        drop(st);
        assert!(tmp_names(&dir).is_empty() && !dir.join("F004.jsonl").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_tmp_sweep_removes_only_old_law_tmp_files() {
        let dir = staged_dir("sweep");
        for n in [
            "A1.jsonl.tmp-12-3",
            "A1.jsonl",
            "_manifest.jsonl",
            "A2.jsonl.tmp-x-3",
        ] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let hour = std::time::Duration::from_secs(3600);
        assert_eq!(
            sweep_stale_tmp(&dir, hour).removed,
            0,
            "방금 쓴 파일은 다른 실행의 것일 수 있다"
        );
        assert_eq!(sweep_stale_tmp(&dir, std::time::Duration::ZERO).removed, 1);
        assert!(!dir.join("A1.jsonl.tmp-12-3").exists());
        for n in ["A1.jsonl", "_manifest.jsonl", "A2.jsonl.tmp-x-3"] {
            assert!(dir.join(n).exists(), "{n}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// INV-10 (`#81` blk1, 프로브 P1~P10): 24시간 이상 지난 임시 파일이더라도
    /// - P1: 파일 `flock(LOCK_EX)` 보유 중(`remove_unlocked_same_inode` 단독 경계 포함),
    /// - P2: 소유자 없는 죽은 고아 임시 파일 수거,
    /// - P3a/P3b: 죽은 고아의 `<pid>` 가 무관한 살아 있는 자식 프로세스에 재사용되었거나(`P3a`) 미수거 좀비(`Z`, `P3b`)인 경우 고아 수거,
    /// - P4: `age < min_age` 경계 미만 보존,
    /// - P5: `.jsonl.tmp-<pid>-<seq>` 심볼릭 링크 및 원본 보존,
    /// - P6/P6b: 배치 스테이징(`StagedSem` 이 `rename` 까지 `_sem_writer_<pid>.lock` 리스를 보유하고 임시 파일은 열어 두지 않음),
    /// - P7: 잠금 직전 inode/mtime 교체(TOCTOU seam) 및 다중 스레드 동시 `sweep_stale_tmp` 정확히 1회 수거(`NotFound == 0`),
    /// - P8: 부모 PID 사망 후 자식 프로세스가 `flock` 없이 열린 쓰기 FD만 보유한 채 지연 쓰기·`rename` 수행(`NotFound == 0`),
    /// - P9: `rename` 직전 `flock(LOCK_UN)` 해제 상태에서도 열린 FD가 남아 있으면 post-lock `/proc/*/fd` 재검증으로 보존(`NotFound == 0`),
    /// - P10: `flock` 미지원(`EOPNOTSUPP`/주입) 환경에서 `sweep_stale_tmp` fail-closed `no-op` (`removed == 0`, `flock_fail_closed >= 1` 로 가시화) 및 작성자 `rename` 정상 성공.
    #[test]
    fn inv10_stale_tmp_sweep_preserves_flock_open_fd_staged_batch_and_reaps_reused_or_zombie_orphans(
    ) {
        let dir = staged_dir("sweep-live-owner-p1-p10");

        #[cfg(unix)]
        {
            use std::os::raw::c_int;
            use std::os::unix::fs::MetadataExt;
            use std::os::unix::io::AsRawFd;
            use std::process::{Command, Stdio};

            extern "C" {
                fn flock(fd: c_int, operation: c_int) -> c_int;
            }
            const LOCK_UN: c_int = 8;

            let day = std::time::Duration::from_secs(24 * 3600);
            let past_25h = std::fs::FileTimes::new().set_modified(
                std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600),
            );
            let fresh_23h = std::fs::FileTimes::new().set_modified(
                std::time::SystemTime::now() - std::time::Duration::from_secs(23 * 3600),
            );
            let set_ft = |p: &Path, ft: std::fs::FileTimes| {
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(p)
                    .unwrap()
                    .set_times(ft)
                    .unwrap();
            };

            // P1: 죽은 PID 이름이지만 다른 핸들이 flock(LOCK_EX) 를 잡고 있는 파일
            let flock_held = dir.join("P1_FLOCK.jsonl.tmp-999990-0");
            std::fs::write(&flock_held, b"flock-live").unwrap();
            let flock_guard = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&flock_held)
                .unwrap();
            assert!(try_flock_exclusive_nonblocking(&dir, &flock_guard).unwrap());
            set_ft(&flock_held, past_25h);

            // P2: 죽은 PID + 잠금 없음 + 열린 FD 없음
            let dead_orphan = dir.join("P2_ORPHAN.jsonl.tmp-999992-0");
            std::fs::write(&dead_orphan, b"crashed-orphan").unwrap();
            set_ft(&dead_orphan, past_25h);

            // P3a: 살아 있는 무관한 자식 프로세스가 `<pid>` 만 재사용하고(열린 FD·flock·리스 없음) 남아 있는 고아 파일 -> 수거 대상
            let mut unrelated_proc = Command::new("sh")
                .args(["-c", "echo READY; read _line || true"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn unrelated pid reuse process");
            let mut rline = String::new();
            std::io::BufReader::new(unrelated_proc.stdout.take().unwrap())
                .read_line(&mut rline)
                .unwrap();
            assert_eq!(rline.trim(), "READY");
            let reused_pid_orphan =
                dir.join(format!("P3A_REUSED.jsonl.tmp-{}-0", unrelated_proc.id()));
            std::fs::write(&reused_pid_orphan, b"dead-writer-reused-pid").unwrap();
            set_ft(&reused_pid_orphan, past_25h);

            // P3b: 종료되었으나 부모가 아직 wait() 하지 않은 좀비(Z) 프로세스 `<pid>` 고아 파일 -> 수거 대상
            let mut zombie_proc = Command::new("sh")
                .args(["-c", "echo ZREADY; exit 0"])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn zombie child");
            rline.clear();
            std::io::BufReader::new(zombie_proc.stdout.take().unwrap())
                .read_line(&mut rline)
                .unwrap();
            assert_eq!(rline.trim(), "ZREADY");
            // 좀비(`Z`) 상태 전환 대기(최대 200ms)
            for _ in 0..40 {
                let is_z = std::fs::read(format!("/proc/{}/stat", zombie_proc.id()))
                    .ok()
                    .and_then(|b| {
                        let rp = b.iter().rposition(|&c| c == b')')?;
                        b.get(rp + 1..)?.iter().find(|&&c| c != b' ').copied()
                    })
                    == Some(b'Z');
                if is_z {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let zombie_orphan = dir.join(format!("P3B_ZOMBIE.jsonl.tmp-{}-0", zombie_proc.id()));
            std::fs::write(&zombie_orphan, b"zombie-orphan").unwrap();
            set_ft(&zombie_orphan, past_25h);

            // P4: 23시간 경과(<24h) 파일
            let young_tmp = dir.join("P4_YOUNG.jsonl.tmp-999994-0");
            std::fs::write(&young_tmp, b"young").unwrap();
            set_ft(&young_tmp, fresh_23h);

            // P5: 심볼릭 링크 임시 이름 + 25시간 된 원본 파일
            let victim = dir.join("victim.dat");
            std::fs::write(&victim, b"keep-victim").unwrap();
            set_ft(&victim, past_25h);
            let sym_tmp = dir.join("P5_SYM.jsonl.tmp-999995-0");
            std::os::unix::fs::symlink(&victim, &sym_tmp).unwrap();

            // P8: 부모 PID(999991)는 죽었으나 살아 있는 자식 프로세스가 flock 없이 쓰기 FD 3 만 열어 둔 채
            // 여러 차례 sweep 을 견디고 추가 바이트 기록 후 최종 경로로 rename 하는 시나리오
            let child_held = dir.join("P8_HELD_CHILD.jsonl.tmp-999991-0");
            let child_final = dir.join("P8_HELD_CHILD.jsonl");
            std::fs::write(&child_held, b"live-child-fd\n").unwrap();
            set_ft(&child_held, past_25h);
            let mut child_fd_holder = Command::new("sh")
                .args([
                    "-c",
                    r#"exec 3>>"$1"; echo READY; read _cmd || true; printf 'tail-ok\n' >&3; mv "$1" "$2"; exec 3>&-; echo RENAMED"#,
                    "sh",
                ])
                .arg(&child_held)
                .arg(&child_final)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn child fd writer");
            let mut child_stdout = std::io::BufReader::new(child_fd_holder.stdout.take().unwrap());
            rline.clear();
            child_stdout.read_line(&mut rline).unwrap();
            assert_eq!(rline.trim(), "READY");
            set_ft(&child_held, past_25h);

            // P6: 16건 배치 스테이징(임시 파일은 닫혀 있고 `_sem_writer_<pid>.lock` 하나만 잠겨 있다)
            let mut staged_outs: Vec<(WorkOut, Option<StagedSem>)> = (0..16)
                .map(|i| {
                    worker_staged(
                        &staged_law(
                            &format!("P6_STAGED_{i:02}"),
                            "제1조(목적) 시장은 계획을 수립하여야 한다.",
                        ),
                        &staged_env(&dir),
                    )
                })
                .collect();
            let mut staged_tmps = Vec::new();
            for (w, st) in &staged_outs {
                assert!(w.err.is_none() && st.is_some());
                let st_ref = st.as_ref().unwrap();
                assert!(
                    st_ref.file.is_none(),
                    "리스가 보호하는 동안 임시 파일을 열어 두면 배치 크기만큼 디스크립터가 쌓인다"
                );
                let tp = st_ref.tmp.clone();
                set_ft(&tp, past_25h);
                staged_tmps.push(tp);
            }

            // P6b: 별도 PID 네임스페이스 동료 작성자(`_sem_writer_999997.lock` flock 보유, tmp 파일 FD는 닫힘)
            let peer_lock = dir.join("_sem_writer_999997.lock");
            std::fs::write(&peer_lock, b"").unwrap();
            let peer_lock_guard = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&peer_lock)
                .unwrap();
            assert!(try_flock_exclusive_nonblocking(&dir, &peer_lock_guard).unwrap());
            set_ft(&peer_lock, past_25h);
            let peer_staged_tmp = dir.join("P6B_PEER.jsonl.tmp-999997-0");
            std::fs::write(&peer_staged_tmp, b"peer-staged-closed-fd").unwrap();
            set_ft(&peer_staged_tmp, past_25h);

            // P1b 단위 경계: `/proc/fd` 선행 스캔 없이 `remove_unlocked_same_inode` 직접 호출 시에도 flock 보유 파일을 거부해야 함
            let fm1 = std::fs::symlink_metadata(&flock_held).unwrap();
            assert!(
                remove_unlocked_same_inode(
                    &dir,
                    &flock_held,
                    fm1.dev(),
                    fm1.ino(),
                    fm1.modified().ok(),
                    day,
                ) == RemoveOutcome::Kept,
                "P1b: flock(LOCK_EX) 보유 파일은 remove_unlocked_same_inode 단계에서도 거부되어야 함"
            );

            // 1차 동시 sweep (P7 동시성 검증 겸용): 2개 스레드가 동시에 sweep_stale_tmp 를 호출해도
            // 죽은 고아 3건(P2 + P3a 무관 PID 재사용 + P3b 좀비)만 합계 정확히 3건 수거되고 살아 있는 파일은 NotFound == 0 이어야 한다.
            let removed_first: usize = std::thread::scope(|s| {
                let h1 = s.spawn(|| sweep_stale_tmp(&dir, day));
                let h2 = s.spawn(|| sweep_stale_tmp(&dir, day));
                h1.join().unwrap().removed + h2.join().unwrap().removed
            });
            #[cfg(target_os = "linux")]
            {
                assert_eq!(
                    removed_first, 3,
                    "P2 + P3a(무관 생존 PID 재사용) + P3b(좀비 PID) 정확히 3건만 중복 없이 수거되어야 함"
                );
                assert!(
                    !reused_pid_orphan.exists(),
                    "P3a 무관 프로세스 재사용 PID 고아 파일은 누수 없이 수거되어야 함"
                );
                assert!(
                    !zombie_orphan.exists(),
                    "P3b 미수거 좀비(Z) PID 고아 파일은 수거되어야 함"
                );
            }
            assert!(!dead_orphan.exists(), "P2 고아 파일은 정리되어야 함");
            assert!(
                peer_staged_tmp.exists() && peer_lock.exists(),
                "P6b 동료 리스 보유 파일 보존"
            );
            assert!(flock_held.exists(), "P1 flock 보유 파일이 삭제되면 안 됨");
            assert!(young_tmp.exists(), "P4 min_age 미만 파일이 삭제되면 안 됨");
            assert!(
                std::fs::symlink_metadata(&sym_tmp).is_ok() && victim.exists(),
                "P5 심볼릭 링크 및 대상 파일이 삭제되면 안 됨"
            );
            assert!(
                child_held.exists(),
                "P8 자식 열린 FD 보유 파일이 삭제되면 안 됨"
            );
            for tp in &staged_tmps {
                assert!(
                    tp.exists(),
                    "P6 배치 스테이징 파일이 commit 전 삭제되면 안 됨"
                );
            }

            // P6 배치 확정 성공 및 `NotFound == 0` 검증 (반복 sweep 중에도 전원 정상 확정)
            assert_eq!(sweep_stale_tmp(&dir, day).removed, 0);
            let batch = staged_outs
                .iter_mut()
                .filter_map(|(w, st)| st.take().map(|s| (w, s)))
                .collect();
            commit_staged(batch);
            for (i, (w, _)) in staged_outs.iter().enumerate() {
                assert!(w.err.is_none(), "staged commit err: {:?}", w.err);
                assert!(dir.join(format!("P6_STAGED_{i:02}.jsonl")).exists());
            }

            // P8: 부모 사망 상태 자식이 추가 쓰기 + rename 완수 (`NotFound == 0`)
            {
                let mut child_in = child_fd_holder.stdin.take().unwrap();
                writeln!(child_in, "GO").unwrap();
            }
            rline.clear();
            child_stdout.read_line(&mut rline).unwrap();
            assert_eq!(rline.trim(), "RENAMED");
            assert_eq!(child_fd_holder.wait().unwrap().code(), Some(0));
            assert_eq!(
                std::fs::read_to_string(&child_final).unwrap(),
                "live-child-fd\ntail-ok\n"
            );

            // P9: `rename` 직전 `flock(LOCK_UN)` 으로 잠금이 풀려도 열린 FD가 살아 있으면
            // `remove_unlocked_same_inode` 의 post-lock `/proc/*/fd` 재검증과 `sweep_stale_tmp` 모두 삭제를 거부하고 `rename` 이 성공해야 함
            #[cfg(target_os = "linux")]
            {
                let p9_tmp = dir.join("P9_UNLOCK_PRE_RENAME.jsonl.tmp-999998-0");
                let p9_dst = dir.join("P9_UNLOCK_PRE_RENAME.jsonl");
                let mut p9_f = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&p9_tmp)
                    .unwrap();
                assert!(try_flock_exclusive_nonblocking(&dir, &p9_f).unwrap());
                p9_f.write_all(b"p9-open-unlocked\n").unwrap();
                p9_f.sync_all().unwrap();
                set_ft(&p9_tmp, past_25h);
                // SAFETY: 유효한 열린 FD의 자문 잠금만 해제해 unlock-before-rename 경쟁 창을 재현한다.
                assert_eq!(unsafe { flock(p9_f.as_raw_fd(), LOCK_UN) }, 0);
                let p9_m = std::fs::symlink_metadata(&p9_tmp).unwrap();
                assert!(
                    remove_unlocked_same_inode(
                        &dir,
                        &p9_tmp,
                        p9_m.dev(),
                        p9_m.ino(),
                        p9_m.modified().ok(),
                        day,
                    ) == RemoveOutcome::Kept,
                    "P9a: 잠금이 풀려도 다른 열린 FD가 존재하면 post-lock /proc 재검증에서 삭제를 거부해야 함"
                );
                assert_eq!(sweep_stale_tmp(&dir, day).removed, 0);
                std::fs::rename(&p9_tmp, &p9_dst).expect("P9 rename must not fail with NotFound");
                drop(p9_f);
                assert_eq!(
                    std::fs::read_to_string(&p9_dst).unwrap(),
                    "p9-open-unlocked\n"
                );
            }

            // P7: remove_unlocked_same_inode 의 inode/mtime TOCTOU 재검증 단위 단언
            let seam_file = dir.join("P7_SEAM.jsonl.tmp-999996-0");
            std::fs::write(&seam_file, b"seam-v1").unwrap();
            set_ft(&seam_file, past_25h);
            let sm = std::fs::symlink_metadata(&seam_file).unwrap();
            assert!(
                remove_unlocked_same_inode(
                    &dir,
                    &seam_file,
                    sm.dev(),
                    sm.ino().wrapping_add(1),
                    sm.modified().ok(),
                    day,
                ) == RemoveOutcome::Kept,
                "P7a: inode 불일치 시 삭제하면 안 됨"
            );
            assert!(seam_file.exists());
            let old_mtime = sm.modified().ok();
            let past_24h30m = std::fs::FileTimes::new().set_modified(
                std::time::SystemTime::now() - std::time::Duration::from_secs(24 * 3600 + 1800),
            );
            set_ft(&seam_file, past_24h30m);
            let sm_new = std::fs::symlink_metadata(&seam_file).unwrap();
            assert!(
                remove_unlocked_same_inode(
                    &dir,
                    &seam_file,
                    sm_new.dev(),
                    sm_new.ino(),
                    old_mtime,
                    day,
                ) == RemoveOutcome::Kept,
                "P7b: 여전히 >=24h 이더라도 후보 스캔 이후 mtime 이 변동된 파일은 삭제하면 안 됨"
            );
            assert!(seam_file.exists());
            let _ = std::fs::remove_file(&seam_file);

            // P10: `flock` 미지원 파일시스템(오류 주입)에서는 `sweep_stale_tmp` 가 fail-closed `no-op` (`removed == 0`)이고
            // 작성자(`worker_staged` + `commit_staged`)는 정상적으로 확정(`NotFound == 0`)되어야 한다.
            let noflock_orphan = dir.join("P10_NOFLOCK.jsonl.tmp-999993-0");
            std::fs::write(&noflock_orphan, b"noflock-orphan").unwrap();
            set_ft(&noflock_orphan, past_25h);
            FORCE_FLOCK_FAIL_DIRS.lock().unwrap().insert(dir.clone());
            let p10_sweep = sweep_stale_tmp(&dir, day);
            assert_eq!(
                p10_sweep.removed, 0,
                "P10a: flock 미지원 환경에서는 fail-closed 로 삭제하지 않아야 함"
            );
            assert!(
                p10_sweep.flock_fail_closed >= 1,
                "P10a: flock fail-closed 보존 건수가 호출자에게 드러나야 함: {p10_sweep:?}"
            );
            assert!(noflock_orphan.exists());
            let (mut w_nf, st_nf) = worker_staged(
                &staged_law("P10_WRITER", "제1조(목적) 시장은 계획을 수립하여야 한다."),
                &staged_env(&dir),
            );
            assert!(w_nf.err.is_none() && st_nf.is_some());
            set_ft(&st_nf.as_ref().unwrap().tmp, past_25h);
            assert_eq!(sweep_stale_tmp(&dir, day).removed, 0);
            commit_staged(vec![(&mut w_nf, st_nf.unwrap())]);
            FORCE_FLOCK_FAIL_DIRS.lock().unwrap().remove(&dir);
            assert!(w_nf.err.is_none() && dir.join("P10_WRITER.jsonl").exists());

            // P1/P6b/P10 소유자 해제 및 프로세스 정리 후 최종 sweep 수거 확인
            drop(flock_guard);
            drop(peer_lock_guard);
            let _ = unrelated_proc.kill();
            let _ = unrelated_proc.wait();
            let _ = zombie_proc.wait();

            let removed_final = sweep_stale_tmp(&dir, day);
            assert_eq!(
                removed_final.removed, 3,
                "소유 종료된 P1·P6b·P10 3건과 고아 리스가 모두 정리되어야 함"
            );
            assert!(!flock_held.exists());
            assert!(!peer_staged_tmp.exists() && !peer_lock.exists());
            assert!(!noflock_orphan.exists());
            assert!(young_tmp.exists() && victim.exists());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// INV-10 (`#81`): 배치가 커도 열어 두는 파일은 작성자 잠금 하나뿐이고, 그 잠금이 배치를 보호한다.
    #[cfg(unix)]
    #[test]
    fn inv10_staged_batch_keeps_one_open_file_and_falls_back_when_lease_is_taken() {
        let body = "제1조(목적) 시장은 계획을 수립하여야 한다.";
        let stage = |dir: &Path, n: usize| -> Vec<(WorkOut, StagedSem)> {
            (0..n)
                .map(|i| {
                    let (w, st) =
                        worker_staged(&staged_law(&format!("FD{i:03}"), body), &staged_env(dir));
                    assert!(w.err.is_none(), "{:?}", w.err);
                    (w, st.unwrap())
                })
                .collect()
        };
        let probe = |p: &Path| std::fs::OpenOptions::new().read(true).open(p).unwrap();

        // 양성: 64건을 쌓아도 이 폴더에서 열린 파일은 잠금 파일 하나다.
        let dir = staged_dir("one-open-file");
        let lock_path = dir.join(format!("_sem_writer_{}.lock", std::process::id()));
        let batch = stage(&dir, 64);
        #[cfg(target_os = "linux")]
        {
            let real = std::fs::canonicalize(&dir).unwrap();
            let open: Vec<PathBuf> = std::fs::read_dir("/proc/self/fd")
                .unwrap()
                .flatten()
                .filter_map(|e| std::fs::read_link(e.path()).ok())
                .filter(|p| p.starts_with(&real))
                .collect();
            assert_eq!(open, vec![real.join(lock_path.file_name().unwrap())]);
        }
        assert!(!try_flock_exclusive_nonblocking(&dir, &probe(&lock_path)).unwrap());
        let (mut outs, staged): (Vec<_>, Vec<_>) = batch.into_iter().unzip();
        commit_staged(outs.iter_mut().zip(staged).collect());
        assert!(outs.iter().all(|w| w.err.is_none()));
        assert!(!lock_path.exists(), "배치가 끝나면 잠금 파일을 지운다");

        // 음성: 같은 이름의 잠금을 남이 쥐고 있으면 임시 파일을 열어 둔 채 잠가 보호하고, 남의 잠금은 지우지 않는다.
        let dir2 = staged_dir("lease-taken");
        let lock2 = dir2.join(format!("_sem_writer_{}.lock", std::process::id()));
        std::fs::write(&lock2, b"").unwrap();
        let peer = probe(&lock2);
        assert!(try_flock_exclusive_nonblocking(&dir2, &peer).unwrap());
        let batch2 = stage(&dir2, 2);
        for (_, st) in &batch2 {
            assert!(st.file.is_some());
            assert!(!try_flock_exclusive_nonblocking(&dir2, &probe(&st.tmp)).unwrap());
        }
        drop(batch2);
        assert!(lock2.exists());
        drop(peer);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// INV-10 (`#81`): 마지막 리스를 놓는 스레드가 다른 스레드가 새로 잡은 잠금 파일을 지우면 안 된다.
    #[cfg(unix)]
    #[test]
    fn inv10_writer_lease_handover_never_unlinks_a_live_lock() {
        use std::os::unix::fs::MetadataExt;
        let dir = staged_dir("lease-handover");
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..2000 {
                        let lease = SemWriterLease::acquire(&dir);
                        let held = lease.file.as_ref().expect("리스는 언제나 잠겨 있어야 함");
                        let on_disk = std::fs::symlink_metadata(&lease.lock_path)
                            .expect("쥐고 있는 동안 잠금 파일이 있어야 함");
                        assert!(lease.protects);
                        assert_eq!(held.metadata().unwrap().ino(), on_disk.ino());
                    }
                });
            }
        });
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// INV-10 (`#81` validNB1, 프로브 T1~T5):
    /// - T1: 커스텀 용어표 법령은 `worker_staged_with_ctx` 에서도 지연 없이
    ///   `MarkerTempSynced -> MarkerPublished -> MarkerDirSynced -> LawTempCreated -> LawImmediateSynced -> LawImmediatePublished`
    ///   런타임 순서를 엄격히 지킨다.
    /// - T2: 마커 기록 직후 법령 교체 전 크래시 창(마커 + 이전 기본표 캐시 파일 공존)에서 다음 기본표 소비자는
    ///   `has_unbound_table_marker` 로 캐시 히트를 거부(fail-closed `Miss`)하고 재분석한다.
    /// - T3: 마커 기록 실패 시 법령 임시 파일 생성·동기화·게시가 0건이고 기존 산출물도 제거된다.
    /// - T4: 기본표 복귀 배치에서 `sync` 실패 시 비바인딩 마커가 보존되고(`MarkerCleared` 미발생),
    ///   `sync + rename` 성공 시에만 `LawStagedSynced -> LawStagedPublished -> MarkerCleared` 순서로 마커가 지워진다.
    /// - T5 (Linux 커널 VFS 검증): `inotify`(`IN_MOVED_TO | IN_CREATE`) 커널 이벤트 스트림에서
    ///   비바인딩 마커의 `IN_MOVED_TO` 가 법령 임시 파일 `IN_CREATE` 및 최종 `<ID>.jsonl` 의 `IN_MOVED_TO` 보다 항상 선행한다.
    #[test]
    fn inv10_custom_terms_runtime_confirmation_order_crash_window_and_fail_closed() {
        let dir = staged_dir("custom-term-order-t1-t5");
        CONFIRM_EVENT_LOG
            .lock()
            .unwrap()
            .insert(dir.clone(), Vec::new());

        let law = staged_law(
            "CUST01",
            "제1조(목적) 시장은 자본의 나누거나 또는 합병 계획을 수립하여야 한다.",
        );
        let custom_kb =
            r#"{"version":1,"nouns":[],"substitutions":[{"find":"나누거나","to":"양도"}]}"#;
        let custom_tbl = ksem_front::kterm::TermTable::from_json(custom_kb).unwrap();
        let env = staged_env(&dir);
        let ctx = SemExecCtx {
            version: env.version,
            term_table: Some(&custom_tbl),
            delta_filter: None,
            code_delta: None,
            unit_cas: None,
            stats: None,
        };

        // T1) 양성: 커스텀 용어표 법령은 스테이징 진입점에서도 즉시 확정되며 마커 확정 -> 법령 확정 순서를 지킨다.
        let (w_custom, st_custom) = worker_staged_with_ctx(&law, &env, Some(&ctx));
        assert!(w_custom.err.is_none(), "custom err: {:?}", w_custom.err);
        assert!(
            st_custom.is_none(),
            "커스텀 용어표 법령은 배치로 미루면 안 됨"
        );
        let marker_p = unbound_table_marker_path(&dir, "CUST01");
        let law_p = dir.join("CUST01.jsonl");
        assert!(marker_p.exists() && law_p.exists());

        let events_custom =
            std::mem::take(CONFIRM_EVENT_LOG.lock().unwrap().get_mut(&dir).unwrap());
        assert_eq!(
            events_custom,
            vec![
                ConfirmOrderEvent::MarkerTempSynced {
                    marker_dst: marker_p.clone(),
                    tmp_exists: true,
                    dst_exists: false,
                },
                ConfirmOrderEvent::MarkerPublished {
                    marker_dst: marker_p.clone(),
                    dst_exists: true,
                },
                ConfirmOrderEvent::MarkerDirSynced {
                    marker_dst: marker_p.clone(),
                    dst_exists: true,
                },
                ConfirmOrderEvent::LawTempCreated {
                    law_path: law_p.clone(),
                    marker_exists: true,
                    law_exists: false,
                },
                ConfirmOrderEvent::LawImmediateSynced {
                    law_path: law_p.clone(),
                    marker_exists: true,
                    law_exists: false,
                },
                ConfirmOrderEvent::LawImmediatePublished {
                    law_path: law_p.clone(),
                    marker_exists: true,
                    law_exists: true,
                },
            ],
            "T1 커스텀 용어표 마커 선확정 순서 위반: {events_custom:#?}"
        );

        // T5) Linux 커널 VFS `inotify` 독립 검증: 테스트 훅과 무관하게 실제 커널 디렉터리 이벤트 순서에서도
        // 마커 `IN_MOVED_TO` -> 법령 `.jsonl.tmp-*` `IN_CREATE` -> 법령 `.jsonl` `IN_MOVED_TO` 순서여야 한다.
        #[cfg(target_os = "linux")]
        {
            use std::ffi::CString;
            use std::os::raw::{c_char, c_int, c_void};
            use std::os::unix::ffi::OsStrExt;
            extern "C" {
                fn inotify_init1(flags: c_int) -> c_int;
                fn inotify_add_watch(fd: c_int, pathname: *const c_char, mask: u32) -> c_int;
                fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
                fn close(fd: c_int) -> c_int;
            }
            const IN_MOVED_TO: u32 = 0x0000_0080;
            const IN_CREATE: u32 = 0x0000_0100;
            const IN_NONBLOCK_CLOEXEC: c_int = 0o4000 | 0o2000000;

            let ino_law = staged_law(
                "CUST_INO",
                "제1조(목적) 시장은 자본의 나누거나 또는 합병 계획을 수립하여야 한다.",
            );
            // `_active_rules_ver` 스냅샷 초기화를 미리 끝내 커스텀 실행 구간의 디렉터리 이벤트만 깨끗이 수집한다.
            persist_active_rules_snapshot(&dir, env.version);
            let c_dir = CString::new(dir.as_os_str().as_bytes()).unwrap();
            // SAFETY: 유효한 NUL 종료 경로에 읽기 전용 커널 디렉터리 워치를 등록하고 블록 끝에서 닫는다.
            let ifd = unsafe { inotify_init1(IN_NONBLOCK_CLOEXEC) };
            assert!(ifd >= 0, "inotify_init1 failed");
            let wd = unsafe { inotify_add_watch(ifd, c_dir.as_ptr(), IN_MOVED_TO | IN_CREATE) };
            assert!(wd >= 0, "inotify_add_watch failed");

            let (w_ino, st_ino) = worker_staged_with_ctx(&ino_law, &env, Some(&ctx));
            assert!(w_ino.err.is_none() && st_ino.is_none());

            let mut raw = [0u8; 4096];
            let n = unsafe { read(ifd, raw.as_mut_ptr().cast::<c_void>(), raw.len()) };
            unsafe {
                let _ = close(ifd);
            }
            assert!(n > 0, "expected inotify VFS events, got {n}");
            let buf = &raw[..n as usize];
            let mut off = 0usize;
            let mut vfs_events: Vec<(u32, String)> = Vec::new();
            while off + 16 <= buf.len() {
                let mask = u32::from_ne_bytes(buf[off + 4..off + 8].try_into().unwrap());
                let len = u32::from_ne_bytes(buf[off + 12..off + 16].try_into().unwrap()) as usize;
                let name_slice = &buf[off + 16..(off + 16 + len).min(buf.len())];
                let nul = name_slice
                    .iter()
                    .position(|&b| b == 0)
                    .unwrap_or(name_slice.len());
                let name = String::from_utf8_lossy(&name_slice[..nul]).into_owned();
                vfs_events.push((mask, name));
                off += 16 + len;
            }
            let expected_marker_name = unbound_table_marker_path(&dir, "CUST_INO")
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let pos_marker_pub = vfs_events
                .iter()
                .position(|(m, n)| (*m & IN_MOVED_TO) != 0 && *n == expected_marker_name)
                .unwrap_or_else(|| panic!("missing marker IN_MOVED_TO in {vfs_events:?}"));
            let pos_law_tmp_create = vfs_events
                .iter()
                .position(|(m, n)| (*m & IN_CREATE) != 0 && n.starts_with("CUST_INO.jsonl.tmp-"))
                .unwrap_or_else(|| panic!("missing law tmp IN_CREATE in {vfs_events:?}"));
            let pos_law_pub = vfs_events
                .iter()
                .position(|(m, n)| (*m & IN_MOVED_TO) != 0 && n == "CUST_INO.jsonl")
                .unwrap_or_else(|| panic!("missing law IN_MOVED_TO in {vfs_events:?}"));
            assert!(
                pos_marker_pub < pos_law_tmp_create && pos_law_tmp_create < pos_law_pub,
                "T5 커널 VFS inotify 순서 위반 (marker={pos_marker_pub}, tmp={pos_law_tmp_create}, law={pos_law_pub}): {vfs_events:?}"
            );
            let _ = std::mem::take(CONFIRM_EVENT_LOG.lock().unwrap().get_mut(&dir).unwrap());
        }

        // T2) 크래시 창 소비자 검증: 유효한 기본표 메타데이터를 가진 캐시 파일이 남아 있더라도
        // 마커가 존재하면 기본표 소비자가 `cached == true` 히트로 오인하지 않고 재분석해야 한다.
        let crash_law = staged_law("CUST_CRASH", "제1조(목적) 시장은 계획을 수립하여야 한다.");
        let w_seed = worker(&crash_law, &env);
        assert!(w_seed.err.is_none() && !w_seed.cached);
        let w_hit = worker(&crash_law, &env);
        assert!(
            w_hit.err.is_none() && w_hit.cached,
            "마커가 없을 때는 정상 캐시 히트여야 함"
        );
        let crash_marker = unbound_table_marker_path(&dir, "CUST_CRASH");
        std::fs::write(&crash_marker, b"1").unwrap();
        let _ = std::mem::take(CONFIRM_EVENT_LOG.lock().unwrap().get_mut(&dir).unwrap());
        let (mut w_after_crash, st_after_crash) = worker_staged(&crash_law, &env);
        assert!(
            w_after_crash.err.is_none() && !w_after_crash.cached && st_after_crash.is_some(),
            "T2 마커+구 캐시 공존 크래시 창에서 캐시 히트가 나면 안 됨"
        );
        commit_staged(vec![(&mut w_after_crash, st_after_crash.unwrap())]);
        assert!(w_after_crash.err.is_none() && !crash_marker.exists());
        let _ = std::mem::take(CONFIRM_EVENT_LOG.lock().unwrap().get_mut(&dir).unwrap());

        // T4a) 기본표 복귀 배치에서 `sync` 실패 시 비바인딩 마커가 그대로 남아야 하며 `MarkerCleared` 가 발생하면 안 된다.
        let (mut w_bound_fail, st_bound_fail) = worker_staged(&law, &env);
        assert!(w_bound_fail.err.is_none() && st_bound_fail.is_some());
        assert!(marker_p.exists() && !law_p.exists());
        commit_staged_with(vec![(&mut w_bound_fail, st_bound_fail.unwrap())], |_| {
            Err(std::io::Error::other("injected sync failure"))
        });
        assert!(w_bound_fail.err.is_some() && !law_p.exists());
        assert!(
            marker_p.exists(),
            "T4a: 법령 파일 sync/rename 실패 시 비바인딩 마커를 지우면 안 됨"
        );
        let events_sync_fail =
            std::mem::take(CONFIRM_EVENT_LOG.lock().unwrap().get_mut(&dir).unwrap());
        assert!(
            !events_sync_fail
                .iter()
                .any(|ev| matches!(ev, ConfirmOrderEvent::MarkerCleared { .. })),
            "T4a: sync 실패 시 MarkerCleared 이벤트가 기록되면 안 됨: {events_sync_fail:#?}"
        );

        // T4b) 재시도 성공 시 `LawStagedSynced -> LawStagedPublished -> MarkerCleared` 순서로만 마커가 제거된다.
        let (mut w_bound, st_bound) = worker_staged(&law, &env);
        assert!(w_bound.err.is_none() && st_bound.is_some());
        commit_staged(vec![(&mut w_bound, st_bound.unwrap())]);
        assert!(w_bound.err.is_none() && law_p.exists() && !marker_p.exists());

        let events_bound = std::mem::take(CONFIRM_EVENT_LOG.lock().unwrap().get_mut(&dir).unwrap());
        assert_eq!(
            events_bound,
            vec![
                ConfirmOrderEvent::LawTempCreated {
                    law_path: law_p.clone(),
                    marker_exists: true,
                    law_exists: false,
                },
                ConfirmOrderEvent::LawDeferredStaged {
                    law_path: law_p.clone(),
                    marker_exists: true,
                    law_exists: false,
                },
                ConfirmOrderEvent::LawStagedSynced {
                    law_path: law_p.clone(),
                    marker_exists: true,
                    law_exists: false,
                },
                ConfirmOrderEvent::LawStagedPublished {
                    law_path: law_p.clone(),
                    marker_exists: true,
                    law_exists: true,
                },
                ConfirmOrderEvent::MarkerCleared {
                    marker_dst: marker_p.clone(),
                    law_exists: true,
                    marker_exists: false,
                },
            ],
            "T4b 기본 표 복귀 시 법령 확정 후 마커 제거 순서 위반: {events_bound:#?}"
        );

        // T3) 음성(마커 확정 실패 fail-closed): 마커 자리에 디렉터리가 있어 마커 게시가 실패하면
        // 법령 임시 파일 생성·동기화·게시 이벤트가 단 한 건도 발생하지 않고 옛 산출물도 제거되어야 한다.
        let fail_law = staged_law("CUST_FAIL", "제1조(목적) 시장은 계획을 수립하여야 한다.");
        let fail_marker = unbound_table_marker_path(&dir, "CUST_FAIL");
        let fail_law_p = dir.join("CUST_FAIL.jsonl");
        std::fs::write(&fail_law_p, b"stale-bytes").unwrap();
        std::fs::create_dir_all(&fail_marker).unwrap();

        let (w_fail, st_fail) = worker_staged_with_ctx(&fail_law, &env, Some(&ctx));
        assert!(
            w_fail
                .err
                .as_deref()
                .is_some_and(|e| e.contains("unbound marker write failed")),
            "expected marker failure, got: {:?}",
            w_fail.err
        );
        assert!(st_fail.is_none());
        assert!(
            !fail_law_p.exists(),
            "T3 마커 기록 실패 시 옛 산출물이 남으면 안 됨"
        );
        let events_fail = CONFIRM_EVENT_LOG.lock().unwrap().remove(&dir).unwrap();
        assert!(
            events_fail
                .iter()
                .all(|ev| matches!(ev, ConfirmOrderEvent::MarkerTempSynced { .. })),
            "T3 마커 게시 실패 뒤 법령 파일 쓰기/동기화/게시가 일어나면 안 됨: {events_fail:#?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// INV-10 (`#81` validNB, fsync 호출 민감도): 실제 동기화가 모두 거치는
    /// [`durable_sync_all`] 경계에 failpoint 를 걸면 어느 경로든 게시가 막혀야 한다.
    /// - S1: 배치 확정(`commit_staged` -> `sync_file`) 파일 sync 실패 시 최종 이름 없음
    /// - S2: 커스텀 용어표 마커 디렉터리 sync(`sync_dir_entry_durable`) 실패 시 법령 파일 생성·게시 없음
    /// - S3: 마커 임시 파일 sync(`atomic_write_bytes`) 실패 시 마커·법령 모두 없음
    /// - S4: 즉시 확정 법령 파일 sync 실패 시 최종 이름 없음
    /// 각 경로는 failpoint 해제 후 재시도가 성공하고 실제 sync 호출 수가 늘어야 한다.
    /// 동기화 호출 자체를 빼먹는 뮤턴트(예: `sync_file` no-op, 디렉터리 sync 성공 대체)는
    /// failpoint 가 발동하지 않아 게시가 진행되므로 이 테스트가 실패한다.
    #[cfg(unix)]
    #[test]
    fn inv10_sync_failpoint_blocks_publish_and_counts_actual_sync_calls() {
        let count = |dir: &Path, kind: DurableSyncKind| {
            SYNC_CALL_COUNTS
                .lock()
                .unwrap()
                .get(&(dir.to_path_buf(), kind))
                .copied()
                .unwrap_or(0)
        };
        let inject = |dir: &Path, kind: DurableSyncKind| {
            FORCE_SYNC_FAIL
                .lock()
                .unwrap()
                .insert((dir.to_path_buf(), kind));
        };
        let clear = |dir: &Path, kind: DurableSyncKind| {
            FORCE_SYNC_FAIL
                .lock()
                .unwrap()
                .remove(&(dir.to_path_buf(), kind));
        };
        let custom_kb =
            r#"{"version":1,"nouns":[],"substitutions":[{"find":"나누거나","to":"양도"}]}"#;
        let custom_tbl = ksem_front::kterm::TermTable::from_json(custom_kb).unwrap();
        let body = "제1조(목적) 시장은 자본의 나누거나 또는 합병 계획을 수립하여야 한다.";

        // S1) 배치 확정 파일 sync 실패 -> publish 금지, 해제 후 재시도 성공 + 실제 sync 호출 증가
        let dir = staged_dir("sync-failpoint-staged");
        let env = staged_env(&dir);
        let law = staged_law("SYNC01", body);
        let (mut w, st) = worker_staged(&law, &env);
        assert!(w.err.is_none() && st.is_some());
        inject(&dir, DurableSyncKind::File);
        commit_staged(vec![(&mut w, st.unwrap())]);
        clear(&dir, DurableSyncKind::File);
        assert!(
            w.err.is_some(),
            "S1: sync 실패 시 staged publish 가 막혀야 함"
        );
        assert!(!dir.join("SYNC01.jsonl").exists());
        assert!(tmp_names(&dir).is_empty());
        let before = count(&dir, DurableSyncKind::File);
        let (mut w2, st2) = worker_staged(&law, &env);
        assert!(w2.err.is_none() && st2.is_some());
        commit_staged(vec![(&mut w2, st2.unwrap())]);
        assert!(w2.err.is_none() && dir.join("SYNC01.jsonl").exists());
        assert!(
            count(&dir, DurableSyncKind::File) > before,
            "S1: 실제 파일 sync 호출이 기록되어야 함"
        );

        // S2) 마커 디렉터리 sync 실패 -> 법령 임시 파일 생성·게시 자체가 없어야 함
        let dir2 = staged_dir("sync-failpoint-dir");
        CONFIRM_EVENT_LOG
            .lock()
            .unwrap()
            .insert(dir2.clone(), Vec::new());
        let env2 = staged_env(&dir2);
        let ctx2 = SemExecCtx {
            version: env2.version,
            term_table: Some(&custom_tbl),
            delta_filter: None,
            code_delta: None,
            unit_cas: None,
            stats: None,
        };
        let law2 = staged_law("SYNC02", body);
        inject(&dir2, DurableSyncKind::Dir);
        let (w3, st3) = worker_staged_with_ctx(&law2, &env2, Some(&ctx2));
        clear(&dir2, DurableSyncKind::Dir);
        assert!(
            w3.err
                .as_deref()
                .is_some_and(|e| e.contains("unbound marker dir sync failed")),
            "S2: 디렉터리 sync 실패가 오류로 드러나야 함: {:?}",
            w3.err
        );
        assert!(st3.is_none() && !dir2.join("SYNC02.jsonl").exists());
        assert!(unbound_table_marker_path(&dir2, "SYNC02").exists());
        let events = std::mem::take(CONFIRM_EVENT_LOG.lock().unwrap().get_mut(&dir2).unwrap());
        assert!(
            !events.iter().any(|ev| matches!(
                ev,
                ConfirmOrderEvent::LawTempCreated { .. }
                    | ConfirmOrderEvent::LawImmediateSynced { .. }
                    | ConfirmOrderEvent::LawImmediatePublished { .. }
            )),
            "S2: 디렉터리 sync 실패 뒤 법령 파일 생성·동기화·게시가 없어야 함: {events:#?}"
        );
        let (before_file, before_dir) = (
            count(&dir2, DurableSyncKind::File),
            count(&dir2, DurableSyncKind::Dir),
        );
        let (w4, st4) = worker_staged_with_ctx(&law2, &env2, Some(&ctx2));
        assert!(w4.err.is_none() && st4.is_none());
        assert!(dir2.join("SYNC02.jsonl").exists());
        assert!(
            count(&dir2, DurableSyncKind::Dir) > before_dir,
            "S2: 실제 디렉터리 sync 호출이 기록되어야 함"
        );
        assert!(
            count(&dir2, DurableSyncKind::File) >= before_file + 2,
            "S2: 마커 임시 파일과 법령 파일 sync 가 모두 기록되어야 함"
        );
        CONFIRM_EVENT_LOG.lock().unwrap().remove(&dir2);

        // S3) 마커 임시 파일 sync 실패 -> 마커도 법령도 게시되지 않음
        let dir3 = staged_dir("sync-failpoint-marker");
        let env3 = staged_env(&dir3);
        let ctx3 = SemExecCtx {
            version: env3.version,
            term_table: Some(&custom_tbl),
            delta_filter: None,
            code_delta: None,
            unit_cas: None,
            stats: None,
        };
        let law3 = staged_law("SYNC03", body);
        inject(&dir3, DurableSyncKind::File);
        let (w5, st5) = worker_staged_with_ctx(&law3, &env3, Some(&ctx3));
        clear(&dir3, DurableSyncKind::File);
        assert!(
            w5.err
                .as_deref()
                .is_some_and(|e| e.contains("unbound marker write failed")),
            "S3: 마커 파일 sync 실패가 오류로 드러나야 함: {:?}",
            w5.err
        );
        assert!(st5.is_none());
        assert!(!unbound_table_marker_path(&dir3, "SYNC03").exists());
        assert!(!dir3.join("SYNC03.jsonl").exists());
        let (w6, _) = worker_staged_with_ctx(&law3, &env3, Some(&ctx3));
        assert!(w6.err.is_none() && dir3.join("SYNC03.jsonl").exists());

        // S4) 즉시 확정 법령 파일 sync 실패 -> 최종 이름 없음, 해제 후 성공
        let dir4 = staged_dir("sync-failpoint-immediate");
        let env4 = staged_env(&dir4);
        let law4 = staged_law("SYNC04", body);
        inject(&dir4, DurableSyncKind::File);
        let w7 = worker(&law4, &env4);
        clear(&dir4, DurableSyncKind::File);
        assert!(
            w7.err.is_some(),
            "S4: sync 실패 시 즉시 publish 가 막혀야 함"
        );
        assert!(!dir4.join("SYNC04.jsonl").exists());
        let before4 = count(&dir4, DurableSyncKind::File);
        let w8 = worker(&law4, &env4);
        assert!(w8.err.is_none() && dir4.join("SYNC04.jsonl").exists());
        assert!(count(&dir4, DurableSyncKind::File) > before4);

        for d in [dir, dir2, dir3, dir4] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// INV-10 (`#81` validNB, silent fail-closed 가시성): `flock` 미지원/오류로
    /// stale 임시 파일을 지우지 못하면 그 건수가 [`StaleTmpSweep::flock_fail_closed`] 로
    /// 호출자에게 전파되어야 하고, `flock` 이 회복되면 같은 파일이 수거되어야 한다.
    #[cfg(unix)]
    #[test]
    fn inv10_stale_tmp_sweep_flock_fail_closed_is_counted_and_recovers() {
        let dir = staged_dir("sweep-flock-visibility");
        let orphan = dir.join("VIS01.jsonl.tmp-999994-0");
        std::fs::write(&orphan, b"orphan").unwrap();

        FORCE_FLOCK_FAIL_DIRS.lock().unwrap().insert(dir.clone());
        let blocked = sweep_stale_tmp(&dir, std::time::Duration::ZERO);
        FORCE_FLOCK_FAIL_DIRS.lock().unwrap().remove(&dir);
        assert_eq!(
            blocked,
            StaleTmpSweep {
                removed: 0,
                flock_fail_closed: 1
            },
            "flock fail-closed 보존 건수가 드러나야 함"
        );
        assert!(orphan.exists());

        let recovered = sweep_stale_tmp(&dir, std::time::Duration::ZERO);
        assert_eq!(
            recovered,
            StaleTmpSweep {
                removed: 1,
                flock_fail_closed: 0
            }
        );
        assert!(!orphan.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// INV-10 (`#81` blk1 / Glimmer validNB-1): 일회성 `ENOLCK` 뒤에도 잠금을 잡지 못한 리스가
    /// 보호를 과장(`protects=true`)해서는 안 되며, 임시 파일 FD·flock 폴백이 25h 지난 활성 작성자를 지켜야 한다.
    #[cfg(target_os = "linux")]
    #[test]
    fn inv10_enolck_child_helper() {
        let Ok(dir) = std::env::var("KLAW_SEM_ENOLCK_CHILD_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let env = staged_env(&dir);
        let law = staged_law("ENOLCK01", "제1조(목적) 시장은 계획을 수립하여야 한다.");
        FORCE_FLOCK_ENOLCK_ONCE_DIRS
            .lock()
            .unwrap()
            .insert(dir.clone());
        let (w, st) = worker_staged(&law, &env);
        assert!(
            w.err.is_none() && st.is_some(),
            "writer staging failed: {:?}",
            w.err
        );
        let mut st = st.unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&st.tmp)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        assert!(
            st.file.is_some(),
            "lease failure must retain the temp FD fallback"
        );
        if std::env::var_os("KLAW_SEM_ENOLCK_MUTATE_OLD_FD_DROP").is_some() {
            drop(st.file.take());
        }
        println!("READY {}", st.tmp.display());
        std::io::stdout().flush().unwrap();
        let mut release = String::new();
        std::io::stdin().read_line(&mut release).unwrap();
        if release.trim() == "ASSERT" {
            assert!(
                st.tmp.exists(),
                "INV-10 one-shot ENOLCK invariant: live writer temp was removed"
            );
        }
        drop(st);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn inv10_one_shot_enolck_recovery_preserves_live_staged_temp() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::process::{Command, Stdio};

        let run_child = |dir: &Path, mutate_old_fd_drop: bool| {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .arg("enolck_child_helper")
                .arg("--nocapture")
                .env("KLAW_SEM_ENOLCK_CHILD_DIR", dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if mutate_old_fd_drop {
                command.env("KLAW_SEM_ENOLCK_MUTATE_OLD_FD_DROP", "1");
            }
            let mut child = command.spawn().expect("spawn one-shot ENOLCK writer child");
            let mut child_out = BufReader::new(child.stdout.take().unwrap());
            let mut ready = String::new();
            loop {
                let mut line = String::new();
                if child_out.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                if let Some(start) = line.find("READY ") {
                    ready = line[start..].to_string();
                    break;
                }
            }
            assert!(
                ready.starts_with("READY "),
                "writer child did not stage a temp: {ready:?}"
            );
            let tmp = PathBuf::from(ready.trim_start_matches("READY ").trim());
            let sweep = sweep_stale_tmp(dir, std::time::Duration::from_secs(24 * 3600));
            let kept_while_writer_alive = tmp.exists();
            writeln!(child.stdin.take().unwrap(), "ASSERT").unwrap();
            let status = child.wait().unwrap();
            let mut stderr = String::new();
            child
                .stderr
                .take()
                .unwrap()
                .read_to_string(&mut stderr)
                .unwrap();
            (sweep, kept_while_writer_alive, status, stderr)
        };

        let dir = staged_dir("sweep-one-shot-enolck");
        let (sweep, kept_while_writer_alive, status, _) = run_child(&dir, false);
        assert!(status.success(), "fixed writer child exited with {status}");
        assert_eq!(
            sweep,
            StaleTmpSweep {
                removed: 0,
                flock_fail_closed: 0
            },
            "one-shot ENOLCK recovery must preserve the active writer temp"
        );
        assert!(kept_while_writer_alive);
        let _ = std::fs::remove_dir_all(&dir);

        let mutant_dir = staged_dir("sweep-one-shot-enolck-mutant");
        let (mutant_sweep, mutant_kept, mutant_status, mutant_stderr) =
            run_child(&mutant_dir, true);
        assert_eq!(
            mutant_sweep.removed, 1,
            "old FD-drop mutation must expose deletion"
        );
        assert!(
            !mutant_kept,
            "old FD-drop mutation should delete the aged live temp"
        );
        assert!(
            !mutant_status.success(),
            "one-shot ENOLCK mutation survived the invariant"
        );
        assert!(
            mutant_stderr.contains("live writer temp was removed"),
            "mutant failed for an unexpected reason: {mutant_stderr}"
        );
        let _ = std::fs::remove_dir_all(&mutant_dir);
    }

    /// INV-10 (`#81` Glimmer validNB-2): `NotFound` 가 아닌 리스 메타데이터·열기 오류는 모두 fail-closed 로 보존·집계한다.
    #[cfg(unix)]
    #[test]
    fn inv10_lease_inspection_errors_fail_closed_and_are_counted() {
        for (label, inject_metadata_error) in [("metadata", true), ("open", false)] {
            let dir = staged_dir(&format!("sweep-lease-{label}-error"));
            let pid = "2147483647";
            let orphan = dir.join(format!("LEASE_{label}.jsonl.tmp-{pid}-0"));
            let lease = dir.join(format!("_sem_writer_{pid}.lock"));
            std::fs::write(&orphan, b"orphan").unwrap();
            std::fs::write(&lease, b"").unwrap();
            let injected = if inject_metadata_error {
                &FORCE_LEASE_METADATA_ERROR_DIRS
            } else {
                &FORCE_LEASE_OPEN_ERROR_DIRS
            };
            injected.lock().unwrap().insert(dir.clone());
            let blocked = sweep_stale_tmp(&dir, std::time::Duration::ZERO);
            injected.lock().unwrap().remove(&dir);
            assert_eq!(
                blocked,
                StaleTmpSweep {
                    removed: 0,
                    flock_fail_closed: 1
                },
                "{label} errors must be visible as fail-closed"
            );
            assert!(orphan.exists(), "{label} error must not delete the orphan");
            let recovered = sweep_stale_tmp(&dir, std::time::Duration::ZERO);
            assert_eq!(
                recovered.removed, 1,
                "{label} recovery should reap the orphan"
            );
            assert!(!orphan.exists());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// INV-10 (`#81` validNB1): `writer_lease_lock_state` 의 실제 오류 분기 4곳
    /// (`symlink_metadata` Err · `open` Err · `f.metadata()` Err · `try_flock` Err)이 모두
    /// `FlockError` 로 fail-closed 해야 한다. 주입 훅은 실제 시스템 호출을 수행한 뒤 결과만 오류로
    /// 바꿔치기해 각 오류 처리 분기를 그대로 거치고, 메타데이터·열기 오류는 실제 OS 오류로도 음성 대조한다.
    #[cfg(unix)]
    #[test]
    fn inv10_writer_lease_lock_state_error_branches_fail_closed() {
        use std::os::unix::fs::PermissionsExt;
        let pid = "2147483647";

        // 1) symlink_metadata 실제 OS 오류(ENOTDIR): 리스 경로의 부모가 디렉터리가 아니다.
        let base = staged_dir("lease-state-meta-enotdir");
        let not_dir = base.join("not_a_dir");
        std::fs::write(&not_dir, b"x").unwrap();
        assert_eq!(
            writer_lease_lock_state(&not_dir, pid),
            LeaseLockState::FlockError,
            "symlink_metadata 비-NotFound 오류는 fail-closed 여야 함"
        );

        let dir = staged_dir("lease-state-error-branches");
        let lease = dir.join(format!("_sem_writer_{pid}.lock"));
        std::fs::write(&lease, b"").unwrap();

        // 2a) 실제 open 권한 오류(EACCES). root 로 실행하면 DAC 를 우회하므로 프로브가 거부한 경우에만 단언한다.
        std::fs::set_permissions(&lease, std::fs::Permissions::from_mode(0o000)).unwrap();
        let denied_probe = std::fs::OpenOptions::new().read(true).open(&lease).is_err();
        let state_eacces = writer_lease_lock_state(&dir, pid);
        std::fs::set_permissions(&lease, std::fs::Permissions::from_mode(0o600)).unwrap();
        if denied_probe {
            assert_eq!(
                state_eacces,
                LeaseLockState::FlockError,
                "open 권한 오류는 fail-closed 여야 함"
            );
        }

        // 1b) metadata 오류 처리 분기
        FORCE_LEASE_METADATA_ERROR_DIRS
            .lock()
            .unwrap()
            .insert(dir.clone());
        let state_meta = writer_lease_lock_state(&dir, pid);
        FORCE_LEASE_METADATA_ERROR_DIRS.lock().unwrap().remove(&dir);
        assert_eq!(
            state_meta,
            LeaseLockState::FlockError,
            "metadata 오류 처리 분기를 Unlocked 로 바꾸는 변이 탐지"
        );

        // 2b) open 오류 처리 분기
        FORCE_LEASE_OPEN_ERROR_DIRS
            .lock()
            .unwrap()
            .insert(dir.clone());
        let state_open = writer_lease_lock_state(&dir, pid);
        FORCE_LEASE_OPEN_ERROR_DIRS.lock().unwrap().remove(&dir);
        assert_eq!(
            state_open,
            LeaseLockState::FlockError,
            "open 오류 처리 분기를 Unlocked 로 바꾸는 변이 탐지"
        );

        // 3) f.metadata() 오류 처리 분기
        FORCE_LEASE_FMETA_ERROR_DIRS
            .lock()
            .unwrap()
            .insert(dir.clone());
        let state_fmeta = writer_lease_lock_state(&dir, pid);
        FORCE_LEASE_FMETA_ERROR_DIRS.lock().unwrap().remove(&dir);
        assert_eq!(
            state_fmeta,
            LeaseLockState::FlockError,
            "f.metadata 오류 처리 분기를 Unlocked 로 바꾸는 변이 탐지"
        );

        // 4) try_flock 오류 처리 분기
        FORCE_FLOCK_FAIL_DIRS.lock().unwrap().insert(dir.clone());
        let state_flock = writer_lease_lock_state(&dir, pid);
        FORCE_FLOCK_FAIL_DIRS.lock().unwrap().remove(&dir);
        assert_eq!(
            state_flock,
            LeaseLockState::FlockError,
            "try_flock 오류 처리 분기를 Unlocked 로 바꾸는 변이 탐지"
        );

        // 정상 대조: 리스 파일이 없거나 잠금이 풀린 정규 파일은 Unlocked 다.
        assert_eq!(
            writer_lease_lock_state(&dir, "2999999"),
            LeaseLockState::Unlocked
        );
        assert_eq!(writer_lease_lock_state(&dir, pid), LeaseLockState::Unlocked);

        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// INV-10 (`#81` validNB2): FIFO 리스 잠금 파일은 작성자 잠금으로 채택하지 않고(보호 실패로 폴백),
    /// 수거자는 비정규 리스 경로를 fail-closed 로 보존해 살아 있는 작성자의 임시 파일을 지우지 않는다.
    #[cfg(unix)]
    #[test]
    fn inv10_fifo_writer_lease_is_rejected_and_fails_closed_in_sweep() {
        // (1) 작성자: FIFO 리스 경로 거부와 임시 파일 FD flock 폴백
        let dir = staged_dir("fifo-lease-writer");
        let fifo_lease = dir.join(format!("_sem_writer_{}.lock", std::process::id()));
        let mk = std::process::Command::new("mkfifo")
            .arg(&fifo_lease)
            .status();
        assert!(mk.map(|s| s.success()).unwrap_or(false), "mkfifo 실패");
        let lease = SemWriterLease::acquire(&dir);
        assert!(
            !lease.protects,
            "FIFO 리스는 작성자 잠금으로 채택되면 안 됨"
        );
        assert!(lease.file.is_none());
        let law = staged_law("FIFO01", "제1조(목적) 시장은 계획을 수립하여야 한다.");
        let env = staged_env(&dir);
        let (w, st) = worker_staged(&law, &env);
        assert!(w.err.is_none(), "staging failed: {:?}", w.err);
        let st = st.expect("staged temp");
        assert!(
            st.file.is_some(),
            "리스 보호 실패 시 임시 파일 FD flock 폴백이 유지돼야 함"
        );
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&st.tmp)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        let kept = sweep_stale_tmp(&dir, std::time::Duration::from_secs(24 * 3600));
        assert_eq!(
            kept.removed, 0,
            "FIFO 리스 아래 살아 있는 작성자 임시 파일을 지우면 안 됨"
        );
        assert!(st.tmp.exists());
        drop(st);
        drop(lease);
        let _ = std::fs::remove_dir_all(&dir);

        // (2) 수거자: 비정규(FIFO) 리스 경로는 FlockError 로 fail-closed 보존
        let dir2 = staged_dir("fifo-lease-reader");
        let fake_pid = "2147483000";
        let fifo2 = dir2.join(format!("_sem_writer_{fake_pid}.lock"));
        let mk = std::process::Command::new("mkfifo").arg(&fifo2).status();
        assert!(mk.map(|s| s.success()).unwrap_or(false), "mkfifo 실패");
        let orphan = dir2.join(format!("FIFO02.jsonl.tmp-{fake_pid}-0"));
        std::fs::write(&orphan, b"orphan").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&orphan)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        assert_eq!(
            writer_lease_lock_state(&dir2, fake_pid),
            LeaseLockState::FlockError,
            "비정규 리스 경로는 fail-closed 로 판정해야 함"
        );
        let blocked = sweep_stale_tmp(&dir2, std::time::Duration::from_secs(24 * 3600));
        assert_eq!(
            blocked,
            StaleTmpSweep {
                removed: 0,
                flock_fail_closed: 1
            },
            "FIFO 리스는 fail-closed 보존으로 집계돼야 함"
        );
        assert!(
            orphan.exists(),
            "FIFO 리스가 있는 PID 의 임시 파일을 지우면 안 됨"
        );
        let _ = std::fs::remove_file(&fifo2);
        let recovered = sweep_stale_tmp(&dir2, std::time::Duration::from_secs(24 * 3600));
        assert_eq!(
            recovered.removed, 1,
            "리스 경로가 정리된 뒤에는 회수돼야 함"
        );
        assert!(!orphan.exists());
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// INV-10 (`#81` validNB1): `SemWriterLease::lock` 의 두 신규 가드가 회귀 시험으로 막혀야 한다.
    /// - (a) 조회와 열기 사이 리스 경로가 FIFO 로 바뀐 경우: 열린 FD 재확인(`fmeta.is_file()`)이
    ///   없으면 `flock` 이 FIFO 에서도 성공해 `protects=true` 로 잘못 채택된다.
    /// - (b) `symlink_metadata` 비-NotFound 오류: `open` 으로 진행하면 정규 파일을 잡아
    ///   `protects=true` 가 되므로, 오류 가지는 `(None, false)` 로 실패해야 한다.
    /// 두 경우 모두 `protects=false`·임시 파일 FD `flock` 폴백과 25h 임시 파일 보존을 음성 대조로 단언한다.
    #[cfg(unix)]
    #[test]
    fn inv10_writer_lease_lock_toctou_and_metadata_error_fail_closed() {
        let assert_temp_fd_fallback = |dir: &Path, law_id: &str| {
            let law = staged_law(law_id, "제1조(목적) 시장은 계획을 수립하여야 한다.");
            let env = staged_env(dir);
            let (w, st) = worker_staged(&law, &env);
            assert!(w.err.is_none(), "staging failed: {:?}", w.err);
            let st = st.expect("staged temp");
            assert!(
                st.file.is_some(),
                "리스 보호 실패 시 임시 파일 FD flock 폴백이 유지돼야 함"
            );
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
            std::fs::OpenOptions::new()
                .write(true)
                .open(&st.tmp)
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(old))
                .unwrap();
            let kept = sweep_stale_tmp(dir, std::time::Duration::from_secs(24 * 3600));
            assert_eq!(
                kept.removed, 0,
                "리스 보호 실패 시 임시 파일 FD flock 폴백이 25h 임시 파일을 지켜야 함"
            );
            assert!(st.tmp.exists());
            drop(st);
        };

        // (a) 조회와 열기 사이 경로가 FIFO 로 바뀐 TOCTOU 창
        let dir = staged_dir("lease-toctou-post-open");
        let lock_path = dir.join(format!("_sem_writer_{}.lock", std::process::id()));
        std::fs::write(&lock_path, b"").unwrap();
        let fifo_src = dir.join("swap-before-open.fifo");
        let mk = std::process::Command::new("mkfifo").arg(&fifo_src).status();
        assert!(mk.map(|s| s.success()).unwrap_or(false), "mkfifo 실패");
        SWAP_WRITER_LEASE_TO_FIFO_BEFORE_OPEN
            .lock()
            .unwrap()
            .insert(dir.clone(), fifo_src);
        let lease = SemWriterLease::acquire(&dir);
        SWAP_WRITER_LEASE_TO_FIFO_BEFORE_OPEN
            .lock()
            .unwrap()
            .remove(&dir);
        assert!(
            !lease.protects,
            "열기 뒤 비정규 FD(FIFO)로 바뀐 리스를 작성자 잠금으로 채택하면 안 됨"
        );
        assert!(lease.file.is_none());
        assert_temp_fd_fallback(&dir, "TOCTOU01");
        drop(lease);
        let _ = std::fs::remove_dir_all(&dir);

        // (b) symlink_metadata 비-NotFound 오류 가지 — 실제 정규 리스 파일이 있어도 open 으로 진행하면 안 됨
        let dir2 = staged_dir("lease-meta-error-branch");
        let lock2 = dir2.join(format!("_sem_writer_{}.lock", std::process::id()));
        std::fs::write(&lock2, b"").unwrap();
        FORCE_WRITER_LEASE_METADATA_ERROR_DIRS
            .lock()
            .unwrap()
            .insert(dir2.clone());
        let lease2 = SemWriterLease::acquire(&dir2);
        FORCE_WRITER_LEASE_METADATA_ERROR_DIRS
            .lock()
            .unwrap()
            .remove(&dir2);
        assert!(
            !lease2.protects,
            "비-NotFound 메타데이터 오류에서 open 으로 진행해 리스를 채택하면 안 됨"
        );
        assert!(lease2.file.is_none());
        assert_temp_fd_fallback(&dir2, "METAERR01");
        drop(lease2);
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// INV-10 (`#81` validNB4): 미확정 디렉터리 마커 경로에 사전 심링크가 있어도
    /// 디렉터리 fsync 실패 경로가 심링크 대상을 덮어쓰지 않고 마커를 정규 파일로 기록해야 한다.
    #[cfg(unix)]
    #[test]
    fn inv10_unsynced_dir_marker_write_does_not_follow_symlink() {
        let dir = staged_dir("unsynced-marker-symlink");
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, b"victim").unwrap();
        let marker = unsynced_dir_marker_path(&dir, "SYM01");
        let law = staged_law("SYM01", "제1조(목적) 시장은 계획을 수립하여야 한다.");
        let env = staged_env(&dir);
        let (mut w, st) = worker_staged(&law, &env);
        assert!(w.err.is_none() && st.is_some());
        // 스테이징 뒤(확정 직전) 마커 경로에 victim 을 가리키는 심링크를 미리 놓는다.
        std::os::unix::fs::symlink(&victim, &marker).unwrap();
        FORCE_SYNC_FAIL
            .lock()
            .unwrap()
            .insert((dir.clone(), DurableSyncKind::Dir));
        commit_staged(vec![(&mut w, st.unwrap())]);
        FORCE_SYNC_FAIL
            .lock()
            .unwrap()
            .remove(&(dir.clone(), DurableSyncKind::Dir));
        assert!(w
            .err
            .as_deref()
            .is_some_and(|e| e.contains("directory sync")));
        assert_eq!(
            std::fs::read(&victim).unwrap(),
            b"victim",
            "사전 심링크가 가리키는 대상을 덮어쓰면 안 됨"
        );
        let mm = std::fs::symlink_metadata(&marker).unwrap();
        assert!(
            mm.is_file(),
            "마커는 정규 파일이어야 함: {:?}",
            mm.file_type()
        );
        assert!(dir.join("SYM01.jsonl").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// INV-10 (`#81` blk2 / validNB2): 배치 확정과 즉시 게시 모두 `rename` 뒤 부모 디렉터리를 동기화하며,
    /// 디렉터리 동기화가 실패하면 수동 파일 삭제 없이도 증분 재시도가 `Exact` 캐시 히트로 건너뛰지 않고
    /// 실제로 재게시·디렉터리 `fsync` 를 수행한 뒤에만 정상 캐시 히트로 전환되어야 한다.
    #[cfg(unix)]
    #[test]
    fn inv10_post_rename_dir_sync_is_required_for_immediate_and_staged_publish() {
        let inject = |dir: &Path| {
            FORCE_SYNC_FAIL
                .lock()
                .unwrap()
                .insert((dir.to_path_buf(), DurableSyncKind::Dir));
        };
        let clear = |dir: &Path| {
            FORCE_SYNC_FAIL
                .lock()
                .unwrap()
                .remove(&(dir.to_path_buf(), DurableSyncKind::Dir));
        };
        let count_dir_syncs = |dir: &Path| {
            SYNC_CALL_COUNTS
                .lock()
                .unwrap()
                .get(&(dir.to_path_buf(), DurableSyncKind::Dir))
                .copied()
                .unwrap_or(0)
        };
        let law = staged_law("DIRSYNC01", "제1조(목적) 시장은 계획을 수립하여야 한다.");

        // 1) 배치 경로: rename 뒤 dir-sync 실패 -> 마커 기록 -> 장애 지속 중 재시도도 fail-closed ->
        //    장애 해제 뒤 수동 unlink 없는 증분 재시도가 재게시+dir-sync 수행 -> 이후 증분 실행은 캐시 히트
        let staged_dir_path = staged_dir("post-rename-dir-sync-staged");
        let env_staged = staged_env(&staged_dir_path);
        let (mut staged_out, staged) = worker_staged(&law, &env_staged);
        assert!(staged_out.err.is_none() && staged.is_some());
        inject(&staged_dir_path);
        commit_staged(vec![(&mut staged_out, staged.unwrap())]);
        assert!(staged_out
            .err
            .as_deref()
            .is_some_and(|e| e.contains("directory sync")));
        assert!(staged_dir_path.join("DIRSYNC01.jsonl").exists());
        assert!(has_unsynced_dir_marker(&staged_dir_path, "DIRSYNC01"));

        // 장애가 남아 있는 동안 증분 재시도도 조용히 캐시 히트되면 안 된다.
        let (mut still_bad_out, still_bad_staged) = worker_staged(&law, &env_staged);
        assert!(
            still_bad_staged.is_some(),
            "미확정 디렉터리 마커가 있으면 증분 재시도가 캐시 히트로 건너뛰면 안 됨"
        );
        commit_staged(vec![(&mut still_bad_out, still_bad_staged.unwrap())]);
        assert!(still_bad_out
            .err
            .as_deref()
            .is_some_and(|e| e.contains("directory sync")));
        assert!(has_unsynced_dir_marker(&staged_dir_path, "DIRSYNC01"));

        clear(&staged_dir_path);
        let before_staged_retry = count_dir_syncs(&staged_dir_path);
        let (mut staged_retry_out, staged_retry) = worker_staged(&law, &env_staged);
        assert!(
            staged_retry.is_some(),
            "수동 삭제 없는 증분 재시도가 재스테이징해야 함"
        );
        commit_staged(vec![(&mut staged_retry_out, staged_retry.unwrap())]);
        assert!(staged_retry_out.err.is_none());
        assert!(count_dir_syncs(&staged_dir_path) > before_staged_retry);
        assert!(!has_unsynced_dir_marker(&staged_dir_path, "DIRSYNC01"));

        // 확정 완료 뒤 다음 증분 실행은 정상적으로 Exact 캐시 히트되어야 한다.
        let (cached_after_staged, restaged_after) = worker_staged(&law, &env_staged);
        assert!(
            cached_after_staged.err.is_none()
                && cached_after_staged.cached
                && restaged_after.is_none()
        );

        // 2) 즉시 게시 경로: 동일한 fail-closed 및 수동 unlink 없는 증분 복구 검증
        let immediate_dir_path = staged_dir("post-rename-dir-sync-immediate");
        let immediate_env = staged_env(&immediate_dir_path);
        inject(&immediate_dir_path);
        let failed = worker(&law, &immediate_env);
        assert!(failed
            .err
            .as_deref()
            .is_some_and(|e| e.contains("directory sync")));
        assert!(immediate_dir_path.join("DIRSYNC01.jsonl").exists());
        assert!(has_unsynced_dir_marker(&immediate_dir_path, "DIRSYNC01"));

        let still_failed = worker(&law, &immediate_env);
        assert!(still_failed
            .err
            .as_deref()
            .is_some_and(|e| e.contains("directory sync")));

        clear(&immediate_dir_path);
        let before_immediate_retry = count_dir_syncs(&immediate_dir_path);
        let recovered = worker(&law, &immediate_env);
        assert!(recovered.err.is_none() && !recovered.cached);
        assert!(count_dir_syncs(&immediate_dir_path) > before_immediate_retry);
        assert!(!has_unsynced_dir_marker(&immediate_dir_path, "DIRSYNC01"));

        let cached_after_imm = worker(&law, &immediate_env);
        assert!(cached_after_imm.err.is_none() && cached_after_imm.cached);

        let _ = std::fs::remove_dir_all(&staged_dir_path);
        let _ = std::fs::remove_dir_all(&immediate_dir_path);
    }

    /// INV-10 (`#81` validNB1): [`durable_sync_all`] 내부의 실제 `file.sync_all()` 커널 호출을 제거하는
    /// 뮤턴트를 탐지한다. 정규 파일은 `Ok(())` 및 카운트 증가, `fsync` 가 불가능한 Unix 익명 파이프 FD는
    /// 커널 `EINVAL` 오류를 그대로 반환해야 한다(`file.sync_all()` 생략 시 `Ok(())` 가 되어 실패).
    #[cfg(unix)]
    #[test]
    fn inv10_durable_sync_all_invokes_real_kernel_fsync() {
        use std::os::raw::c_int;
        use std::os::unix::io::FromRawFd;
        extern "C" {
            fn pipe(fds: *mut c_int) -> c_int;
            fn close(fd: c_int) -> c_int;
        }

        let dir = staged_dir("real-kernel-fsync-probe");
        let reg_path = dir.join("reg.bin");
        let reg_file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&reg_path)
            .unwrap();
        let before = SYNC_CALL_COUNTS
            .lock()
            .unwrap()
            .get(&(dir.clone(), DurableSyncKind::File))
            .copied()
            .unwrap_or(0);
        durable_sync_all(&reg_file, &dir, DurableSyncKind::File)
            .expect("정규 파일 fsync 는 성공해야 함");
        let after_ok = SYNC_CALL_COUNTS
            .lock()
            .unwrap()
            .get(&(dir.clone(), DurableSyncKind::File))
            .copied()
            .unwrap_or(0);
        assert_eq!(after_ok, before + 1);

        let mut fds = [-1 as c_int; 2];
        // SAFETY: 2원소 `c_int` 배열 포인터로 커널 파이프 쌍을 생성하고 읽기 끝만 `File` 소유권으로 감싼다.
        let rc = unsafe { pipe(fds.as_mut_ptr()) };
        assert_eq!(rc, 0, "pipe() failed");
        unsafe {
            let _ = close(fds[1]);
        }
        let pipe_file = unsafe { std::fs::File::from_raw_fd(fds[0]) };
        let err = durable_sync_all(&pipe_file, &dir, DurableSyncKind::File)
            .expect_err("파이프 FD에 대한 실제 커널 fsync 는 EINVAL 로 실패해야 함");
        assert_eq!(
            err.raw_os_error(),
            Some(22),
            "expected EINVAL(22), got {err:?}"
        );
        let after_err = SYNC_CALL_COUNTS
            .lock()
            .unwrap()
            .get(&(dir.clone(), DurableSyncKind::File))
            .copied()
            .unwrap_or(0);
        assert_eq!(
            after_err, after_ok,
            "실패한 fsync 는 성공 횟수에 집계되면 안 됨"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage0_repro_rec_cache_hit_missing_sem_file_must_not_omit_manifest_entry() {
        let dir = std::env::temp_dir().join(format!("klaw-sem-stage0-rec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sem_dir = dir.join("sem");
        let rec_dir = dir.join("rec");
        std::fs::create_dir_all(&sem_dir).unwrap();
        std::fs::create_dir_all(&rec_dir).unwrap();

        let law = json!({
            "id": "M001",
            "sha256": "sha_m001",
            "name": "매니페스트검증법",
            "kind": "법률",
            "articles": [
                {
                    "code": 1000,
                    "text": "제1조(목적) 시장은 계획을 수립하여야 한다.",
                    "paras": []
                }
            ]
        });
        let rec_ver = klaw_rec::recpkl::P::Int(1);
        let mut todo_all = HashSet::new();
        todo_all.insert("M001".to_string());
        let env_fresh = Env {
            sem_dir: &sem_dir,
            version: "test-v1",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: Some(RecOut {
                dir: &rec_dir,
                ver: &rec_ver,
                todo: &todo_all,
            }),
            compute_penalty: false,
        };
        let w1 = worker(&law, &env_fresh);
        assert!(w1.err.is_none());
        assert!(w1.sem_meta.is_some());

        // sem/M001.jsonl 이 삭제된 뒤 rec 캐시 히트만 일어날 때 sem_meta=None 인 채 성공 종료(err=None)하면 안 됨
        std::fs::remove_file(sem_dir.join("M001.jsonl")).unwrap();
        let empty_todo = HashSet::new();
        let env_cached = Env {
            sem_dir: &sem_dir,
            version: "test-v1",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: Some(RecOut {
                dir: &rec_dir,
                ver: &rec_ver,
                todo: &empty_todo,
            }),
            compute_penalty: false,
        };
        let w2 = worker(&law, &env_cached);
        assert!(w2.err.is_none());
        assert!(
            w2.sem_meta.is_some(),
            "rec cache hit with missing sem/M001.jsonl must regenerate sem/M001.jsonl and populate sem_meta"
        );
        assert!(sem_dir.join("M001.jsonl").is_file());

        // INV-10 음성 대조: 100% rec 캐시 히트 재실행 시 매니페스트 바이트가 콜드 실행과 100% 동일해야 함
        let m_after_regen =
            crate::manifest::write_sem_manifest(&sem_dir, vec![w2.sem_meta.clone().unwrap()])
                .unwrap();
        let bytes_cold = std::fs::read(sem_dir.join(crate::manifest::SEM_MANIFEST_FILE)).unwrap();
        let w3 = worker(&law, &env_cached);
        assert!(
            w3.cached,
            "100% rec cache hit expected when sem/M001.jsonl is intact"
        );
        let m_hit =
            crate::manifest::write_sem_manifest(&sem_dir, vec![w3.sem_meta.unwrap()]).unwrap();
        let bytes_hit = std::fs::read(sem_dir.join(crate::manifest::SEM_MANIFEST_FILE)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(m_after_regen, m_hit);
        assert_eq!(
            bytes_cold, bytes_hit,
            "100% cache-hit rerun must emit byte-identical sem/_manifest.jsonl"
        );
    }

    #[test]
    fn inv10_issue37_delta_rule_filter_scenarios_a_b_c_and_negative_controls_zero_diff() {
        let dir = tmp_dir("inv10_37_abc");
        let inc_sem = dir.join("inc_sem");
        std::fs::create_dir_all(&inc_sem).unwrap();

        let law = json!({
            "id": "L37ABC",
            "sha256": "sha_37_abc",
            "name": "폴백차집합검증법",
            "kind": "법률",
            "articles": [
                {"code": 1000, "text": "제1조(계획) 시장은 계획을 수립하여야 한다.", "paras": []},
                {"code": 2000, "text": "제2조(금지) 사업자는 폐기물을 투기하여서는 아니 된다.", "paras": []},
                {
                    "code": 3000,
                    "text": "제3조(등기)",
                    "no_sem": true,
                    "paras": [{
                        "no": 1,
                        "text": "① 다음 각 호의 사항을 등기하여야 한다.",
                        "items": [{"no": 1, "text": "1. 회사의 쪼개거나 또는 변경"}]
                    }]
                },
                {
                    "code": 4000,
                    "text": "제4조(미결)",
                    "no_sem": true,
                    "paras": [{
                        "no": 1,
                        "text": "① 다음 각 호의 사항을 신고하여야 한다.",
                        "items": [{"no": 1, "text": "1. 자본의 줄이거나 또는 증액"}]
                    }]
                },
                {
                    "code": 5000,
                    "text": "제5조(주식)",
                    "no_sem": true,
                    "paras": [{
                        "no": 1,
                        "text": "① 다음 각 호의 사항을 공고하여야 한다.",
                        "items": [{"no": 1, "text": "1. 주식의 나누거나 또는 병합"}]
                    }]
                },
                {
                    "code": 6000,
                    "text": "제6조(특칙)",
                    "no_sem": true,
                    "paras": [{
                        "no": 1,
                        "text": "① 다음 각 호의 사항을 통지하여야 한다.",
                        "items": [{"no": 1, "text": "1. 회사의 특별 쪼개거나 또는 변경"}]
                    }]
                }
            ]
        });

        let kb_v0 = r#"{"version":1,"nouns":[],"substitutions":[{"find":"나누거나","to":"양도"}]}"#;
        let kb_v1 = r#"{"version":1,"nouns":[],"substitutions":[{"find":"나누거나","to":"양도"},{"find":"쪼개거나","to":"명칭"}]}"#;
        let kb_v2 = r#"{"version":1,"nouns":[],"substitutions":[{"find":"나누거나","to":"양도"},{"find":"쪼개거나","to":"명칭"},{"find":"특별 쪼개거나","to":"목적의 이전"}]}"#;
        let kb_v3 = r#"{"version":1,"nouns":[],"substitutions":[{"find":"나누거나","to":"양도"},{"find":"쪼개거나","to":"소재지"},{"find":"특별 쪼개거나","to":"목적의 이전"}]}"#;
        let kb_v4 = r#"{"version":1,"nouns":[],"substitutions":[{"find":"나누거나","to":"양도"},{"find":"쪼개거나","to":"소재지"},{"find":"특별 쪼개거나","to":"목적의 이전"},{"find":"합치거나","to":"합병"}]}"#;

        let run_step = |tag: &str,
                        prev_kb: Option<(&str, &str)>,
                        rv: &str,
                        kb_raw: &str|
         -> (usize, usize, u64) {
            let ver = format!("code37abc::{rv}");
            let tbl = ksem_front::kterm::TermTable::from_json(kb_raw).unwrap();
            persist_rules_snapshot(&inc_sem, rv, None, Some(kb_raw)).unwrap();
            if let Some((prv, pkb)) = prev_kb {
                persist_rules_snapshot(&inc_sem, prv, None, Some(pkb)).unwrap();
            }

            let sig = law_input_sig(&law);
            let cached_file = inc_sem.join("L37ABC.jsonl");
            let state = read_cache_state(&cached_file, &law, &ver, &sig).unwrap();
            let prev_map = match &state {
                SemCacheState::Partial(m) => Some(m),
                _ => None,
            };
            let flt_pair = prev_kb.and_then(|(prv, _)| {
                resolve_delta_filter_for_sem_dir(&inc_sem, prv, rv).map(|f| (prv, f))
            });
            let bound_flt = flt_pair.as_ref().map(|(prv, f)| BoundDeltaRuleFilter {
                old_rules_ver: prv,
                new_rules_ver: rv,
                filter: f.as_ref(),
            });
            let step_stats = SemExecStats::default();
            let probe_ver = format!("code37abc_probe::{rv}");
            let probe_ctx = SemExecCtx {
                version: &probe_ver,
                term_table: Some(&tbl),
                delta_filter: bound_flt,
                code_delta: None,
                unit_cas: None,
                stats: Some(&step_stats),
            };
            let (_, _, reused, parsed) =
                sem_law_incremental_with_ctx(&law, prev_map, Some(&probe_ctx)).unwrap();
            let parse_calls = step_stats.parse_calls.load(Ordering::Relaxed);

            let cas = crate::unit_cas::UnitCas::open(&inc_sem);
            let ctx = SemExecCtx {
                version: &ver,
                term_table: Some(&tbl),
                delta_filter: bound_flt,
                code_delta: None,
                unit_cas: Some(&cas),
                stats: None,
            };
            let env_inc = Env {
                sem_dir: &inc_sem,
                version: &ver,
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            };
            let w_inc = worker_with_ctx(&law, &env_inc, Some(&ctx));
            assert!(w_inc.err.is_none(), "{tag} inc err: {:?}", w_inc.err);
            cas.flush_dirty().unwrap();

            let cold_sem = dir.join(format!("cold_{tag}"));
            std::fs::create_dir_all(&cold_sem).unwrap();
            let cold_cas = crate::unit_cas::UnitCas::open(&cold_sem);
            let cold_ver = format!("code37abc_cold::{rv}");
            let cold_ctx = SemExecCtx {
                version: &cold_ver,
                term_table: Some(&tbl),
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&cold_cas),
                stats: None,
            };
            let env_cold = Env {
                sem_dir: &cold_sem,
                version: &ver,
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            };
            let w_cold = worker_with_ctx(&law, &env_cold, Some(&cold_ctx));
            assert!(w_cold.err.is_none(), "{tag} cold err: {:?}", w_cold.err);
            assert_eq!(
                std::fs::read(inc_sem.join("L37ABC.jsonl")).unwrap(),
                std::fs::read(cold_sem.join("L37ABC.jsonl")).unwrap(),
                "INV-10 0-Diff 위반 ({tag})"
            );
            assert_eq!(
                w_inc.shard_lines, w_cold.shard_lines,
                "샤드 출력 불일치 ({tag})"
            );
            (reused, parsed, parse_calls)
        };

        let read_art_flags = |p: &Path| -> Vec<u64> {
            let line1 = std::fs::read_to_string(p)
                .unwrap()
                .lines()
                .next()
                .unwrap()
                .to_string();
            let mv: Value = serde_json::from_str(&line1).unwrap();
            mv["arts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a[6].as_u64().unwrap())
                .collect()
        };

        let (r0, p0, c0) = run_step("v0_init", None, "rv0", kb_v0);
        assert_eq!((r0, p0, c0), (0, 6, 10));
        // INV-03 비공허 확인: v0 에서는 제1·2조=A(0), 제3·4·6조=B(2, 실패), 제5조=C(1, 폴백 구제)
        assert_eq!(
            read_art_flags(&inc_sem.join("L37ABC.jsonl")),
            vec![
                ART_DEP_CLASS_A as u64,
                ART_DEP_CLASS_A as u64,
                ART_DEP_HAS_FAIL as u64,
                ART_DEP_HAS_FAIL as u64,
                ART_DEP_FALLBACK_HIT as u64,
                ART_DEP_HAS_FAIL as u64,
            ]
        );

        let (ra, pa, ca) = run_step("scen_a_new_rescue", Some(("rv0", kb_v0)), "rv1", kb_v1);
        assert_eq!((ra, pa, ca), (4, 2, 4));
        // 시나리오 (a) 구제 후 제3조·제6조가 실제로 부류 B(2) -> 부류 C(1) 로 승격되었는지 확인
        assert_eq!(
            read_art_flags(&inc_sem.join("L37ABC.jsonl")),
            vec![
                ART_DEP_CLASS_A as u64,
                ART_DEP_CLASS_A as u64,
                ART_DEP_FALLBACK_HIT as u64,
                ART_DEP_HAS_FAIL as u64,
                ART_DEP_FALLBACK_HIT as u64,
                ART_DEP_FALLBACK_HIT as u64,
            ]
        );

        let (rc, pc, cc) = run_step("scen_c_longer_preempt", Some(("rv1", kb_v1)), "rv2", kb_v2);
        assert_eq!((rc, pc, cc), (5, 1, 2));

        let (rb, pb, cb) = run_step("scen_b_modify_rule", Some(("rv2", kb_v2)), "rv3", kb_v3);
        assert_eq!((rb, pb, cb), (4, 2, 4));

        let (rn, pn, cn) = run_step("neg_unmatched_rule", Some(("rv3", kb_v3)), "rv4", kb_v4);
        assert_eq!(
            (rn, pn, cn),
            (6, 0, 0),
            "음성 대조: 미매칭 규칙 변경 시 parsed_arts == 0 & Earley/파서 호출 0회"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue37_scenario_d_persistent_256_shard_unit_cas_l1_l2_l3_and_corruption() {
        let dir = tmp_dir("inv10_37_unit_cas");
        let sem_dir = dir.join("sem");
        std::fs::create_dir_all(&sem_dir).unwrap();

        let law = json!({
            "id": "L37CAS",
            "sha256": "sha_37_cas",
            "name": "유닛캐시검증법",
            "kind": "법률",
            "articles": [
                {"code": 1000, "text": "제1조(계획) 시장은 계획을 수립하여야 한다.", "paras": []},
                {"code": 2000, "text": "제2조(금지) 사업자는 폐기물을 투기하여서는 아니 된다.", "paras": []},
                {"code": 3000, "text": "제3조(지원) 도지사는 경비를 지원할 수 있다.", "paras": []}
            ]
        });

        let st1 = SemExecStats::default();
        let env_v1 = Env {
            sem_dir: &sem_dir,
            version: "cas_code_v1::cas_rules_v1",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: None,
            compute_penalty: false,
        };
        let ctx1 = SemExecCtx {
            version: env_v1.version,
            term_table: None,
            delta_filter: None,
            code_delta: None,
            unit_cas: None,
            stats: Some(&st1),
        };
        let w1 = worker_with_ctx(&law, &env_v1, Some(&ctx1));
        assert!(w1.err.is_none());
        assert_eq!(st1.parse_calls.load(Ordering::Relaxed), 3);

        let cas_dir = sem_dir.join("_unit_cas");
        assert!(cas_dir.is_dir());
        let pack_files: Vec<_> = std::fs::read_dir(&cas_dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("pack"))
            .collect();
        assert!(!pack_files.is_empty());

        let cleaned_art2 = ksem_front::clean(
            "제2조(금지) 사업자는 폐기물을 투기하여서는 아니 된다.",
            true,
        );
        let art2_provs = ksem_front::analyze_text_with_prov(&cleaned_art2, false);
        let proh_rule_idx = art2_provs[0].1.pred_rule_id();
        assert!(proh_rule_idx > 0);

        let delta_proh = crate::unit_cas::CodeDeltaSpec::for_pred_rule(proh_rule_idx, false);
        crate::unit_cas::persist_code_delta_spec(
            &sem_dir,
            "cas_code_v1",
            "cas_code_v2",
            &delta_proh,
        )
        .unwrap();

        let st2 = SemExecStats::default();
        let env_v2 = Env {
            sem_dir: &sem_dir,
            version: "cas_code_v2::cas_rules_v1",
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: None,
            compute_penalty: false,
        };
        let ctx2 = SemExecCtx {
            version: env_v2.version,
            term_table: None,
            delta_filter: None,
            code_delta: None,
            unit_cas: None,
            stats: Some(&st2),
        };
        let w2 = worker_with_ctx(&law, &env_v2, Some(&ctx2));
        assert!(w2.err.is_none());
        assert_eq!(st2.cas_hits.load(Ordering::Relaxed), 2);
        assert_eq!(st2.cas_misses.load(Ordering::Relaxed), 1);
        assert_eq!(st2.parse_calls.load(Ordering::Relaxed), 1);

        let cold_sem = dir.join("cold_v2");
        std::fs::create_dir_all(&cold_sem).unwrap();
        let cold_ctx2 = SemExecCtx {
            version: "cas_code_v2_cold::cas_rules_v1",
            term_table: None,
            delta_filter: None,
            code_delta: None,
            unit_cas: None,
            stats: None,
        };
        let w2_cold = worker_with_ctx(
            &law,
            &Env {
                sem_dir: &cold_sem,
                version: "cas_code_v2::cas_rules_v1",
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&cold_ctx2),
        );
        assert!(w2_cold.err.is_none());
        assert_eq!(
            std::fs::read(sem_dir.join("L37CAS.jsonl")).unwrap(),
            std::fs::read(cold_sem.join("L37CAS.jsonl")).unwrap()
        );

        let unused_cfg = crate::unit_cas::CodeDeltaSpec::for_cfg_terminals(1u32 << 30, false);
        assert_eq!(unused_cfg.changed_cfg_terminals_mask, 1u32 << 30);
        crate::unit_cas::persist_code_delta_spec(
            &sem_dir,
            "cas_code_v2",
            "cas_code_v3",
            &crate::unit_cas::CodeDeltaSpec::tagger_only(),
        )
        .unwrap();
        let st3 = SemExecStats::default();
        let ctx3 = SemExecCtx {
            version: "cas_code_v3::cas_rules_v1",
            term_table: None,
            delta_filter: None,
            code_delta: None,
            unit_cas: None,
            stats: Some(&st3),
        };
        let w3 = worker_with_ctx(
            &law,
            &Env {
                sem_dir: &sem_dir,
                version: "cas_code_v3::cas_rules_v1",
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&ctx3),
        );
        assert!(w3.err.is_none());
        assert_eq!(st3.cas_hits.load(Ordering::Relaxed), 3);
        assert_eq!(
            st3.parse_calls.load(Ordering::Relaxed),
            0,
            "음성 대조: Earley/파서 호출 0회"
        );

        // 손상 샤드 감지·폐기 후 복구 검증 (인메모리 캐시 비적중을 위해 새 버전 축 사용)
        let victim_pack = pack_files[0].clone();
        let mut corrupt_bytes = std::fs::read(&victim_pack).unwrap();
        let last_idx = corrupt_bytes.len() - 1;
        corrupt_bytes[last_idx] ^= 0xff;
        std::fs::write(&victim_pack, &corrupt_bytes).unwrap();

        crate::unit_cas::persist_code_delta_spec(
            &sem_dir,
            "cas_code_v3",
            "cas_code_v4",
            &crate::unit_cas::CodeDeltaSpec::tagger_only(),
        )
        .unwrap();
        let st4 = SemExecStats::default();
        let ctx4 = SemExecCtx {
            version: "cas_code_v4::cas_rules_v1",
            term_table: None,
            delta_filter: None,
            code_delta: None,
            unit_cas: None,
            stats: Some(&st4),
        };
        let w_recov = worker_with_ctx(
            &law,
            &Env {
                sem_dir: &sem_dir,
                version: "cas_code_v4::cas_rules_v1",
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&ctx4),
        );
        assert!(w_recov.err.is_none());
        assert!(st4.parse_calls.load(Ordering::Relaxed) >= 1);
        // 손상 샤드 폐기 복구 후 콜드 빌드와 바이트 단위 0-Diff 검증 (#54 N1)
        let cold_sem4 = dir.join("cold_v4");
        std::fs::create_dir_all(&cold_sem4).unwrap();
        let cold_ctx4 = SemExecCtx {
            version: "cas_code_v4_cold::cas_rules_v1",
            term_table: None,
            delta_filter: None,
            code_delta: None,
            unit_cas: None,
            stats: None,
        };
        let w4_cold = worker_with_ctx(
            &law,
            &Env {
                sem_dir: &cold_sem4,
                version: "cas_code_v4::cas_rules_v1",
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&cold_ctx4),
        );
        assert!(w4_cold.err.is_none());
        assert_eq!(
            std::fs::read(sem_dir.join("L37CAS.jsonl")).unwrap(),
            std::fs::read(cold_sem4.join("L37CAS.jsonl")).unwrap(),
            "손상 샤드 복구 후 콜드 대비 바이트 0-Diff 필수"
        );
        assert_eq!(w_recov.shard_lines, w4_cold.shard_lines);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_issue54_snapshot_tamper_meta_spoof_prod_wiring_l3_arith_rescue_rule_del_noun_and_guards(
    ) {
        let dir = tmp_dir("inv10_54_hardening");

        // 1. 스냅샷 무결성(B1): 손상-유효-JSON 재기록 수리, 디스크 변조 거부, 16-hex rules_ver 해시 불일치 차단
        let snap_sem = dir.join("snap_sem");
        std::fs::create_dir_all(&snap_sem).unwrap();
        let kb_good = r#"{"version":1,"nouns":[{"noun":"특수신탁재산"}],"substitutions":[{"find":"쪼개거나","to":"명칭"}]}"#;
        let real_rv16 = crate::rules_ver_from_kb_bytes(kb_good.as_bytes());
        assert!(is_16_lower_hex(&real_rv16));
        assert!(
            persist_rules_snapshot(
                &snap_sem,
                &real_rv16,
                None,
                Some(r#"{"version":1,"nouns":[],"substitutions":[]}"#)
            )
            .is_err(),
            "16-hex rules_ver 와 kb_json 해시가 다르면 기록 단계에서 즉시 거부해야 함"
        );
        // 미리 오염된 유효 JSON 파일이 있어도 persist_rules_snapshot 이 검증 후 원자적으로 덮어써 수리해야 함
        let snap_p = rules_snapshot_path(&snap_sem, &real_rv16).unwrap();
        std::fs::write(
            &snap_p,
            serde_json::to_vec(&json!({
                "schema": 2,
                "rules_ver": real_rv16,
                "norm_json": null,
                "kb_json": r#"{"version":1,"nouns":[],"substitutions":[]}"#,
                "content_sha256": "0000000000000000000000000000000000000000000000000000000000000000"
            }))
            .unwrap(),
        )
        .unwrap();
        persist_rules_snapshot(&snap_sem, &real_rv16, None, Some(kb_good)).unwrap();
        assert!(
            load_rules_snapshot(&snap_sem, &real_rv16).is_some(),
            "오염된 기존 스냅샷은 정상 내용으로 원자 재기록되어야 함"
        );
        // 기록 후 디스크에서 kb_json 의 find 어간을 변조(문법은 유효한 JSON)하면 load_rules_snapshot 이 거부·삭제해야 함
        let tampered_kb = r#"{"version":1,"nouns":[{"noun":"특수신탁재산"}],"substitutions":[{"find":"엉뚱한어간","to":"명칭"}]}"#;
        let fake_sha = rules_snapshot_content_sha256(&real_rv16, None, Some(tampered_kb));
        std::fs::write(
            &snap_p,
            serde_json::to_vec(&json!({
                "schema": 2,
                "rules_ver": real_rv16,
                "norm_json": null,
                "kb_json": tampered_kb,
                "content_sha256": fake_sha
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(
            load_rules_snapshot(&snap_sem, &real_rv16).is_none(),
            "content_sha256 까지 위조해도 16-hex rules_ver 와 kb_json 해시가 어긋나면 즉시 거부해야 함"
        );
        assert!(
            !snap_p.exists(),
            "거부된 손상 스냅샷은 즉시 격리·삭제되어야 함"
        );

        // CodeDeltaSpec 유효-JSON 마스크 변조 거부 검증(B1)
        let cd_p = crate::unit_cas::persist_code_delta_spec(
            &snap_sem,
            "cd_old",
            "cd_new",
            &crate::unit_cas::CodeDeltaSpec::for_pred_rule(7, true),
        )
        .unwrap();
        // 별도 디렉터리로 복제 후 마스크를 0으로 변조(유효 JSON)
        let tamper_sem = dir.join("tamper_cd_sem");
        std::fs::create_dir_all(&tamper_sem).unwrap();
        let mut cd_val: Value = serde_json::from_slice(&std::fs::read(&cd_p).unwrap()).unwrap();
        cd_val["changed_pred_rules_mask_hex"] = json!("00000000000000000000000000000000");
        let tamper_cd_p =
            crate::unit_cas::code_delta_path(&tamper_sem, "cd_old", "cd_new").unwrap();
        std::fs::write(&tamper_cd_p, serde_json::to_vec(&cd_val).unwrap()).unwrap();
        assert!(
            crate::unit_cas::load_code_delta_spec(&tamper_sem, "cd_old", "cd_new").is_none(),
            "마스크가 0으로 변조된 유효 JSON code_delta 명세는 spec_sha256 불일치로 거부되어야 함"
        );
        assert!(!tamper_cd_p.exists());

        // 2. `_meta` 8-튜플 부류 A 위조 거부 검증(B2) + 규칙 삭제 및 명사(noun) ΔR 검증(N1) + 커스텀 TermTable 키 격리(N2)
        let law_mix = json!({
            "id": "L54MIX",
            "sha256": "sha_54_mix",
            "name": "무결성대조법",
            "kind": "법률",
            "articles": [
                {"code": 1000, "text": "제1조(계획) 시장은 계획을 수립하여야 한다.", "paras": []},
                {
                    "code": 2000,
                    "text": "제2조(등기)",
                    "no_sem": true,
                    "paras": [{
                        "no": 1,
                        "text": "① 다음 각 호의 사항을 등기하여야 한다.",
                        "items": [{"no": 1, "text": "1. 회사의 쪼개거나 또는 변경"}]
                    }]
                },
                {"code": 3000, "text": "제3조(신탁) 수탁자는 특수신탁재산을 관리하여야 한다.", "paras": []}
            ]
        });
        let kb_with_rule =
            r#"{"version":1,"nouns":[],"substitutions":[{"find":"쪼개거나","to":"명칭"}]}"#;
        let kb_deleted_rule = r#"{"version":1,"nouns":[],"substitutions":[]}"#;
        let kb_with_noun = r#"{"version":1,"nouns":[{"noun":"특수신탁재산"}],"substitutions":[]}"#;
        let tbl_with_rule = ksem_front::kterm::TermTable::from_json(kb_with_rule).unwrap();
        let tbl_deleted = ksem_front::kterm::TermTable::from_json(kb_deleted_rule).unwrap();
        let tbl_noun = ksem_front::kterm::TermTable::from_json(kb_with_noun).unwrap();

        // 동일 version 문자열에 서로 다른 TermTable 을 전달해도 인메모리 캐시가 절대 충돌하지 않음을 검증(N2)
        let shared_ver = "same_ver_54::same_rv_54";
        let ctx_t1 = SemExecCtx {
            version: shared_ver,
            term_table: Some(&tbl_with_rule),
            delta_filter: None,
            code_delta: None,
            unit_cas: None,
            stats: None,
        };
        let ctx_t2 = SemExecCtx {
            version: shared_ver,
            term_table: Some(&tbl_deleted),
            delta_filter: None,
            code_delta: None,
            unit_cas: None,
            stats: None,
        };
        let r_t1 =
            analyze_item_cached_with_ctx("1. 회사의 쪼개거나 또는 변경", Some(&ctx_t1)).unwrap();
        let r_t2 =
            analyze_item_cached_with_ctx("1. 회사의 쪼개거나 또는 변경", Some(&ctx_t2)).unwrap();
        assert_ne!(
            r_t1.0, r_t2.0,
            "동일 version 이라도 TermTable 치환 규칙이 다르면 인메모리 캐시 키가 분리되어야 함"
        );

        let mix_sem = dir.join("mix_sem");
        std::fs::create_dir_all(&mix_sem).unwrap();
        persist_rules_snapshot(&mix_sem, "mrv1", None, Some(kb_with_rule)).unwrap();
        persist_rules_snapshot(&mix_sem, "mrv2", None, Some(kb_deleted_rule)).unwrap();
        persist_rules_snapshot(&mix_sem, "mrv3", None, Some(kb_with_noun)).unwrap();

        let w_m1 = worker_with_ctx(
            &law_mix,
            &Env {
                sem_dir: &mix_sem,
                version: "mc54::mrv1",
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: "mc54::mrv1",
                term_table: Some(&tbl_with_rule),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: None,
            }),
        );
        assert!(w_m1.err.is_none());

        // B2 공격 대조: 제2조(폴백 구제 행, kb_term 마커 포함)의 `_meta.arts[1]` 을 `[..., 0, "none"]`(부류 A)으로 위조!
        let mix_file = mix_sem.join("L54MIX.jsonl");
        let raw_lines: Vec<String> = std::fs::read_to_string(&mix_file)
            .unwrap()
            .lines()
            .map(String::from)
            .collect();
        let mut meta_v: Value = serde_json::from_str(&raw_lines[0]).unwrap();
        meta_v["arts"][1][6] = json!(0);
        meta_v["arts"][1][7] = json!("none");
        let mut spoofed_content = serde_json::to_string(&meta_v).unwrap();
        spoofed_content.push('\n');
        for row_l in &raw_lines[1..] {
            spoofed_content.push_str(row_l);
            spoofed_content.push('\n');
        }
        std::fs::write(&mix_file, spoofed_content.as_bytes()).unwrap();

        // 규칙 삭제(mrv1 -> mrv2): 위조된 제2조 부류 A 가 거부되고 재파싱되어 콜드 빌드와 0-Diff 여야 함!
        let sig_mix = law_input_sig(&law_mix);
        let st_after_spoof = read_cache_state(&mix_file, &law_mix, "mc54::mrv2", &sig_mix).unwrap();
        match &st_after_spoof {
            SemCacheState::Partial(m) => {
                let art2_csig =
                    art_content_sig(&Value::String("L54MIX".into()), &law_mix["articles"][1]);
                assert!(
                    !m.contains_key(&art2_csig),
                    "부류 A 로 위조된 폴백 의존 조문 슬라이스는 행 재계산 대조에서 즉시 거부되어야 함"
                );
            }
            _ => panic!("expected Partial(art1/art3)"),
        }

        let w_m2 = worker_with_ctx(
            &law_mix,
            &Env {
                sem_dir: &mix_sem,
                version: "mc54::mrv2",
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: "mc54::mrv2",
                term_table: Some(&tbl_deleted),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: None,
            }),
        );
        assert!(w_m2.err.is_none());
        let cold_m2_dir = dir.join("cold_m2");
        std::fs::create_dir_all(&cold_m2_dir).unwrap();
        let w_m2_cold = worker_with_ctx(
            &law_mix,
            &Env {
                sem_dir: &cold_m2_dir,
                version: "mc54::mrv2",
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: "mc54_cold::mrv2",
                term_table: Some(&tbl_deleted),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: None,
            }),
        );
        assert!(w_m2_cold.err.is_none());
        assert_eq!(
            std::fs::read(&mix_file).unwrap(),
            std::fs::read(cold_m2_dir.join("L54MIX.jsonl")).unwrap(),
            "규칙 삭제 + 위조 _meta 거부 후 콜드 빌드와 0-Diff 필수"
        );

        // 명사(noun) ΔR 추가(mrv2 -> mrv3): `특수신탁재산` 을 포함한 제3조가 ΔR 매칭으로 재파싱 대상이 되는지 검증
        let flt_noun = resolve_delta_filter_for_sem_dir(&mix_sem, "mrv2", "mrv3").unwrap();
        assert!(article_may_be_affected_by_delta(
            &law_mix["articles"][2],
            &flt_noun
        ));
        assert!(!article_may_be_affected_by_delta(
            &law_mix["articles"][0],
            &flt_noun
        ));
        let _ = &tbl_noun;

        // 3. L3(실제 used_cfg_terminals_mask 적중/비적중), arith_changed, may_rescue_failures,
        //    그리고 프로덕션 `worker(&law, &env)`(`explicit_ctx = None`) + `prepare_sem_dir_for_run` 자동 배선 검증(B3, N1, N4)
        let prod_sem = dir.join("prod_sem");
        std::fs::create_dir_all(&prod_sem).unwrap();
        let law_gates = json!({
            "id": "L54GATES",
            "sha256": "sha_54_gates",
            "name": "삼단게이트검증법",
            "kind": "법률",
            "articles": [
                {"code": 1000, "text": "제1조(계획) 시장은 계획을 수립하여야 한다.", "paras": []},
                {
                    "code": 2000,
                    "text": "제2조(산식)",
                    "no_sem": true,
                    "paras": [{
                        "no": 1,
                        "text": "① 세액의 산식은 다음 각 호와 같다.",
                        "items": [{"no": 1, "text": "1. 세액 = 기준금액 × 100분의 10"}]
                    }]
                },
                {
                    "code": 3000,
                    "text": "제3조(미결)",
                    "no_sem": true,
                    "paras": [{
                        "no": 1,
                        "text": "① 다음 각 호의 사항을 신고하여야 한다.",
                        "items": [{"no": 1, "text": "1. 자본의 줄이거나 또는 증액"}]
                    }]
                }
            ]
        });

        // 중첩/연속 begin_unit_cas_batch 가드 drop 이 새 가드를 지우지 않음을 검증(N4 / B-N3)
        let g_old = begin_unit_cas_batch(&prod_sem);
        let g_new = begin_unit_cas_batch(&prod_sem);
        drop(g_old);
        assert!(
            crate::unit_cas::lookup_active_batch(&prod_sem).is_some(),
            "이전 세대 UnitCasBatchGuard 의 Drop 이 새 세대 활성 배치를 제거하면 안 됨"
        );

        let active_rv = ksem_front::kterm::active_rules_bytes()
            .map(|b| crate::rules_ver_from_kb_bytes(&b))
            .unwrap_or_else(|| "prod_rv1".to_string());
        let pver1 = format!("prod_c1_54::{active_rv}");
        prepare_sem_dir_for_run(&prod_sem, &pver1, None).unwrap();
        let w_p1 = worker(
            &law_gates,
            &Env {
                sem_dir: &prod_sem,
                version: &pver1,
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
        );
        assert!(w_p1.err.is_none());
        g_new.flush();

        // 프로덕션 자동 영(0) 델타 파생: unit_core_hash 불변 상태에서 code_ver 만 회전(prod_c1_54 -> prod_c2_54)
        // explicit_ctx = None 인 순수 프로덕션 `worker(&law, &env)` 호출에서 100% CAS 재사용(파서 0회) 확인!
        let pver2 = format!("prod_c2_54::{active_rv}");
        prepare_sem_dir_for_run(&prod_sem, &pver2, None).unwrap();
        let before_p2 = THREAD_UNIT_PARSE_CALLS.with(|c| c.get());
        let w_p2 = worker(
            &law_gates,
            &Env {
                sem_dir: &prod_sem,
                version: &pver2,
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
        );
        assert!(w_p2.err.is_none());
        let after_p2 = THREAD_UNIT_PARSE_CALLS.with(|c| c.get());
        assert_eq!(
            after_p2 - before_p2,
            0,
            "unit_core_hash 불변 시 프로덕션 worker(&law, &env) 는 자동 영-델타 명세로 파서 0회 재실행을 달성해야 함"
        );

        // 명시적 `--code-delta <SPEC.json>` CLI 입력 경로로 arith_changed=true 주입 -> 산술 호(제2조 1호)만 재파싱!
        let arith_spec_file = dir.join("cli_arith_delta.json");
        std::fs::write(
            &arith_spec_file,
            serde_json::to_vec(&json!({
                "schema": 1,
                "changed_pred_rules_mask_hex": "00000000000000000000000000000000",
                "arith_changed": true,
                "tagger_changed": false,
                "changed_cfg_terminals_mask": 0,
                "may_rescue_failures": false
            }))
            .unwrap(),
        )
        .unwrap();
        let pver3 = format!("prod_c3_54::{active_rv}");
        prepare_sem_dir_for_run(&prod_sem, &pver3, Some(&arith_spec_file)).unwrap();
        let st_arith = SemExecStats::default();
        let w_p3 = worker_with_ctx(
            &law_gates,
            &Env {
                sem_dir: &prod_sem,
                version: &pver3,
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: &pver3,
                term_table: None,
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: Some(&st_arith),
            }),
        );
        assert!(w_p3.err.is_none());
        assert_eq!(
            st_arith.parse_calls.load(Ordering::Relaxed),
            1,
            "arith_changed=true 시 산술 유닛 1건만 재파싱하고 비산술 유닛은 모두 CAS 적중해야 함"
        );
        assert!(st_arith.cas_hits.load(Ordering::Relaxed) >= 3);

        // may_rescue_failures=true 주입 -> 실패(`!ok`) 유닛만 재파싱하고 성공(`ok`) 유닛은 CAS 적중!
        let rescue_spec_file = dir.join("cli_rescue_delta.json");
        std::fs::write(
            &rescue_spec_file,
            serde_json::to_vec(&json!({
                "schema": 1,
                "changed_pred_rules_mask_hex": "00000000000000000000000000000000",
                "arith_changed": false,
                "tagger_changed": false,
                "changed_cfg_terminals_mask": 0,
                "may_rescue_failures": true
            }))
            .unwrap(),
        )
        .unwrap();
        let pver4 = format!("prod_c4_54::{active_rv}");
        prepare_sem_dir_for_run(&prod_sem, &pver4, Some(&rescue_spec_file)).unwrap();
        let st_rescue = SemExecStats::default();
        let w_p4 = worker_with_ctx(
            &law_gates,
            &Env {
                sem_dir: &prod_sem,
                version: &pver4,
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: &pver4,
                term_table: None,
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: Some(&st_rescue),
            }),
        );
        assert!(w_p4.err.is_none());
        assert!(
            st_rescue.parse_calls.load(Ordering::Relaxed) >= 1,
            "may_rescue_failures=true 시 기존 실패 유닛은 재파싱되어야 함"
        );
        assert!(
            st_rescue.cas_hits.load(Ordering::Relaxed) >= 2,
            "may_rescue_failures=true 여도 기존 성공 유닛은 CAS 적중해야 함"
        );

        // L3 실제 used_cfg_terminals_mask 양성 차단 검증: 제1조가 실제 사용한 CFG 단말 비트를 지정하면 CAS 미스 후 재파싱!
        let cl_art1 = ksem_front::clean("제1조(계획) 시장은 계획을 수립하여야 한다.", true);
        let art1_pv = ksem_front::analyze_text_with_prov(&cl_art1, false)[0].1;
        let art1_used_cfg =
            ksem_front::UnitProvenanceSummary::from_text_and_prov12(&cl_art1, art1_pv)
                .used_cfg_terminals_mask;
        assert_ne!(
            art1_used_cfg, 0,
            "제1조는 비공허 CFG 단말 비트마스크를 가져야 함"
        );
        let l3_hit_bit = 1u32 << art1_used_cfg.trailing_zeros();
        let pver5 = format!("prod_c5_54::{active_rv}");
        crate::unit_cas::persist_code_delta_spec(
            &prod_sem,
            "prod_c4_54",
            "prod_c5_54",
            &crate::unit_cas::CodeDeltaSpec::for_cfg_terminals(l3_hit_bit, false),
        )
        .unwrap();
        let st_l3 = SemExecStats::default();
        let w_p5 = worker_with_ctx(
            &law_gates,
            &Env {
                sem_dir: &prod_sem,
                version: &pver5,
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: &pver5,
                term_table: None,
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: Some(&st_l3),
            }),
        );
        assert!(w_p5.err.is_none());
        assert!(
            st_l3.cas_misses.load(Ordering::Relaxed) >= 1
                && st_l3.parse_calls.load(Ordering::Relaxed) >= 1,
            "L3 실제 사용 단말 비트 변경 시 해당 유닛이 반드시 CAS 미스·재파싱되어야 함"
        );
        g_new.flush();
        drop(g_new);

        // 콜드 빌드 대비 최종 바이트 0-Diff 검증
        let cold_p5 = dir.join("cold_p5");
        std::fs::create_dir_all(&cold_p5).unwrap();
        let w_p5_cold = worker(
            &law_gates,
            &Env {
                sem_dir: &cold_p5,
                version: &pver5,
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
        );
        assert!(w_p5_cold.err.is_none());
        assert_eq!(
            std::fs::read(prod_sem.join("L54GATES.jsonl")).unwrap(),
            std::fs::read(cold_p5.join("L54GATES.jsonl")).unwrap(),
            "프로덕션 다단계 code_ver 전이 후 콜드 빌드와 바이트 0-Diff 필수"
        );

        // 4. N4 추가 검증: 32 MiB 초과 비정상 샤드 파일 격리·거부 및 병렬 삽입 순서 무관 결정적 `.pack` 바이트(INV-06)
        let det_a = dir.join("det_a");
        let det_b = dir.join("det_b");
        std::fs::create_dir_all(&det_a).unwrap();
        std::fs::create_dir_all(&det_b).unwrap();
        let cas_a = crate::unit_cas::UnitCas::open(&det_a);
        let cas_b = crate::unit_cas::UnitCas::open(&det_b);
        // 같은 샤드에 매핑되는 두 키를 찾아 역순으로 삽입해도 직렬화 바이트가 100% 동일해야 함
        let mut bucket0_keys = Vec::new();
        for idx_k in 0..2000u32 {
            let cand = format!("결정론검증문장_{idx_k}");
            let mut h = Sha256::new();
            h.update([crate::unit_cas::UnitKind::Text as u8]);
            h.update(cand.as_bytes());
            if h.finalize()[0] == 0 {
                bucket0_keys.push(cand);
                if bucket0_keys.len() == 2 {
                    break;
                }
            }
        }
        assert_eq!(bucket0_keys.len(), 2);
        cas_a.store_text(&bucket0_keys[0], "cv1", "rv1", &[], &[json!({"k": 1})]);
        cas_a.store_text(&bucket0_keys[1], "cv1", "rv1", &[], &[json!({"k": 2})]);
        cas_b.store_text(&bucket0_keys[1], "cv1", "rv1", &[], &[json!({"k": 2})]);
        cas_b.store_text(&bucket0_keys[0], "cv1", "rv1", &[], &[json!({"k": 1})]);
        cas_a.flush_dirty().unwrap();
        cas_b.flush_dirty().unwrap();
        let pack_a0 = crate::unit_cas::shard_path(cas_a.cas_dir(), 0);
        let pack_b0 = crate::unit_cas::shard_path(cas_b.cas_dir(), 0);
        assert_eq!(
            std::fs::read(&pack_a0).unwrap(),
            std::fs::read(&pack_b0).unwrap(),
            "삽입 순서가 달라도 encode_shard 직렬화 바이트는 100% 동일해야 함(INV-06)"
        );

        // 32 MiB 상한 초과 샤드 파일은 OOM 없이 즉시 격리·삭제되어야 함
        {
            let f_huge = std::fs::File::create(&pack_a0).unwrap();
            f_huge
                .set_len(crate::unit_cas::MAX_SHARD_FILE_BYTES + 1024)
                .unwrap();
        }
        let cas_reopen = crate::unit_cas::UnitCas::open(&det_a);
        assert!(cas_reopen
            .lookup_text(
                &bucket0_keys[0],
                "cv1",
                "rv1",
                None,
                None,
                |_, _| false,
                |_, _, _| None
            )
            .is_none());
        assert!(
            !pack_a0.exists(),
            "32 MiB 상한 초과 샤드 파일은 즉시 삭제·격리되어야 함"
        );

        // 5. Round 1 적대적 리뷰 회귀 대조 테스트 (A-B1..B3, B-B1..B3, A-N1..N6, B-N1..N5):
        // (5a) 16-hex rules_ver 에 norm_json 을 추가해 kb_json 바인딩을 우회하려는 변조 스냅샷 거부 (A-B2)
        let bypass_sem = dir.join("bypass_16hex_sem");
        std::fs::create_dir_all(&bypass_sem).unwrap();
        assert!(
            persist_rules_snapshot(&bypass_sem, &real_rv16, Some("{}"), Some(kb_good)).is_err(),
            "16-hex rules_ver 에 non-null norm_json 기록은 즉시 거부되어야 함"
        );
        let bypass_p = rules_snapshot_path(&bypass_sem, &real_rv16).unwrap();
        let bypass_sha = rules_snapshot_content_sha256(&real_rv16, Some("{}"), Some(tampered_kb));
        std::fs::write(
            &bypass_p,
            serde_json::to_vec(&json!({
                "schema": 2,
                "rules_ver": real_rv16,
                "norm_json": "{}",
                "kb_json": tampered_kb,
                "content_sha256": bypass_sha
            }))
            .unwrap(),
        )
        .unwrap();
        assert!(
            load_rules_snapshot(&bypass_sem, &real_rv16).is_none(),
            "16-hex rules_ver 스냅샷에 norm_json 을 추가해 kb_json 해시 검사를 우회하는 변조는 거부·삭제되어야 함"
        );
        assert!(!bypass_p.exists());

        // (5b) CLI schema-2 바운드 명세의 new_code_ver 불일치·spec_sha256 변조·명시 명세 침묵 폐기 차단 (A-B3, A-N1, B-N1)
        let cli_sem = dir.join("cli_bound_sem");
        std::fs::create_dir_all(&cli_sem).unwrap();
        let wrong_bound_p = dir.join("wrong_bound_v2.json");
        let bound_v2 = crate::unit_cas::CodeDeltaSpec::for_pred_rule(3, false)
            .to_bound_json_value("cv_a", "cv_b");
        std::fs::write(&wrong_bound_p, serde_json::to_vec(&bound_v2).unwrap()).unwrap();
        assert!(
            prepare_sem_dir_for_run(&cli_sem, "cv_c::rv0", Some(&wrong_bound_p)).is_err(),
            "다른 전이(cv_a -> cv_b)용 schema-2 바운드 명세를 cv_c 실행에 재사용하면 오류로 거부해야 함"
        );
        assert!(
            !active_sem_state_path(&cli_sem).exists(),
            "명시 --code-delta 검증 실패 시 _active_sem_state.json 이 선행 갱신되면 안 됨"
        );
        let mut bad_sha_v2 = crate::unit_cas::CodeDeltaSpec::for_pred_rule(3, false)
            .to_bound_json_value("cv_a", "cv_c");
        bad_sha_v2["changed_pred_rules_mask_hex"] = json!("00000000000000000000000000000000");
        let bad_sha_p = dir.join("bad_sha_v2.json");
        std::fs::write(&bad_sha_p, serde_json::to_vec(&bad_sha_v2).unwrap()).unwrap();
        assert!(
            prepare_sem_dir_for_run(&cli_sem, "cv_c::rv0", Some(&bad_sha_p)).is_err(),
            "spec_sha256 가 깨진 schema-2 CLI 입력은 오류로 거부해야 함"
        );
        // old_code_ver 없고 직전 _active_sem_state 도 없을 때 명시 --code-delta 침묵 폐기 금지
        assert!(
            prepare_sem_dir_for_run(&cli_sem, "cv_c::rv0", Some(&arith_spec_file)).is_err(),
            "직전 상태도 old_code_ver 도 없는 명시 --code-delta 는 침묵 무시 대신 오류를 반환해야 함"
        );

        // (5c) 다세대 혼합 연령 `code_ver` 음성 대조 (A-B1 / B-B1 / B-B3):
        //      유닛 U_old 는 `mc1`(코어 해시 H1)에서 CAS 저장 -> `mc2`(코어 해시 H2 != H1, 코어 변경!)에서는
        //      U_mid 만 담긴 법령 L_multi 가 실행되어 법령 파일 `_meta` 가 `mc2` 가 됨 ->
        //      `mc3`(코어 해시 H2, `mc2 -> mc3` 비코어 변경으로 자동 영-델타 파생!)에서 L_multi 가 U_old + U_mid 를 모두 포함할 때:
        //      U_mid(`mc2 -> mc3`)는 CAS 히트하되, U_old(`mc1 -> mc3`)는 반드시 CAS 미스·재파싱되어야 함!
        let mcode_sem = dir.join("multi_gen_code_sem");
        std::fs::create_dir_all(&mcode_sem).unwrap();
        let mg_guard = begin_unit_cas_batch(&mcode_sem);
        let law_c1_only = json!({
            "id": "L_ONLY_C1",
            "sha256": "sha_c1_only",
            "name": "일세대전용법",
            "kind": "법률",
            "articles": [
                {"code": 1000, "text": "제1조(보고) 도지사는 현황을 보고하여야 한다.", "paras": []}
            ]
        });
        prepare_sem_dir_for_run_inner(
            &mcode_sem,
            &format!("mc1::{active_rv}"),
            None,
            "KLW_SEM_UNIT_CORE_H1_OLD",
        )
        .unwrap();
        assert!(
            crate::unit_cas::code_layers_path(&mcode_sem, "mc1")
                .unwrap()
                .is_file(),
            "prepare_sem_dir_for_run 은 _code_layers_<code_ver>.json 을 영속화해야 함 (#54 AC 3)"
        );
        let w_mc1 = worker(
            &law_c1_only,
            &Env {
                sem_dir: &mcode_sem,
                version: &format!("mc1::{active_rv}"),
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
        );
        assert!(w_mc1.err.is_none());
        mg_guard.flush();

        // mc2: 코어 해시가 H2_NEW 로 변경됨! L_MULTI 는 제2조(U_mid)만 가진 채 mc2 로 실행됨.
        let law_multi_c2 = json!({
            "id": "L_MULTI",
            "sha256": "sha_multi_v2",
            "name": "다세대혼합법",
            "kind": "법률",
            "articles": [
                {"code": 2000, "text": "제2조(승인) 장관은 계획을 승인하여야 한다.", "paras": []}
            ]
        });
        prepare_sem_dir_for_run_inner(
            &mcode_sem,
            &format!("mc2::{active_rv}"),
            None,
            "KLW_SEM_UNIT_CORE_H2_NEW",
        )
        .unwrap();
        let w_mc2 = worker(
            &law_multi_c2,
            &Env {
                sem_dir: &mcode_sem,
                version: &format!("mc2::{active_rv}"),
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
        );
        assert!(w_mc2.err.is_none());
        mg_guard.flush();

        // mc3: 코어 해시 H2_NEW 유지 (mc2 -> mc3 자동 영-델타 파생!). L_MULTI 에 mc1 시절 제1조(U_old)가 재등장!
        let law_multi_c3 = json!({
            "id": "L_MULTI",
            "sha256": "sha_multi_v3",
            "name": "다세대혼합법",
            "kind": "법률",
            "articles": [
                {"code": 1000, "text": "제1조(보고) 도지사는 현황을 보고하여야 한다.", "paras": []},
                {"code": 2000, "text": "제2조(승인) 장관은 계획을 승인하여야 한다.", "paras": []}
            ]
        });
        prepare_sem_dir_for_run_inner(
            &mcode_sem,
            &format!("mc3::{active_rv}"),
            None,
            "KLW_SEM_UNIT_CORE_H2_NEW",
        )
        .unwrap();
        assert!(
            crate::unit_cas::code_delta_path(&mcode_sem, "mc2", "mc3")
                .unwrap()
                .is_file(),
            "mc2 -> mc3 영-델타 파일이 존재해야 함"
        );
        clear_in_memory_norm_caches();
        let st_mc3 = SemExecStats::default();
        let w_mc3 = worker_with_ctx(
            &law_multi_c3,
            &Env {
                sem_dir: &mcode_sem,
                version: &format!("mc3::{active_rv}"),
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: &format!("mc3::{active_rv}"),
                term_table: None,
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: Some(&st_mc3),
            }),
        );
        assert!(w_mc3.err.is_none());
        assert_eq!(
            st_mc3.cas_hits.load(Ordering::Relaxed),
            1,
            "mc2 레코드(제2조) 1건만 mc2->mc3 영-델타로 CAS 적중해야 함"
        );
        assert_eq!(
            st_mc3.cas_misses.load(Ordering::Relaxed),
            1,
            "mc1 레코드(제1조)는 mc2->mc3 영-델타가 적용되지 않고 반드시 CAS 미스되어야 함 (과소 무효화 차단)"
        );
        assert_eq!(
            st_mc3.parse_calls.load(Ordering::Relaxed),
            1,
            "mc1 레코드(제1조)는 반드시 재파싱되어야 함"
        );
        drop(mg_guard);

        // (5d) 다세대 혼합 연령 `rules_ver` 음성 대조 (A-B1 / B-B2):
        //      폴백/실패 호 유닛 `1. 회사의 쪼개거나 또는 변경` 이 `mgrv1`(규칙 없음)에서 CAS 저장 ->
        //      `mgrv2` 에서 `쪼개거나 -> 명칭` 치환이 추가되고 다른 법령 L_R2 가 `mgrv2` 로 실행되어 파일 `_meta` 가 `mgrv2` 가 됨 ->
        //      `mgrv3` 에서 무관 명사(`무관특수명사`)만 추가(`mgrv2 -> mgrv3` 필터는 `쪼개거나` 미포함!)된 뒤 L_R2 에 해당 호 유닛이 등장할 때:
        //      `UnitCas` 는 법령 파일의 `mgrv2 -> mgrv3` 가 아니라 레코드 자신의 `mgrv1 -> mgrv3` 필터를 해소해 반드시 CAS 미스·재파싱해야 함!
        let mrules_sem = dir.join("multi_gen_rules_sem");
        std::fs::create_dir_all(&mrules_sem).unwrap();
        let kb_mgrv1 = r#"{"version":1,"nouns":[],"substitutions":[]}"#;
        let kb_mgrv2 =
            r#"{"version":1,"nouns":[],"substitutions":[{"find":"쪼개거나","to":"명칭"}]}"#;
        let kb_mgrv3 = r#"{"version":1,"nouns":[{"noun":"무관특수명사"}],"substitutions":[{"find":"쪼개거나","to":"명칭"}]}"#;
        persist_rules_snapshot(&mrules_sem, "mgrv1", None, Some(kb_mgrv1)).unwrap();
        persist_rules_snapshot(&mrules_sem, "mgrv2", None, Some(kb_mgrv2)).unwrap();
        persist_rules_snapshot(&mrules_sem, "mgrv3", None, Some(kb_mgrv3)).unwrap();
        let tbl_mgrv1 = ksem_front::kterm::TermTable::from_json(kb_mgrv1).unwrap();
        let tbl_mgrv2 = ksem_front::kterm::TermTable::from_json(kb_mgrv2).unwrap();
        let tbl_mgrv3 = ksem_front::kterm::TermTable::from_json(kb_mgrv3).unwrap();

        let mr_guard = begin_unit_cas_batch(&mrules_sem);
        let law_r1_seed = json!({
            "id": "L_R1_SEED",
            "sha256": "sha_r1_seed",
            "name": "일세대규칙시드법",
            "kind": "법률",
            "articles": [{
                "code": 1000,
                "text": "제1조(등기)",
                "no_sem": true,
                "paras": [{
                    "no": 1,
                    "text": "① 다음 각 호의 사항을 등기하여야 한다.",
                    "items": [{"no": 1, "text": "1. 회사의 쪼개거나 또는 변경"}]
                }]
            }]
        });
        let w_mr1 = worker_with_ctx(
            &law_r1_seed,
            &Env {
                sem_dir: &mrules_sem,
                version: "mcv::mgrv1",
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: "mcv::mgrv1",
                term_table: Some(&tbl_mgrv1),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: None,
            }),
        );
        assert!(w_mr1.err.is_none());
        mr_guard.flush();

        // mgrv2 에서 L_R2 는 무관한 조문만 가진 채 실행되어 L_R2.jsonl 의 `_meta.rules_ver` 가 mgrv2 로 기록됨
        let law_r2_v2 = json!({
            "id": "L_R2",
            "sha256": "sha_r2_v2",
            "name": "다세대규칙검증법",
            "kind": "법률",
            "articles": [
                {"code": 1000, "text": "제1조(계획) 시장은 계획을 수립하여야 한다.", "paras": []}
            ]
        });
        let w_mr2 = worker_with_ctx(
            &law_r2_v2,
            &Env {
                sem_dir: &mrules_sem,
                version: "mcv::mgrv2",
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: "mcv::mgrv2",
                term_table: Some(&tbl_mgrv2),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: None,
            }),
        );
        assert!(w_mr2.err.is_none());
        mr_guard.flush();

        // mgrv3 에서 L_R2 에 `1. 회사의 쪼개거나 또는 변경` 조문이 추가됨 (`prev_file_axes` 는 mgrv2, CAS 레코드는 mgrv1!)
        let law_r2_v3 = json!({
            "id": "L_R2",
            "sha256": "sha_r2_v3",
            "name": "다세대규칙검증법",
            "kind": "법률",
            "articles": [
                {"code": 1000, "text": "제1조(계획) 시장은 계획을 수립하여야 한다.", "paras": []},
                {
                    "code": 2000,
                    "text": "제2조(등기)",
                    "no_sem": true,
                    "paras": [{
                        "no": 1,
                        "text": "① 다음 각 호의 사항을 등기하여야 한다.",
                        "items": [{"no": 1, "text": "1. 회사의 쪼개거나 또는 변경"}]
                    }]
                }
            ]
        });
        clear_in_memory_norm_caches();
        let st_mr3 = SemExecStats::default();
        let w_mr3 = worker_with_ctx(
            &law_r2_v3,
            &Env {
                sem_dir: &mrules_sem,
                version: "mcv::mgrv3",
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: "mcv::mgrv3",
                term_table: Some(&tbl_mgrv3),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: Some(&st_mr3),
            }),
        );
        assert!(w_mr3.err.is_none());
        drop(mr_guard);

        let cold_mr3_dir = dir.join("cold_mr3");
        std::fs::create_dir_all(&cold_mr3_dir).unwrap();
        let w_mr3_cold = worker_with_ctx(
            &law_r2_v3,
            &Env {
                sem_dir: &cold_mr3_dir,
                version: "mcv::mgrv3",
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: "mcv::mgrv3",
                term_table: Some(&tbl_mgrv3),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: None,
            }),
        );
        assert!(w_mr3_cold.err.is_none());
        assert_eq!(
            std::fs::read(mrules_sem.join("L_R2.jsonl")).unwrap(),
            std::fs::read(cold_mr3_dir.join("L_R2.jsonl")).unwrap(),
            "다세대 rules_ver 혼합 연령 CAS 실행은 콜드 mgrv3 실행과 바이트 0-Diff 여야 함 (mgrv1 !ok 오염 재사용 금지)"
        );

        // (5e) 커스텀 TermTable 전역 NORM_*_CACHE 우회 격리 검증 (Round 2 A-N4):
        //      동일 version·동일 report·동일 빈 nouns 에 치환 `to` 만 다른 두 TermTable 연속 호출 시 전역 캐시 오염 제로
        let tbl_sub_a = ksem_front::kterm::TermTable::from_entries(
            vec![],
            vec![("쪼개거나".into(), "명칭".into())],
        );
        let tbl_sub_b = ksem_front::kterm::TermTable::from_entries(
            vec![],
            vec![("쪼개거나".into(), "존립기간".into())],
        );
        let sub_only_a = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: shared_ver,
                term_table: Some(&tbl_sub_a),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: None,
            }),
        )
        .unwrap();
        let sub_only_b = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: shared_ver,
                term_table: Some(&tbl_sub_b),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: None,
            }),
        )
        .unwrap();
        assert_ne!(
            sub_only_a.1, sub_only_b.1,
            "커스텀 TermTable 은 전역 NORM_*_CACHE 를 우회하므로 치환 대상(to)만 달라도 결과가 절대 충돌하지 않아야 함"
        );

        // (5f) 동일 바이트 길이 + 동일 mtime 보존 교체 실시간 재검증 (Round 2 B-N1 / A-N3)
        //      및 _active_sem_state.json 체크섬 변조 격리 (A-N6 / B-N4)
        let live_sem = dir.join("live_reval_sem");
        std::fs::create_dir_all(&live_sem).unwrap();
        let live_cd_p = crate::unit_cas::persist_code_delta_spec(
            &live_sem,
            "lv_old",
            "lv_new",
            &crate::unit_cas::CodeDeltaSpec::default(),
        )
        .unwrap();
        let orig_bytes = std::fs::read(&live_cd_p).unwrap();
        let orig_mtime = std::fs::metadata(&live_cd_p).unwrap().modified().unwrap();
        assert_eq!(
            crate::unit_cas::load_code_delta_spec(&live_sem, "lv_old", "lv_new"),
            Some(crate::unit_cas::CodeDeltaSpec::default())
        );
        // 정확히 동일한 바이트 길이 + 동일한 mtime 으로 교체해도 원문 SHA-256 다이제스트 재검증이 즉시 감지해야 함!
        let updated_spec = crate::unit_cas::CodeDeltaSpec::for_pred_rule(9, true);
        let updated_same_len =
            serde_json::to_vec(&updated_spec.to_bound_json_value("lv_old", "lv_new")).unwrap();
        // `false` (5B) vs `true` (4B): 공백 1바이트 패딩으로 정확히 동일 바이트 길이 맞춤!
        let mut padded_same_len = updated_same_len;
        while padded_same_len.len() < orig_bytes.len() {
            padded_same_len.push(b' ');
        }
        assert_eq!(
            padded_same_len.len(),
            orig_bytes.len(),
            "동일 바이트 길이 교체 대조 보장"
        );
        {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&live_cd_p)
                .unwrap();
            f.write_all(&padded_same_len).unwrap();
            f.set_modified(orig_mtime).unwrap();
        }
        assert_eq!(
            crate::unit_cas::load_code_delta_spec(&live_sem, "lv_old", "lv_new"),
            Some(updated_spec),
            "동일 바이트 길이·동일 mtime 으로 교체되어도 원문 SHA-256 재검증이 새 명세를 즉시 적재해야 함"
        );

        prepare_sem_dir_for_run(&live_sem, &format!("lv_s1::{active_rv}"), None).unwrap();
        let st_p = active_sem_state_path(&live_sem);
        let mut st_json: Value = serde_json::from_slice(&std::fs::read(&st_p).unwrap()).unwrap();
        st_json["code_ver"] = json!("forged_older_cv");
        std::fs::write(&st_p, serde_json::to_vec(&st_json).unwrap()).unwrap();
        assert!(
            read_active_sem_state(&live_sem).is_none(),
            "변조된 _active_sem_state.json 은 state_sha256 불일치로 거부·삭제되어야 함"
        );
        assert!(!st_p.exists());

        // (5g) Round 2 A-B1 & A-N2: 세대 역행(롤백 `ra -> rb[비-영 명시] -> rc -> ra[롤백] -> rc`) 과소 무효화 차단
        //      + 다세대 비코어 전이(`z1 -> z2 -> z3`) 에포크 무재해시 동치 검증
        let rb_sem = dir.join("rollback_sem");
        std::fs::create_dir_all(&rb_sem).unwrap();
        // 다세대 비코어 전이 z1 -> z2 -> z3: 재해시 없이 동일 auto_zero_epoch 가 승계되어 z1 -> z3 도 영-델타 해소!
        prepare_sem_dir_for_run(&rb_sem, &format!("z1::{active_rv}"), None).unwrap();
        prepare_sem_dir_for_run(&rb_sem, &format!("z2::{active_rv}"), None).unwrap();
        prepare_sem_dir_for_run(&rb_sem, &format!("z3::{active_rv}"), None).unwrap();
        assert_eq!(
            crate::unit_cas::resolve_code_delta_for_record(&rb_sem, "z1", "z3"),
            Some(crate::unit_cas::CodeDeltaSpec::default()),
            "다세대 비코어 전이(z1 -> z2 -> z3)에서 _code_layers auto_zero_epoch 동치로 z1 -> z3 영-델타가 해소되어야 함 (A-N2)"
        );

        // 이제 롤백 시나리오: ra 준비 -> ra->rb 비-영 명시 명세(arith_changed=true) -> rc 준비 -> ra 롤백 준비 -> rc 재전진 준비
        let rb_sem2 = dir.join("rollback_attack_sem");
        std::fs::create_dir_all(&rb_sem2).unwrap();
        let rb_batch = begin_unit_cas_batch(&rb_sem2);
        prepare_sem_dir_for_run(&rb_sem2, &format!("ra::{active_rv}"), None).unwrap();
        let w_ra_seed = worker(
            &law_gates,
            &Env {
                sem_dir: &rb_sem2,
                version: &format!("ra::{active_rv}"),
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
        );
        assert!(w_ra_seed.err.is_none());
        rb_batch.flush();

        let ra_rb_spec_p = dir.join("ra_to_rb_nonzero.json");
        std::fs::write(
            &ra_rb_spec_p,
            serde_json::to_vec(
                &crate::unit_cas::CodeDeltaSpec {
                    arith_changed: true,
                    ..Default::default()
                }
                .to_bound_json_value("ra", "rb"),
            )
            .unwrap(),
        )
        .unwrap();
        prepare_sem_dir_for_run(&rb_sem2, &format!("rb::{active_rv}"), Some(&ra_rb_spec_p))
            .unwrap();
        prepare_sem_dir_for_run(&rb_sem2, &format!("rc::{active_rv}"), None).unwrap();
        assert_eq!(
            crate::unit_cas::resolve_code_delta_for_record(&rb_sem2, "ra", "rc"),
            None,
            "롤백 전 ra -> rc 는 중간 비-영 변경(ra->rb) 때문에 None 이어야 함"
        );

        // ra 로 롤백 준비!
        prepare_sem_dir_for_run(&rb_sem2, &format!("ra::{active_rv}"), None).unwrap();
        assert_eq!(
            crate::unit_cas::resolve_code_delta_for_record(&rb_sem2, "rc", "ra"),
            None,
            "ra 롤백 시 rc -> ra 영-델타가 자동 생성되면 절대 안 됨 (A-B1)"
        );
        // 롤백 중 rc 레코드 하나를 CAS 에 넣고 ra 에서 조회하면 반드시 미스되어야 함
        rb_batch.cas().store_text(
            "롤백전용문장 시장은 계획을 수립하여야 한다",
            "rc",
            &active_rv,
            &[],
            &[json!({"from": "rc"})],
        );
        assert!(
            rb_batch
                .cas()
                .lookup_text(
                    "롤백전용문장 시장은 계획을 수립하여야 한다",
                    "ra",
                    &active_rv,
                    None,
                    None,
                    unit_may_be_affected_by_delta,
                    resolve_delta_filter_for_sem_dir,
                )
                .is_none(),
            "롤백 실행 중 rc 레코드가 ra 에서 재사용되면 안 됨 (A-B1)"
        );

        // 다시 rc 로 재전진 준비!
        prepare_sem_dir_for_run(&rb_sem2, &format!("rc::{active_rv}"), None).unwrap();
        assert_eq!(
            crate::unit_cas::resolve_code_delta_for_record(&rb_sem2, "ra", "rc"),
            None,
            "ra 롤백 후 rc 재전진 시에도 ra -> rc 영-델타가 생성되면 절대 안 됨 (A-B1)"
        );
        clear_in_memory_norm_caches();
        let st_rb_rc = SemExecStats::default();
        // L54GATES.jsonl 을 지워 조문 캐시 Exact 를 피하고 CAS 경로를 직접 타게 함
        let _ = std::fs::remove_file(rb_sem2.join("L54GATES.jsonl"));
        let w_rc_after_rb = worker_with_ctx(
            &law_gates,
            &Env {
                sem_dir: &rb_sem2,
                version: &format!("rc::{active_rv}"),
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: &format!("rc::{active_rv}"),
                term_table: None,
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: Some(&st_rb_rc),
            }),
        );
        assert!(w_rc_after_rb.err.is_none());
        assert_eq!(
            st_rb_rc.cas_hits.load(Ordering::Relaxed),
            0,
            "롤백 왕복 후에도 ra 레코드들은 rc 에서 영-델타로 적중하면 안 됨 (A-B1)"
        );
        assert!(st_rb_rc.cas_misses.load(Ordering::Relaxed) >= 3);
        drop(rb_batch);

        // (5h) Round 2 B-B1 & B-N2:
        //      - 혼합 연령 CAS 레코드(`mc1` / `mgrv1`)에 다른 전이용 명시 `BoundCodeDeltaSpec(mc2->mc3)` /
        //        `BoundDeltaRuleFilter(mgrv2->mgrv3)` 를 `SemExecCtx` 로 주입해도 축 불일치로 거부·미스 검증 (B-B1)
        //      - 비-영 `_code_delta_c1_to_c2.json` 영속화 직후 상태 기록 전 프로세스 중단 모사 후 `--code-delta` 없이 재실행 시
        //        에포크 오염 없이 분리되어 `c0 -> c2` 영-델타 재사용이 차단됨을 검증 (B-N2)
        let exp_ovr_cas = crate::unit_cas::UnitCas::open(&mcode_sem);
        exp_ovr_cas.store_text(
            "명시오버라이드검증 도지사는 현황을 보고하여야 한다",
            "ov_c1",
            "ov_rv1",
            &[],
            &[json!({"stale": true})],
        );
        let empty_flt = ksem_front::DeltaRuleFilter::between(
            &ksem_front::RuleTableSnapshot::from_json_pair(None, Some(kb_mgrv2)).unwrap(),
            &ksem_front::RuleTableSnapshot::from_json_pair(None, Some(kb_mgrv2)).unwrap(),
        );
        assert!(
            exp_ovr_cas
                .lookup_text(
                    "명시오버라이드검증 도지사는 현황을 보고하여야 한다",
                    "ov_c3",
                    "ov_rv1",
                    None,
                    Some(BoundCodeDeltaSpec {
                        old_code_ver: "ov_c2",
                        new_code_ver: "ov_c3",
                        spec: crate::unit_cas::CodeDeltaSpec::default(),
                    }),
                    unit_may_be_affected_by_delta,
                    resolve_delta_filter_for_sem_dir,
                )
                .is_none(),
            "ov_c2->ov_c3 바인딩 명시 code_delta 가 ov_c1 CAS 레코드에 적용되면 절대 안 됨 (B-B1)"
        );
        assert!(
            exp_ovr_cas
                .lookup_text(
                    "명시오버라이드검증 도지사는 현황을 보고하여야 한다",
                    "ov_c1",
                    "ov_rv3",
                    Some(BoundDeltaRuleFilter {
                        old_rules_ver: "ov_rv2",
                        new_rules_ver: "ov_rv3",
                        filter: &empty_flt,
                    }),
                    None,
                    unit_may_be_affected_by_delta,
                    |_, _, _| None,
                )
                .is_none(),
            "ov_rv2->ov_rv3 바인딩 명시 delta_filter 가 ov_rv1 비불변 CAS 레코드에 적용되면 절대 안 됨 (B-B1)"
        );

        let crash_sem = dir.join("crash_epoch_sem");
        std::fs::create_dir_all(&crash_sem).unwrap();
        prepare_sem_dir_for_run(&crash_sem, &format!("cr0::{active_rv}"), None).unwrap();
        prepare_sem_dir_for_run(&crash_sem, &format!("cr1::{active_rv}"), None).unwrap();
        // cr1 -> cr2 비-영 디스크 명세가 기록된 뒤 _code_layers_cr2 / _active_sem_state 기록 전 중단된 상태 모사
        crate::unit_cas::persist_code_delta_spec(
            &crash_sem,
            "cr1",
            "cr2",
            &crate::unit_cas::CodeDeltaSpec::for_pred_rule(5, false),
        )
        .unwrap();
        // 이후 `--code-delta` 없이 cr2 재실행 준비
        prepare_sem_dir_for_run(&crash_sem, &format!("cr2::{active_rv}"), None).unwrap();
        assert_eq!(
            crate::unit_cas::resolve_code_delta_for_record(&crash_sem, "cr0", "cr2"),
            None,
            "중단 복구 후 재실행에서 cr0 -> cr2 영-델타 에포크 오염이 발생하면 절대 안 됨 (B-N2)"
        );

        // (5i) Round 3 B-R3-1: 커스텀 TermTable + UnitCas (`unit_cas: Some(_)`) 및 `worker_with_ctx` 법령 파일 캐시 완전 격리 검증
        let custom_cas_sem = dir.join("custom_table_cas_sem");
        std::fs::create_dir_all(&custom_cas_sem).unwrap();
        prepare_sem_dir_for_run(&custom_cas_sem, shared_ver, None).unwrap();
        let shared_cas = crate::unit_cas::UnitCas::open(&custom_cas_sem);

        let item_cas_a = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: shared_ver,
                term_table: Some(&tbl_sub_a),
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&shared_cas),
                stats: None,
            }),
        )
        .unwrap();
        let item_cas_b = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: shared_ver,
                term_table: Some(&tbl_sub_b),
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&shared_cas),
                stats: None,
            }),
        )
        .unwrap();
        let item_cas_default = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: shared_ver,
                term_table: None,
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&shared_cas),
                stats: None,
            }),
        )
        .unwrap();
        assert_ne!(
            item_cas_a.1, item_cas_b.1,
            "동일 UnitCas + 동일 version 에서도 치환 대상이 다른 두 TermTable 호출 결과가 절대 충돌하면 안 됨 (B-R3-1)"
        );
        assert_ne!(
            item_cas_default.1, item_cas_a.1,
            "커스텀 TermTable 호출이 공유 UnitCas 를 오염시켜 후속 기본 표 호출에 재사용되면 안 됨 (B-R3-1)"
        );

        let law_custom_tbl = json!({
            "id": "L54TBL",
            "name": "커스텀용어표격리법",
            "kind": "법률",
            "sha256": "f".repeat(64),
            "effective": "20260101",
            "articles": [
                {
                    "code": 1000,
                    "no_sem": true,
                    "text": "제1조(정관 기재사항) 정관에는 다음 각 호의 사항을 적어야 한다.",
                    "paras": [{
                        "no": 1,
                        "text": "정관에는 다음 각 호의 사항을 적어야 한다.",
                        "items": [{"no": 1, "text": "1. 회사의 쪼개거나 또는 변경"}]
                    }]
                }
            ]
        });
        let env_custom = Env {
            sem_dir: &custom_cas_sem,
            version: shared_ver,
            style: Style::Std,
            chains: None,
            knp: None,
            ord_deleg: None,
            rec: None,
            compute_penalty: false,
        };
        let w_tbl_a = worker_with_ctx(
            &law_custom_tbl,
            &env_custom,
            Some(&SemExecCtx {
                version: shared_ver,
                term_table: Some(&tbl_sub_a),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: None,
            }),
        );
        assert!(w_tbl_a.err.is_none() && !w_tbl_a.cached);
        let bytes_tbl_a = std::fs::read_to_string(custom_cas_sem.join("L54TBL.jsonl")).unwrap();

        let w_tbl_b = worker_with_ctx(
            &law_custom_tbl,
            &env_custom,
            Some(&SemExecCtx {
                version: shared_ver,
                term_table: Some(&tbl_sub_b),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: None,
            }),
        );
        assert!(
            w_tbl_b.err.is_none() && !w_tbl_b.cached,
            "커스텀 TermTable worker_with_ctx 는 직전 표 산출물을 Exact/Partial 로 재사용하면 안 됨 (B-R3-1)"
        );
        let bytes_tbl_b = std::fs::read_to_string(custom_cas_sem.join("L54TBL.jsonl")).unwrap();
        assert_ne!(bytes_tbl_a, bytes_tbl_b);

        let w_tbl_def = worker_with_ctx(&law_custom_tbl, &env_custom, None);
        assert!(
            w_tbl_def.err.is_none() && !w_tbl_def.cached,
            "기본 표 실행도 custom_term_table 산출물을 Exact/Partial 로 재사용하면 안 됨 (B-R3-1)"
        );
        let bytes_tbl_def = std::fs::read_to_string(custom_cas_sem.join("L54TBL.jsonl")).unwrap();
        assert_ne!(bytes_tbl_def, bytes_tbl_b);

        // (5j) Round 3 B-R3-2: `_code_layers_<cur>.json` 손상 및 삭제 상태에서의 롤백 시 영-델타 파생·승계 원천 차단
        for mode in ["corrupt", "delete", "shard_only"] {
            let c_rb_dir = dir.join(format!("rollback_corrupt_{mode}"));
            std::fs::create_dir_all(&c_rb_dir).unwrap();
            prepare_sem_dir_for_run(&c_rb_dir, &format!("cra::{active_rv}"), None).unwrap();
            if mode == "shard_only" {
                let cas_s = crate::unit_cas::UnitCas::open(&c_rb_dir);
                cas_s.store_text(
                    "샤드증거전용문장 장관은 기준을 정하여야 한다",
                    "cra",
                    &active_rv,
                    &[],
                    &[json!({"v": "cra"})],
                );
                cas_s.flush_dirty().unwrap();
                // 메타데이터 파일들을 전부 지운 뒤 crb -> crc 진행 모사
                let _ = std::fs::remove_file(active_sem_state_path(&c_rb_dir));
                let _ = std::fs::remove_file(
                    crate::unit_cas::code_layers_path(&c_rb_dir, "cra").unwrap(),
                );
                prepare_sem_dir_for_run(&c_rb_dir, &format!("crb::{active_rv}"), None).unwrap();
                prepare_sem_dir_for_run(&c_rb_dir, &format!("crc::{active_rv}"), None).unwrap();
            } else {
                let cra_crb_p = dir.join(format!("cra_to_crb_{mode}.json"));
                std::fs::write(
                    &cra_crb_p,
                    serde_json::to_vec(
                        &crate::unit_cas::CodeDeltaSpec {
                            arith_changed: true,
                            ..Default::default()
                        }
                        .to_bound_json_value("cra", "crb"),
                    )
                    .unwrap(),
                )
                .unwrap();
                prepare_sem_dir_for_run(&c_rb_dir, &format!("crb::{active_rv}"), Some(&cra_crb_p))
                    .unwrap();
                prepare_sem_dir_for_run(&c_rb_dir, &format!("crc::{active_rv}"), None).unwrap();
                assert_eq!(
                    crate::unit_cas::resolve_code_delta_for_record(&c_rb_dir, "cra", "crc"),
                    None
                );
                let cra_layers_p = crate::unit_cas::code_layers_path(&c_rb_dir, "cra").unwrap();
                if mode == "corrupt" {
                    std::fs::write(&cra_layers_p, b"{corrupt_json").unwrap();
                } else {
                    std::fs::remove_file(&cra_layers_p).unwrap();
                }
            }

            // cra 로 롤백 준비 -> 손상/삭제 상태에서도 crc 에포크 승계나 영-델타 파생이 절대 일어나면 안 됨!
            prepare_sem_dir_for_run(&c_rb_dir, &format!("cra::{active_rv}"), None).unwrap();
            assert_eq!(
                crate::unit_cas::resolve_code_delta_for_record(&c_rb_dir, "crc", "cra"),
                None,
                "mode={mode}: _code_layers 손상·유실 롤백 시 crc -> cra 영-델타가 생성되면 안 됨 (B-R3-2)"
            );
            assert_eq!(
                crate::unit_cas::resolve_code_delta_for_record(&c_rb_dir, "cra", "crc"),
                None,
                "mode={mode}: _code_layers 손상·유실 롤백 직후 cra -> crc 영-델타가 해소되면 안 됨 (B-R3-2)"
            );
            // 다시 crc 로 재전진 후에도 cra <-> crc 는 반드시 None 유지!
            prepare_sem_dir_for_run(&c_rb_dir, &format!("crc::{active_rv}"), None).unwrap();
            assert_eq!(
                crate::unit_cas::resolve_code_delta_for_record(&c_rb_dir, "cra", "crc"),
                None,
                "mode={mode}: 재전진 후에도 cra -> crc 영-델타가 생성되면 안 됨 (B-R3-2)"
            );
        }

        // (5k) Round 3 N-R3-1: 동일 명시 비-영 `--code-delta` 재실행 시 에포크 멱등성 및 후속 세대 동치 보존 검증
        let idm_dir = dir.join("idempotent_explicit_delta_sem");
        std::fs::create_dir_all(&idm_dir).unwrap();
        prepare_sem_dir_for_run(&idm_dir, &format!("idm_a::{active_rv}"), None).unwrap();
        let idm_spec_p = dir.join("idm_a_to_b.json");
        std::fs::write(
            &idm_spec_p,
            serde_json::to_vec(
                &crate::unit_cas::CodeDeltaSpec::for_pred_rule(4, false)
                    .to_bound_json_value("idm_a", "idm_b"),
            )
            .unwrap(),
        )
        .unwrap();
        prepare_sem_dir_for_run(&idm_dir, &format!("idm_b::{active_rv}"), Some(&idm_spec_p))
            .unwrap();
        let ep_b_first = crate::unit_cas::load_code_layers(&idm_dir, "idm_b")
            .unwrap()
            .auto_zero_epoch;
        // 후속 비코어 세대 idm_c 가 idm_b 의 에포크를 승계
        prepare_sem_dir_for_run(&idm_dir, &format!("idm_c::{active_rv}"), None).unwrap();
        assert_eq!(
            crate::unit_cas::resolve_code_delta_for_record(&idm_dir, "idm_b", "idm_c"),
            Some(crate::unit_cas::CodeDeltaSpec::default())
        );
        // 동일 명시 --code-delta 로 idm_b 연속 재실행 -> 에포크 불변(멱등) & idm_b -> idm_c 동치 유지!
        prepare_sem_dir_for_run(&idm_dir, &format!("idm_b::{active_rv}"), Some(&idm_spec_p))
            .unwrap();
        prepare_sem_dir_for_run(&idm_dir, &format!("idm_b::{active_rv}"), Some(&idm_spec_p))
            .unwrap();
        let ep_b_rerun = crate::unit_cas::load_code_layers(&idm_dir, "idm_b")
            .unwrap()
            .auto_zero_epoch;
        assert_eq!(
            ep_b_first, ep_b_rerun,
            "동일 명시 비-영 --code-delta 재실행 시 auto_zero_epoch 가 회전하지 않고 멱등 유지되어야 함 (N-R3-1)"
        );
        assert_eq!(
            crate::unit_cas::resolve_code_delta_for_record(&idm_dir, "idm_b", "idm_c"),
            Some(crate::unit_cas::CodeDeltaSpec::default()),
            "동일 명시 --code-delta 재실행 후에도 후속 세대(idm_c)와의 에포크 동치가 유지되어야 함 (N-R3-1)"
        );

        // (5l) Round 4 A-B1 / B-B2 / A-N1 / A-N2 / A-N3 / B-N1:
        //      - 바인딩 커스텀 표 <-> 기본 표(`term_table: None`) 양방향 동일 version CAS·파일 격리 (A-B1)
        //      - 마커 경로 디렉터리 차단 시 fail-closed 및 깨진 심볼릭 링크 격리 (B-B2)
        //      - `report.loaded_subs` 수동 위조 + 숨긴 추가 치환 규칙 거부 (A-N3)
        //      - `seen_code_vers` 512개 상한 바운드 및 649 KiB 스냅샷 200회·대량 CAS 세대 스캔 성능 예산 (A-N1 / A-N2 / B-N1)
        let bidir_dir1 = dir.join("bidir_bound_to_default");
        std::fs::create_dir_all(&bidir_dir1).unwrap();
        let kb_prv1 =
            r#"{"version":1,"nouns":[],"substitutions":[{"find":"쪼개거나","to":"명칭"}]}"#;
        let tbl_prv1 = ksem_front::kterm::TermTable::from_json(kb_prv1).unwrap();
        persist_rules_snapshot(&bidir_dir1, "prv1", None, Some(kb_prv1)).unwrap();
        let cas_bd1 = crate::unit_cas::UnitCas::open(&bidir_dir1);
        let cold_default_item =
            analyze_item_cached_with_ctx("1. 회사의 쪼개거나 또는 변경", None).unwrap();
        let bound_first = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: "pcode1::prv1",
                term_table: Some(&tbl_prv1),
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&cas_bd1),
                stats: None,
            }),
        )
        .unwrap();
        let default_after_bound = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: "pcode1::prv1",
                term_table: None,
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&cas_bd1),
                stats: None,
            }),
        )
        .unwrap();
        assert_ne!(
            bound_first.1, default_after_bound.1,
            "바인딩 커스텀 표 실행 뒤 동일 version 으로 기본 표(None) 호출 시 커스텀 CAS 결과가 반환되면 절대 안 됨 (A-B1)"
        );
        assert_eq!(
            default_after_bound.1, cold_default_item.1,
            "기본 표(None) 호출은 반드시 콜드 기본 표 결과와 일치해야 함 (A-B1)"
        );

        // 역방향 1 (커스텀 스냅샷 먼저 영속화 -> 기본 표 None 먼저 실행 -> 동일 version 바인딩 커스텀 표 실행)
        let bidir_dir2_pre = dir.join("bidir_presnap_default_to_bound");
        std::fs::create_dir_all(&bidir_dir2_pre).unwrap();
        persist_rules_snapshot(&bidir_dir2_pre, "prv1", None, Some(kb_prv1)).unwrap();
        let cas_bd2_pre = crate::unit_cas::UnitCas::open(&bidir_dir2_pre);
        let def_on_presnap = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: "pcode1::prv1",
                term_table: None,
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&cas_bd2_pre),
                stats: None,
            }),
        )
        .unwrap();
        assert_eq!(def_on_presnap.1, cold_default_item.1);
        let bound_after_def_presnap = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: "pcode1::prv1",
                term_table: Some(&tbl_prv1),
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&cas_bd2_pre),
                stats: None,
            }),
        )
        .unwrap();
        assert_eq!(
            bound_after_def_presnap.1, bound_first.1,
            "커스텀 스냅샷 영속화 상태에서 기본 표(None) 먼저 실행 후 바인딩 커스텀 표 실행 시 기본 표 결과가 CAS 에 오염되면 안 됨 (A-B1)"
        );

        // 역방향 2 (스냅샷 없는 상태에서 기본 표 None 먼저 -> 이후 커스텀 스냅샷 재바인딩 -> 동일 version 바인딩 커스텀 표)
        let bidir_dir2 = dir.join("bidir_default_to_bound");
        std::fs::create_dir_all(&bidir_dir2).unwrap();
        let cas_bd2 = crate::unit_cas::UnitCas::open(&bidir_dir2);
        let default_first = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: "pcode1::prv1",
                term_table: None,
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&cas_bd2),
                stats: None,
            }),
        )
        .unwrap();
        assert_eq!(default_first.1, cold_default_item.1);
        let unbound_after_def = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: "pcode1::prv1",
                term_table: Some(&tbl_prv1),
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&cas_bd2),
                stats: None,
            }),
        )
        .unwrap();
        assert_eq!(unbound_after_def.1, bound_first.1);
        persist_rules_snapshot(&bidir_dir2, "prv1", None, Some(kb_prv1)).unwrap();
        let rebound_after_def = analyze_item_cached_with_ctx(
            "1. 회사의 쪼개거나 또는 변경",
            Some(&SemExecCtx {
                version: "pcode1::prv1",
                term_table: Some(&tbl_prv1),
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&cas_bd2),
                stats: None,
            }),
        )
        .unwrap();
        assert_eq!(
            rebound_after_def.1, bound_first.1,
            "기본 표 실행 뒤 동일 심볼릭 rules_ver 를 커스텀 스냅샷으로 바인딩해도 기본 표 CAS 오염이 남아 있으면 안 됨 (A-B1)"
        );

        // A-N3: 공개 가변 필드 `report.loaded_subs` 를 스냅샷 개수로 위조하고 숨긴 추가 치환을 넣은 표 거부 검증
        let mut forged_tbl = ksem_front::kterm::TermTable::from_entries(
            vec![],
            vec![
                ("쪼개거나".into(), "명칭".into()),
                ("나누거나".into(), "존립기간".into()),
            ],
        );
        forged_tbl.report.loaded_subs = 1;
        let forged_res = analyze_item_cached_with_ctx(
            "1. 회사의 나누거나 또는 변경",
            Some(&SemExecCtx {
                version: "pcode1::prv1",
                term_table: Some(&forged_tbl),
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&cas_bd1),
                stats: None,
            }),
        )
        .unwrap();
        let clean_bound_res = analyze_item_cached_with_ctx(
            "1. 회사의 나누거나 또는 변경",
            Some(&SemExecCtx {
                version: "pcode1::prv1",
                term_table: Some(&tbl_prv1),
                delta_filter: None,
                code_delta: None,
                unit_cas: Some(&cas_bd1),
                stats: None,
            }),
        )
        .unwrap();
        assert_ne!(
            forged_res.1, clean_bound_res.1,
            "report.loaded_subs 를 위조한 표가 UnitCas 를 오염시키거나 바인딩 표와 혼동되면 안 됨 (A-N3)"
        );

        // B-B2: 마커 기록 실패(비어 있지 않은 디렉터리 차단) 시 fail-closed 검증 및 Unix 깨진 심볼릭 링크 교체 검증
        let fail_closed_sem = dir.join("marker_fail_closed_sem");
        std::fs::create_dir_all(&fail_closed_sem).unwrap();
        let blocker_dir = unbound_table_marker_path(&fail_closed_sem, "L54TBL");
        std::fs::create_dir_all(blocker_dir.join("child")).unwrap();
        let w_blocked = worker_with_ctx(
            &law_custom_tbl,
            &Env {
                sem_dir: &fail_closed_sem,
                version: shared_ver,
                style: Style::Std,
                chains: None,
                knp: None,
                ord_deleg: None,
                rec: None,
                compute_penalty: false,
            },
            Some(&SemExecCtx {
                version: shared_ver,
                term_table: Some(&tbl_sub_a),
                delta_filter: None,
                code_delta: None,
                unit_cas: None,
                stats: None,
            }),
        );
        assert!(
            w_blocked.err.is_some(),
            "비바인딩 마커 기록 실패 시 fail-closed 오류를 반환해야 함 (B-B2)"
        );
        assert!(
            !fail_closed_sem.join("L54TBL.jsonl").exists(),
            "마커 기록 실패 시 마커 없는 커스텀 산출물 파일이 디스크에 남으면 안 됨 (B-B2)"
        );
        std::fs::remove_dir_all(&blocker_dir).unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                fail_closed_sem.join("nonexistent_dir/target"),
                &blocker_dir,
            )
            .unwrap();
            let w_dangling_custom = worker_with_ctx(
                &law_custom_tbl,
                &Env {
                    sem_dir: &fail_closed_sem,
                    version: shared_ver,
                    style: Style::Std,
                    chains: None,
                    knp: None,
                    ord_deleg: None,
                    rec: None,
                    compute_penalty: false,
                },
                Some(&SemExecCtx {
                    version: shared_ver,
                    term_table: Some(&tbl_sub_a),
                    delta_filter: None,
                    code_delta: None,
                    unit_cas: None,
                    stats: None,
                }),
            );
            assert!(w_dangling_custom.err.is_none());
            let w_dangling_def = worker_with_ctx(
                &law_custom_tbl,
                &Env {
                    sem_dir: &fail_closed_sem,
                    version: shared_ver,
                    style: Style::Std,
                    chains: None,
                    knp: None,
                    ord_deleg: None,
                    rec: None,
                    compute_penalty: false,
                },
                None,
            );
            assert!(
                w_dangling_def.err.is_none() && !w_dangling_def.cached,
                "미리 놓인 깨진 심볼릭 링크 마커가 있어도 후속 기본 표 실행은 절대 커스텀 산출물을 Exact 로 재사용하면 안 됨 (B-B2)"
            );
            assert_eq!(
                std::fs::read_to_string(fail_closed_sem.join("L54TBL.jsonl")).unwrap(),
                bytes_tbl_def
            );
        }

        // A-N2: seen_code_vers 512개 상한 바운드 검증 (256 KiB 상한 미만 유지 및 정상 재적재)
        let cap_sem = dir.join("seen_cap_sem");
        std::fs::create_dir_all(&cap_sem).unwrap();
        let mut many_seen = Vec::with_capacity(600);
        for idx in 0..600usize {
            many_seen.push(format!("gen_long_code_version_token_{idx:04}"));
        }
        many_seen.drain(0..(many_seen.len() - MAX_SEEN_CODE_VERS));
        let seeded_st = ActiveSemState {
            code_ver: "gen_long_code_version_token_0599".into(),
            rules_ver: active_rv.clone(),
            unit_core_hash: "core_h".into(),
            auto_zero_epoch: mint_epoch_token("cap_seed"),
            seen_code_vers: many_seen,
        };
        let seeded_bytes = serde_json::to_vec(&json!({
            "schema": 2,
            "code_ver": seeded_st.code_ver,
            "rules_ver": seeded_st.rules_ver,
            "unit_core_hash": seeded_st.unit_core_hash,
            "auto_zero_epoch": seeded_st.auto_zero_epoch,
            "seen_code_vers": seeded_st.seen_code_vers,
            "state_sha256": seeded_st.compute_sha256(),
        }))
        .unwrap();
        std::fs::write(active_sem_state_path(&cap_sem), &seeded_bytes).unwrap();
        for idx in 600..610usize {
            prepare_sem_dir_for_run(
                &cap_sem,
                &format!("gen_long_code_version_token_{idx:04}::{active_rv}"),
                None,
            )
            .unwrap();
        }
        let reloaded_st =
            read_active_sem_state(&cap_sem).expect("bounded _active_sem_state must reload cleanly");
        assert_eq!(reloaded_st.seen_code_vers.len(), MAX_SEEN_CODE_VERS);
        assert!(
            std::fs::metadata(active_sem_state_path(&cap_sem))
                .unwrap()
                .len()
                < crate::unit_cas::MAX_SMALL_SPEC_BYTES
        );

        // A-N1 & B-N1: 대형(649 KiB) 바인딩 스냅샷 200회 유닛 호출 및 다수 CAS 레코드 신규 세대 prepare 성능 검증
        if let Some(full_kb_s) = active_default_kb_str() {
            let perf_sem = dir.join("perf_649kb_sem");
            std::fs::create_dir_all(&perf_sem).unwrap();
            persist_rules_snapshot(&perf_sem, &active_rv, None, Some(full_kb_s)).unwrap();
            let full_tbl = ksem_front::kterm::TermTable::from_json(full_kb_s).unwrap();
            let perf_cas = crate::unit_cas::UnitCas::open(&perf_sem);
            // worker_with_ctx 법령 파일 양방향 격리 검증 (바인딩 커스텀 -> 기본 표 None, 기본 표 None -> 바인딩 커스텀)
            let w_bidir1 = dir.join("worker_bidir_bound_to_def");
            std::fs::create_dir_all(&w_bidir1).unwrap();
            persist_rules_snapshot(&w_bidir1, "prv1", None, Some(kb_prv1)).unwrap();
            let w_b1 = worker_with_ctx(
                &law_custom_tbl,
                &Env {
                    sem_dir: &w_bidir1,
                    version: "pcode1::prv1",
                    style: Style::Std,
                    chains: None,
                    knp: None,
                    ord_deleg: None,
                    rec: None,
                    compute_penalty: false,
                },
                Some(&SemExecCtx {
                    version: "pcode1::prv1",
                    term_table: Some(&tbl_prv1),
                    delta_filter: None,
                    code_delta: None,
                    unit_cas: None,
                    stats: None,
                }),
            );
            assert!(w_b1.err.is_none() && !w_b1.cached);
            let bytes_w_bound = std::fs::read_to_string(w_bidir1.join("L54TBL.jsonl")).unwrap();
            let w_d_after_b = worker_with_ctx(
                &law_custom_tbl,
                &Env {
                    sem_dir: &w_bidir1,
                    version: "pcode1::prv1",
                    style: Style::Std,
                    chains: None,
                    knp: None,
                    ord_deleg: None,
                    rec: None,
                    compute_penalty: false,
                },
                None,
            );
            assert!(
                w_d_after_b.err.is_none() && !w_d_after_b.cached,
                "바인딩 커스텀 worker_with_ctx 산출물을 기본 표(None)가 Exact 캐시 히트하면 절대 안 됨 (A-B1)"
            );
            let bytes_w_def_after = std::fs::read_to_string(w_bidir1.join("L54TBL.jsonl")).unwrap();
            assert_ne!(bytes_w_bound, bytes_w_def_after);

            for idx in 0..20_000usize {
                perf_cas.store_text(
                    &format!("성능검증문장 {idx} 시장은 계획을 수립하여야 한다"),
                    "perf_c0",
                    &active_rv,
                    &[],
                    &[json!({"i": idx})],
                );
            }
            perf_cas.flush_dirty().unwrap();
            let perf_ver = format!("perf_c0::{active_rv}");
            let t_200 = std::time::Instant::now();
            for _ in 0..200usize {
                let _ = analyze_item_cached_with_ctx(
                    "1. 회사의 명칭 또는 변경",
                    Some(&SemExecCtx {
                        version: &perf_ver,
                        term_table: Some(&full_tbl),
                        delta_filter: None,
                        code_delta: None,
                        unit_cas: Some(&perf_cas),
                        stats: None,
                    }),
                )
                .unwrap();
            }
            let elapsed_200_ms = t_200.elapsed().as_secs_f64() * 1000.0;
            let t_prep = std::time::Instant::now();
            prepare_sem_dir_for_run(&perf_sem, &format!("perf_c1_brand_new::{active_rv}"), None)
                .unwrap();
            let elapsed_prep_ms = t_prep.elapsed().as_secs_f64() * 1000.0;
            eprintln!(
                "[54-perf] bound_649kb_200_calls_ms={elapsed_200_ms:.2} new_gen_prepare_20k_cas_ms={elapsed_prep_ms:.2}"
            );
            assert!(
                elapsed_200_ms < 2500.0,
                "649 KiB 바인딩 스냅샷 200회 호출이 과도하게 느림: {elapsed_200_ms:.2}ms (A-N1)"
            );
            assert!(
                elapsed_prep_ms < 1000.0,
                "20,000건 CAS 신규 세대 prepare_sem_dir_for_run 이 과도하게 느림: {elapsed_prep_ms:.2}ms (A-N1/B-N1)"
            );
        }

        // (5m) Round 5 A-B1/B-B2, A-B2/B-B1, A-N2, A-N3:
        //      - 원장 삭제(레거시 CAS) 및 cas_purge_rules_ver 후 다른 샤드 부분 플러시에서도 기존 세대 증거 보존 (A-B1 / B-B2)
        //      - 스냅샷 삭제/손상 후 동일 심볼릭 version 기본 표(None) 호출 시 바인딩 커스텀 CAS·법령 파일 오염 재사용 차단 및 콜드 일치 (A-B2 / B-B1)
        //      - `_unit_cas` 존재 + 20번째 법령 메타에만 과거 세대 증거가 있을 때 롤백 영-델타 차단 (A-N2)
        {
            let ledger_dir = dir.join("ledger_partial_flush_sem");
            std::fs::create_dir_all(&ledger_dir).unwrap();
            {
                let cas1 = crate::unit_cas::UnitCas::open(&ledger_dir);
                cas1.store_text(
                    "원장검증문장 알파 장관은 고시한다",
                    "c_old",
                    &active_rv,
                    &[],
                    &[json!({"g":"old"})],
                );
                cas1.flush_dirty().unwrap();
            }
            assert!(crate::unit_cas::cas_has_any_record_for_code_ver(
                &ledger_dir,
                "c_old"
            ));
            // 원장 삭제(레거시 _unit_cas 모사) 후 새 UnitCas 인스턴스로 다른 샤드에 c_new 만 부분 플러시
            let ledger_file = ledger_dir.join("_unit_cas").join("_cas_code_vers.json");
            std::fs::remove_file(&ledger_file).unwrap();
            {
                let cas2 = crate::unit_cas::UnitCas::open(&ledger_dir);
                cas2.store_text(
                    "원장검증문장 베타 시장은 보고한다",
                    "c_new",
                    &active_rv,
                    &[],
                    &[json!({"g":"new"})],
                );
                cas2.flush_dirty().unwrap();
            }
            assert!(
                crate::unit_cas::cas_has_any_record_for_code_ver(&ledger_dir, "c_old"),
                "원장 삭제/레거시 상태에서 부분 플러시 후에도 기존 샤드의 c_old 세대 증거가 반드시 검출되어야 함 (Round 5 A-B1/B-B2)"
            );
            assert!(crate::unit_cas::cas_has_any_record_for_code_ver(
                &ledger_dir,
                "c_new"
            ));

            // 스냅샷 삭제 후 기본 표(None) 호출 대조 (UnitCas + worker_with_ctx 법령 파일 모두 콜드 기본 표와 일치해야 함)
            let del_snap_dir = dir.join("deleted_snap_bound_to_default");
            std::fs::create_dir_all(&del_snap_dir).unwrap();
            let snap_prv1_p =
                persist_rules_snapshot(&del_snap_dir, "prv1", None, Some(kb_prv1)).unwrap();
            let cas_del = crate::unit_cas::UnitCas::open(&del_snap_dir);
            let bound_before_del = analyze_item_cached_with_ctx(
                "1. 회사의 쪼개거나 또는 변경",
                Some(&SemExecCtx {
                    version: "pcode1::prv1",
                    term_table: Some(&tbl_prv1),
                    delta_filter: None,
                    code_delta: None,
                    unit_cas: Some(&cas_del),
                    stats: None,
                }),
            )
            .unwrap();
            let w_bound_del = worker_with_ctx(
                &law_custom_tbl,
                &Env {
                    sem_dir: &del_snap_dir,
                    version: "pcode1::prv1",
                    style: Style::Std,
                    chains: None,
                    knp: None,
                    ord_deleg: None,
                    rec: None,
                    compute_penalty: false,
                },
                Some(&SemExecCtx {
                    version: "pcode1::prv1",
                    term_table: Some(&tbl_prv1),
                    delta_filter: None,
                    code_delta: None,
                    unit_cas: Some(&cas_del),
                    stats: None,
                }),
            );
            assert!(w_bound_del.err.is_none());
            let bound_law_bytes =
                std::fs::read_to_string(del_snap_dir.join("L54TBL.jsonl")).unwrap();

            // _rules_snap_prv1.json 삭제!
            std::fs::remove_file(&snap_prv1_p).unwrap();
            assert!(
                !default_table_matches_version(&del_snap_dir, "pcode1::prv1"),
                "스냅샷 삭제 상태에서 기존 산출물이 남아 있으면 읽기 전용 기본 표 호환 판정은 반드시 false 여야 함 (Round 5 B-B1)"
            );
            let def_after_snap_del = analyze_item_cached_with_ctx(
                "1. 회사의 쪼개거나 또는 변경",
                Some(&SemExecCtx {
                    version: "pcode1::prv1",
                    term_table: None,
                    delta_filter: None,
                    code_delta: None,
                    unit_cas: Some(&cas_del),
                    stats: None,
                }),
            )
            .unwrap();
            assert_ne!(def_after_snap_del.1, bound_before_del.1);
            assert_eq!(
                def_after_snap_del.1, cold_default_item.1,
                "스냅샷 삭제 후 기본 표(None) 호출은 바인딩 커스텀 CAS 를 축출하고 콜드 기본 표 결과와 일치해야 함 (Round 5 A-B2/B-B1)"
            );
            let w_def_after_del = worker_with_ctx(
                &law_custom_tbl,
                &Env {
                    sem_dir: &del_snap_dir,
                    version: "pcode1::prv1",
                    style: Style::Std,
                    chains: None,
                    knp: None,
                    ord_deleg: None,
                    rec: None,
                    compute_penalty: false,
                },
                None,
            );
            assert!(
                w_def_after_del.err.is_none() && !w_def_after_del.cached,
                "스냅샷 삭제 후 기본 표 worker_with_ctx 는 옛 바인딩 커스텀 법령 파일을 재사용하면 안 됨 (Round 5 A-B2/B-B1)"
            );
            assert_ne!(
                std::fs::read_to_string(del_snap_dir.join("L54TBL.jsonl")).unwrap(),
                bound_law_bytes
            );

            // A-N2: _unit_cas 디렉터리가 존재하고 25번째 법령 메타에만 과거 세대 증거가 있어도 전수 스캔으로 검출되어야 함
            let law25_dir = dir.join("law25_evidence_sem");
            std::fs::create_dir_all(law25_dir.join("_unit_cas")).unwrap();
            for i in 0..24usize {
                std::fs::write(
                    law25_dir.join(format!("L{i:03}.jsonl")),
                    format!("{{\"_meta\":true,\"version\":\"other_cv::{active_rv}\"}}\n"),
                )
                .unwrap();
            }
            std::fs::write(
                law25_dir.join("L999.jsonl"),
                format!("{{\"_meta\":true,\"version\":\"target_cv25::{active_rv}\"}}\n"),
            )
            .unwrap();
            assert!(
                has_prior_generation_evidence(&law25_dir, "target_cv25", None),
                "_unit_cas 디렉터리 존재 시에도 16개 이후 법령 메타의 과거 세대 증거가 누락되면 안 됨 (Round 5 A-N2)"
            );
        }

        // Round 5 B2 동시 호출: 스냅샷 부재 시 병렬 작업자의 축출·재바인딩이 직렬화되어
        // 한 작업자가 만든 스냅샷을 다른 작업자가 뒤늦게 지우거나 새 파일을 축출하지 않는다.
        let conc_dir = dir.join("concurrent_rebind");
        std::fs::create_dir_all(&conc_dir).unwrap();
        persist_rules_snapshot(&conc_dir, "prv1", None, Some(kb_prv1)).unwrap();
        std::fs::write(
            conc_dir.join("L54CONC.jsonl"),
            "{\"_meta\":true,\"version\":\"pcode1::prv1\"}\n",
        )
        .unwrap();
        std::fs::remove_file(rules_snapshot_path(&conc_dir, "prv1").unwrap()).unwrap();
        let mut handles = Vec::new();
        for _ in 0..8 {
            let d = conc_dir.clone();
            handles.push(std::thread::spawn(move || {
                default_table_matches_rules_ver(&d, "prv1")
            }));
        }
        for h in handles {
            assert!(
                h.join().unwrap(),
                "동시 기본 표 재바인딩이 모두 성공해야 함"
            );
        }
        assert!(
            !conc_dir.join("L54CONC.jsonl").exists(),
            "스냅샷 삭제 후 기존 바인딩 커스텀 법령 파일이 축출되어야 함"
        );
        assert!(default_table_matches_version(&conc_dir, "pcode1::prv1"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #54 Round 6 N1: `peek_cached_file_version_axes` 첫 줄 읽기는 상한(`MAX_META_FIRST_LINE_BYTES`)을
    /// 넘기면 메모리를 계속 키우지 않고 메타 없음(`None`)으로 처리해야 한다(INV-07).
    #[test]
    fn round6_peek_meta_first_line_read_is_capped() {
        let dir = tmp_dir("peek_meta_cap");
        let ok = dir.join("ok.jsonl");
        std::fs::write(&ok, "{\"_meta\":true,\"version\":\"codeA::prv_ok\"}\n").unwrap();
        assert_eq!(
            peek_cached_file_version_axes(&ok),
            Some(("codeA".to_string(), "prv_ok".to_string()))
        );

        // 상한 이하의 정상 메타는 그대로 파싱된다.
        let edge = dir.join("edge.jsonl");
        let pad = "x".repeat((MAX_META_FIRST_LINE_BYTES as usize) - 80);
        let edge_line =
            format!("{{\"_meta\":true,\"version\":\"codeB::prv_edge\",\"pad\":\"{pad}\"}}\n");
        std::fs::write(&edge, &edge_line).unwrap();
        assert_eq!(
            peek_cached_file_version_axes(&edge),
            Some(("codeB".to_string(), "prv_edge".to_string()))
        );

        // 상한을 넘는 첫 줄(개행 없음·거대 패딩)은 읽지 않고 None 으로 거부한다.
        let huge = dir.join("huge.jsonl");
        let huge_pad = "y".repeat((MAX_META_FIRST_LINE_BYTES as usize) + 1024);
        let huge_line =
            format!("{{\"_meta\":true,\"version\":\"codeC::prv_huge\",\"pad\":\"{huge_pad}\"}}\n");
        std::fs::write(&huge, &huge_line).unwrap();
        assert_eq!(
            peek_cached_file_version_axes(&huge),
            None,
            "상한 초과 첫 줄은 메타로 인정하지 않아야 함 (Round 6 N1)"
        );
        // 상한 초과 메타 파일은 산출물 증거로는 잡히고(과잉 무효화 방향) 기본 표 호환으로는 판정하지 않는다.
        assert!(!sem_file_matches_default_table(&dir, "huge"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn issue_103_no_sem_paras_reason_fulltext_excluded_annex_kept_inv10() {
        // #103 가상 판결: 주문은 분석, 이유(19*SEC) 반대의견 항은 규범 레코드 0건.
        let id = json!("PREC103");
        let reason = json!({
            "code": 1_900_000_000i64, "title": "이유", "text": "이유",
            "deleted": false, "no_sem": true, "no_sem_paras": true,
            "paras": [
                {"no": 1, "text": "임대인은 보증금을 반환하여야 한다.", "items": [], "deleted": false},
                {"no": 2, "text": "대법관 갑의 반대의견은 다음과 같다. 임대인은 보증금을 반환하여서는 아니 된다.", "items": [], "deleted": false}
            ]
        });
        assert!(art_no_sem_paras(&reason));
        assert!(
            sem_article(&id, &reason).unwrap().is_empty(),
            "이유 항 레코드 0건이어야 한다"
        );

        // 구 생산자 폴백: 키 없음 + no_sem + 19..20*SEC 구간이면 fail-closed 제외.
        let mut old_reason = reason.clone();
        old_reason.as_object_mut().unwrap().remove("no_sem_paras");
        assert!(
            art_no_sem_paras(&old_reason),
            "구 JSONL 이유도 폴백으로 제외"
        );
        assert!(sem_article(&id, &old_reason).unwrap().is_empty());
        let mut old_full = old_reason.clone();
        old_full["code"] = json!(2_000_000_000i64);
        assert!(art_no_sem_paras(&old_full), "전문(20*SEC) 폴백 제외");

        // 음성 대조 1: 별표(6*SEC, no_sem=true, 키 없음)는 항 분석 유지.
        let annex = json!({
            "code": 600_000_000i64, "title": "기준표", "text": "기준표",
            "deleted": false, "no_sem": true,
            "paras": [{"no": 1, "text": "사업자는 안전기준을 준수하여야 한다.", "items": [], "deleted": false}]
        });
        assert!(!art_no_sem_paras(&annex));
        assert!(
            !sem_article(&id, &annex).unwrap().is_empty(),
            "별표 항은 분석돼야 한다"
        );

        // 음성 대조 2: 명시 false / "false" 문자열은 제외하지 않는다.
        let mut explicit_false = reason.clone();
        explicit_false["no_sem_paras"] = json!(false);
        assert!(!art_no_sem_paras(&explicit_false));
        assert!(!sem_article(&id, &explicit_false).unwrap().is_empty());
        let mut string_false = reason.clone();
        string_false["no_sem_paras"] = json!("false");
        assert!(
            !art_no_sem_paras(&string_false),
            "\"false\" 문자열 오판 금지"
        );

        // 양성 대조: 주문(1*SEC)은 기존대로 분석된다.
        let order = json!({
            "code": 100_000_000i64, "title": "주문", "text": "",
            "deleted": false,
            "paras": [{"no": 1, "text": "상고를 기각한다. 임대인은 보증금을 반환하여야 한다.", "items": [], "deleted": false}]
        });
        assert!(!sem_article(&id, &order).unwrap().is_empty());

        // 캐시 무효화: SEM_FORMAT 상향 고정.
        assert_eq!(crate::SEM_FORMAT, b"sem-format-5");
    }
}
