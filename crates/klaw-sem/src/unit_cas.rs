//! 디스크 영속 256-샤드 3단 정규화 유닛 CAS (`<sem_dir>/_unit_cas/b_<00..ff>.pack`, `#37` / `#54`).
//!
//! - L1: 매칭 술어 규칙 인덱스 비트셋(`pred_rules_mask`) + 산술 표현식 포함 여부(`has_arith`)
//! - L2: 정규화 어절 품사 격자 해시(`token_lattice_hash`, 태거 변경 시 실시간 어휘 격자 재검증)
//! - L3: 사용된 CFG 단말 비트마스크(`used_cfg_terminals_mask`)
//! - 폴백 불변성: `all_primary_invariant == true` 유닛은 `rules_ver` 변경과 무관하게 즉시 재사용하며,
//!   폴백/실패 유닛은 레코드 자신의 `(rec.rules_ver -> want_rules_ver)` 에 바인딩된 `DeltaRuleFilter` 미매칭(`!may_affect`)일 때만 재사용한다.
//! - 무결성(`INV-03`/`INV-06`/`INV-07`): `KLWUC01\0` 매직 + 32 MiB 상한 + 정렬 인코딩 + 결정적 축출 + SHA-256 봉투,
//!   레코드별 `(rec.code_ver -> want_code_ver)` 바인딩된 schema-v2 `CodeDeltaSpec` 및 `_code_layers_<code_ver>.json`,
//!   단일 읽기 원문 SHA-256(`[u8; 32]`) 기반 인프로세스 캐시 실시간 재검증, 세대 번호(`gen_id`) 배치 가드, 손상 샤드 경고·격리.

use indexmap::IndexMap;
use ksem_front::{DeltaRuleFilter, Provenance12, UnitProvenanceSummary};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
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
/// 소형 메타데이터·명세 JSON(`_code_delta_*`, `_code_layers_*`, `_active_sem_state.json`, `--code-delta`) 크기 상한(256 KiB).
pub const MAX_SMALL_SPEC_BYTES: u64 = 256 * 1024;

const PACK_MAGIC: &[u8; 8] = b"KLWUC01\0";
const HEADER_LEN: usize = 8 + 4 + 8 + 32;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
static BATCH_GEN_SEQ: AtomicU64 = AtomicU64::new(1);

pub(crate) type RawFileDigest = [u8; 32];

/// 파일 크기를 `max_bytes` 이하로 강제하며 단일 읽기로 바이트와 원문 SHA-256 다이제스트를 함께 반환한다 (`INV-07`, `#54` B-N1 / A-N3).
/// 동일 길이·동일 `mtime` 교체까지 원문 해시로 즉시 탐지하며 적재 전후 스탬프 경합(TOCTOU)이 없다.
pub(crate) fn read_file_capped(
    path: &Path,
    max_bytes: u64,
) -> Result<(Vec<u8>, RawFileDigest), String> {
    let f = File::open(path).map_err(|e| e.to_string())?;
    let md = f.metadata().map_err(|e| e.to_string())?;
    if !md.is_file() {
        return Err(format!("not a regular file: {}", path.display()));
    }
    if md.len() > max_bytes {
        return Err(format!(
            "file exceeds size cap ({}B > {}B): {}",
            md.len(),
            max_bytes,
            path.display()
        ));
    }
    let mut buf = Vec::with_capacity((md.len() as usize).min(64 * 1024));
    f.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() as u64 > max_bytes {
        return Err(format!(
            "file grew past size cap ({}B > {}B): {}",
            buf.len(),
            max_bytes,
            path.display()
        ));
    }
    let digest: RawFileDigest = Sha256::digest(&buf).into();
    Ok((buf, digest))
}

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

/// 출발·도착 `rules_ver` 축이 명시적으로 결합된 `DeltaRuleFilter` 참조 (`#54` Round 2 B-B1 / A-N1).
/// CAS 레코드(또는 법령 캐시 `_meta`)의 실제 `rules_ver` 가 `old_rules_ver` 와 일치하고
/// 목표 축이 `new_rules_ver` 와 일치할 때만 적용된다.
#[derive(Clone, Copy, Debug)]
pub struct BoundDeltaRuleFilter<'a> {
    pub old_rules_ver: &'a str,
    pub new_rules_ver: &'a str,
    pub filter: &'a DeltaRuleFilter,
}

/// 출발·도착 `code_ver` 축이 명시적으로 결합된 `CodeDeltaSpec` (`#54` Round 2 B-B1 / A-N1).
/// CAS 레코드의 실제 `code_ver` 가 `old_code_ver` 와 일치하고 목표 축이 `new_code_ver` 와 일치할 때만 적용된다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoundCodeDeltaSpec<'a> {
    pub old_code_ver: &'a str,
    pub new_code_ver: &'a str,
    pub spec: CodeDeltaSpec,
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

    /// `--code-delta <SPEC.json>` 외부 입력 파일 파싱용 (`#54` A-B3 / B-N1):
    /// - schema 2 바운드 명세는 `old_code_ver`, `new_code_ver`, `spec_sha256` 무결성 및 `expect_new_code_ver` 일치를 모두 강제해
    ///   다른 전이용 바운드 명세 파일이 현재 전이로 오용·재서명되는 것을 원천 차단한다.
    /// - schema 1 비바운드 명세도 선택적 `new_code_ver`/`spec_sha256` 가 있으면 동일하게 대조한다.
    pub fn from_cli_json_value(
        v: &Value,
        expect_new_code_ver: Option<&str>,
    ) -> Result<(Self, Option<String>), String> {
        let obj = v
            .as_object()
            .ok_or_else(|| "code_delta JSON must be object".to_string())?;
        let schema = obj
            .get("schema")
            .and_then(|x| x.as_u64())
            .ok_or_else(|| "missing code_delta schema".to_string())?;
        let spec = Self::parse_core_fields(obj)?;
        match schema {
            2 => {
                let old_cv = obj
                    .get("old_code_ver")
                    .and_then(|x| x.as_str())
                    .filter(|s| is_safe_ver_token(s))
                    .ok_or_else(|| "schema-2 code_delta requires valid old_code_ver".to_string())?;
                let new_cv = obj
                    .get("new_code_ver")
                    .and_then(|x| x.as_str())
                    .filter(|s| is_safe_ver_token(s))
                    .ok_or_else(|| "schema-2 code_delta requires valid new_code_ver".to_string())?;
                if let Some(want_new) = expect_new_code_ver {
                    if new_cv != want_new {
                        return Err(format!(
                            "schema-2 code_delta new_code_ver mismatch ({new_cv} != {want_new})"
                        ));
                    }
                }
                let stored_sha = obj
                    .get("spec_sha256")
                    .and_then(|x| x.as_str())
                    .ok_or_else(|| "schema-2 code_delta missing spec_sha256".to_string())?;
                let want_sha = compute_code_delta_sha256(old_cv, new_cv, &spec);
                if stored_sha != want_sha {
                    return Err("schema-2 code_delta spec_sha256 mismatch".into());
                }
                Ok((spec, Some(old_cv.to_string())))
            }
            1 => {
                let old_cv = match obj.get("old_code_ver") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if is_safe_ver_token(s) => Some(s.clone()),
                    Some(_) => return Err("invalid old_code_ver in code_delta JSON".into()),
                };
                let new_cv = match obj.get("new_code_ver") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(s)) if is_safe_ver_token(s) => Some(s.as_str()),
                    Some(_) => return Err("invalid new_code_ver in code_delta JSON".into()),
                };
                if let (Some(nc), Some(want_new)) = (new_cv, expect_new_code_ver) {
                    if nc != want_new {
                        return Err(format!(
                            "code_delta new_code_ver mismatch ({nc} != {want_new})"
                        ));
                    }
                }
                if let Some(sha_val) = obj.get("spec_sha256") {
                    if !sha_val.is_null() {
                        let stored_sha = sha_val
                            .as_str()
                            .ok_or_else(|| "invalid spec_sha256 in code_delta JSON".to_string())?;
                        let (Some(oc), Some(nc)) = (old_cv.as_deref(), new_cv) else {
                            return Err(
                                "code_delta spec_sha256 requires both old_code_ver and new_code_ver"
                                    .into(),
                            );
                        };
                        if stored_sha != compute_code_delta_sha256(oc, nc, &spec) {
                            return Err("code_delta spec_sha256 mismatch".into());
                        }
                    }
                }
                Ok((spec, old_cv))
            }
            other => Err(format!("unsupported code_delta schema: {other}")),
        }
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
static CODE_DELTA_SPEC_CACHE: LazyLock<
    Mutex<HashMap<SpecCacheKey, (RawFileDigest, CodeDeltaSpec)>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn evict_cached_code_delta(sem_dir: &Path, old_code_ver: &str, new_code_ver: &str) {
    let key = (
        sem_dir.to_path_buf(),
        old_code_ver.to_string(),
        new_code_ver.to_string(),
    );
    CODE_DELTA_SPEC_CACHE.lock().unwrap().remove(&key);
}

fn verify_code_delta_bytes(
    bytes: &[u8],
    old_code_ver: &str,
    new_code_ver: &str,
) -> Result<CodeDeltaSpec, String> {
    let v = serde_json::from_slice::<Value>(bytes).map_err(|e| e.to_string())?;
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
    let key = (
        sem_dir.to_path_buf(),
        old_code_ver.to_string(),
        new_code_ver.to_string(),
    );
    if dst.is_file() {
        if let Ok((bytes, digest)) = read_file_capped(&dst, MAX_SMALL_SPEC_BYTES) {
            if let Ok(existing) = verify_code_delta_bytes(&bytes, old_code_ver, new_code_ver) {
                if &existing == spec {
                    CODE_DELTA_SPEC_CACHE
                        .lock()
                        .unwrap()
                        .insert(key, (digest, *spec));
                    return Ok(dst);
                }
            }
        }
    }
    fs::create_dir_all(sem_dir).map_err(|e| format!("mkdir {}: {e}", sem_dir.display()))?;
    let bytes = serde_json::to_vec(&spec.to_bound_json_value(old_code_ver, new_code_ver))
        .map_err(|e| e.to_string())?;
    let digest: RawFileDigest = Sha256::digest(&bytes).into();
    atomic_write_bytes(&dst, &bytes)?;
    let mut cache = CODE_DELTA_SPEC_CACHE.lock().unwrap();
    if cache.len() >= 4096 {
        cache.clear();
    }
    cache.insert(key, (digest, *spec));
    Ok(dst)
}

pub fn load_code_delta_spec(
    sem_dir: &Path,
    old_code_ver: &str,
    new_code_ver: &str,
) -> Option<CodeDeltaSpec> {
    let p = code_delta_path(sem_dir, old_code_ver, new_code_ver)?;
    if !p.exists() {
        evict_cached_code_delta(sem_dir, old_code_ver, new_code_ver);
        return None;
    }
    let key = (
        sem_dir.to_path_buf(),
        old_code_ver.to_string(),
        new_code_ver.to_string(),
    );
    let (bytes, digest) = match read_file_capped(&p, MAX_SMALL_SPEC_BYTES) {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!(
                "klaw-sem: 경고: code_delta 명세 읽기/상한 실패({}) — 폐기 후 전체 재파싱합니다: {e}",
                p.display()
            );
            let _ = fs::remove_file(&p);
            evict_cached_code_delta(sem_dir, old_code_ver, new_code_ver);
            return None;
        }
    };
    if let Some((cached_digest, spec)) = CODE_DELTA_SPEC_CACHE.lock().unwrap().get(&key).copied() {
        if cached_digest == digest {
            return Some(spec);
        }
    }
    match verify_code_delta_bytes(&bytes, old_code_ver, new_code_ver) {
        Ok(spec) => {
            let mut cache = CODE_DELTA_SPEC_CACHE.lock().unwrap();
            if cache.len() >= 4096 {
                cache.clear();
            }
            cache.insert(key, (digest, spec));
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

/// 각 `code_ver` 세대의 서브컴포넌트 해시 계층과 영(0)-델타 동치 에포크를 기록하는 영속 레코드 (`_code_layers_<code_ver>.json`, `#54` AC 3 / B-B3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeLayersRecord {
    pub code_ver: String,
    pub unit_core_hash: String,
    pub worker_hash: String,
    pub rec_hash: String,
    pub junyong_hash: String,
    pub chains_hash: String,
    pub penalty_hash: String,
    /// 유닛 코어 변경 및 비-영(non-zero) 명시 `--code-delta` 가 한 번도 개입하지 않은 연속 세대만 공유하는 동치 에포크.
    pub auto_zero_epoch: String,
}

impl CodeLayersRecord {
    pub fn compute_sha256(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"klaw-sem-code-layers-v2\0");
        for field in [
            self.code_ver.as_str(),
            self.unit_core_hash.as_str(),
            self.worker_hash.as_str(),
            self.rec_hash.as_str(),
            self.junyong_hash.as_str(),
            self.chains_hash.as_str(),
            self.penalty_hash.as_str(),
            self.auto_zero_epoch.as_str(),
        ] {
            h.update((field.len() as u32).to_le_bytes());
            h.update(field.as_bytes());
        }
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn to_json_value(&self) -> Value {
        json!({
            "schema": 2,
            "code_ver": self.code_ver,
            "unit_core_hash": self.unit_core_hash,
            "worker_hash": self.worker_hash,
            "rec_hash": self.rec_hash,
            "junyong_hash": self.junyong_hash,
            "chains_hash": self.chains_hash,
            "penalty_hash": self.penalty_hash,
            "auto_zero_epoch": self.auto_zero_epoch,
            "layers_sha256": self.compute_sha256(),
        })
    }

    pub fn from_json_value(v: &Value, expect_code_ver: &str) -> Result<Self, String> {
        let obj = v
            .as_object()
            .ok_or_else(|| "code_layers JSON must be object".to_string())?;
        if obj.get("schema").and_then(|x| x.as_u64()) != Some(2) {
            return Err("code_layers schema != 2".into());
        }
        let get_tok = |k: &str| -> Result<String, String> {
            let s = obj
                .get(k)
                .and_then(|x| x.as_str())
                .ok_or_else(|| format!("missing {k}"))?;
            if !is_safe_ver_token(s) {
                return Err(format!("invalid token in {k}"));
            }
            Ok(s.to_string())
        };
        let code_ver = get_tok("code_ver")?;
        if code_ver != expect_code_ver {
            return Err(format!(
                "code_layers code_ver mismatch ({code_ver} != {expect_code_ver})"
            ));
        }
        let rec = Self {
            code_ver,
            unit_core_hash: get_tok("unit_core_hash")?,
            worker_hash: get_tok("worker_hash")?,
            rec_hash: get_tok("rec_hash")?,
            junyong_hash: get_tok("junyong_hash")?,
            chains_hash: get_tok("chains_hash")?,
            penalty_hash: get_tok("penalty_hash")?,
            auto_zero_epoch: get_tok("auto_zero_epoch")?,
        };
        let stored_sha = obj
            .get("layers_sha256")
            .and_then(|x| x.as_str())
            .ok_or_else(|| "missing layers_sha256".to_string())?;
        if stored_sha != rec.compute_sha256() {
            return Err("code_layers layers_sha256 mismatch".into());
        }
        Ok(rec)
    }
}

pub fn code_layers_path(sem_dir: &Path, code_ver: &str) -> Option<PathBuf> {
    if !is_safe_ver_token(code_ver) {
        return None;
    }
    Some(sem_dir.join(format!("_code_layers_{code_ver}.json")))
}

type LayersCacheKey = (PathBuf, String);
static CODE_LAYERS_CACHE: LazyLock<
    Mutex<HashMap<LayersCacheKey, (RawFileDigest, CodeLayersRecord)>>,
> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn persist_code_layers(sem_dir: &Path, rec: &CodeLayersRecord) -> Result<PathBuf, String> {
    let dst = code_layers_path(sem_dir, &rec.code_ver)
        .ok_or_else(|| format!("안전하지 않은 code_ver 토큰: {:?}", rec.code_ver))?;
    let key = (sem_dir.to_path_buf(), rec.code_ver.clone());
    if dst.is_file() {
        if let Ok((bytes, digest)) = read_file_capped(&dst, MAX_SMALL_SPEC_BYTES) {
            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                if let Ok(existing) = CodeLayersRecord::from_json_value(&v, &rec.code_ver) {
                    if &existing == rec {
                        CODE_LAYERS_CACHE
                            .lock()
                            .unwrap()
                            .insert(key, (digest, rec.clone()));
                        return Ok(dst);
                    }
                }
            }
        }
    }
    fs::create_dir_all(sem_dir).map_err(|e| format!("mkdir {}: {e}", sem_dir.display()))?;
    let bytes = serde_json::to_vec(&rec.to_json_value()).map_err(|e| e.to_string())?;
    let digest: RawFileDigest = Sha256::digest(&bytes).into();
    atomic_write_bytes(&dst, &bytes)?;
    let mut cache = CODE_LAYERS_CACHE.lock().unwrap();
    if cache.len() >= 4096 {
        cache.clear();
    }
    cache.insert(key, (digest, rec.clone()));
    Ok(dst)
}

#[derive(Debug, Clone)]
pub enum CodeLayersLoad {
    Valid(CodeLayersRecord),
    CorruptOrUnreadable,
    Absent,
}

pub fn load_code_layers_state(sem_dir: &Path, code_ver: &str) -> CodeLayersLoad {
    let Some(p) = code_layers_path(sem_dir, code_ver) else {
        return CodeLayersLoad::Absent;
    };
    let key = (sem_dir.to_path_buf(), code_ver.to_string());
    if !p.exists() && fs::symlink_metadata(&p).is_err() {
        CODE_LAYERS_CACHE.lock().unwrap().remove(&key);
        return CodeLayersLoad::Absent;
    }
    let (bytes, digest) = match read_file_capped(&p, MAX_SMALL_SPEC_BYTES) {
        Ok(pair) => pair,
        Err(why) => {
            eprintln!(
                "klaw-sem: 경고: _code_layers 읽기/상한 실패({}) — 폐기합니다: {why}",
                p.display()
            );
            let _ = fs::remove_file(&p);
            CODE_LAYERS_CACHE.lock().unwrap().remove(&key);
            return CodeLayersLoad::CorruptOrUnreadable;
        }
    };
    if let Some((cached_digest, rec)) = CODE_LAYERS_CACHE.lock().unwrap().get(&key).cloned() {
        if cached_digest == digest {
            return CodeLayersLoad::Valid(rec);
        }
    }
    let parsed = serde_json::from_slice::<Value>(&bytes)
        .map_err(|e| e.to_string())
        .and_then(|v| CodeLayersRecord::from_json_value(&v, code_ver));
    match parsed {
        Ok(rec) => {
            let mut cache = CODE_LAYERS_CACHE.lock().unwrap();
            if cache.len() >= 4096 {
                cache.clear();
            }
            cache.insert(key, (digest, rec.clone()));
            CodeLayersLoad::Valid(rec)
        }
        Err(why) => {
            eprintln!(
                "klaw-sem: 경고: _code_layers 손상({}) — 폐기합니다: {why}",
                p.display()
            );
            let _ = fs::remove_file(&p);
            CODE_LAYERS_CACHE.lock().unwrap().remove(&key);
            CodeLayersLoad::CorruptOrUnreadable
        }
    }
}

pub fn load_code_layers(sem_dir: &Path, code_ver: &str) -> Option<CodeLayersRecord> {
    match load_code_layers_state(sem_dir, code_ver) {
        CodeLayersLoad::Valid(rec) => Some(rec),
        CodeLayersLoad::CorruptOrUnreadable | CodeLayersLoad::Absent => None,
    }
}

/// CAS 레코드 자신의 `rec_code_ver -> want_code_ver` 에 정확히 바인딩된 `CodeDeltaSpec` 만 해소한다 (`#54` A-B1 / B-B1 / B-B3).
/// 1) `_code_delta_<rec_code_ver>_to_<want_code_ver>.json` 이 디스크에 존재하고 서명 검증되면 이를 반환한다.
/// 2) 그렇지 않으면 `_code_layers_<rec_code_ver>.json` 과 `_code_layers_<want_code_ver>.json` 이 모두 검증되고
///    `unit_core_hash` 및 `auto_zero_epoch` 가 일치할 때만 영(0)-델타를 반환한다 (중간 세대에 코어 변경이나 비-영 명시 델타가 있었다면 불일치하여 `None`).
pub fn resolve_code_delta_for_record(
    sem_dir: &Path,
    rec_code_ver: &str,
    want_code_ver: &str,
) -> Option<CodeDeltaSpec> {
    if rec_code_ver.is_empty() || want_code_ver.is_empty() || rec_code_ver == want_code_ver {
        return None;
    }
    if let Some(spec) = load_code_delta_spec(sem_dir, rec_code_ver, want_code_ver) {
        return Some(spec);
    }
    let old_l = load_code_layers(sem_dir, rec_code_ver)?;
    let new_l = load_code_layers(sem_dir, want_code_ver)?;
    if old_l.unit_core_hash == new_l.unit_core_hash
        && old_l.auto_zero_epoch == new_l.auto_zero_epoch
    {
        Some(CodeDeltaSpec::default())
    } else {
        None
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
        crate::sem::durable_sync_all(
            &f,
            dst.parent().unwrap_or_else(|| Path::new(".")),
            crate::sem::DurableSyncKind::File,
        )
        .map_err(|e| format!("sync {}: {e}", tmp.display()))?;
        #[cfg(test)]
        if let Some(parent) = dst.parent() {
            crate::sem::record_confirm_event(
                parent,
                crate::sem::ConfirmOrderEvent::MarkerTempSynced {
                    marker_dst: dst.to_path_buf(),
                    tmp_exists: tmp.exists(),
                    dst_exists: dst.exists(),
                },
            );
        }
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
    #[cfg(test)]
    if let Some(parent) = dst.parent() {
        crate::sem::record_confirm_event(
            parent,
            crate::sem::ConfirmOrderEvent::MarkerPublished {
                marker_dst: dst.to_path_buf(),
                dst_exists: dst.exists(),
            },
        );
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

/// 상한(`MAX_ENTRIES_PER_SHARD`) 초과 시 스레드 삽입 순서와 무관하게 사전순(`(UnitKind, String)`)으로 축출 대상을 결정하며,
/// 이번 세션에서 갱신된 `dirty_keys` 를 비-dirty 엔트리보다 우선 보호한다 (`INV-06`, `#54` A-N4).
fn evict_deterministic(map: &mut ShardMap, dirty_keys: &mut BTreeSet<(UnitKind, String)>) {
    while map.len() > MAX_ENTRIES_PER_SHARD {
        let victim = map
            .keys()
            .filter(|k| !dirty_keys.contains(*k))
            .min()
            .cloned()
            .or_else(|| map.keys().min().cloned());
        let Some(k) = victim else {
            break;
        };
        map.swap_remove(&k);
        dirty_keys.remove(&k);
    }
}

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
        let mut no_dirty = BTreeSet::new();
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
                if map.len() > MAX_ENTRIES_PER_SHARD {
                    evict_deterministic(&mut map, &mut no_dirty);
                }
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
    dirty_keys: BTreeSet<(UnitKind, String)>,
    map: ShardMap,
}

/// `IndexMap`/`String` 할당이나 SHA-256 재계산 없이 `b_XX.pack` 바이너리 레코드 오프셋만 순회하여
/// `target_code_ver` 와 일치하는 `code_ver` 슬라이스가 존재하는지 O(바이트) 무할당으로 검사한다 (`#54` Round 4 A-N1 / B-N1).
fn shard_file_contains_code_ver_fast(path: &Path, target_bytes: &[u8]) -> bool {
    let Ok(f) = File::open(path) else {
        return false;
    };
    let mut buf = Vec::new();
    if f.take(MAX_SHARD_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .is_err()
    {
        return false;
    }
    if buf.len() as u64 > MAX_SHARD_FILE_BYTES || buf.len() < HEADER_LEN || &buf[..8] != PACK_MAGIC
    {
        return false;
    }
    let count = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let body_len = u64::from_le_bytes([
        buf[12], buf[13], buf[14], buf[15], buf[16], buf[17], buf[18], buf[19],
    ]);
    let body = &buf[HEADER_LEN..];
    if body_len != body.len() as u64 {
        return false;
    }
    let mut cur = 0usize;
    for _ in 0..count {
        // kind (1B)
        if cur >= body.len() {
            return false;
        }
        cur += 1;
        // cleaned (u32 + bytes)
        let Ok(cl_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_cl) = cur.checked_add(cl_len as usize) else {
            return false;
        };
        if next_cl > body.len() {
            return false;
        }
        cur = next_cl;
        // code_ver (u32 + bytes)
        let Ok(cv_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_cv) = cur.checked_add(cv_len as usize) else {
            return false;
        };
        if next_cv > body.len() {
            return false;
        }
        if &body[cur..next_cv] == target_bytes {
            return true;
        }
        cur = next_cv;
        // rules_ver (u32 + bytes)
        let Ok(rv_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_rv) = cur.checked_add(rv_len as usize) else {
            return false;
        };
        if next_rv > body.len() {
            return false;
        }
        cur = next_rv;
        // flags(1) + pred_mask(16) + lattice_hash(8) + cfg_mask(4) = 29B
        let Some(next_meta) = cur.checked_add(29) else {
            return false;
        };
        if next_meta > body.len() {
            return false;
        }
        cur = next_meta;
        // payload (u32 + bytes)
        let Ok(pl_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_pl) = cur.checked_add(pl_len as usize) else {
            return false;
        };
        if next_pl > body.len() {
            return false;
        }
        cur = next_pl;
    }
    false
}

/// `IndexMap` 할당 없이 단일 샤드 파일에서 모든 유효 `code_ver` 집합을 추출한다 (`#54` Round 5 A-B1 / B-B2).
fn collect_shard_file_code_vers_fast(path: &Path, out: &mut BTreeSet<String>) -> bool {
    let Ok(f) = File::open(path) else {
        return false;
    };
    let mut buf = Vec::new();
    if f.take(MAX_SHARD_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .is_err()
    {
        return false;
    }
    if buf.len() as u64 > MAX_SHARD_FILE_BYTES || buf.len() < HEADER_LEN || &buf[..8] != PACK_MAGIC
    {
        return false;
    }
    let count = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let body_len = u64::from_le_bytes([
        buf[12], buf[13], buf[14], buf[15], buf[16], buf[17], buf[18], buf[19],
    ]);
    let body = &buf[HEADER_LEN..];
    if body_len != body.len() as u64 {
        return false;
    }
    let mut cur = 0usize;
    for _ in 0..count {
        if cur >= body.len() {
            return false;
        }
        cur += 1;
        let Ok(cl_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_cl) = cur.checked_add(cl_len as usize) else {
            return false;
        };
        if next_cl > body.len() {
            return false;
        }
        cur = next_cl;
        let Ok(cv_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_cv) = cur.checked_add(cv_len as usize) else {
            return false;
        };
        if next_cv > body.len() {
            return false;
        }
        let Ok(cv_str) = std::str::from_utf8(&body[cur..next_cv]) else {
            return false;
        };
        if is_safe_ver_token(cv_str) && !out.contains(cv_str) {
            out.insert(cv_str.to_string());
        }
        cur = next_cv;
        let Ok(rv_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_rv) = cur.checked_add(rv_len as usize) else {
            return false;
        };
        if next_rv > body.len() {
            return false;
        }
        cur = next_rv;
        let Some(next_meta) = cur.checked_add(29) else {
            return false;
        };
        if next_meta > body.len() {
            return false;
        }
        cur = next_meta;
        let Ok(pl_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_pl) = cur.checked_add(pl_len as usize) else {
            return false;
        };
        if next_pl > body.len() {
            return false;
        }
        cur = next_pl;
    }
    cur == body.len()
}

fn shard_file_contains_rules_ver_fast(path: &Path, target_bytes: &[u8]) -> bool {
    let Ok(f) = File::open(path) else {
        return false;
    };
    let mut buf = Vec::new();
    if f.take(MAX_SHARD_FILE_BYTES + 1)
        .read_to_end(&mut buf)
        .is_err()
    {
        return false;
    }
    if buf.len() as u64 > MAX_SHARD_FILE_BYTES || buf.len() < HEADER_LEN || &buf[..8] != PACK_MAGIC
    {
        return false;
    }
    let count = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
    let body_len = u64::from_le_bytes([
        buf[12], buf[13], buf[14], buf[15], buf[16], buf[17], buf[18], buf[19],
    ]);
    let body = &buf[HEADER_LEN..];
    if body_len != body.len() as u64 {
        return false;
    }
    let mut cur = 0usize;
    for _ in 0..count {
        if cur >= body.len() {
            return false;
        }
        cur += 1;
        let Ok(cl_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_cl) = cur.checked_add(cl_len as usize) else {
            return false;
        };
        if next_cl > body.len() {
            return false;
        }
        cur = next_cl;
        let Ok(cv_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_cv) = cur.checked_add(cv_len as usize) else {
            return false;
        };
        if next_cv > body.len() {
            return false;
        }
        cur = next_cv;
        let Ok(rv_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_rv) = cur.checked_add(rv_len as usize) else {
            return false;
        };
        if next_rv > body.len() {
            return false;
        }
        if &body[cur..next_rv] == target_bytes {
            return true;
        }
        cur = next_rv;
        let Some(next_meta) = cur.checked_add(29) else {
            return false;
        };
        if next_meta > body.len() {
            return false;
        }
        cur = next_meta;
        let Ok(pl_len) = take_u32(body, &mut cur) else {
            return false;
        };
        let Some(next_pl) = cur.checked_add(pl_len as usize) else {
            return false;
        };
        if next_pl > body.len() {
            return false;
        }
        cur = next_pl;
    }
    false
}

pub fn cas_has_any_record_for_rules_ver(sem_dir: &Path, target_rules_ver: &str) -> bool {
    if target_rules_ver.is_empty() {
        return false;
    }
    for shards in live_cas_shards_for_dir(sem_dir) {
        for sh in shards.iter() {
            let g = sh.lock().unwrap();
            if g.map.values().any(|rec| rec.rules_ver == target_rules_ver) {
                return true;
            }
        }
    }
    let cas_dir = sem_dir.join("_unit_cas");
    if !cas_dir.is_dir() {
        return false;
    }
    let target_bytes = target_rules_ver.as_bytes();
    for shard_idx in 0..NUM_SHARDS {
        let p = shard_path(&cas_dir, shard_idx);
        if shard_file_contains_rules_ver_fast(&p, target_bytes) {
            return true;
        }
    }
    false
}

type PackStampEntry = (u8, u64, u64, u32, u64);

fn cas_code_vers_ledger_path(cas_dir: &Path) -> PathBuf {
    cas_dir.join("_cas_code_vers.json")
}

fn stat_cas_packs(cas_dir: &Path) -> Option<Vec<PackStampEntry>> {
    let rd = fs::read_dir(cas_dir).ok()?;
    let mut packs = Vec::new();
    for ent in rd {
        let ent = ent.ok()?;
        let fname = ent.file_name();
        let Some(s) = fname.to_str() else { continue };
        if s.starts_with("b_") && s.ends_with(".pack") && s.len() == 9 {
            let idx = u8::from_str_radix(&s[2..4], 16).ok()?;
            let sym_md = fs::symlink_metadata(ent.path()).ok()?;
            if sym_md.file_type().is_symlink() || !sym_md.is_file() {
                return None;
            }
            let (mtime_sec, mtime_nsec) = sym_md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| (d.as_secs(), d.subsec_nanos()))
                .unwrap_or((0, 0));
            #[cfg(unix)]
            let ino = {
                use std::os::unix::fs::MetadataExt;
                sym_md.ino()
            };
            #[cfg(not(unix))]
            let ino = sym_md
                .created()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            packs.push((idx, sym_md.len(), mtime_sec, mtime_nsec, ino));
        }
    }
    packs.sort_by_key(|e| e.0);
    Some(packs)
}

fn compute_cas_ledger_sha256(packs: &[PackStampEntry], vers: &BTreeSet<String>) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-cas-code-vers-v2\0");
    h.update((packs.len() as u32).to_le_bytes());
    for &(idx, len, msec, mnsec, ino) in packs {
        h.update([idx]);
        h.update(len.to_le_bytes());
        h.update(msec.to_le_bytes());
        h.update(mnsec.to_le_bytes());
        h.update(ino.to_le_bytes());
    }
    h.update((vers.len() as u32).to_le_bytes());
    for v in vers {
        h.update((v.len() as u32).to_le_bytes());
        h.update(v.as_bytes());
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn read_verified_cas_ledger(
    cas_dir: &Path,
    expected_packs: &[PackStampEntry],
) -> Option<BTreeSet<String>> {
    let p = cas_code_vers_ledger_path(cas_dir);
    let (raw, _) = read_file_capped(&p, MAX_SMALL_SPEC_BYTES).ok()?;
    let v: Value = serde_json::from_slice(&raw).ok()?;
    let obj = v.as_object()?;
    if obj.get("schema").and_then(|x| x.as_u64()) != Some(2) {
        return None;
    }
    let packs_arr = obj.get("packs")?.as_array()?;
    if packs_arr.len() != expected_packs.len() {
        return None;
    }
    for (item, &(idx, len, msec, mnsec, ino)) in packs_arr.iter().zip(expected_packs.iter()) {
        let row = item.as_array()?;
        if row.len() != 5
            || row[0].as_u64() != Some(idx as u64)
            || row[1].as_u64() != Some(len)
            || row[2].as_u64() != Some(msec)
            || row[3].as_u64() != Some(mnsec as u64)
            || row[4].as_u64() != Some(ino)
        {
            return None;
        }
    }
    let arr = obj.get("code_vers")?.as_array()?;
    let mut vers = BTreeSet::new();
    for item in arr {
        let s = item.as_str().filter(|s| is_safe_ver_token(s))?;
        vers.insert(s.to_string());
    }
    let got_sha = obj.get("sha256")?.as_str()?;
    if compute_cas_ledger_sha256(expected_packs, &vers) != got_sha {
        return None;
    }
    Some(vers)
}

/// 원장 발급은 항상 디스크의 **전체** `b_*.pack` 샤드에서 실제로 수집한 완전한 `code_ver` 집합이고
/// 스캔 전후 샤드별 `(idx, len, mtime, ino)` 스탬프가 불변일 때만 기록한다 (`#54` Round 5 A-B1 / B-B2).
fn rebuild_cas_ledger_from_all_shards(cas_dir: &Path) {
    let ledger_p = cas_code_vers_ledger_path(cas_dir);
    let Some(pre_packs) = stat_cas_packs(cas_dir) else {
        let _ = fs::remove_file(&ledger_p);
        return;
    };
    if pre_packs.is_empty() {
        let _ = fs::remove_file(&ledger_p);
        return;
    }
    let mut all_vers = BTreeSet::new();
    for &(idx, ..) in &pre_packs {
        let p = shard_path(cas_dir, idx as usize);
        if !collect_shard_file_code_vers_fast(&p, &mut all_vers) {
            let _ = fs::remove_file(&ledger_p);
            return;
        }
    }
    if all_vers.len() > 2048 {
        let _ = fs::remove_file(&ledger_p);
        return;
    }
    let Some(post_packs) = stat_cas_packs(cas_dir) else {
        let _ = fs::remove_file(&ledger_p);
        return;
    };
    if pre_packs != post_packs {
        let _ = fs::remove_file(&ledger_p);
        return;
    }
    let packs_json: Vec<Value> = post_packs
        .iter()
        .map(|&(idx, len, msec, mnsec, ino)| serde_json::json!([idx, len, msec, mnsec, ino]))
        .collect();
    let sha = compute_cas_ledger_sha256(&post_packs, &all_vers);
    let doc = serde_json::json!({
        "schema": 2,
        "packs": packs_json,
        "code_vers": all_vers,
        "sha256": sha,
    });
    if let Ok(bytes) = serde_json::to_vec(&doc) {
        let _ = atomic_write_bytes(&ledger_p, &bytes);
    }
}

/// `sem_dir/_unit_cas/b_*.pack` (및 활성 인메모리 샤드)에 지정한 `target_code_ver` 레코드가 하나라도 존재하는지 검사한다 (`#54` Round 3..5).
pub fn cas_has_any_record_for_code_ver(sem_dir: &Path, target_code_ver: &str) -> bool {
    if target_code_ver.is_empty() {
        return false;
    }
    for shards in live_cas_shards_for_dir(sem_dir) {
        for sh in shards.iter() {
            let g = sh.lock().unwrap();
            if g.map.values().any(|rec| rec.code_ver == target_code_ver) {
                return true;
            }
        }
    }
    let cas_dir = sem_dir.join("_unit_cas");
    if !cas_dir.is_dir() {
        return false;
    }
    if let Some(packs) = stat_cas_packs(&cas_dir) {
        if packs.is_empty() {
            return false;
        }
        if let Some(vers) = read_verified_cas_ledger(&cas_dir, &packs) {
            return vers.contains(target_code_ver);
        }
    }
    let target_bytes = target_code_ver.as_bytes();
    for shard_idx in 0..NUM_SHARDS {
        let p = shard_path(&cas_dir, shard_idx);
        if shard_file_contains_code_ver_fast(&p, target_bytes) {
            return true;
        }
    }
    false
}

/// 동일 심볼릭 `rules_ver` 의 스냅샷 재바인딩·삭제·손상 복구 시 기존 `target_rules_ver` CAS 엔트리를 즉시 제거한다 (`#54` Round 4/5 A-B1, A-B2, A-N3).
pub fn cas_purge_rules_ver(sem_dir: &Path, target_rules_ver: &str) {
    if target_rules_ver.is_empty() {
        return;
    }
    for shards in live_cas_shards_for_dir(sem_dir) {
        for sh in shards.iter() {
            let mut g = sh.lock().unwrap();
            let drop_keys: Vec<(UnitKind, String)> = g
                .map
                .iter()
                .filter(|(_, rec)| rec.rules_ver == target_rules_ver)
                .map(|(k, _)| k.clone())
                .collect();
            for k in drop_keys {
                g.map.swap_remove(&k);
                g.dirty_keys.remove(&k);
            }
        }
    }
    let cas_dir = sem_dir.join("_unit_cas");
    if !cas_dir.is_dir() {
        return;
    }
    let target_bytes = target_rules_ver.as_bytes();
    for shard_idx in 0..NUM_SHARDS {
        let p = shard_path(&cas_dir, shard_idx);
        let Ok(f) = File::open(&p) else {
            continue;
        };
        let mut raw = Vec::new();
        if f.take(MAX_SHARD_FILE_BYTES + 1)
            .read_to_end(&mut raw)
            .is_err()
        {
            continue;
        }
        if raw.len() as u64 > MAX_SHARD_FILE_BYTES {
            drop(raw);
            let _ = fs::remove_file(&p);
            continue;
        }
        if !raw.windows(target_bytes.len()).any(|w| w == target_bytes) {
            continue;
        }
        let mut m = decode_shard_file(&p, shard_idx);
        let before = m.len();
        m.retain(|_, rec| rec.rules_ver != target_rules_ver);
        if m.len() != before {
            if m.is_empty() {
                let _ = fs::remove_file(&p);
            } else if let Ok(encoded) = encode_shard(shard_idx, &m) {
                let _ = atomic_write_bytes(&p, &encoded);
            }
        }
    }
    rebuild_cas_ledger_from_all_shards(&cas_dir);
}

type CasShardArray = [Mutex<ShardState>; NUM_SHARDS];
static LIVE_CAS_SHARDS: LazyLock<Mutex<Vec<(PathBuf, Weak<CasShardArray>)>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

fn live_cas_shards_for_dir(sem_dir: &Path) -> Vec<Arc<CasShardArray>> {
    let key = fs::canonicalize(sem_dir).unwrap_or_else(|_| sem_dir.to_path_buf());
    let mut reg = LIVE_CAS_SHARDS.lock().unwrap();
    let mut out = Vec::new();
    reg.retain(|(k, w)| {
        let Some(arc) = w.upgrade() else {
            return false;
        };
        if *k == key {
            out.push(arc);
        }
        true
    });
    out
}

/// 256-샤드 디스크 영속 정규화 유닛 CAS (`<sem_dir>/_unit_cas/`).
pub struct UnitCas {
    sem_dir: PathBuf,
    cas_dir: PathBuf,
    shards: Arc<CasShardArray>,
}

impl UnitCas {
    pub fn open(sem_dir: &Path) -> Self {
        let shards: Arc<CasShardArray> =
            Arc::new(std::array::from_fn(|_| Mutex::new(ShardState::default())));
        {
            let key = fs::canonicalize(sem_dir).unwrap_or_else(|_| sem_dir.to_path_buf());
            let mut reg = LIVE_CAS_SHARDS.lock().unwrap();
            reg.retain(|(_, w)| w.strong_count() > 0);
            reg.push((key, Arc::downgrade(&shards)));
        }
        Self {
            sem_dir: sem_dir.to_path_buf(),
            cas_dir: sem_dir.join("_unit_cas"),
            shards,
        }
    }

    pub fn sem_dir(&self) -> &Path {
        &self.sem_dir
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
    fn lookup_raw<F, FR>(
        &self,
        kind: UnitKind,
        cleaned: &str,
        want_code_ver: &str,
        want_rules_ver: &str,
        explicit_delta_filter: Option<BoundDeltaRuleFilter<'_>>,
        explicit_code_delta: Option<BoundCodeDeltaSpec<'_>>,
        rules_may_affect: F,
        resolve_rules_filter: FR,
    ) -> Option<Vec<u8>>
    where
        F: Fn(&str, &DeltaRuleFilter) -> bool,
        FR: Fn(&Path, &str, &str) -> Option<Arc<DeltaRuleFilter>>,
    {
        let idx = shard_index_for(kind, cleaned);
        let key = (kind, cleaned.to_string());
        let mut st = self.shards[idx].lock().unwrap();
        self.ensure_loaded(idx, &mut st);
        let (need_code_axis, need_rules_axis) = {
            let rec = st.map.get(&key)?;
            let explicit_cd_matches = explicit_code_delta
                .is_some_and(|b| b.old_code_ver == rec.code_ver && b.new_code_ver == want_code_ver);
            let cv = if !explicit_cd_matches
                && !rec.code_ver.is_empty()
                && rec.code_ver != want_code_ver
            {
                Some(rec.code_ver.clone())
            } else {
                None
            };
            let explicit_rf_matches = explicit_delta_filter.is_some_and(|b| {
                b.old_rules_ver == rec.rules_ver && b.new_rules_ver == want_rules_ver
            });
            let rv = if !explicit_rf_matches
                && !rec.meta.all_primary_invariant
                && !rec.rules_ver.is_empty()
                && !want_rules_ver.is_empty()
                && rec.rules_ver != want_rules_ver
            {
                Some(rec.rules_ver.clone())
            } else {
                None
            };
            (cv, rv)
        };

        // 디스크 명세·스냅샷 적재 및 체크섬 재검증은 샤드 잠금 밖에서 레코드 자신의 축 기준으로 수행한다 (#54 A-B1 / B-B1 / B-B2 / N3).
        let (per_rec_code_delta, per_rec_rules_filter) =
            if need_code_axis.is_some() || need_rules_axis.is_some() {
                drop(st);
                let cd = need_code_axis.as_deref().and_then(|rcv| {
                    resolve_code_delta_for_record(&self.sem_dir, rcv, want_code_ver)
                });
                let rf = need_rules_axis
                    .as_deref()
                    .and_then(|rrv| resolve_rules_filter(&self.sem_dir, rrv, want_rules_ver));
                st = self.shards[idx].lock().unwrap();
                self.ensure_loaded(idx, &mut st);
                (cd, rf)
            } else {
                (None, None)
            };

        let rec = st.map.get_mut(&key)?;
        // 명시 오버라이드(`BoundCodeDeltaSpec`/`BoundDeltaRuleFilter`)도 반드시 레코드 자신의 축 및 `want_*` 축과
        // 일치할 때만 적용하며, 불일치하는 혼합 연령 레코드는 자신의 축 기준 디스크 해소 결과만 사용한다 (#54 Round 2 B-B1 / A-N1).
        let matched_explicit_cd = explicit_code_delta
            .filter(|b| b.old_code_ver == rec.code_ver && b.new_code_ver == want_code_ver)
            .map(|b| b.spec);
        let bound_code_delta = matched_explicit_cd.as_ref().or_else(|| {
            if need_code_axis.as_deref() == Some(rec.code_ver.as_str()) {
                per_rec_code_delta.as_ref()
            } else {
                None
            }
        });
        let matched_explicit_rf = explicit_delta_filter
            .filter(|b| b.old_rules_ver == rec.rules_ver && b.new_rules_ver == want_rules_ver)
            .map(|b| b.filter);
        let bound_rules_filter = matched_explicit_rf.or_else(|| {
            if need_rules_axis.as_deref() == Some(rec.rules_ver.as_str()) {
                per_rec_rules_filter.as_deref()
            } else {
                None
            }
        });

        if !rec.can_reuse(
            kind,
            cleaned,
            want_code_ver,
            want_rules_ver,
            bound_rules_filter,
            bound_code_delta,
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
    pub fn lookup_text<F, FR>(
        &self,
        cleaned: &str,
        want_code_ver: &str,
        want_rules_ver: &str,
        delta_filter: Option<BoundDeltaRuleFilter<'_>>,
        code_delta: Option<BoundCodeDeltaSpec<'_>>,
        rules_may_affect: F,
        resolve_rules_filter: FR,
    ) -> Option<Vec<Value>>
    where
        F: Fn(&str, &DeltaRuleFilter) -> bool,
        FR: Fn(&Path, &str, &str) -> Option<Arc<DeltaRuleFilter>>,
    {
        let payload = self.lookup_raw(
            UnitKind::Text,
            cleaned,
            want_code_ver,
            want_rules_ver,
            delta_filter,
            code_delta,
            rules_may_affect,
            resolve_rules_filter,
        )?;
        serde_json::from_slice::<Vec<Value>>(&payload).ok()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn lookup_item<F, FR>(
        &self,
        cleaned: &str,
        want_code_ver: &str,
        want_rules_ver: &str,
        delta_filter: Option<BoundDeltaRuleFilter<'_>>,
        code_delta: Option<BoundCodeDeltaSpec<'_>>,
        rules_may_affect: F,
        resolve_rules_filter: FR,
    ) -> Option<(bool, Value)>
    where
        F: Fn(&str, &DeltaRuleFilter) -> bool,
        FR: Fn(&Path, &str, &str) -> Option<Arc<DeltaRuleFilter>>,
    {
        let payload = self.lookup_raw(
            UnitKind::Item,
            cleaned,
            want_code_ver,
            want_rules_ver,
            delta_filter,
            code_delta,
            rules_may_affect,
            resolve_rules_filter,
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
        if st.map.len() > MAX_ENTRIES_PER_SHARD {
            let mut dirty = std::mem::take(&mut st.dirty_keys);
            evict_deterministic(&mut st.map, &mut dirty);
            st.dirty_keys = dirty;
        }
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
            // 이번 세션에서 실제 수정·승격된 `dirty_keys`(`BTreeSet` 정렬 순서)만 최신 디스크 샤드 위에 덮어쓰고
            // 상한 초과 시 결정적 사전순 축출을 적용해 병렬 스케줄링과 무관한 동일 바이트를 보장한다 (#54 A-N4).
            let mut merged = decode_shard_file(&p, idx);
            for k in &st.dirty_keys {
                if let Some(v) = st.map.get(k) {
                    merged.insert(k.clone(), v.clone());
                }
            }
            if merged.len() > MAX_ENTRIES_PER_SHARD {
                let mut dirty_keep = st.dirty_keys.clone();
                evict_deterministic(&mut merged, &mut dirty_keep);
            }
            let bytes = encode_shard(idx, &merged)?;
            atomic_write_bytes(&p, &bytes)?;
            st.map = merged;
            st.dirty_keys.clear();
            flushed += 1;
        }
        if flushed > 0 {
            rebuild_cas_ledger_from_all_shards(&self.cas_dir);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inv06_evict_deterministic_protects_dirty_and_is_order_independent() {
        let mk_rec = |cv: &str| UnitCasRecord {
            code_ver: cv.to_string(),
            rules_ver: "rv0".to_string(),
            meta: UnitProvenanceMeta {
                all_primary_invariant: true,
                has_arith: false,
                has_any_fail: false,
                pred_rules_mask: 0,
                token_lattice_hash: 0,
                used_cfg_terminals_mask: 0,
            },
            payload_json: b"[]".to_vec(),
        };
        let mut map_fwd = ShardMap::new();
        let mut map_rev = ShardMap::new();
        let total = MAX_ENTRIES_PER_SHARD + 4;
        for idx in 0..total {
            let k = (UnitKind::Text, format!("u_{idx:05}"));
            map_fwd.insert(k, mk_rec("cv_base"));
        }
        for idx in (0..total).rev() {
            let k = (UnitKind::Text, format!("u_{idx:05}"));
            map_rev.insert(k, mk_rec("cv_base"));
        }
        // 가장 앞 사전순 키 2개(`u_00000`, `u_00001`)를 dirty 로 보호하면 비-dirty 최소 키(`u_00002..u_00005`)가 결정적으로 축출되어야 함
        let mut dirty_fwd = BTreeSet::new();
        dirty_fwd.insert((UnitKind::Text, "u_00000".to_string()));
        dirty_fwd.insert((UnitKind::Text, "u_00001".to_string()));
        let mut dirty_rev = dirty_fwd.clone();

        evict_deterministic(&mut map_fwd, &mut dirty_fwd);
        evict_deterministic(&mut map_rev, &mut dirty_rev);
        assert_eq!(map_fwd.len(), MAX_ENTRIES_PER_SHARD);
        assert_eq!(map_rev.len(), MAX_ENTRIES_PER_SHARD);
        assert!(map_fwd.contains_key(&(UnitKind::Text, "u_00000".to_string())));
        assert!(map_fwd.contains_key(&(UnitKind::Text, "u_00001".to_string())));
        assert!(!map_fwd.contains_key(&(UnitKind::Text, "u_00002".to_string())));
        assert_eq!(
            encode_shard(0, &map_fwd).unwrap(),
            encode_shard(0, &map_rev).unwrap(),
            "삽입 순서와 무관하게 축출 후 샤드 직렬화 바이트가 100% 일치해야 함"
        );
    }
}
