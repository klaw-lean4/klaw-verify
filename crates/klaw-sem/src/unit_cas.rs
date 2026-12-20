//! 디스크 영속 256-샤드 3단 정규화 유닛 CAS (`<sem_dir>/_unit_cas/b_<00..ff>.pack`, `#37` / `#54`).
//!
//! - L1: 매칭 술어 규칙 인덱스 비트셋(`pred_rules_mask`) + 산술 표현식 포함 여부(`has_arith`)
//! - L2: 정규화 어절 품사 격자 해시(`token_lattice_hash`, 태거 변경 시 실시간 어휘 격자 재검증)
//! - L3: 사용된 CFG 단말 비트마스크(`used_cfg_terminals_mask`)
//! - 폴백 불변성: `all_primary_invariant == true` 유닛은 `rules_ver` 변경과 무관하게 즉시 재사용하며,
//!   폴백/실패 유닛은 `rules_ver` 일치 또는 `DeltaRuleFilter` 미매칭(`!may_affect`)일 때만 재사용한다.
//! - 무결성(`INV-03`/`INV-06`/`INV-07`): `KLWUC01\0` 매직 + 32 MiB 상한 + 정렬 인코딩 + SHA-256 봉투,
//!   버전·체크섬 바인딩된 schema-v2 `CodeDeltaSpec`, 세대 번호(`gen_id`) 배치 가드, 손상 샤드 경고·격리.

use indexmap::IndexMap;
use ksem_front::{DeltaRuleFilter, Provenance12, UnitProvenanceSummary};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, Weak};

pub const NUM_SHARDS: usize = 256;
pub const MAX_ENTRIES_PER_SHARD: usize = 4096;
pub const MAX_PAYLOAD_BYTES: usize = 256 * 1024;
/// 단일 샤드 파일 크기 상한(32 MiB, `#54` N4): 비정상 거대 파일로 인한 메모리 폭증을 차단한다.
pub const MAX_SHARD_FILE_BYTES: u64 = 32 * 1024 * 1024;

const PACK_MAGIC: &[u8; 8] = b"KLWUC01\0";
const HEADER_LEN: usize = 8 + 4 + 8 + 32;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static BATCH_GEN_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum UnitKind {
    Text = 0,
    Item = 1,
}

impl UnitKind {
    fn from_u8(b: u8) -> Result<Self, String> {
        match b {
            0 => Ok(Self::Text),
            1 => Ok(Self::Item),
            other => Err(format!("invalid unit_kind byte: {other}")),
        }
    }
}

/// `code_ver` 부분 수정 시 L1/L2/L3 3단 게이트로 무효화 범위를 한정하는 명세 (`#37` / `#54`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CodeDeltaSpec {
    /// L1: 변경된 술어 규칙 인덱스(`pred_rule_code`, 0..128) 비트마스크.
    pub changed_pred_rules_mask: u128,
    /// L1: `karith` 산술 평가기 변경 여부.
    pub arith_changed: bool,
    /// L2: 품사 태거(`compute_tags` / `pytables`) 변경 여부 (참이면 실시간 격자 해시 대조).
    pub tagger_changed: bool,
    /// L3: 변경된 CFG 생성규칙/의미 평가 액션 관련 단말 비트마스크(`0..NUM_TERMINALS`).
    pub changed_cfg_terminals_mask: u32,
    /// 기존 `!ok` 실패 유닛을 구제할 수 있는 문법·술어 확장 여부.
    pub may_rescue_failures: bool,
}

pub fn compute_code_delta_sha256(
    old_code_ver: &str,
    new_code_ver: &str,
    spec: &CodeDeltaSpec,
) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-code-delta-v2\0");
    h.update((old_code_ver.len() as u32).to_le_bytes());
    h.update(old_code_ver.as_bytes());
    h.update((new_code_ver.len() as u32).to_le_bytes());
    h.update(new_code_ver.as_bytes());
    h.update(spec.changed_pred_rules_mask.to_le_bytes());
    h.update([
        u8::from(spec.arith_changed),
        u8::from(spec.tagger_changed),
        u8::from(spec.may_rescue_failures),
    ]);
    h.update(spec.changed_cfg_terminals_mask.to_le_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

impl CodeDeltaSpec {
    pub fn for_pred_rule(pred_rule_idx: u16, may_rescue_failures: bool) -> Self {
        let bit = 1u128 << (pred_rule_idx.min(127) as u32);
        Self {
            changed_pred_rules_mask: bit,
            arith_changed: false,
            tagger_changed: false,
            changed_cfg_terminals_mask: 0,
            may_rescue_failures,
        }
    }

    pub fn for_cfg_terminals(cfg_mask: u32, may_rescue_failures: bool) -> Self {
        Self {
            changed_pred_rules_mask: 0,
            arith_changed: false,
            tagger_changed: false,
            changed_cfg_terminals_mask: cfg_mask,
            may_rescue_failures,
        }
    }

    pub fn tagger_only() -> Self {
        Self {
            changed_pred_rules_mask: 0,
            arith_changed: false,
            tagger_changed: true,
            changed_cfg_terminals_mask: 0,
            may_rescue_failures: false,
        }
    }

    fn parse_core_fields(obj: &serde_json::Map<String, Value>) -> Result<Self, String> {
        let hex_s = obj
            .get("changed_pred_rules_mask_hex")
            .and_then(|x| x.as_str())
            .ok_or_else(|| "missing changed_pred_rules_mask_hex".to_string())?;
        if hex_s.len() > 32 || hex_s.is_empty() {
            return Err("invalid changed_pred_rules_mask_hex length".into());
        }
        let pred_mask = u128::from_str_radix(hex_s, 16)
            .map_err(|e| format!("invalid changed_pred_rules_mask_hex: {e}"))?;
        let arith_changed = obj
            .get("arith_changed")
            .and_then(|x| x.as_bool())
            .ok_or_else(|| "missing arith_changed".to_string())?;
        let tagger_changed = obj
            .get("tagger_changed")
            .and_then(|x| x.as_bool())
            .ok_or_else(|| "missing tagger_changed".to_string())?;
        let cfg_u64 = obj
            .get("changed_cfg_terminals_mask")
            .and_then(|x| x.as_u64())
            .ok_or_else(|| "missing changed_cfg_terminals_mask".to_string())?;
        let cfg_mask = u32::try_from(cfg_u64)
            .map_err(|_| "changed_cfg_terminals_mask u32 overflow".to_string())?;
        let may_rescue_failures = obj
            .get("may_rescue_failures")
            .and_then(|x| x.as_bool())
            .ok_or_else(|| "missing may_rescue_failures".to_string())?;
        Ok(Self {
            changed_pred_rules_mask: pred_mask,
            arith_changed,
            tagger_changed,
            changed_cfg_terminals_mask: cfg_mask,
            may_rescue_failures,
        })
    }

    /// `--code-delta <SPEC.json>` 외부 입력 파일 파싱용(schema 1 또는 2 허용, 이후 버전 바인딩·서명해 저장).
    pub fn from_cli_json_value(v: &Value) -> Result<(Self, Option<String>), String> {
        let obj = v
            .as_object()
            .ok_or_else(|| "code_delta JSON must be object".to_string())?;
        match obj.get("schema").and_then(|x| x.as_u64()) {
            Some(1 | 2) => {}
            other => return Err(format!("unsupported code_delta schema: {other:?}")),
        }
        let spec = Self::parse_core_fields(obj)?;
        let old_cv = match obj.get("old_code_ver") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if is_safe_ver_token(s) => Some(s.clone()),
            Some(_) => return Err("invalid old_code_ver in code_delta JSON".into()),
        };
        Ok((spec, old_cv))
    }

    pub fn to_bound_json_value(&self, old_code_ver: &str, new_code_ver: &str) -> Value {
        let sha = compute_code_delta_sha256(old_code_ver, new_code_ver, self);
        json!({
            "schema": 2,
            "old_code_ver": old_code_ver,
            "new_code_ver": new_code_ver,
            "changed_pred_rules_mask_hex": format!("{:032x}", self.changed_pred_rules_mask),
            "arith_changed": self.arith_changed,
            "tagger_changed": self.tagger_changed,
            "changed_cfg_terminals_mask": self.changed_cfg_terminals_mask,
            "may_rescue_failures": self.may_rescue_failures,
            "spec_sha256": sha,
        })
    }

    pub fn from_bound_json_value(
        v: &Value,
        expect_old_code_ver: &str,
        expect_new_code_ver: &str,
    ) -> Result<Self, String> {
        let obj = v
            .as_object()
            .ok_or_else(|| "code_delta JSON must be object".to_string())?;
        if obj.get("schema").and_then(|x| x.as_u64()) != Some(2) {
            return Err("code_delta schema != 2".into());
        }
        if obj.get("old_code_ver").and_then(|x| x.as_str()) != Some(expect_old_code_ver) {
            return Err("code_delta old_code_ver mismatch".into());
        }
        if obj.get("new_code_ver").and_then(|x| x.as_str()) != Some(expect_new_code_ver) {
            return Err("code_delta new_code_ver mismatch".into());
        }
        let stored_sha = obj
            .get("spec_sha256")
            .and_then(|x| x.as_str())
            .ok_or_else(|| "missing spec_sha256".to_string())?;
        let spec = Self::parse_core_fields(obj)?;
        let want_sha = compute_code_delta_sha256(expect_old_code_ver, expect_new_code_ver, &spec);
        if stored_sha != want_sha {
            return Err("code_delta spec_sha256 mismatch".into());
        }
        Ok(spec)
    }
}

pub fn is_safe_ver_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

pub fn code_delta_path(sem_dir: &Path, old_code_ver: &str, new_code_ver: &str) -> Option<PathBuf> {
    if !is_safe_ver_token(old_code_ver) || !is_safe_ver_token(new_code_ver) {
        return None;
    }
    Some(sem_dir.join(format!("_code_delta_{old_code_ver}_to_{new_code_ver}.json")))
}

type SpecCacheKey = (PathBuf, String, String);
static CODE_DELTA_SPEC_CACHE: LazyLock<Mutex<HashMap<SpecCacheKey, CodeDeltaSpec>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn evict_cached_code_delta(sem_dir: &Path, old_code_ver: &str, new_code_ver: &str) {
    let key = (
        sem_dir.to_path_buf(),
        old_code_ver.to_string(),
        new_code_ver.to_string(),
    );
    CODE_DELTA_SPEC_CACHE.lock().unwrap().remove(&key);
}

fn get_cached_code_delta(
    sem_dir: &Path,
    old_code_ver: &str,
    new_code_ver: &str,
) -> Option<CodeDeltaSpec> {
    let key = (
        sem_dir.to_path_buf(),
        old_code_ver.to_string(),
        new_code_ver.to_string(),
    );
    CODE_DELTA_SPEC_CACHE.lock().unwrap().get(&key).copied()
}

fn read_verified_code_delta_from_disk(
    p: &Path,
    old_code_ver: &str,
    new_code_ver: &str,
) -> Result<CodeDeltaSpec, String> {
    let bytes = fs::read(p).map_err(|e| e.to_string())?;
    let v = serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())?;
    CodeDeltaSpec::from_bound_json_value(&v, old_code_ver, new_code_ver)
}

pub fn persist_code_delta_spec(
    sem_dir: &Path,
    old_code_ver: &str,
    new_code_ver: &str,
    spec: &CodeDeltaSpec,
) -> Result<PathBuf, String> {
    let dst = code_delta_path(sem_dir, old_code_ver, new_code_ver).ok_or_else(|| {
        format!("안전하지 않은 code_ver 토큰: {old_code_ver:?} -> {new_code_ver:?}")
    })?;
    if dst.is_file() {
        if let Ok(existing) = read_verified_code_delta_from_disk(&dst, old_code_ver, new_code_ver) {
            if &existing == spec {
                CODE_DELTA_SPEC_CACHE.lock().unwrap().insert(
                    (
                        sem_dir.to_path_buf(),
                        old_code_ver.to_string(),
                        new_code_ver.to_string(),
                    ),
                    *spec,
                );
                return Ok(dst);
            }
        }
    }
    fs::create_dir_all(sem_dir).map_err(|e| format!("mkdir {}: {e}", sem_dir.display()))?;
    let bytes = serde_json::to_vec(&spec.to_bound_json_value(old_code_ver, new_code_ver))
        .map_err(|e| e.to_string())?;
    atomic_write_bytes(&dst, &bytes)?;
    let mut cache = CODE_DELTA_SPEC_CACHE.lock().unwrap();
    if cache.len() >= 4096 {
        cache.clear();
    }
    cache.insert(
        (
            sem_dir.to_path_buf(),
            old_code_ver.to_string(),
            new_code_ver.to_string(),
        ),
        *spec,
    );
    Ok(dst)
}

pub fn load_code_delta_spec(
    sem_dir: &Path,
    old_code_ver: &str,
    new_code_ver: &str,
) -> Option<CodeDeltaSpec> {
    let p = code_delta_path(sem_dir, old_code_ver, new_code_ver)?;
    if let Some(hit) = get_cached_code_delta(sem_dir, old_code_ver, new_code_ver) {
        if p.is_file() {
            return Some(hit);
        }
        evict_cached_code_delta(sem_dir, old_code_ver, new_code_ver);
        return None;
    }
    if !p.exists() {
        return None;
    }
    match read_verified_code_delta_from_disk(&p, old_code_ver, new_code_ver) {
        Ok(spec) => {
            let mut cache = CODE_DELTA_SPEC_CACHE.lock().unwrap();
            if cache.len() >= 4096 {
                cache.clear();
            }
            cache.insert(
                (
                    sem_dir.to_path_buf(),
                    old_code_ver.to_string(),
                    new_code_ver.to_string(),
                ),
                spec,
            );
            Some(spec)
        }
        Err(e) => {
            eprintln!(
                "klaw-sem: 경고: code_delta 명세 손상({}) — 폐기 후 전체 재파싱합니다: {e}",
                p.display()
            );
            let _ = fs::remove_file(&p);
            evict_cached_code_delta(sem_dir, old_code_ver, new_code_ver);
            None
        }
    }
}

/// L2 어절 품사 격자 해시: Earley 파서를 실행하지 않고 어휘·품사 태거 결과만 결정적으로 요약한다.
pub fn compute_unit_token_lattice_hash(kind: UnitKind, cleaned: &str) -> u64 {
    let mut h = Sha256::new();
    h.update(b"klaw-unit-lattice-v1\0");
    h.update([kind as u8]);
    let term_mask = ksem_front::prov::compute_lattice_term_mask(cleaned);
    h.update(term_mask.to_le_bytes());
    let trimmed = cleaned.trim_end_matches(['.', ';', ',', ' ']);
    let lx = ksem_front::lexer::lex_refs(trimmed, None);
    for w in lx.s.split_whitespace() {
        h.update((w.len() as u32).to_le_bytes());
        h.update(w.as_bytes());
        let tags = ksem_front::grammar::compute_tags(w);
        h.update((tags.len() as u32).to_le_bytes());
        for (tag, stem) in tags {
            h.update((tag.len() as u16).to_le_bytes());
            h.update(tag.as_bytes());
            h.update((stem.len() as u32).to_le_bytes());
            h.update(stem.as_bytes());
        }
    }
    let d = h.finalize();
    u64::from_le_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitProvenanceMeta {
    pub all_primary_invariant: bool,
    pub has_arith: bool,
    pub has_any_fail: bool,
    pub pred_rules_mask: u128,
    pub token_lattice_hash: u64,
    pub used_cfg_terminals_mask: u32,
}

impl UnitProvenanceMeta {
    pub fn from_provs(kind: UnitKind, cleaned: &str, provs: &[Provenance12]) -> Self {
        let token_lattice_hash = compute_unit_token_lattice_hash(kind, cleaned);
        if provs.is_empty() {
            return Self {
                all_primary_invariant: false,
                has_arith: ksem_front::karith::is_arith(cleaned),
                has_any_fail: true,
                pred_rules_mask: 1u128,
                token_lattice_hash,
                used_cfg_terminals_mask: ksem_front::prov::compute_lattice_term_mask(cleaned),
            };
        }
        let mut all_primary_invariant = true;
        let mut has_arith = false;
        let mut has_any_fail = false;
        let mut pred_rules_mask = 0u128;
        let mut used_cfg_terminals_mask = 0u32;
        for &p in provs {
            let s = UnitProvenanceSummary::from_text_and_prov12(cleaned, p);
            if !s.is_primary_invariant() {
                all_primary_invariant = false;
            }
            if !s.is_ok {
                has_any_fail = true;
                pred_rules_mask |= 1u128;
            }
            if s.has_arith {
                has_arith = true;
            }
            let bit = s.matched_pred_rule_idx.min(127) as u32;
            pred_rules_mask |= 1u128 << bit;
            used_cfg_terminals_mask |= s.used_cfg_terminals_mask;
            let _ = s.lattice_hash;
        }
        Self {
            all_primary_invariant,
            has_arith,
            has_any_fail,
            pred_rules_mask,
            token_lattice_hash,
            used_cfg_terminals_mask,
        }
    }

    fn flags_byte(&self) -> u8 {
        let mut f = 0u8;
        if self.all_primary_invariant {
            f |= 1 << 0;
        }
        if self.has_arith {
            f |= 1 << 1;
        }
        if self.has_any_fail {
            f |= 1 << 2;
        }
        f
    }

    fn from_parts(
        flags: u8,
        pred_rules_mask: u128,
        token_lattice_hash: u64,
        used_cfg_terminals_mask: u32,
    ) -> Self {
        Self {
            all_primary_invariant: (flags & (1 << 0)) != 0,
            has_arith: (flags & (1 << 1)) != 0,
            has_any_fail: (flags & (1 << 2)) != 0,
            pred_rules_mask,
            token_lattice_hash,
            used_cfg_terminals_mask,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct UnitCasRecord {
    code_ver: String,
    rules_ver: String,
    meta: UnitProvenanceMeta,
    payload_json: Vec<u8>,
}

impl UnitCasRecord {
    #[allow(clippy::too_many_arguments)]
    fn can_reuse<F>(
        &self,
        kind: UnitKind,
        cleaned: &str,
        want_code_ver: &str,
        want_rules_ver: &str,
        delta_filter: Option<&DeltaRuleFilter>,
        resolved_code_delta: Option<&CodeDeltaSpec>,
        rules_may_affect: F,
    ) -> bool
    where
        F: Fn(&str, &DeltaRuleFilter) -> bool,
    {
        if want_code_ver.is_empty() || self.code_ver.is_empty() {
            return false;
        }
        let rules_ok = if self.meta.all_primary_invariant {
            true
        } else if self.rules_ver == want_rules_ver {
            true
        } else if !self.rules_ver.is_empty() && !want_rules_ver.is_empty() {
            delta_filter.is_some_and(|f| !rules_may_affect(cleaned, f))
        } else {
            false
        };
        if !rules_ok {
            return false;
        }

        if self.code_ver == want_code_ver {
            return true;
        }

        let Some(spec) = resolved_code_delta else {
            return false;
        };

        if self.meta.has_any_fail && spec.may_rescue_failures {
            return false;
        }
        if (self.meta.pred_rules_mask & spec.changed_pred_rules_mask) != 0 {
            return false;
        }
        if spec.arith_changed && self.meta.has_arith {
            return false;
        }
        if (self.meta.used_cfg_terminals_mask & spec.changed_cfg_terminals_mask) != 0 {
            return false;
        }
        if spec.tagger_changed
            && compute_unit_token_lattice_hash(kind, cleaned) != self.meta.token_lattice_hash
        {
            return false;
        }
        true
    }
}

pub(crate) fn atomic_write_bytes(dst: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    let fname = dst
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "cas.pack".to_string());
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = dst.with_file_name(format!(".{fname}.{}.{seq}.tmp", std::process::id()));
    let write_res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("create {}: {e}", tmp.display()))?;
        f.write_all(bytes).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
        f.sync_all()
            .map_err(|e| format!("sync {}: {e}", tmp.display()))?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("rename {}: {e}", dst.display()));
    }
    Ok(())
}

fn shard_index_for(kind: UnitKind, cleaned: &str) -> usize {
    let mut h = Sha256::new();
    h.update([kind as u8]);
    h.update(cleaned.as_bytes());
    h.finalize()[0] as usize
}

pub fn shard_path(cas_dir: &Path, shard_idx: usize) -> PathBuf {
    cas_dir.join(format!("b_{shard_idx:02x}.pack"))
}

fn shard_body_digest(shard_idx: usize, count: u32, body: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"klaw-sem-unit-cas-v1\0");
    h.update([shard_idx as u8]);
    h.update(count.to_le_bytes());
    h.update((body.len() as u64).to_le_bytes());
    h.update(body);
    h.finalize().into()
}

fn put_u32(out: &mut Vec<u8>, v: usize) -> Result<(), String> {
    let u = u32::try_from(v).map_err(|_| "unit_cas u32 overflow".to_string())?;
    out.extend_from_slice(&u.to_le_bytes());
    Ok(())
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) -> Result<(), String> {
    put_u32(out, b.len())?;
    out.extend_from_slice(b);
    Ok(())
}

fn take_u8(buf: &[u8], cur: &mut usize) -> Result<u8, String> {
    if *cur >= buf.len() {
        return Err("truncated u8".into());
    }
    let v = buf[*cur];
    *cur += 1;
    Ok(v)
}

fn take_u32(buf: &[u8], cur: &mut usize) -> Result<u32, String> {
    if *cur + 4 > buf.len() {
        return Err("truncated u32".into());
    }
    let v = u32::from_le_bytes([buf[*cur], buf[*cur + 1], buf[*cur + 2], buf[*cur + 3]]);
    *cur += 4;
    Ok(v)
}

fn take_u64(buf: &[u8], cur: &mut usize) -> Result<u64, String> {
    if *cur + 8 > buf.len() {
        return Err("truncated u64".into());
    }
    let v = u64::from_le_bytes([
        buf[*cur],
        buf[*cur + 1],
        buf[*cur + 2],
        buf[*cur + 3],
        buf[*cur + 4],
        buf[*cur + 5],
        buf[*cur + 6],
        buf[*cur + 7],
    ]);
    *cur += 8;
    Ok(v)
}

fn take_u128(buf: &[u8], cur: &mut usize) -> Result<u128, String> {
    if *cur + 16 > buf.len() {
        return Err("truncated u128".into());
    }
    let mut arr = [0u8; 16];
    arr.copy_from_slice(&buf[*cur..*cur + 16]);
    *cur += 16;
    Ok(u128::from_le_bytes(arr))
}

fn take_bytes<'a>(buf: &'a [u8], cur: &mut usize) -> Result<&'a [u8], String> {
    let n = take_u32(buf, cur)? as usize;
    if *cur + n > buf.len() {
        return Err("truncated slice".into());
    }
    let s = &buf[*cur..*cur + n];
    *cur += n;
    Ok(s)
}

fn take_str(buf: &[u8], cur: &mut usize) -> Result<String, String> {
    let b = take_bytes(buf, cur)?;
    std::str::from_utf8(b)
        .map(String::from)
        .map_err(|e| format!("invalid utf-8: {e}"))
}

type ShardMap = IndexMap<(UnitKind, String), UnitCasRecord>;

/// 병렬 워커 삽입 순서와 무관하게 항상 `(kind, cleaned)` 사전순으로 정렬해 결정적 바이트를 생성한다 (`INV-06`, `#54` N4).
fn encode_shard(shard_idx: usize, map: &ShardMap) -> Result<Vec<u8>, String> {
    let mut sorted: Vec<(&(UnitKind, String), &UnitCasRecord)> = map.iter().collect();
    sorted.sort_by(|(ka, _), (kb, _)| (*ka).cmp(*kb));
    let mut body = Vec::with_capacity(sorted.len() * 128);
    for ((kind, cleaned), rec) in sorted {
        body.push(*kind as u8);
        put_bytes(&mut body, cleaned.as_bytes())?;
        put_bytes(&mut body, rec.code_ver.as_bytes())?;
        put_bytes(&mut body, rec.rules_ver.as_bytes())?;
        body.push(rec.meta.flags_byte());
        body.extend_from_slice(&rec.meta.pred_rules_mask.to_le_bytes());
        body.extend_from_slice(&rec.meta.token_lattice_hash.to_le_bytes());
        body.extend_from_slice(&rec.meta.used_cfg_terminals_mask.to_le_bytes());
        put_bytes(&mut body, &rec.payload_json)?;
    }
    let count = u32::try_from(map.len()).map_err(|_| "shard count overflow".to_string())?;
    let digest = shard_body_digest(shard_idx, count, &body);
    let mut out = Vec::with_capacity(HEADER_LEN + body.len());
    out.extend_from_slice(PACK_MAGIC);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&(body.len() as u64).to_le_bytes());
    out.extend_from_slice(&digest);
    out.extend_from_slice(&body);
    Ok(out)
}

fn decode_shard_file(path: &Path, shard_idx: usize) -> ShardMap {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return IndexMap::new(),
        Err(e) => {
            eprintln!(
                "klaw-sem: 경고: unit_cas 샤드 열기 실패({}) — 빈 샤드로 시작합니다: {e}",
                path.display()
            );
            return IndexMap::new();
        }
    };
    if let Ok(md) = f.metadata() {
        if md.len() > MAX_SHARD_FILE_BYTES {
            eprintln!(
                "klaw-sem: 경고: unit_cas 샤드 크기 상한 초과({}, {}B > {}B) — 폐기 후 빈 샤드로 시작합니다",
                path.display(),
                md.len(),
                MAX_SHARD_FILE_BYTES
            );
            let _ = fs::remove_file(path);
            return IndexMap::new();
        }
    }
    let mut buf = Vec::new();
    if let Err(e) = f.take(MAX_SHARD_FILE_BYTES + 1).read_to_end(&mut buf) {
        eprintln!(
            "klaw-sem: 경고: unit_cas 샤드 읽기 실패({}) — 빈 샤드로 시작합니다: {e}",
            path.display()
        );
        return IndexMap::new();
    }
    let parsed = (|| -> Result<ShardMap, String> {
        if buf.len() as u64 > MAX_SHARD_FILE_BYTES {
            return Err(format!(
                "샤드 파일 크기 상한 초과({}B > {}B)",
                buf.len(),
                MAX_SHARD_FILE_BYTES
            ));
        }
        if buf.len() < HEADER_LEN || &buf[..8] != PACK_MAGIC {
            return Err(format!("매직/헤더 불일치(len={})", buf.len()));
        }
        let count = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let body_len = u64::from_le_bytes([
            buf[12], buf[13], buf[14], buf[15], buf[16], buf[17], buf[18], buf[19],
        ]);
        let stored_digest = &buf[20..52];
        let body = &buf[HEADER_LEN..];
        if body_len != body.len() as u64 {
            return Err(format!("본문 길이 불일치({body_len} != {})", body.len()));
        }
        let expected_digest = shard_body_digest(shard_idx, count, body);
        if stored_digest != expected_digest {
            return Err("SHA-256 체크섬 불일치".into());
        }
        let mut cur = 0usize;
        let mut map = IndexMap::with_capacity((count as usize).min(MAX_ENTRIES_PER_SHARD));
        for _ in 0..count {
            let kind = UnitKind::from_u8(take_u8(body, &mut cur)?)?;
            let cleaned = take_str(body, &mut cur)?;
            let code_ver = take_str(body, &mut cur)?;
            let rules_ver = take_str(body, &mut cur)?;
            let flags = take_u8(body, &mut cur)?;
            let pred_mask = take_u128(body, &mut cur)?;
            let lattice_hash = take_u64(body, &mut cur)?;
            let cfg_mask = take_u32(body, &mut cur)?;
            let payload = take_bytes(body, &mut cur)?.to_vec();
            if payload.len() <= MAX_PAYLOAD_BYTES {
                let key = (kind, cleaned);
                if map.len() >= MAX_ENTRIES_PER_SHARD && !map.contains_key(&key) {
                    map.swap_remove_index(0);
                }
                map.insert(
                    key,
                    UnitCasRecord {
                        code_ver,
                        rules_ver,
                        meta: UnitProvenanceMeta::from_parts(
                            flags,
                            pred_mask,
                            lattice_hash,
                            cfg_mask,
                        ),
                        payload_json: payload,
                    },
                );
            }
        }
        if cur != body.len() {
            return Err("레코드 끝 잔여 바이트 존재".into());
        }
        Ok(map)
    })();
    match parsed {
        Ok(m) => m,
        Err(why) => {
            eprintln!(
                "klaw-sem: 경고: unit_cas 샤드 손상 감지({}) — 폐기 후 재계산합니다: {why}",
                path.display()
            );
            let _ = fs::remove_file(path);
            IndexMap::new()
        }
    }
}

#[derive(Default)]
struct ShardState {
    loaded: bool,
    dirty_keys: HashSet<(UnitKind, String)>,
    map: ShardMap,
}

/// 256-샤드 디스크 영속 정규화 유닛 CAS (`<sem_dir>/_unit_cas/`).
pub struct UnitCas {
    sem_dir: PathBuf,
    cas_dir: PathBuf,
    shards: [Mutex<ShardState>; NUM_SHARDS],
}

impl UnitCas {
    pub fn open(sem_dir: &Path) -> Self {
        Self {
            sem_dir: sem_dir.to_path_buf(),
            cas_dir: sem_dir.join("_unit_cas"),
            shards: std::array::from_fn(|_| Mutex::new(ShardState::default())),
        }
    }

    pub fn cas_dir(&self) -> &Path {
        &self.cas_dir
    }

    fn ensure_loaded(&self, shard_idx: usize, st: &mut ShardState) {
        if !st.loaded {
            let p = shard_path(&self.cas_dir, shard_idx);
            st.map = decode_shard_file(&p, shard_idx);
            st.loaded = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lookup_raw<F>(
        &self,
        kind: UnitKind,
        cleaned: &str,
        want_code_ver: &str,
        want_rules_ver: &str,
        delta_filter: Option<&DeltaRuleFilter>,
        code_delta: Option<&CodeDeltaSpec>,
        rules_may_affect: F,
    ) -> Option<Vec<u8>>
    where
        F: Fn(&str, &DeltaRuleFilter) -> bool,
    {
        let idx = shard_index_for(kind, cleaned);
        let key = (kind, cleaned.to_string());
        let mut st = self.shards[idx].lock().unwrap();
        self.ensure_loaded(idx, &mut st);
        let need_disk_spec = {
            let rec = st.map.get(&key)?;
            if code_delta.is_none() && !rec.code_ver.is_empty() && rec.code_ver != want_code_ver {
                match get_cached_code_delta(&self.sem_dir, &rec.code_ver, want_code_ver) {
                    Some(_) => None,
                    None => Some(rec.code_ver.clone()),
                }
            } else {
                None
            }
        };
        // 디스크 I/O 가 필요한 경우 샤드 잠금을 먼저 해제한 뒤 명세를 적재해 잠금 경합을 제거한다 (#54 N3).
        let disk_loaded = if let Some(old_cv) = need_disk_spec {
            drop(st);
            let loaded = load_code_delta_spec(&self.sem_dir, &old_cv, want_code_ver);
            st = self.shards[idx].lock().unwrap();
            self.ensure_loaded(idx, &mut st);
            loaded
        } else {
            None
        };

        let cached_spec = {
            let rec = st.map.get(&key)?;
            code_delta
                .copied()
                .or(disk_loaded)
                .or_else(|| get_cached_code_delta(&self.sem_dir, &rec.code_ver, want_code_ver))
        };

        let rec = st.map.get_mut(&key)?;
        if !rec.can_reuse(
            kind,
            cleaned,
            want_code_ver,
            want_rules_ver,
            delta_filter,
            cached_spec.as_ref(),
            rules_may_affect,
        ) {
            return None;
        }
        let payload = rec.payload_json.clone();
        let mut promoted = false;
        if rec.code_ver != want_code_ver {
            rec.code_ver = want_code_ver.to_string();
            promoted = true;
        }
        if !rec.meta.all_primary_invariant && rec.rules_ver != want_rules_ver {
            rec.rules_ver = want_rules_ver.to_string();
            promoted = true;
        }
        if promoted {
            st.dirty_keys.insert(key);
        }
        Some(payload)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn lookup_text<F>(
        &self,
        cleaned: &str,
        want_code_ver: &str,
        want_rules_ver: &str,
        delta_filter: Option<&DeltaRuleFilter>,
        code_delta: Option<&CodeDeltaSpec>,
        rules_may_affect: F,
    ) -> Option<Vec<Value>>
    where
        F: Fn(&str, &DeltaRuleFilter) -> bool,
    {
        let payload = self.lookup_raw(
            UnitKind::Text,
            cleaned,
            want_code_ver,
            want_rules_ver,
            delta_filter,
            code_delta,
            rules_may_affect,
        )?;
        serde_json::from_slice::<Vec<Value>>(&payload).ok()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn lookup_item<F>(
        &self,
        cleaned: &str,
        want_code_ver: &str,
        want_rules_ver: &str,
        delta_filter: Option<&DeltaRuleFilter>,
        code_delta: Option<&CodeDeltaSpec>,
        rules_may_affect: F,
    ) -> Option<(bool, Value)>
    where
        F: Fn(&str, &DeltaRuleFilter) -> bool,
    {
        let payload = self.lookup_raw(
            UnitKind::Item,
            cleaned,
            want_code_ver,
            want_rules_ver,
            delta_filter,
            code_delta,
            rules_may_affect,
        )?;
        serde_json::from_slice::<(bool, Value)>(&payload).ok()
    }

    pub fn store_text(
        &self,
        cleaned: &str,
        code_ver: &str,
        rules_ver: &str,
        provs: &[Provenance12],
        rows: &[Value],
    ) {
        if code_ver.is_empty() {
            return;
        }
        let Ok(payload_json) = serde_json::to_vec(rows) else {
            return;
        };
        if payload_json.len() > MAX_PAYLOAD_BYTES {
            return;
        }
        let meta = UnitProvenanceMeta::from_provs(UnitKind::Text, cleaned, provs);
        self.insert_record(
            UnitKind::Text,
            cleaned,
            code_ver,
            rules_ver,
            meta,
            payload_json,
        );
    }

    pub fn store_item(
        &self,
        cleaned: &str,
        code_ver: &str,
        rules_ver: &str,
        prov: Provenance12,
        ok: bool,
        val: &Value,
    ) {
        if code_ver.is_empty() {
            return;
        }
        let Ok(payload_json) = serde_json::to_vec(&(ok, val)) else {
            return;
        };
        if payload_json.len() > MAX_PAYLOAD_BYTES {
            return;
        }
        let meta = UnitProvenanceMeta::from_provs(UnitKind::Item, cleaned, &[prov]);
        self.insert_record(
            UnitKind::Item,
            cleaned,
            code_ver,
            rules_ver,
            meta,
            payload_json,
        );
    }

    fn insert_record(
        &self,
        kind: UnitKind,
        cleaned: &str,
        code_ver: &str,
        rules_ver: &str,
        meta: UnitProvenanceMeta,
        payload_json: Vec<u8>,
    ) {
        let idx = shard_index_for(kind, cleaned);
        let mut st = self.shards[idx].lock().unwrap();
        self.ensure_loaded(idx, &mut st);
        let key = (kind, cleaned.to_string());
        if st.map.len() >= MAX_ENTRIES_PER_SHARD && !st.map.contains_key(&key) {
            st.map.swap_remove_index(0);
        }
        st.map.insert(
            key.clone(),
            UnitCasRecord {
                code_ver: code_ver.to_string(),
                rules_ver: rules_ver.to_string(),
                meta,
                payload_json,
            },
        );
        st.dirty_keys.insert(key);
    }

    pub fn flush_dirty(&self) -> Result<usize, String> {
        let mut flushed = 0usize;
        for idx in 0..NUM_SHARDS {
            let mut st = self.shards[idx].lock().unwrap();
            if st.dirty_keys.is_empty() {
                continue;
            }
            fs::create_dir_all(&self.cas_dir)
                .map_err(|e| format!("mkdir {}: {e}", self.cas_dir.display()))?;
            let p = shard_path(&self.cas_dir, idx);
            // 이번 세션에서 실제 수정·승격된 `dirty_keys` 만 최신 디스크 샤드 위에 덮어써서
            // 타 프로세스가 갱신·축출한 엔트리를 낡은 비수정 복사본으로 되살리지 않는다 (#54 N4).
            let mut merged = decode_shard_file(&p, idx);
            for k in &st.dirty_keys {
                if let Some(v) = st.map.get(k) {
                    if merged.len() >= MAX_ENTRIES_PER_SHARD && !merged.contains_key(k) {
                        merged.swap_remove_index(0);
                    }
                    merged.insert(k.clone(), v.clone());
                }
            }
            let bytes = encode_shard(idx, &merged)?;
            atomic_write_bytes(&p, &bytes)?;
            st.map = merged;
            st.dirty_keys.clear();
            flushed += 1;
        }
        Ok(flushed)
    }
}

static ACTIVE_BATCH_CAS: LazyLock<Mutex<HashMap<PathBuf, (u64, Weak<UnitCas>)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub struct UnitCasBatchGuard {
    key: PathBuf,
    gen_id: u64,
    cas: Arc<UnitCas>,
}

impl UnitCasBatchGuard {
    pub fn cas(&self) -> &UnitCas {
        &self.cas
    }

    pub fn flush(&self) {
        if let Err(e) = self.cas.flush_dirty() {
            eprintln!(
                "klaw-sem: 경고: unit_cas 샤드 플러시 실패({}): {e}",
                self.cas.cas_dir().display()
            );
        }
    }
}

impl Drop for UnitCasBatchGuard {
    fn drop(&mut self) {
        self.flush();
        let mut reg = ACTIVE_BATCH_CAS.lock().unwrap();
        if reg.get(&self.key).is_some_and(|(g, _)| *g == self.gen_id) {
            reg.remove(&self.key);
        }
    }
}

pub fn begin_batch(sem_dir: &Path) -> UnitCasBatchGuard {
    let key = sem_dir.to_path_buf();
    let gen_id = BATCH_GEN_SEQ.fetch_add(1, Ordering::Relaxed);
    let cas = Arc::new(UnitCas::open(sem_dir));
    ACTIVE_BATCH_CAS
        .lock()
        .unwrap()
        .insert(key.clone(), (gen_id, Arc::downgrade(&cas)));
    UnitCasBatchGuard { key, gen_id, cas }
}

pub fn lookup_active_batch(sem_dir: &Path) -> Option<Arc<UnitCas>> {
    ACTIVE_BATCH_CAS
        .lock()
        .unwrap()
        .get(sem_dir)
        .and_then(|(_, w)| w.upgrade())
}
