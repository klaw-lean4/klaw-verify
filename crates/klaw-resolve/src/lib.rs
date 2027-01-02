//! `ksem/klawc.py` 2단계 `resolve(laws, jobs)` 와 `annex_refs(laws)` 의 Rust 포팅.
//!
//! 파이썬과 같은 입력에서 `refs`, `deleg`, `junyong` (와 `annex`) 목록의 원소 순서, dict 키 순서, 값, 형이 같다.
//! 위치 계산은 파이썬처럼 글자(코드포인트) 단위로 한다. 정규식의 `\s`, `\d` 는 파이썬 표(klaw-xml `py`)로 바꿔 넣고,
//! 뒤보기·앞보기는 손으로 옮겼다(README "함정").

pub mod relpi;

use klaw_xml::py::{decimal_class, is_space, norm, space_class, strip, Int};
use regex::{Captures, Regex};
use serde::de::{Deserializer, Error as _};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

/// 빌드 시점의 `klaw-resolve` 소스 해시(캐시 버전 디렉터리 이름에 포함).
pub const RESOLVE_SRC_HASH: &str = env!("KLAW_RESOLVE_SRC_HASH");

/// 실제 `klaw-resolve`가 사용하는 버전별 캐시 디렉터리 이름 (`resolve_v_<hash>`).
pub fn resolve_cache_version_dir() -> String {
    format!("resolve_v_{RESOLVE_SRC_HASH}")
}

/// 실제 `klaw-resolve`와 동일한 증분 캐시 키 (`sha256([wrapped, annex] || line)`).
pub fn cache_key_hex(wrapped: bool, annex: bool, line: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update([wrapped as u8, annex as u8]);
    h.update(line.as_bytes());
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

const LAW_ENVELOPE_MAGIC: &[u8; 8] = b"KLWRL01\0";
const LAW_ENVELOPE_HEADER_LEN: usize = 8 + 8 + 32;
/// 단일 법령 `CachedResolveLaw` 봉투 파일 최대 바이트 상한 (`64 MiB`, `#68` nb-3).
pub const MAX_RESOLVE_LAW_ENVELOPE_BYTES: u64 = 64 * 1024 * 1024;

/// 봉투 캐시(v1) 버전 서브디렉터리. 무봉투 구파일(`<version_dir>/<ckey[0..2]>/<ckey>.json`)과
/// 섞이지 않도록 `CachedResolveLaw` 봉투 캐시는 `laws/env1/` 아래에만 쓰고 읽는다 (`#66` BLK-1).
const LAW_CACHE_SUBDIR: &str = "laws";
const LAW_CACHE_ENV_DIR: &str = "env1";

/// 실제 `klaw-resolve`의 2자리 16진 접두사 샤딩 봉투 캐시 경로
/// (`<version_dir>/laws/env1/<ckey[0..2]>/<ckey>.pack`).
pub fn resolve_cache_entry_path(
    version_dir: &std::path::Path,
    wrapped: bool,
    annex: bool,
    line: &str,
) -> std::path::PathBuf {
    let ckey = cache_key_hex(wrapped, annex, line);
    version_dir
        .join(LAW_CACHE_SUBDIR)
        .join(LAW_CACHE_ENV_DIR)
        .join(&ckey[0..2])
        .join(format!("{ckey}.pack"))
}

/// `CachedResolveLaw` 봉투 다이제스트: `(RESOLVE_SRC_HASH, ckey(wrapped, annex, line), payload)`.
fn law_envelope_digest(ckey: &str, payload: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"klaw-resolve-law-envelope-v1\0");
    h.update((RESOLVE_SRC_HASH.len() as u64).to_le_bytes());
    h.update(RESOLVE_SRC_HASH.as_bytes());
    h.update((ckey.len() as u64).to_le_bytes());
    h.update(ckey.as_bytes());
    h.update((payload.len() as u64).to_le_bytes());
    h.update(payload);
    h.finalize().into()
}

fn law_cache_key_from_path(path: &std::path::Path) -> Option<&str> {
    let stem = path.file_stem()?.to_str()?;
    (stem.len() == 64 && stem.bytes().all(|b| b.is_ascii_hexdigit())).then_some(stem)
}

const HEAD_ENVELOPE_MAGIC: &[u8; 8] = b"KLWRH01\0";
const HEAD_ENVELOPE_HEADER_LEN: usize = 8 + 8 + 32;
/// 단일 법령 `CachedLawHead` 봉투 파일 최대 바이트 상한 (`16 MiB`, `#68` nb-3).
pub const MAX_RESOLVE_HEAD_ENVELOPE_BYTES: u64 = 16 * 1024 * 1024;

/// 1차 패스 경량 `LawHead` 인덱스 캐시 키 (`sha256("klaw-resolve-head-v1\0" || [wrapped] || line)`).
pub fn head_cache_key_hex(wrapped: bool, line: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"klaw-resolve-head-v1\0");
    h.update([wrapped as u8]);
    h.update(line.as_bytes());
    let d = h.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// 1차 패스 경량 `LawHead` 캐시 파일 경로 (`<version_dir>/heads/<hkey[0..2]>/<hkey>.pack`).
pub fn resolve_head_cache_entry_path(
    version_dir: &std::path::Path,
    wrapped: bool,
    line: &str,
) -> std::path::PathBuf {
    let hkey = head_cache_key_hex(wrapped, line);
    version_dir
        .join("heads")
        .join(&hkey[0..2])
        .join(format!("{hkey}.pack"))
}

fn head_envelope_digest(hkey: &str, payload: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"klaw-resolve-head-envelope-v2\0");
    h.update((RESOLVE_SRC_HASH.len() as u64).to_le_bytes());
    h.update(RESOLVE_SRC_HASH.as_bytes());
    h.update((hkey.len() as u64).to_le_bytes());
    h.update(hkey.as_bytes());
    h.update((payload.len() as u64).to_le_bytes());
    h.update(payload);
    h.finalize().into()
}

/// 캐시 파일 퇴거·발행을 직렬화하는 샤드 디렉터리 배타 잠금 (`#62` nb-3, klaw-norm과 동일 규율).
fn acquire_cache_repair_lock(dir: &std::path::Path) -> Option<std::fs::File> {
    let f = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(dir.join(".resolve_repair.lock"))
        .ok()?;
    f.lock().ok()?;
    Some(f)
}

#[cfg(unix)]
fn same_cache_file_identity(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_cache_file_identity(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    // 비-unix에는 std만으로 inode에 해당하는 안정 신원이 없다. 길이·수정·생성시각을 모두
    // 대조하고 하나라도 읽을 수 없으면 신원 불확실로 보아 퇴거하지 않는다(fail-closed).
    // 퇴거를 건너뛰어도 미스 후 재계산·원자 교체로 자가 치유된다. 잔여 한계와 최악 결과
    // (유효 팩 삭제 시 재계산뿐)는 klaw-norm bucket_cache의 동일 함수 주석 참조.
    a.len() == b.len()
        && a.modified().ok().is_some()
        && a.modified().ok() == b.modified().ok()
        && a.created().ok().is_some()
        && a.created().ok() == b.created().ok()
}

/// 열었던 손상 캐시 파일(`opened_md`)과 현재 경로의 신원이 같을 때만 잠금 아래에서 삭제한다.
/// 동시 실행이 이미 유효 항목으로 원자 교체했으면 보존하고, 잠금 획득에 실패하면 삭제 자체를
/// 건너뛴다(fail-closed, 미스 처리만). 심링크면 대상 신원을 대조해 링크 자체만 제거한다.
pub fn evict_corrupt_cache_file(path: &std::path::Path, opened_md: &std::fs::Metadata) {
    let Some(parent) = path.parent() else { return };
    let Some(_guard) = acquire_cache_repair_lock(parent) else {
        return;
    };
    let Ok(link_md) = std::fs::symlink_metadata(path) else {
        return;
    };
    let cur_md = if link_md.file_type().is_symlink() {
        #[cfg(windows)]
        {
            // Never follow a path-level reparse point while evicting; it may target a pipe.
            return;
        }
        #[cfg(not(windows))]
        match std::fs::metadata(path) {
            Ok(md) => md,
            // 끊긴 심링크: 링크 자체의 신원이 대조 대상과 같을 때만 링크를 제거한다.
            // 대상 신원(`opened_md`가 대상 파일)을 들고 온 기존 호출자는 링크 신원과
            // 일치할 수 없으므로 그대로 보존된다(fail-closed).
            Err(_) => link_md,
        }
    } else {
        link_md
    };
    if same_cache_file_identity(opened_md, &cur_md) {
        let _ = std::fs::remove_file(path);
    }
}

/// `open` 전에 정규 파일 여부를 선확인한다 (`#68` validNB-1). FIFO·소켓·장치를
/// `File::open` 하면 쓰기 쪽이 붙을 때까지 무기한 멈추므로, 비정규 항목은 열지 않고
/// 즉시 미스+신원 대조 퇴거로 닫는다. Unix/기타 지원 플랫폼에서는 심링크 대상을 판정해 정규 파일만
/// 읽고, 비정규 대상이면 링크만 퇴거해 대상을 보존한다.
/// Windows는 경로상의 reparse point를 따라가지 않고 캐시 미스로 처리한다.
/// 직접 놓인 디렉터리는 지우지 않고 미스만 반환한다. 선확인~`open` 사이 교체 경합은
/// `open_regular_cache_file`의 `O_NONBLOCK` open + 디스크립터 `is_file()` 재확인이 닫는다.
fn precheck_regular_cache_file_info(path: &std::path::Path) -> Option<(std::fs::Metadata, bool)> {
    let link_md = std::fs::symlink_metadata(path).ok()?;
    if link_md.file_type().is_symlink() {
        #[cfg(windows)]
        {
            // Windows cache contract: path-level symlinks/reparse points are misses, never followed.
            return None;
        }
        #[cfg(not(windows))]
        match std::fs::metadata(path) {
            Ok(md) if md.is_file() => Some((md, true)),
            Ok(md) => {
                evict_corrupt_cache_file(path, &md);
                None
            }
            Err(_) => {
                evict_corrupt_cache_file(path, &link_md);
                None
            }
        }
    } else if link_md.is_file() {
        Some((link_md, false))
    } else {
        if !link_md.is_dir() {
            evict_corrupt_cache_file(path, &link_md);
        }
        None
    }
}

fn handle_open_cache_error(
    path: &std::path::Path,
    err: &std::io::Error,
    precheck_md: &std::fs::Metadata,
) {
    if let Some((current_md, _)) = precheck_regular_cache_file_info(path) {
        if err.kind() == std::io::ErrorKind::PermissionDenied
            && same_cache_file_identity(precheck_md, &current_md)
        {
            evict_corrupt_cache_file(path, precheck_md);
        }
    }
}

fn verify_opened_regular_cache_file(
    path: &std::path::Path,
    f: std::fs::File,
) -> Option<(std::fs::File, std::fs::Metadata)> {
    let opened_md = f.metadata().ok()?;
    if !opened_md.is_file() {
        drop(f);
        evict_corrupt_cache_file(path, &opened_md);
        return None;
    }
    Some((f, opened_md))
}

/// 플랫폼별 TOCTOU 방어 계약:
/// - Unix: `O_NONBLOCK` open + fd `is_file()` 재확인 + `open` 오류 시 `handle_open_cache_error` 퇴거.
/// - Windows: 선확인 시 정규 파일(`!was_symlink`)이었으면 `FILE_FLAG_OPEN_REPARSE_POINT`(`0x0020_0000`)로
///   열어 `regular -> NTFS reparse/심링크(\.\pipe\...)` 교체 경합을 파이프 연결 없이 차단·퇴거한다.
/// - 기타 비-Unix/비-Windows: 표준 `File::open` + `handle_open_cache_error` (동일 캐시 디렉터리 쓰기 권한자 전제).
#[cfg(unix)]
fn open_regular_cache_file_checked(
    path: &std::path::Path,
    _was_symlink: bool,
    precheck_md: &std::fs::Metadata,
) -> Option<(std::fs::File, std::fs::Metadata)> {
    use std::os::unix::fs::OpenOptionsExt as _;
    match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => verify_opened_regular_cache_file(path, f),
        Err(err) => {
            handle_open_cache_error(path, &err, precheck_md);
            None
        }
    }
}

#[cfg(windows)]
fn open_regular_cache_file_checked(
    path: &std::path::Path,
    was_symlink: bool,
    precheck_md: &std::fs::Metadata,
) -> Option<(std::fs::File, std::fs::Metadata)> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // Windows cache contract: symlink/reparse candidates are misses and are never followed or opened.
    if was_symlink {
        return None;
    }
    match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(f) => verify_opened_regular_cache_file(path, f),
        Err(err) => {
            handle_open_cache_error(path, &err, precheck_md);
            None
        }
    }
}

#[cfg(all(not(unix), not(windows)))]
fn open_regular_cache_file_checked(
    path: &std::path::Path,
    _was_symlink: bool,
    precheck_md: &std::fs::Metadata,
) -> Option<(std::fs::File, std::fs::Metadata)> {
    match std::fs::File::open(path) {
        Ok(f) => verify_opened_regular_cache_file(path, f),
        Err(err) => {
            handle_open_cache_error(path, &err, precheck_md);
            None
        }
    }
}

#[cfg(test)]
fn open_regular_cache_file_after_precheck(
    path: &std::path::Path,
    was_symlink: bool,
    precheck_md: &std::fs::Metadata,
) -> Option<(std::fs::File, std::fs::Metadata)> {
    open_regular_cache_file_checked(path, was_symlink, precheck_md)
}

#[cfg(test)]
fn open_regular_cache_file(path: &std::path::Path) -> Option<(std::fs::File, std::fs::Metadata)> {
    let (precheck_md, was_symlink) = precheck_regular_cache_file_info(path)?;
    open_regular_cache_file_after_precheck(path, was_symlink, &precheck_md)
}

/// 임시 캐시 파일을 잠금 아래에서 원자 발행한다. 잠금 획득에 실패하면 발행하지 않고
/// 오류를 돌려준다(fail-closed). 호출자는 재계산 결과로 진행하거나 오류를 전파한다.
fn publish_cache_file(tmp: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    let parent = dst
        .parent()
        .ok_or_else(|| format!("cache path has no parent: {}", dst.display()))?;
    let Some(_guard) = acquire_cache_repair_lock(parent) else {
        return Err(format!(
            "repair lock unavailable; skip publishing {}",
            dst.display()
        ));
    };
    std::fs::rename(tmp, dst).map_err(|e| format!("cache atomic rename: {e}"))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedArtHead {
    pub v: i64,
    pub big: Option<String>,
    pub deleted: bool,
    pub future: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedExpRow {
    pub art: i64,
    pub para: i64,
    pub item: i64,
    pub passed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedLawHead {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub org: String,
    pub context: bool,
    pub expired: Vec<CachedExpRow>,
    pub articles: Vec<CachedArtHead>,
}

/// 무결성 봉투(`KLWRH01\0` + 길이 + SHA-256)를 검증해 경량 `LawHead` 를 복원한다 (`#39`).
/// 손상된 파일은 잠금+신원 대조로 폐기하고 `None` 을 반환해 풀 스키마 재파싱으로 자가 치유한다.
pub fn load_resolve_head_cache(
    version_dir: &std::path::Path,
    wrapped: bool,
    line: &str,
) -> Option<LawHead> {
    use std::io::Read as _;
    let hkey = head_cache_key_hex(wrapped, line);
    let path = version_dir
        .join("heads")
        .join(&hkey[0..2])
        .join(format!("{hkey}.pack"));
    let (precheck_md, was_symlink) = precheck_regular_cache_file_info(&path)?;
    // 선확인~open 교체 경합은 `O_NONBLOCK` open + 디스크립터 `is_file()` 재확인 및 open 실패 퇴거가 닫는다.
    let (mut f, opened_md) = open_regular_cache_file_checked(&path, was_symlink, &precheck_md)?;
    // 손상·상한 초과 판정 시 페이로드 전체를 힙에 올리기 전에 헤더·길이를 선검증하고,
    // 잠금+신원 대조로 동시 발행된 유효 팩을 보존하며 손상 파일만 퇴거한다 (`#62` nb-3, `#68` nb-3).
    let evict = |f: std::fs::File| {
        drop(f);
        evict_corrupt_cache_file(&path, &opened_md);
    };
    let file_len = opened_md.len();
    if file_len < HEAD_ENVELOPE_HEADER_LEN as u64 || file_len > MAX_RESOLVE_HEAD_ENVELOPE_BYTES {
        evict(f);
        return None;
    }
    let mut hdr = [0u8; HEAD_ENVELOPE_HEADER_LEN];
    if f.read_exact(&mut hdr).is_err() || &hdr[..8] != HEAD_ENVELOPE_MAGIC {
        evict(f);
        return None;
    }
    let stored_len = u64::from_le_bytes([
        hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
    ]);
    if stored_len != file_len - HEAD_ENVELOPE_HEADER_LEN as u64 {
        evict(f);
        return None;
    }
    let stored_hash = &hdr[16..48];
    let cap = usize::try_from(stored_len).ok()?;
    let mut payload = Vec::with_capacity(cap);
    if (&mut f)
        .take(stored_len.saturating_add(1))
        .read_to_end(&mut payload)
        .is_err()
        || payload.len() as u64 != stored_len
    {
        evict(f);
        return None;
    }
    drop(f);
    if stored_hash != head_envelope_digest(&hkey, &payload) {
        evict_corrupt_cache_file(&path, &opened_md);
        return None;
    }
    match serde_json::from_slice::<CachedLawHead>(&payload) {
        Ok(ch) => Some(ch.into_head()),
        Err(_) => {
            evict_corrupt_cache_file(&path, &opened_md);
            None
        }
    }
}

/// 풀 `Law` 스키마 검증을 통과한 법령 줄의 경량 `LawHead` 를 원자적으로 기록한다 (`INV-07` 등급 B).
/// 로드 시 `(RESOLVE_SRC_HASH, wrapped, line, payload_len, payload)` 전 축 `SHA-256` 선검증·퇴거가 보장되므로
/// 파일당 `sync_all` 없이 `create_new` + `flush` + `close` + 잠금 `rename` 만 수행한다.
pub fn store_resolve_head_cache_atomic(
    version_dir: &std::path::Path,
    wrapped: bool,
    line: &str,
    head: &LawHead,
) -> Result<(), String> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static HEAD_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let hkey = head_cache_key_hex(wrapped, line);
    let dst = version_dir
        .join("heads")
        .join(&hkey[0..2])
        .join(format!("{hkey}.pack"));
    let parent = dst
        .parent()
        .ok_or_else(|| format!("head cache path has no parent: {}", dst.display()))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("head cache mkdir: {e}"))?;
    let payload =
        serde_json::to_vec(&head.to_cached()).map_err(|e| format!("head cache encode: {e}"))?;
    let digest = head_envelope_digest(&hkey, &payload);
    let seq = HEAD_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = std::path::PathBuf::from(tmp_os);
    let write_res = (|| -> Result<(), String> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("head cache open tmp: {e}"))?;
        f.write_all(HEAD_ENVELOPE_MAGIC)
            .map_err(|e| e.to_string())?;
        f.write_all(&(payload.len() as u64).to_le_bytes())
            .map_err(|e| e.to_string())?;
        f.write_all(&digest).map_err(|e| e.to_string())?;
        f.write_all(&payload).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = publish_cache_file(&tmp, &dst) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("head cache publish: {e}"));
    }
    Ok(())
}

/// `klaw-resolve`와 `klaw-g1-gate`가 공유하는 단일 법령별 증인 캐시 항목 스키마 (`INV-01`, `#39`).
/// 키 축: `(RESOLVE_SRC_HASH, law_sha, cited_targets_head_hash)`. 파일은 `KLWRL01\0` 봉투
/// (매직 + 길이 + 키 바인딩 SHA-256)로만 쓰고 읽는다 (`#66` PR-1b).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedResolveLaw {
    pub witness: ResolveWitness,
    /// 피인용 대상 `LawHead` 구조 지문 (`SHA-256` 64자 hex; 구 캐시 호환용 기본값 빈 문자열은 미스 처리).
    #[serde(default)]
    pub cited_targets_head_hash: String,
    pub r: String,
    pub d: String,
    pub j: String,
    pub a: String,
    pub counts: [usize; 4],
}

impl CachedResolveLaw {
    pub fn is_valid_in(&self, ctx: &Ctx) -> bool {
        self.witness.is_valid(ctx)
            && !self.cited_targets_head_hash.is_empty()
            && self.cited_targets_head_hash == self.witness.cited_targets_head_hash(ctx)
    }
}

/// `KLWRL01\0` 봉투(매직 + 길이 + 키 바인딩 SHA-256)를 선검증해 `CachedResolveLaw`를 복원한다.
/// 봉투 또는 JSON 손상 시 잠금+신원 대조로 퇴거하고 `None`을 반환해 미스·재계산으로 자가 치유한다
/// (`INV-07`). 파일명 stem(`ckey`)을 다이제스트에 바인딩하므로 다른 키의 유효 봉투를 복사해 와도
/// 거부된다.
pub fn load_resolve_cache_entry(path: &std::path::Path) -> Option<CachedResolveLaw> {
    load_resolve_cache_entry_with_max(path, MAX_RESOLVE_LAW_ENVELOPE_BYTES)
}

fn load_resolve_cache_entry_with_max(
    path: &std::path::Path,
    max_envelope_bytes: u64,
) -> Option<CachedResolveLaw> {
    use std::io::Read as _;
    let ckey = law_cache_key_from_path(path)?;
    let (precheck_md, was_symlink) = precheck_regular_cache_file_info(path)?;
    // 선확인~open 교체 경합은 `O_NONBLOCK` open + 디스크립터 `is_file()` 재확인 및 open 실패 퇴거가 닫는다.
    let (mut f, opened_md) = open_regular_cache_file_checked(path, was_symlink, &precheck_md)?;
    let evict = |f: std::fs::File| {
        drop(f);
        evict_corrupt_cache_file(path, &opened_md);
    };
    let file_len = opened_md.len();
    if file_len < LAW_ENVELOPE_HEADER_LEN as u64 || file_len > max_envelope_bytes {
        evict(f);
        return None;
    }
    let mut hdr = [0u8; LAW_ENVELOPE_HEADER_LEN];
    if f.read_exact(&mut hdr).is_err() || &hdr[..8] != LAW_ENVELOPE_MAGIC {
        evict(f);
        return None;
    }
    let stored_len = u64::from_le_bytes([
        hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
    ]);
    if stored_len != file_len - LAW_ENVELOPE_HEADER_LEN as u64 {
        evict(f);
        return None;
    }
    let stored_hash = &hdr[16..48];
    let cap = usize::try_from(stored_len).ok()?;
    let mut payload = Vec::with_capacity(cap);
    if (&mut f)
        .take(stored_len.saturating_add(1))
        .read_to_end(&mut payload)
        .is_err()
        || payload.len() as u64 != stored_len
    {
        evict(f);
        return None;
    }
    drop(f);
    if stored_hash != law_envelope_digest(ckey, &payload) {
        evict_corrupt_cache_file(path, &opened_md);
        return None;
    }
    match serde_json::from_slice::<CachedResolveLaw>(&payload) {
        Ok(entry) => Some(entry),
        Err(_) => {
            evict_corrupt_cache_file(path, &opened_md);
            None
        }
    }
}

/// 등급 B(`INV-07`): `create_new` 임시 파일에 `KLWRL01\0` 봉투를 쓰고 `flush`·닫기 후 잠금 아래
/// 원자 `rename`만 한다. 파일당 `sync_all` 생략은 `load_resolve_cache_entry`가 소비 전에 매직·
/// 길이·기대 키 바인딩 SHA-256을 선검증하고 불일치 시 신원 대조 퇴거+미스로 자가 치유하기
/// 때문에 크래시 뒤 0B·절단·내부 0x00 페이지를 0-Diff 재계산으로 흡수한다.
pub fn write_resolve_cache_atomic(
    dst: &std::path::Path,
    entry: &CachedResolveLaw,
) -> Result<(), String> {
    use std::io::Write as _;
    use std::sync::atomic::{AtomicU64, Ordering};
    static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let ckey = law_cache_key_from_path(dst).ok_or_else(|| {
        format!(
            "resolve cache path has no 64-hex key stem: {}",
            dst.display()
        )
    })?;
    let parent = dst
        .parent()
        .ok_or_else(|| format!("resolve cache path has no parent: {}", dst.display()))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("resolve cache mkdir: {e}"))?;
    let bytes = serde_json::to_vec(entry).map_err(|e| format!("resolve cache encode: {e}"))?;
    let digest = law_envelope_digest(ckey, &bytes);
    let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = std::path::PathBuf::from(tmp_os);
    let write_res = (|| -> Result<(), String> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("resolve cache write tmp: {e}"))?;
        f.write_all(LAW_ENVELOPE_MAGIC).map_err(|e| e.to_string())?;
        f.write_all(&(bytes.len() as u64).to_le_bytes())
            .map_err(|e| e.to_string())?;
        f.write_all(&digest).map_err(|e| e.to_string())?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = publish_cache_file(&tmp, dst) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("resolve cache publish: {e}"));
    }
    Ok(())
}

// ------------------------------------------------------------ 입력 (parse_law_xml 의 dict 에서 쓰는 칸만)

/// 법령 dict 의 정수. 파이썬 int 는 크기 제한이 없으므로 i64 를 넘으면 10진 문자열을 함께 든다.
/// 판정에는 `v`(넘으면 i64::MAX 로 포화)를 쓰고, 출력과 같음 비교에는 원래 값을 쓴다.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PInt {
    pub v: i64,
    pub big: Option<Box<str>>,
}

impl PInt {
    pub fn small(v: i64) -> PInt {
        PInt { v, big: None }
    }
    fn write(&self, out: &mut String) {
        match &self.big {
            Some(s) => out.push_str(s),
            None => out.push_str(&self.v.to_string()),
        }
    }
}

impl<'de> Deserialize<'de> for PInt {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // 숫자 토큰을 그대로 받는다(i64 를 넘는 값도 자릿수 그대로). i64 밖 값은 양수·음수 모두 포화해 들고,
        // 10진 정수가 아닌 표기(`1.0`, `1e3`)는 값과 자리를 붙여 오류로 낸다 (#762).
        let raw: &serde_json::value::RawValue = Deserialize::deserialize(d)?;
        let s = raw.get();
        let (neg, body) = match s.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, s),
        };
        if body.is_empty() || !body.bytes().all(|b| b.is_ascii_digit()) {
            return Err(D::Error::custom(format!("정수가 아닌 번호: {}", s)));
        }
        if let Ok(v) = s.parse::<i64>() {
            return Ok(PInt::small(v));
        }
        // i64 밖 값은 10진 문자열 그대로 든다. 판정에는 포화한 값을 쓴다.
        let v = if neg { i64::MIN } else { i64::MAX };
        Ok(PInt {
            v,
            big: Some(s.into()),
        })
    }
}

#[derive(Deserialize)]
pub struct Sub {
    #[serde(default)]
    pub text: String,
    /// `klaw-xml parse` 는 목마다 삭제 표지를 낸다. 삭제된 목 본문은 인용 스캔 대상이 아니다 (#633, #762).
    #[serde(default)]
    pub deleted: bool,
}

#[derive(Deserialize)]
pub struct Item {
    pub no: PInt,
    pub text: String,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub subs: Vec<Sub>,
}

#[derive(Deserialize)]
pub struct Para {
    pub no: PInt,
    pub text: String,
    #[serde(default)]
    pub deleted: bool,
    pub items: Vec<Item>,
}

#[derive(Deserialize)]
pub struct Art {
    pub code: PInt,
    pub text: String,
    #[serde(default)]
    pub deleted: bool,
    /// 시행 전(`future`) 조. 현행 참조 추출 대상이 아니다 (#840).
    #[serde(default)]
    pub future: bool,
    pub paras: Vec<Para>,
    #[serde(default)]
    pub own_name: Option<String>,
}

/// 법령 `expired` 행: `[art, para, item, [y, m, d], passed]` (#840).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ExpRow {
    pub art: i64,
    pub para: i64,
    pub item: i64,
    pub passed: bool,
}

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

fn parse_expired_value(v: &serde_json::Value) -> Result<Vec<ExpRow>, String> {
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
    let v = serde_json::Value::deserialize(d)?;
    parse_expired_value(&v).map_err(D::Error::custom)
}

#[derive(Deserialize)]
pub struct Law {
    pub id: String,
    pub name: String,
    /// 정체성 칸은 `klaw.law_identity.v1` 규약대로 null·누락·빈값을 같게 접는다 (#85).
    #[serde(default, deserialize_with = "de_null_string")]
    pub kind: String,
    #[serde(default, deserialize_with = "de_null_string")]
    pub doc: String,
    #[serde(default, deserialize_with = "de_null_bool")]
    pub old_version: bool,
    /// 판본 칸(`effective` 시행일·`doc_date` 문서일·`mst` 법령일련번호·`prom_date` 공포일·발령일).
    /// `record_id`에서 같은 `id`의 다중 판본을 가른다 (#2).
    #[serde(default, deserialize_with = "de_edition")]
    pub effective: String,
    #[serde(default, deserialize_with = "de_edition")]
    pub doc_date: String,
    #[serde(default, deserialize_with = "de_edition")]
    pub mst: String,
    #[serde(default, deserialize_with = "de_edition")]
    pub prom_date: String,
    #[serde(default)]
    pub own_name: Option<String>,
    #[serde(default)]
    pub org: String,
    #[serde(default, deserialize_with = "de_null_bool")]
    pub context: bool,
    #[serde(default)]
    pub annex_known: bool,
    #[serde(default)]
    pub alias_text: String,
    /// 효력 기한이 지난 단위 행 (#840).
    #[serde(default, deserialize_with = "de_expired")]
    pub expired: Vec<ExpRow>,
    pub articles: Vec<Art>,
}

/// 크레이트 중립 법령 정체성 스키마 식별자 (`#2`, klaw-num과 동일 규약).
pub const LAW_IDENTITY_SCHEMA_V1: &str = "klaw.law_identity.v1";
const LAW_RECORD_TYPE: &str = "Law";

/// `klaw.law_identity.v1` 정규 페이로드. 키를 ASCII 사전순으로 고정한 정적 구조체라
/// `preserve_order` 활성 여부와 무관하게 klaw-num·타 크레이트와 바이트 단위로 같다.
/// 판본 칸(`doc_date`·`effective`·`mst`·`prom_date`)은 누락·null·`""`를 `""`로, 정수는 십진
/// 문자열로 접고, 문자열 칸은 전부 NFC 정규화한다(#83 규약).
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

fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// 정체성 문자열 칸(`kind`·`doc`). null·누락은 빈 문자열로 접고(klaw-num·klaw-check와
/// 동일 규약, #85), 문자열이 아닌 다른 형은 손상 입력이라 오류로 낸다.
fn de_null_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    match v {
        serde_json::Value::Null => Ok(String::new()),
        serde_json::Value::String(s) => Ok(s),
        other => Err(D::Error::custom(format!(
            "정체성 칸이 문자열이 아니다: {other}"
        ))),
    }
}

/// 정체성 참거짓 칸(`old_version`·`context`). null·누락은 거짓으로 접고(#85),
/// 문자열 `"false"`·숫자 등 다른 형은 판정이 뒤집히지 않게 오류로 낸다.
fn de_null_bool<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    match v {
        serde_json::Value::Null => Ok(false),
        serde_json::Value::Bool(b) => Ok(b),
        other => Err(D::Error::custom(format!(
            "정체성 칸이 참거짓이 아니다: {other}"
        ))),
    }
}

/// 판본 칸(`effective`·`doc_date`·`mst`·`prom_date`). 누락·null은 빈 문자열, 문자열은 그대로,
/// 정수는 십진 문자열로 접는다. 그 밖의 형은 손상 입력이라 읽기 오류로 낸다(#83 규약).
fn de_edition<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    match v {
        serde_json::Value::Null => Ok(String::new()),
        serde_json::Value::String(s) => Ok(s),
        serde_json::Value::Number(n) => match n.as_i64() {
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

impl Law {
    /// klaw-spec 정규 타입 `RecordId` 해시 참조 (#2, klaw-num #83과 동일 규약).
    ///
    /// 정체성 칸(id·name·kind·doc·old_version·context)과 판본 칸(effective·doc_date·mst·prom_date)을
    /// NFC 정규화해 정규 JSON 해시한다. 같은 법령이 타 크레이트에서 같은 참조를 갖고,
    /// 다중 판본·연혁본·보조 문서·문맥 사본은 갈린다(INV-04·INV-06).
    /// `prom_date` 는 행정규칙처럼 `mst`·`doc_date`·`effective` 가 비어도 같은 행정규칙ID 의
    /// 두 판본을 가르는 `klaw-xml` 공포일·발령일이다 (#2 BLK-1).
    pub fn record_id(&self) -> klaw_spec::RecordId {
        let payload = CanonicalLawIdentityPayload {
            context: self.context,
            doc: nfc(&self.doc),
            doc_date: nfc(&self.doc_date),
            effective: nfc(&self.effective),
            id: nfc(&self.id),
            kind: nfc(&self.kind),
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

    /// 이 조·항·호가 효력 기한이 지났는가 (`expired` 행이 모두 덮고 지났을 때) (#840).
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

    pub fn art_live(&self, a: &Art) -> bool {
        !a.deleted && !a.future && !self.expired_at(a.code.v, 0, 0)
    }
}

/// 문맥(1차 읽기)에 필요한 칸만.
#[derive(Clone, Deserialize)]
pub struct ArtHead {
    pub code: PInt,
    #[serde(default)]
    pub deleted: bool,
    /// 시행 전(`future`) 조 (#840).
    #[serde(default)]
    pub future: bool,
}

#[derive(Clone, Deserialize)]
pub struct LawHead {
    pub id: String,
    #[serde(default, deserialize_with = "de_null_string")]
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub org: String,
    #[serde(default, deserialize_with = "de_null_bool")]
    pub context: bool,
    /// 효력 기한이 지난 단위 행 (#840). 조 전체가 지난 경우 `live_labels` 에서 뺀다.
    #[serde(default, deserialize_with = "de_expired")]
    pub expired: Vec<ExpRow>,
    pub articles: Vec<ArtHead>,
}

impl LawHead {
    fn expired_article(&self, code: i64) -> bool {
        let mut covered = false;
        for r in &self.expired {
            if r.art == code && r.para == 0 && r.item == 0 {
                if !r.passed {
                    return false;
                }
                covered = true;
            }
        }
        covered
    }

    pub fn to_cached(&self) -> CachedLawHead {
        CachedLawHead {
            id: self.id.clone(),
            kind: self.kind.clone(),
            name: self.name.clone(),
            org: self.org.clone(),
            context: self.context,
            expired: self
                .expired
                .iter()
                .map(|r| CachedExpRow {
                    art: r.art,
                    para: r.para,
                    item: r.item,
                    passed: r.passed,
                })
                .collect(),
            articles: self
                .articles
                .iter()
                .map(|a| CachedArtHead {
                    v: a.code.v,
                    big: a.code.big.as_deref().map(str::to_string),
                    deleted: a.deleted,
                    future: a.future,
                })
                .collect(),
        }
    }
}

impl CachedLawHead {
    pub fn into_head(self) -> LawHead {
        LawHead {
            id: self.id,
            kind: self.kind,
            name: self.name,
            org: self.org,
            context: self.context,
            expired: self
                .expired
                .into_iter()
                .map(|r| ExpRow {
                    art: r.art,
                    para: r.para,
                    item: r.item,
                    passed: r.passed,
                })
                .collect(),
            articles: self
                .articles
                .into_iter()
                .map(|a| ArtHead {
                    code: PInt {
                        v: a.v,
                        big: a.big.map(String::into_boxed_str),
                    },
                    deleted: a.deleted,
                    future: a.future,
                })
                .collect(),
        }
    }
}

/// 오타 나면 기본값으로 침묵 접히는 법령 정체성·판본 칸 (#21).
/// `contex: true` 처럼 한 글자 틀리면 모르는 칸으로 버려져 문맥 전용 법령이
/// 풀 대상이 되고, `old_version`·`kind`·판본 칸도 같은 방식으로 뒤집힌다.
/// 생산자가 내는 칸이 20여 개라 `deny_unknown_fields` 는 못 쓰므로,
/// 알려진 칸이 아니면서 이 칸들과 근접한 이름만 오타로 보고 거부한다.
const LAW_IDENTITY_KEYS: &[&str] = &[
    "context",
    "old_version",
    "kind",
    "doc",
    "org",
    "own_name",
    "annex_known",
    "alias_text",
    "effective",
    "doc_date",
    "mst",
    "prom_date",
    "expired",
];

/// 생산자(`klaw-xml parse`)가 내는 그 밖의 알려진 법령 칸. 오타 판정에서 제외한다.
/// `expiry` 는 `expired` 와 거리 2라 이 목록이 없으면 정상 입력이 거부된다.
const LAW_KNOWN_EXTRA_KEYS: &[&str] = &[
    "id",
    "name",
    "articles",
    "annexes",
    "annex_unsure",
    "addendum",
    "addendum_date",
    "base_date",
    "add_signals",
    "eff_clause",
    "expiry",
    "reg_date",
    "file",
    "sha256",
    "amendment",
    "level",
    "structure",
    "ratified",
    "doc_stats",
    "case_atom",
];

/// 두 이름의 Damerau–Levenshtein(인접 전위 포함) 거리.
fn key_edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let (la, lb) = (a.len(), b.len());
    let mut d = vec![vec![0usize; lb + 1]; la + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=lb {
        d[0][j] = j;
    }
    for i in 1..=la {
        for j in 1..=lb {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1)
                .min(d[i][j - 1] + 1)
                .min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[la][lb]
}

fn skip_json_ws(b: &[u8], i: &mut usize) {
    while matches!(b.get(*i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        *i += 1;
    }
}

/// JSON 문자열 하나를 읽어 디코드한 값을 돌려준다. 모양이 깨지면 `None`.
fn scan_json_string(b: &[u8], i: &mut usize) -> Option<String> {
    if b.get(*i) != Some(&b'"') {
        return None;
    }
    *i += 1;
    let mut out = String::new();
    loop {
        let c = *b.get(*i)?;
        *i += 1;
        match c {
            b'"' => return Some(out),
            b'\\' => {
                let e = *b.get(*i)?;
                *i += 1;
                match e {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{8}'),
                    b'f' => out.push('\u{c}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let hex = |b: &[u8], i: &mut usize| -> Option<u32> {
                            let s = std::str::from_utf8(b.get(*i..*i + 4)?).ok()?;
                            *i += 4;
                            u32::from_str_radix(s, 16).ok()
                        };
                        let hi = hex(b, i)?;
                        if (0xD800..0xDC00).contains(&hi) {
                            if b.get(*i) == Some(&b'\\') && b.get(*i + 1) == Some(&b'u') {
                                *i += 2;
                                let lo = hex(b, i)?;
                                let cp =
                                    0x10000 + ((hi - 0xD800) << 10) + lo.checked_sub(0xDC00)?;
                                out.push(char::from_u32(cp)?);
                            } else {
                                return None;
                            }
                        } else {
                            out.push(char::from_u32(hi)?);
                        }
                    }
                    _ => return None,
                }
            }
            _ => {
                // UTF-8 한 글자를 통째로 옮긴다.
                let start = *i - 1;
                let mut end = *i;
                while end < b.len() && (b[end] & 0xC0) == 0x80 {
                    end += 1;
                }
                out.push_str(std::str::from_utf8(&b[start..end]).ok()?);
                *i = end;
            }
        }
    }
}

/// JSON 값 하나를 건너뛴다. 모양이 깨지면 `false`.
/// 깊은 중첩에서도 스택이 넘치지 않게 명시적 스택으로 반복한다 (#21 blk-1).
/// 깊이 상한에서 조기 반환하면 그 뒤의 오타 키를 놓치므로 상한을 두지 않는다.
fn skip_json_value(b: &[u8], i: &mut usize) -> bool {
    skip_json_ws(b, i);
    match b.get(*i) {
        Some(b'"') => scan_json_string(b, i).is_some(),
        Some(b'{' | b'[') => {
            let mut stack: Vec<u8> = Vec::new();
            loop {
                skip_json_ws(b, i);
                match b.get(*i) {
                    Some(b'"') => {
                        if scan_json_string(b, i).is_none() {
                            return false;
                        }
                    }
                    Some(c @ (b'{' | b'[')) => {
                        stack.push(*c);
                        *i += 1;
                    }
                    Some(c @ (b'}' | b']')) => {
                        let want = if *c == b'}' { b'{' } else { b'[' };
                        if stack.pop() != Some(want) {
                            return false;
                        }
                        *i += 1;
                        if stack.is_empty() {
                            return true;
                        }
                    }
                    Some(b',' | b':') => *i += 1,
                    Some(_) => {
                        // 숫자·true·false·null: 구분자까지 읽는다.
                        let start = *i;
                        while matches!(b.get(*i), Some(c) if !matches!(c, b',' | b'}' | b']' | b':' | b' ' | b'\t' | b'\n' | b'\r'))
                        {
                            *i += 1;
                        }
                        if *i == start {
                            return false;
                        }
                    }
                    None => return false,
                }
            }
        }
        Some(_) => {
            let start = *i;
            while matches!(b.get(*i), Some(c) if !matches!(c, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r'))
            {
                *i += 1;
            }
            *i > start
        }
        None => false,
    }
}

/// 법령 JSON 최상위 칸 이름 중 정체성·판본 칸의 오타로 보이는 것을 거부한다 (#21).
/// 알려진 칸과, 어떤 정체성 칸과도 근접하지 않은 새 칸(생산자 확장)은 통과시킨다.
/// JSON 모양이 깨진 입력은 여기서 판단하지 않고 serde 오류에 맡긴다.
pub fn check_law_identity_key_typos(raw: &str) -> Result<(), String> {
    let b = raw.as_bytes();
    let mut i = 0usize;
    skip_json_ws(b, &mut i);
    if b.get(i) != Some(&b'{') {
        return Ok(());
    }
    i += 1;
    skip_json_ws(b, &mut i);
    if b.get(i) == Some(&b'}') {
        return Ok(());
    }
    loop {
        skip_json_ws(b, &mut i);
        let Some(key) = scan_json_string(b, &mut i) else {
            return Ok(());
        };
        if !LAW_IDENTITY_KEYS.contains(&key.as_str())
            && !LAW_KNOWN_EXTRA_KEYS.contains(&key.as_str())
        {
            let mut best: Option<(usize, &str)> = None;
            let key_len = key.chars().count();
            for known in LAW_IDENTITY_KEYS {
                let limit = if known.len() <= 4 { 1 } else { 2 };
                // 길이 차가 한계를 넘으면 거리도 한계를 넘으므로 행렬을 만들지 않는다.
                if key_len.abs_diff(known.len()) > limit {
                    continue;
                }
                let dist = if key.eq_ignore_ascii_case(known) {
                    1
                } else {
                    key_edit_distance(&key, known)
                };
                if dist <= limit && best.is_none_or(|(bd, _)| dist < bd) {
                    best = Some((dist, known));
                }
            }
            if let Some((_, known)) = best {
                return Err(format!(
                    "법령 칸 이름 오타로 보입니다: '{key}' (혹시 '{known}'?) — 모르는 칸은 버려져 기본값으로 접히므로 거부합니다"
                ));
            }
        }
        skip_json_ws(b, &mut i);
        if b.get(i) != Some(&b':') {
            return Ok(());
        }
        i += 1;
        if !skip_json_value(b, &mut i) {
            return Ok(());
        }
        skip_json_ws(b, &mut i);
        match b.get(i) {
            Some(b',') => i += 1,
            _ => return Ok(()),
        }
    }
}

/// klaw-xml parse 의 한 줄 `{"file", "law", "err"}`.
#[derive(Deserialize)]
pub struct Wrapped<L> {
    pub law: Option<L>,
    #[serde(default)]
    pub err: Option<String>,
}

// ------------------------------------------------------------ 문맥 (모든 법령이 함께 읽는다)

/// `resolve` 의 `(byname_id, live_labels, dup_names, fold_index(byname_id))`.
/// `add` 로 모두 넣은 뒤 `finish` 를 불러야 `fold_id` 가 찬다. `finish` 뒤의 `add` 는 막는다 (#762).
#[derive(Default)]
pub struct Ctx {
    /// norm(이름) → id. 비문맥(`!context`) 문서가 있으면 문맥(`context`) 문서가 덮어쓰지 못한다 (#496).
    /// `finish` 에서 `raw_entries` 로부터 다시 만든다: 같은 id 의 본본이 승격되면 옛 이름이 남지 않는다 (#762).
    pub byname_id: HashMap<String, String>,
    /// id → 삭제되지 않은 조의 코드 (오름차순, 중복 없음). i64 를 넘는 코드는 범위 확장에 뽑힐 수 없으므로 뺀다.
    pub live_labels: HashMap<String, Vec<i64>>,
    pub dup_names: HashSet<String>,
    /// `fold_index(byname_id)`: name_key → id. 서로 다른 id 가 같은 키를 쓰면 넣지 않는다 (#179)
    pub fold_id: HashMap<String, String>,
    /// 이름이 같은 문서가 여럿이고 기관/지자체(org)가 있는 경우 (#239)
    pub byname_orgs: HashMap<String, Vec<(String, String)>>,
    /// 같은 id 가 서로 다른 법종(kind)으로 두 번 이상 온 id (#631, #762). 그 id 의 살아 있는 조 범위는
    /// 하나로 정해지지 않으므로 `shared_labels` 의 공통 조만 범위 전개에 쓴다.
    pub ambiguous_ids: HashSet<String>,
    /// `ambiguous_ids` 의 id 마다 모든 법종에 공통인 조 코드 (#762). 어느 쪽 법령으로 읽어도 맞는 조만 낸다.
    pub shared_labels: HashMap<String, Vec<i64>>,
    byname_all: HashMap<String, Vec<(String, String)>>,
    /// 같은 이름에 서로 다른 id 가 둘 이상인 이름 (#21). 기관으로 유일하게
    /// 갈리지 않으면 `lookup_law_for` 가 마지막 등록을 침묵으로 고르지 않는다.
    /// 이름 존재 판정(`has_bare_name`)은 그대로 둬 인용이 외부로 새지 않는다.
    ambiguous_names: HashSet<String>,
    raw_entries: Vec<(String, String, String, bool)>,
    non_ctx_names: HashSet<String>,
    non_ctx_ids: HashSet<String>,
    id_kind: HashMap<String, String>,
    /// (id, kind) 별 살아 있는 조 코드 (오름차순). `shared_labels` 를 만들 때만 쓴다.
    kind_labels: HashMap<(String, String), Vec<i64>>,
    kind_full: HashSet<(String, String)>,
    /// id → 대표 `LawHead` 메타 `(kind, norm_name, org, is_non_ctx)` (비문맥 본본 우선, `#39` 역인용 지문용).
    head_meta: HashMap<String, (String, String, String, bool)>,
    finished: bool,
}

impl Ctx {
    pub fn add(&mut self, l: &LawHead) {
        let codes: Vec<i64> = l
            .articles
            .iter()
            .filter(|a| {
                !a.deleted && !a.future && !l.expired_article(a.code.v) && a.code.big.is_none()
            })
            .map(|a| a.code.v)
            .collect();
        self.add_parts(&l.id, &l.kind, &l.name, &l.org, l.context, codes);
    }

    fn add_parts(
        &mut self,
        id: &str,
        kind: &str,
        name: &str,
        org: &str,
        context: bool,
        mut codes: Vec<i64>,
    ) {
        assert!(!self.finished, "Ctx::add 는 Ctx::finish 뒤에 부를 수 없습니다: finish 뒤의 add 는 fold_id·중복 이름을 낡게 둔다 (#762)");
        let n = norm(name);
        if !n.is_empty() {
            if !context {
                self.non_ctx_names.insert(n.clone());
                self.byname_id.insert(n.clone(), id.to_string());
            } else if !self.non_ctx_names.contains(&n) {
                self.byname_id.insert(n.clone(), id.to_string());
            }
        }
        self.raw_entries
            .push((n.clone(), id.to_string(), org.to_string(), context));
        // 같은 id 가 다른 kind 로 오면 살아 있는 조 범위가 둘로 갈린다: 모든 kind 에 공통인 조만 범위 전개에 쓴다 (#762).
        let k = kind.trim().to_string();
        let replace_head_meta = match self.head_meta.get(id) {
            None => true,
            Some((_, _, _, prev_non_ctx)) => !*prev_non_ctx && !context,
        };
        if replace_head_meta {
            self.head_meta
                .insert(id.to_string(), (k.clone(), n, org.to_string(), !context));
        }
        match self.id_kind.get(id) {
            Some(prev) => {
                if *prev != k {
                    self.ambiguous_ids.insert(id.to_string());
                }
            }
            None => {
                self.id_kind.insert(id.to_string(), k.clone());
            }
        }
        {
            let key = (id.to_string(), k);
            let mut kc = codes.clone();
            kc.sort_unstable();
            kc.dedup();
            if !context {
                if self.kind_full.insert(key.clone()) {
                    self.kind_labels.insert(key, kc);
                } else if let Some(existing) = self.kind_labels.get_mut(&key) {
                    existing.extend(kc);
                    existing.sort_unstable();
                    existing.dedup();
                }
            } else if !self.kind_full.contains(&key) {
                if let Some(existing) = self.kind_labels.get_mut(&key) {
                    existing.extend(kc);
                    existing.sort_unstable();
                    existing.dedup();
                } else {
                    self.kind_labels.insert(key, kc);
                }
            }
        }
        codes.sort_unstable();
        codes.dedup();
        codes.shrink_to_fit();
        if !context {
            if self.non_ctx_ids.insert(id.to_string()) {
                // 문맥 사본이 먼저 들어온 뒤 비문맥 본본이 오면 live_labels 를 본본으로 교체한다 (#634).
                self.live_labels.insert(id.to_string(), codes);
            } else if let Some(existing) = self.live_labels.get_mut(id) {
                existing.extend(codes);
                existing.sort_unstable();
                existing.dedup();
                existing.shrink_to_fit();
            }
        } else if !self.non_ctx_ids.contains(id) {
            if let Some(existing) = self.live_labels.get_mut(id) {
                existing.extend(codes);
                existing.sort_unstable();
                existing.dedup();
                existing.shrink_to_fit();
            } else {
                self.live_labels.insert(id.to_string(), codes);
            }
        }
    }

    /// `fold_index(byname_id)`. 파이썬은 키마다 id 목록을 모아 `len(set(v)) == 1` 일 때만 남긴다.
    /// 남는 키의 id 는 하나뿐이므로 byname_id 를 도는 순서와 상관없다.
    /// 여기서 byname_id 도 `raw_entries` 로부터 다시 만든다: 승격된 본본이 이름을 바꿨으면
    /// 문맥 사본의 옛 이름이 남지 않고, 빈 이름은 이름 문맥에 들어가지 않는다 (#762).
    pub fn finish(&mut self) {
        self.finished = true;
        let mut non_ctx_name_orgs: HashSet<(String, String)> = HashSet::new();
        let mut non_ctx_names: HashSet<String> = HashSet::new();
        for (n, _, org, is_ctx) in &self.raw_entries {
            if !*is_ctx {
                non_ctx_names.insert(n.clone());
                non_ctx_name_orgs.insert((n.clone(), org.clone()));
            }
        }
        self.byname_id.clear();
        for (n, id, _, is_ctx) in &self.raw_entries {
            if n.is_empty() {
                continue;
            }
            // 같은 id 또는 같은 (이름, 기관) 의 비문맥 본본이 있으면 문맥 사본은 그림자다 (#496, #634).
            if *is_ctx && (self.non_ctx_ids.contains(id) || non_ctx_names.contains(n)) {
                continue;
            }
            self.byname_id.insert(n.clone(), id.clone());
        }
        self.byname_all.clear();
        self.dup_names.clear();
        let mut seen: HashMap<String, u32> = HashMap::new();
        for (n, id, org, is_ctx) in &self.raw_entries {
            if n.is_empty() {
                continue;
            }
            // 동일 (법령명, 기관) 또는 동일 id 에 비문맥 본본이 이미 있으면 문맥 사본은 그림자이므로 제외한다 (#496, #634).
            if *is_ctx
                && (self.non_ctx_ids.contains(id)
                    || non_ctx_name_orgs.contains(&(n.clone(), org.clone())))
            {
                continue;
            }
            let c = seen.entry(n.clone()).or_insert(0);
            *c += 1;
            if *c > 1 {
                self.dup_names.insert(n.clone());
            }
            self.byname_all
                .entry(n.clone())
                .or_default()
                .push((id.clone(), org.clone()));
        }
        self.byname_orgs = self
            .byname_all
            .iter()
            .filter(|(_, v)| v.len() > 1 && v.iter().any(|(_, o)| !o.is_empty()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        // 기관이 둘 다 비어 `byname_orgs` 에 들지 않는 동명도 모호하다 (#21).
        // 같은 id 의 중복 기록은 서로 다른 id 가 아니므로 모호로 세지 않는다.
        self.ambiguous_names = self
            .byname_all
            .iter()
            .filter(|(_, v)| {
                let mut ids = v.iter().map(|(id, _)| id);
                match ids.next() {
                    Some(first) => ids.any(|id| id != first),
                    None => false,
                }
            })
            .map(|(k, _)| k.clone())
            .collect();
        let mut g: HashMap<String, Option<&String>> = HashMap::new();
        for (n, i) in &self.byname_id {
            g.entry(name_key(n))
                .and_modify(|v| {
                    if v.map_or(false, |x| x != i) {
                        *v = None;
                    }
                })
                .or_insert(Some(i));
        }
        self.fold_id = g
            .into_iter()
            .filter_map(|(k, v)| v.map(|i| (k, i.clone())))
            .collect();
        for n in self.byname_orgs.keys() {
            self.fold_id.remove(&name_key(n));
        }
        // 가운뎃점 변형 질의가 모호한 동명을 우회해 마지막 등록으로 가지 않게 한다 (#21).
        for n in &self.ambiguous_names {
            self.fold_id.remove(&name_key(n));
        }
        // 같은 id 의 법종이 여럿이면 그 id 의 조 범위는 하나로 정해지지 않는다: 모든 법종에 공통인 조만 남긴다 (#762).
        self.shared_labels.clear();
        for id in &self.ambiguous_ids {
            let mut sets = self
                .kind_labels
                .iter()
                .filter(|((i, _), _)| i == id)
                .map(|(_, v)| v);
            let Some(first) = sets.next() else { continue };
            let mut shared = first.clone();
            for s in sets {
                shared.retain(|c| s.binary_search(c).is_ok());
            }
            shared.sort_unstable();
            shared.dedup();
            self.shared_labels.insert(id.clone(), shared);
        }
    }

    /// 정확한 이름이 먼저, 없으면 가운뎃점을 맞춘 키. 빈 이름은 None.
    /// 서로 다른 id 의 동명(`ambiguous_names`)은 기관이 한 id 로 갈릴 때만 해소된다.
    pub fn lookup_law(&self, name: &str) -> Option<&String> {
        self.lookup_law_for(name, "")
    }

    pub fn lookup_law_for(&self, name: &str, src_org: &str) -> Option<&String> {
        if name.is_empty() {
            return None;
        }
        if self.ambiguous_names.contains(name) {
            // 서로 다른 id 의 동명: 기관이 정확히 한 id 로만 갈릴 때만 해소한다.
            // 기관이 비었거나 맞지 않거나 같은 기관에 여럿이면 해소 불가(None)이며,
            // `byname_id` 의 마지막 등록을 침묵으로 고르지 않는다 (#21).
            let mut found: Option<&String> = None;
            for (i, o) in self.byname_all.get(name).into_iter().flatten() {
                if !src_org.is_empty() && o == src_org {
                    match found {
                        Some(prev) if prev != i => return None,
                        _ => found = Some(i),
                    }
                }
            }
            return found;
        }
        self.byname_id
            .get(name)
            .or_else(|| self.fold_id.get(&name_key(name)))
    }

    pub fn has_bare_name(&self, cand: &str) -> bool {
        self.byname_id.contains_key(cand) || self.fold_id.contains_key(&name_key(cand))
    }

    /// 가운뎃점 접힌 키(`fold_id`)에만 있는 이름인지. `bare_law_names_before` 의 조각 해소가
    /// `lookup_law_for` 와 따로 이 질의를 던지므로(#861) 증인에도 따로 기록한다.
    pub fn has_fold_name(&self, cand: &str) -> bool {
        self.fold_id.contains_key(&name_key(cand))
    }

    pub fn is_dup_name(&self, cand: &str) -> bool {
        self.dup_names.contains(cand)
    }

    pub fn range_labels(&self, dst_id: &str, lo: i64, hi: i64) -> Vec<i64> {
        if lo > hi {
            return Vec::new();
        }
        // 같은 id 가 서로 다른 법종(kind)으로 오면 그 id 의 조 범위는 하나로 정해지지 않는다.
        // 모든 법종에 공통인 조만 범위 중간 조로 낸다 (#762). 증인(`ResolveWitness`)도
        // 이 함수를 거쳐 기록·검증되므로 캐시 유효성 판정과 어긋나지 않는다.
        let labels = if self.ambiguous_ids.contains(dst_id) {
            self.shared_labels.get(dst_id)
        } else {
            self.live_labels.get(dst_id)
        };
        match labels {
            Some(labels) => labels
                .iter()
                .copied()
                .filter(|&c| lo <= c && c <= hi)
                .collect(),
            None => Vec::new(),
        }
    }

    /// 피인용 대상 `dst_id` 의 `LawHead` 구조 상태(존재 여부, kind/name/org/non_ctx, 동종 충돌 여부, 살아 있는 조 목록)를 해시에 반영한다 (`#39`).
    pub fn target_head_digest_into(&self, dst_id: &str, h: &mut sha2::Sha256) {
        use sha2::Digest as _;
        h.update((dst_id.len() as u64).to_le_bytes());
        h.update(dst_id.as_bytes());
        if let Some((kind, nm, org, non_ctx)) = self.head_meta.get(dst_id) {
            h.update([1u8, u8::from(*non_ctx)]);
            for s in [kind.as_str(), nm.as_str(), org.as_str()] {
                h.update((s.len() as u64).to_le_bytes());
                h.update(s.as_bytes());
            }
        } else {
            h.update([0u8]);
        }
        let is_ambig = self.ambiguous_ids.contains(dst_id);
        h.update([u8::from(is_ambig)]);
        let labels = if is_ambig {
            self.shared_labels.get(dst_id)
        } else {
            self.live_labels.get(dst_id)
        };
        match labels {
            Some(codes) => {
                h.update([1u8]);
                h.update((codes.len() as u64).to_le_bytes());
                for &c in codes {
                    h.update(c.to_le_bytes());
                }
            }
            None => h.update([0u8]),
        }
    }
}

/// `resolve_one` 이 전역 `Ctx` 에 던지는 5종 비국소 질의 추상화 (`#388` Part 3 비국소 계약 3, #861 fold 질의 추가).
pub trait CtxAccess {
    fn has_bare_name(&self, cand: &str) -> bool;
    fn has_fold_name(&self, cand: &str) -> bool;
    fn is_dup_name(&self, cand: &str) -> bool;
    fn lookup_law_for(&self, name: &str, src_org: &str) -> Option<String>;
    fn range_labels(&self, dst_id: &str, lo: i64, hi: i64) -> Vec<i64>;
}

impl CtxAccess for Ctx {
    fn has_bare_name(&self, cand: &str) -> bool {
        Ctx::has_bare_name(self, cand)
    }
    fn has_fold_name(&self, cand: &str) -> bool {
        Ctx::has_fold_name(self, cand)
    }
    fn is_dup_name(&self, cand: &str) -> bool {
        Ctx::is_dup_name(self, cand)
    }
    fn lookup_law_for(&self, name: &str, src_org: &str) -> Option<String> {
        Ctx::lookup_law_for(self, name, src_org).cloned()
    }
    fn range_labels(&self, dst_id: &str, lo: i64, hi: i64) -> Vec<i64> {
        Ctx::range_labels(self, dst_id, lo, hi)
    }
}

/// 법령 1건의 인용 해석 과정에서 실제 조회된 모든 비국소 `Ctx` 질의·응답 증인 (`#388` Part 3).
/// 새 코퍼스 `Ctx` 에 대해 `is_valid(&ctx)` 가 참이면 `resolve_one` 의 모든 분기 결과가 100% 동일함(0-FN, 0-Diff)이 보장된다.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResolveWitness {
    pub bare_probes: Vec<(String, bool)>,
    /// #861 가운뎃점 조각 해소의 fold 질의. 옛 캐시 증인에는 없어 기본값으로 읽는다.
    #[serde(default)]
    pub fold_probes: Vec<(String, bool)>,
    pub dup_probes: Vec<(String, bool)>,
    pub lookups: Vec<(String, String, Option<String>)>,
    pub ranges: Vec<(String, i64, i64, Vec<i64>)>,
}

impl ResolveWitness {
    pub fn is_valid(&self, ctx: &Ctx) -> bool {
        self.bare_probes
            .iter()
            .all(|(cand, exp)| ctx.has_bare_name(cand) == *exp)
            && self
                .fold_probes
                .iter()
                .all(|(cand, exp)| ctx.has_fold_name(cand) == *exp)
            && self
                .dup_probes
                .iter()
                .all(|(cand, exp)| ctx.is_dup_name(cand) == *exp)
            && self
                .lookups
                .iter()
                .all(|(nm, org, exp)| ctx.lookup_law_for(nm, org) == exp.as_ref())
            && self
                .ranges
                .iter()
                .all(|(dst, lo, hi, exp)| &ctx.range_labels(dst, *lo, *hi) == exp)
    }

    /// 현재 `Ctx` 상에서 이 법령이 조회·인용한 모든 대상 `LawHead` 구조 지문을 계산한다 (`#39`: 역인용 dirty 클로저).
    /// 피인용 법령의 조문이 삭제·신설·만료되면 `live_labels`/`shared_labels` 가 달라져 지문이 즉시 변동되고,
    /// 이 법령과 무관한 비인용 법령이 수정되면 지문이 유지되어 재해석 0회를 보장한다.
    pub fn cited_targets_head_hash(&self, ctx: &Ctx) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(b"klaw-resolve-cited-targets-head-v1\0");

        h.update((self.bare_probes.len() as u64).to_le_bytes());
        for (cand, _) in &self.bare_probes {
            h.update((cand.len() as u64).to_le_bytes());
            h.update(cand.as_bytes());
            h.update([u8::from(ctx.has_bare_name(cand))]);
        }

        h.update((self.fold_probes.len() as u64).to_le_bytes());
        for (cand, _) in &self.fold_probes {
            h.update((cand.len() as u64).to_le_bytes());
            h.update(cand.as_bytes());
            h.update([u8::from(ctx.has_fold_name(cand))]);
        }

        h.update((self.dup_probes.len() as u64).to_le_bytes());
        for (cand, _) in &self.dup_probes {
            h.update((cand.len() as u64).to_le_bytes());
            h.update(cand.as_bytes());
            h.update([u8::from(ctx.is_dup_name(cand))]);
        }

        let mut target_ids: BTreeSet<&str> = BTreeSet::new();

        h.update((self.lookups.len() as u64).to_le_bytes());
        for (nm, org, exp) in &self.lookups {
            h.update((nm.len() as u64).to_le_bytes());
            h.update(nm.as_bytes());
            h.update((org.len() as u64).to_le_bytes());
            h.update(org.as_bytes());
            if let Some(id) = exp.as_deref() {
                target_ids.insert(id);
            }
            match ctx.lookup_law_for(nm, org) {
                Some(cur_id) => {
                    h.update([1u8]);
                    h.update((cur_id.len() as u64).to_le_bytes());
                    h.update(cur_id.as_bytes());
                    target_ids.insert(cur_id.as_str());
                }
                None => h.update([0u8]),
            }
        }

        h.update((self.ranges.len() as u64).to_le_bytes());
        for (dst, lo, hi, _) in &self.ranges {
            target_ids.insert(dst.as_str());
            h.update((dst.len() as u64).to_le_bytes());
            h.update(dst.as_bytes());
            h.update(lo.to_le_bytes());
            h.update(hi.to_le_bytes());
            let mids = ctx.range_labels(dst, *lo, *hi);
            h.update((mids.len() as u64).to_le_bytes());
            for m in mids {
                h.update(m.to_le_bytes());
            }
        }

        h.update((target_ids.len() as u64).to_le_bytes());
        for dst_id in target_ids {
            ctx.target_head_digest_into(dst_id, &mut h);
        }

        let d = h.finalize();
        let mut out = String::with_capacity(64);
        for b in d {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }
}

#[derive(Default)]
struct WitnessAcc {
    bare_probes: BTreeMap<String, bool>,
    fold_probes: BTreeMap<String, bool>,
    dup_probes: BTreeMap<String, bool>,
    lookups: BTreeMap<(String, String), Option<String>>,
    ranges: BTreeMap<(String, i64, i64), Vec<i64>>,
}

struct TrackedCtx<'a> {
    inner: &'a Ctx,
    acc: RefCell<WitnessAcc>,
}

impl<'a> TrackedCtx<'a> {
    fn new(inner: &'a Ctx) -> Self {
        Self {
            inner,
            acc: RefCell::new(WitnessAcc::default()),
        }
    }

    fn into_witness(self) -> ResolveWitness {
        let acc = self.acc.into_inner();
        ResolveWitness {
            bare_probes: acc.bare_probes.into_iter().collect(),
            fold_probes: acc.fold_probes.into_iter().collect(),
            dup_probes: acc.dup_probes.into_iter().collect(),
            lookups: acc
                .lookups
                .into_iter()
                .map(|((nm, org), res)| (nm, org, res))
                .collect(),
            ranges: acc
                .ranges
                .into_iter()
                .map(|((dst, lo, hi), mids)| (dst, lo, hi, mids))
                .collect(),
        }
    }
}

impl CtxAccess for TrackedCtx<'_> {
    fn has_bare_name(&self, cand: &str) -> bool {
        let mut acc = self.acc.borrow_mut();
        if let Some(&v) = acc.bare_probes.get(cand) {
            return v;
        }
        let v = self.inner.has_bare_name(cand);
        acc.bare_probes.insert(cand.to_string(), v);
        v
    }
    fn has_fold_name(&self, cand: &str) -> bool {
        let mut acc = self.acc.borrow_mut();
        if let Some(&v) = acc.fold_probes.get(cand) {
            return v;
        }
        let v = self.inner.has_fold_name(cand);
        acc.fold_probes.insert(cand.to_string(), v);
        v
    }
    fn is_dup_name(&self, cand: &str) -> bool {
        let mut acc = self.acc.borrow_mut();
        if let Some(&v) = acc.dup_probes.get(cand) {
            return v;
        }
        let v = self.inner.is_dup_name(cand);
        acc.dup_probes.insert(cand.to_string(), v);
        v
    }
    fn lookup_law_for(&self, name: &str, src_org: &str) -> Option<String> {
        let mut acc = self.acc.borrow_mut();
        let key = (name.to_string(), src_org.to_string());
        acc.lookups
            .entry(key)
            .or_insert_with(|| self.inner.lookup_law_for(name, src_org).cloned())
            .clone()
    }
    fn range_labels(&self, dst_id: &str, lo: i64, hi: i64) -> Vec<i64> {
        let mut acc = self.acc.borrow_mut();
        let key = (dst_id.to_string(), lo, hi);
        acc.ranges
            .entry(key)
            .or_insert_with(|| self.inner.range_labels(dst_id, lo, hi))
            .clone()
    }
}

/// `name_key(s)`: `norm(s).translate(_DOTS_FOLD)`. 가운뎃점 · (U+00B7), ・ (U+30FB), ‧ (U+2027) 을 ㆍ (U+318D) 로 (#179)
pub fn name_key(s: &str) -> String {
    norm(s)
        .chars()
        .map(|c| match c {
            '\u{00B7}' | '\u{30FB}' | '\u{2027}' => '\u{318D}',
            c => c,
        })
        .collect()
}

// ------------------------------------------------------------ 정규식

/// 파이썬 패턴의 `\s`, `\d` 를 파이썬 표의 문자 클래스로 바꾼다. 패턴에서 `\s`, `\d` 는 클래스 밖에만 쓴다.
fn pyre(pat: &str) -> Regex {
    static CL: OnceLock<(String, String)> = OnceLock::new();
    let (sp, dc) = CL.get_or_init(|| {
        (
            format!("[{}]", space_class()),
            format!("[{}]", decimal_class()),
        )
    });
    let mut out = String::new();
    let mut it = pat.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('s') => out.push_str(sp),
                Some('d') => out.push_str(dc),
                Some(o) => {
                    out.push('\\');
                    out.push(o);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    Regex::new(&out).unwrap_or_else(|e| panic!("{}: {}", pat, e))
}

macro_rules! rx {
    ($name:ident, $pat:expr) => {
        fn $name() -> &'static Regex {
            static R: OnceLock<Regex> = OnceLock::new();
            R.get_or_init(|| pyre($pat))
        }
    };
}

// CITE: 파이썬의 두 뒤보기 `(?<![가-힣])` 는 뺐다. 그 갈래로 맞으면 바로 앞 글자를 보고, 한글이면 한 글자 뒤에서 다시 찾는다(cite_iter).
// 가지번호·조문 제목 괄호·항·호·목은 공백·중첩/전각 괄호·경계 가드 처리를 위해 cite_iter 에서 이어 파싱한다 (#632).
// 복합 상대 하위법령 인용(이 법 시행령·법 시행규칙·같은 영 시행규칙·*부령 등)도 rel 갈래에서 함께 잡는다 (#579).
// `제 5조`·`제5조의 2` 의 공백도 cite_rx 와 parse_cite_tail 이 함께 받는다 (#628).
rx!(
    cite_rx,
    r"(?:「(?P<law>[^」]{1,80})」\s*(?:(?:\([^)]{0,80}\)|（[^）]{0,80}）)\s*)?(?:(?:중|의)\s*)?|(?P<rel>같은\s?법률\s?시행(?:령|규칙)|이\s?법률\s?시행(?:령|규칙)|본\s?법률\s?시행(?:령|규칙)|같은\s?법\s?시행(?:령|규칙)|이\s?법\s?시행(?:령|규칙)|법\s?시행(?:령|규칙)|같은\s?영\s?시행규칙|영\s?시행규칙|같은\s?법률|이\s?법률|본\s?법률|같은\s?법|이\s?(?:법|영|규칙|조례)|같은\s?영|같은\s?규칙|대통령령|총리령|시행령|시행규칙|[가-힣]*부령|(?:법|영|규칙|조례))\s*(?:(?:중|의)\s*)?)?제\s*(?P<a>\d+)\s*조"
);
rx!(art_cite_in_paren_rx, r"제\s*\d+\s*조");
rx!(
    deleg_chain_rx,
    r"((?:대통령령|총리령|[가-힣]*부령|조례|규칙|고시|훈령|예규|지침)(?:\s*(?:또는|및|이나|나|와|과|,|ㆍ|·)\s*(?:대통령령|총리령|[가-힣]*부령|조례|규칙|고시|훈령|예규|지침))*)(?:\s*(?:별표\s*\d+(?:\s*의\s*\d+)?|별지\s*제\s*\d+\s*호(?:\s*의\s*\d+)?\s*서식))?(?:으로|로|이|가|에서|에)\s*정(?:한다|하는|할|하여|하되|하고|하며|하도록)"
);
rx!(
    deleg_tok_rx,
    r"대통령령|총리령|[가-힣]*부령|조례|규칙|고시|훈령|예규|지침"
);
rx!(
    deleg_notice_rx,
    r"(?:장관|처장|청장|위원장|위원회|원장|총장|도지사|시장|군수|구청장)(?:이|가)?\s*정하여\s*고시(?:한다|하는|할|하여|하되|하고|하며|하도록)"
);
rx!(self_deleg_prefix_rx, r"(?:^|[^가-힣])(?:이|본|같은)\s*$");
// #639: 모든 목·`각 목` 표기와 `이 영`·`같은 규칙` 같은 준용 대상을 받는다. #628: `각 호 외의 부분` 도. #582: `에서`·`내지` 범위도.
// #861/#874: 공백 표기(`제 5조의 2`, `나 목`), `법률`/`본` 표기, 전각·중첩 괄호 뒤 원소가 준용 사슬을 끊지 않게 맞춘다.
rx!(
    junyong_obj_rx,
    r"^(?:\s|제\s*\d+\s*조(?:\s*의\s*\d+)?|제\s*\d+\s*항|제\s*\d+\s*호(?:\s*의\s*\d+)?|제\s*\d+\s*목|[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]\s*목|부터|까지|에서|내지|~|∼|～|–|—|-|및|또는|와|과|ㆍ|·|,|각\s*(?:호|목)|외의\s*부분|의|규정|전단|후단|본문|단서|중|\((?:[^()]|\([^()]*\))*\)|（(?:[^（）]|（[^（）]*）)*）|「[^」]*」|(?:같은|동)\s*(?:(?:법률|법)(?:\s*시행(?:령|규칙))?|영|규칙|조례)|(?:이|본)\s*(?:(?:법률|법)(?:\s*시행(?:령|규칙))?|영|규칙|조례))*(?:을|를)?\s*(?:각각\s*)?준용한다"
);
rx!(
    sub_rx,
    r#"["“]([^"”]{1,30})["”](?:은|는)\s*["“]([^"”]{1,30})["”](?:으로|로)"#
);
rx!(jun_this_case_rx, r"^준용한다\.?\s*이\s*경우");
rx!(lawname_rx, r"「([^」]{1,80})」");
// `$` 는 search(text, pos, endpos) 의 endpos 에서 맞는다: 창을 잘라 `\z` 로 둔다. 끝이 `\s*` 라 `$` 의 "끝 줄바꿈 앞" 도 같다
rx!(quoted_paren_rx, r"「([^」]{1,80})」\s*[（(]\s*\z");
rx!(
    paren_arts_rx,
    r"^\s*제\d+조(?:의\d+)?(?:\s*(?:,|·|ㆍ|및|또는|그리고)\s*제\d+조(?:의\d+)?)*\s*(?:,|·|ㆍ|및|또는|그리고)?\s*\z"
);
rx!(paren_in_cite_rx, r"」\s*\(([^()]{1,40})\)");
rx!(paren_art_rx, r"제(\d+)조(?:의(\d+))?");
rx!(
    rel_paren_rx,
    r"((?:같은\s?법률\s?시행(?:령|규칙))|(?:이\s?법률\s?시행(?:령|규칙))|(?:본\s?법률\s?시행(?:령|규칙))|(?:같은\s?법\s?시행(?:령|규칙))|(?:이\s?법\s?시행(?:령|규칙))|(?:법\s?시행(?:령|규칙))|(?:같은\s?영\s?시행규칙)|(?:영\s?시행규칙)|(?:같은\s?법률)|(?:이\s?법률)|(?:본\s?법률)|(?:같은\s?법)|(?:이\s?(?:법|영|규칙|조례))|(?:같은\s?영)|(?:같은\s?규칙))\s*[（(]\s*\z"
);
#[cfg(test)]
rx!(
    quoted_rx,
    r#""[^"\n]{1,200}?"|“[^“”]{1,200}?”|‘[^‘’]{1,200}?’"#
);
#[cfg(test)]
rx!(
    amend_note_rx,
    r"\[[^\]]{0,80}(?:종전|본조신설|이동|전문개정|제목개정)[^\]]{0,80}\]|<[^>]{0,60}(?:개정|신설|이동)[^>]{0,60}>"
);
rx!(
    alt_bare_rx,
    r"([가-힣ㆍ·]{2,}(?:법|법률|령|규칙))\s*제\d+조"
);
rx!(kor_word_rx, r"[가-힣ㆍ·]+");
// 개정문(타법/본법 개정 지시문)만 가리고, 일반 본문·판례의 '(법률 제...호로 일부개정된 것)' 등은 보존한다 (#557).
rx!(
    amend_text_rx,
    r"다음과\s*같이\s*개정한다|(?:을|를)\s*다음과\s*같이\s*(?:한다|신설한다|삭제한다)|(?:일부|전부)개정한다"
);
rx!(amend_tail_rx, r"일부개정법률\s*\z|개정법률\s*\z");
rx!(
    ext_law_rx,
    r"(?:(?:^|[^가-힣])[가-힣ㆍ·]{2,}(?:법|법률|령|규칙|규정|의정서|협약|협정|헌장|정관|세칙|지침|요령)|(?:^|[^가-힣])(?:학칙|강령))\s*\z"
);
rx!(
    ext_law_paren_rx,
    r"(?:(?:^|[^가-힣])(?:[가-힣ㆍ·]+(?:법|법률|령|규칙|규정|조례|의정서|협약|협정|헌장|정관|세칙|지침|요령)|학칙|강령)|(?:^|[^가-힣])[가-힣ㆍ·]+(?:\s+[가-힣ㆍ·]+)*\s+(?:법률|조례|규정))(?:\s*시행(?:령|규칙))?\s*[（(]\s*\z"
);
rx!(
    ext_sub_base_rx,
    r"(?:(?:^|[^가-힣])(?:[가-힣ㆍ·]+(?:법|법률|령|규칙|규정|조례|의정서|협약|협정|헌장|정관|세칙|지침|요령)|[가-힣ㆍ·]+\s+(?:법률|조례|규정))|(?:^|[^가-힣])(?:학칙|강령))(?:의)?\s*\z"
);
rx!(sub_gap_tail_rx, r"(?:\s*중|\s*에\s*(?:따른|의한))\s*\z");
rx!(
    self_doc_tail_rx,
    r"(?:^|[^가-힣])(?:이|본)\s*(?:법률|법|영|규칙|조례|요령|지침|규정|세칙|강령|학칙|협약|협정|조약|의정서|규약|헌장|약정)(?:의)?\s*\z"
);
rx!(
    same_doc_tail_rx,
    r"(?:^|[^가-힣])(?:같은|동)\s*(?:법률|법|영|규칙|조례)(?:의)?\s*\z"
);
rx!(
    alias_paren_tail_rx,
    r"\s*[\(（]\s*이하[^)）]{0,60}[\)）]\s*(?:(?:중|의)\s*)?\z"
);
rx!(
    frag_tok_rx,
    r"본문|단서|전단|후단|각\s?호\s?외의\s?부분|\s*\([^)]{0,80}\)"
);
rx!(
    rel_tok_rx,
    r"(?:같은|이|동)\s?(?:조|항|호)|제\s*\d+\s*(?:항|호)(?:\s*의\s*\d+)?|[가나다라마바사아자차카타파하거너더러머버서어저처커터퍼허]\s*목|\s*\([^)]{0,80}\)|\(|전단|후단|본문|단서|각\s?호\s?외의\s?부분|각\s?(?:호|목|항)|의\s?규정"
);

/// `REL_TOK.sub("", s)`: `(?:같은|이|동)\s?(?:조|항|호)(?![가-힣])` 의 부정 앞보기를 손으로 확인한다 (#193).
fn strip_rel_toks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pos = 0;
    while pos < s.len() {
        let Some(m) = rel_tok_rx().find(&s[pos..]) else {
            out.push_str(&s[pos..]);
            break;
        };
        let ms = pos + m.start();
        let me = pos + m.end();
        let txt = &s[ms..me];
        let is_same = (txt.starts_with("같은") || txt.starts_with('이') || txt.starts_with('동'))
            && (txt.ends_with('조') || txt.ends_with('항') || txt.ends_with('호'));
        if is_same
            && s[me..]
                .chars()
                .next()
                .is_some_and(|c| ('가'..='힣').contains(&c))
        {
            let next_c = s[ms..].chars().next().unwrap().len_utf8();
            out.push_str(&s[pos..ms + next_c]);
            pos = ms + next_c;
        } else {
            out.push_str(&s[pos..ms]);
            pos = me;
        }
    }
    out
}

/// 간격 문자열에서 균형 잡힌 괄호 그룹을 공백 하나로 접는다.
/// 자격 괄호(`(제283조...의 죄만 해당한다)`)가 길어도 열거 간격 판정을 막지 않게 한다.
/// 짝 없는 닫는 괄호는 남겨 열거로 오인하지 않는다.
fn strip_balanced_parens(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0i32;
    for c in s.chars() {
        match c {
            '(' | '（' => {
                if depth == 0 {
                    out.push(' ');
                }
                depth += 1;
            }
            ')' | '）' => {
                if depth > 0 {
                    depth -= 1;
                } else {
                    out.push(c);
                }
            }
            _ => {
                if depth == 0 {
                    out.push(c);
                }
            }
        }
    }
    out
}

/// 상대 항·호 인용 앞 간격이 앞 인용의 제외·자격 괄호를 여는 자리인가.
/// `법 제51조제1항(제4호의2...는 제외한다)`, `법 제21조제1항 각 호(제16호부터...)` 처럼
/// 괄호 안 호는 괄호 앞 조·항의 호이지 자기 조의 호가 아니다.
fn gap_opens_qualifier_paren(gap: &str) -> bool {
    let g = strip_frag_toks(gap);
    let g = g.trim();
    let Some(head) = g.strip_suffix(['(', '（']) else {
        return false;
    };
    let head: String = head.chars().filter(|c| !is_space(*c)).collect();
    matches!(
        head.as_str(),
        "" | "각호" | "각목" | "각항" | "호" | "목" | "항"
    )
}

rx!(
    alias_clause_rx,
    r#"[\(（]\s*이하(?:\s*(?:이\s*(?P<su>조|항|호|목|장|절|관|편|법률|법|영|규칙|조례))?(?:에서|에서는)?)?\s*(?:["“'‘「『](?P<q>[^"”'’」』\n]{1,20})["”'’」』]\s*(?:이)?라|(?P<b>[가-힣A-Za-z0-9ㆍ·]{1,20}?)(?:이라|라))\s*(?:한다|함)"#
);
// #861: 괄호 없는 단일 정의(`「갑법」을 이하 "기준법"이라 한다`)와 조사 뒤 괄호(`「갑법」을(이하 …)`),
// 범위(`이 조/항/호/목/장/절/관/편/법률에서`)·홑따옴표·전각 괄호·`이하에서`를 함께 받는다.
rx!(
    alias_def_rx,
    r#"「(?P<nm>[^」]{1,80})」\s*(?:(?:을|를|은|는|이|가)\s*)?(?:(?:\([^)]{0,40}\)|（[^）]{0,40}）)\s*)?(?:(?:을|를|은|는|이|가)\s*)?(?:[\(（]\s*)?이하(?:\s*이\s*(?P<su>조|항|호|목|장|절|관|편|법률|법|영|규칙|조례))?(?:\s*(?:에서|에서는))?\s*["“'‘](?P<al>[^"”'’\n]{1,20})["”'’]\s*(?:이)?라\s?한다"#
);
rx!(
    alias_mid_paren_rx,
    r"(?:\([^)]{0,80}\)|（[^）]{0,80}）)\s*\z"
);
rx!(
    addenda_before_rx,
    r"부칙\s*(?:(?:<[^>]{0,120}>|〈[^〉]{0,120}〉|\[[^\]]{0,120}\]|\([^)]{0,120}\)|（[^）]{0,120}）)\s*)*(?:(?:법률|대통령령|총리령|[가-힣]{1,12}부령|부령|조례|규칙)?\s*제\s*\d+\s*호(?:\s*,\s*\d{4}\.\s*\d{1,2}\.\s*\d{1,2}\.?)?\s*)?\z"
);
rx!(
    list_gap_rx,
    r"^\s*(?:(?:및|또는|·|ㆍ|,|부터|까지|에서|내지|와|과|이나|나|그리고|~|∼|～|–|—|-)\s*){0,6}\z"
);
rx!(
    not_rel_before_rx,
    r"(?:같은\s?표|비고|전조|전항|전호|별표\s*\d+(?:의\d+)?|부칙|별지|별표|서식|법률|령|규칙|고시|훈령|예규|조례|공고|지침|규정|결정|사건|등록|허가|면허|번호)\s*\z"
);
rx!(
    broken_name_rx,
    r"(?:법|법률|령|규칙|규정|조례)\s*[?？」｣』\u{fffd}]+\s*\z"
);
rx!(treaty_kind_rx, r"협약|협정|조약|의정서|규약|헌장|약정");
rx!(
    this_treaty_tail_rx,
    r"(?:이|본)\s?(협약|협정|조약|의정서|규약|헌장|약정)(?:의)?\s*\z"
);
rx!(
    other_treaty_tail_rx,
    r"(?:협약|협정|조약|의정서|규약|헌장|규정|규칙|부속서|결의|선언)(?:\s*[0-9가-힣A-Z]{1,3})?(?:의)?\s*\z"
);
rx!(old_before_rx, r"(?:종전|개정\s?전)(?:의|에)?\s*\z");
rx!(
    old_after_rx,
    r"^[^.()]{0,20}\([^)]{0,80}(?:개정|폐지|삭제)(?:되|하)?기?\s?전"
);
rx!(garbled_branch_rx, r"의\s?\d+\z");
// #628: `「A」 및 「B」 제5조`·`AㆍB 제5조` 처럼 이어진 법령명에서 바로 앞 이름을 집는다.
rx!(
    chain_quoted_law_rx,
    r"「(?P<law>[^」]{1,80})」\s*(?:,|·|ㆍ|및|또는|와|과|그리고)\s*\z"
);
// #628: `이하 이 조에서 "기준법"이라 한다`·`이 조에서는 "기준법"이라 한다`
rx!(
    alias_def_this_rx,
    r#"(?:이하\s*)?이\s*(?P<su>조|항|호|목|장|절|관|편|법률|법|영|규칙|조례)(?:에서|에서는)\s*["“'‘](?P<al>[^"”'’\n]{1,20})["”'’]\s*(?:이|이라|라)?\s*한다"#
);
// #628: `「A」 및 「B」를 이하 "양 법"이라 한다` (복합 약칭) · #861: 범위 토큰·중간 괄호
rx!(
    alias_def_multi_rx,
    r#"「(?P<nm>[^」]{1,80})」(?P<rest>(?:\s*(?:,|·|ㆍ|및|또는|와|과)\s*「[^」]{1,80}」)+)\s*(?:(?:을|를|은|는|이|가)\s*)?(?:(?:\([^)]{0,40}\)|（[^）]{0,40}）)\s*)?(?:(?:을|를|은|는|이|가)\s*)?(?:[\(（]\s*)?이하(?:\s*이\s*(?P<su>조|항|호|목|장|절|관|편|법률|법|영|규칙|조례))?(?:\s*(?:에서|에서는))?\s*["“'‘](?P<al>[^"”'’\n]{1,20})["”'’]\s*(?:이|이라|라)?\s*한다"#
);
// #628: `전항`·`전조`·`전호`·`본조` 단독 상대참조
rx!(prev_ref_rx, r"전조|전항|전호|본조");
// 괄호 안 병렬 항·호·목 (#628)
// #628: `「X」`·`“X”`·`"X"` 로 감싼 법령명 (앞을 `“`/`"` 로 쓴 본문 통일용)
rx!(quoted_any_law_rx, r#"[“"]([^“”"\n]{1,80})[”"]"#);
// ANNEX_A/B 의 앞 `(?<![가-힣])` 도 cite 와 같은 방법으로 옮긴다
// #628: `별표 1-1`·`별표 제1호`, `별지 1호서식`·`별지 제1-1호서식`, `서식 제1호` 를 함께 받는다.
// #582: 물결표(`~`·`∼`·`～`)는 `별표 1~3` 범위 전개로 돌리고, 하이픈(`-`·`–`)만 가지번호(`별표 1-1`)로 본다.
rx!(
    annex_a_rx,
    r"별표\s*(?:제\s*)?(\d+)\s*(?:호)?(?:\s*(?:의|[-–])\s*(?P<b>\d+))?"
);
// #861: 물결표는 가지번호가 아니라 범위다(`별지 제1~3호서식`, `별지 제1호~제3호서식`, `서식 제1호~제3호`, `서식 제1호의2`).
rx!(
    annex_b_rx,
    r"별지\s*(?:제\s*)?(\d+)\s*(?:(?:호\s*(?:의|[-–])|의|[-–])\s*(?P<b>\d+))?\s*(?:(?:호\s*)?(?:~|∼|～)\s*(?:제\s*)?(?P<re>\d+)\s*호?(?:\s*(?:의|[-–])\s*(?P<rb>\d+))?\s*)?호?\s*서식"
);
rx!(
    annex_c_rx,
    r"서식\s*(?:제\s*)?(\d+)\s*(?:(?:호\s*(?:의|[-–])\s*(?P<b1>\d+)(?:\s*호)?|(?:의|[-–])\s*(?P<b2>\d+)(?:\s*호)?|호)?\s*(?:~|∼|～)\s*(?:제\s*)?(?P<re>\d+)\s*(?:호(?:\s*(?:의|[-–])\s*(?P<rb1>\d+))?|(?:의|[-–])\s*(?P<rb2>\d+)\s*호)|호\s*(?:의|[-–])\s*(?P<b3>\d+)(?:\s*호)?|(?:의|[-–])\s*(?P<b4>\d+)\s*호|호)"
);
rx!(
    annex_bare_step_rx,
    r"^\s*(?:까지\s*)?(?P<sep>부터|에서|내지|~|∼|～|–|—|,|·|ㆍ|및|또는|과|와|이나|나)\s*(?P<a>\d+)(?:\s*(?:의|[-–])\s*(?P<b>\d+))?"
);
rx!(annex_other_rx, r"(?:법률|법|령|영|규칙|조례|규정|」)\s*\z");
// #861: 별표 앞이 자기 문서(`이 법`, `「자기이름」`, 문맥상 자기 `같은 법`)인지 보는 표지
rx!(annex_quoted_tail_rx, r"「([^」]{1,80})」\s*(?:의\s*)?\z");
rx!(
    annex_this_tail_rx,
    r"(?:^|[^가-힣])(?:이|본)\s*(법률|법|영|규칙|조례)\s*(?:의\s*)?\z"
);
rx!(
    annex_this_any_rx,
    r"(?:^|[^가-힣])(?:이|본)\s*(법률|법|영|규칙|조례)"
);
rx!(
    annex_same_tail_rx,
    r"(?:^|[^가-힣])(?:같은|동)\s*(법률|법|영|규칙|조례)\s*(?:의\s*)?\z"
);
rx!(
    sub_annex_prefix_rx,
    r"(대통령령|총리령|[가-힣]*부령|조례|규칙)\s*\z"
);
rx!(
    sub_annex_deleg_tail_rx,
    r"^\s*(?:으로|로|에서)\s*정(?:한다|하는|할|하여|하되|하고|하며|하도록)"
);
rx!(
    annex_after_cite_rx,
    r"(?:법|영|령|규칙|조례)\s*제\d+조(?:의\d+)?(?:\s*제\d+항)?(?:\s*제\d+호)?\s*(?:및|또는|,|·)?\s*\z"
);

const QUOTED_PAREN_WIN: usize = 80 + 3 + 7;
const REL_PAREN_WIN: usize = 24;

fn is_hangul(c: char) -> bool {
    ('가'..='힣').contains(&c)
}

/// 두 인용 사이 간격(`gap`)과 끝 인용 뒤(`after_end`)가 범위 표지(`부터`·`내지`·`~`·`에서 … 까지`)인가 (#582).
fn is_range_gap(gap: &str, after_end: &str) -> bool {
    gap.contains("부터")
        || gap.contains("내지")
        || gap.contains('~')
        || gap.contains('∼')
        || gap.contains('～')
        || gap.contains('–')
        || gap.contains('—')
        || gap.contains('-')
        || (gap.contains("에서") && after_end.trim_start().starts_with("까지"))
}

/// 호 코드(`1000 * 본번 + 가지번호`) 범위의 중간 호 코드들을 돌려준다 (#582, #861).
/// 끝점에 가지번호가 있어도 중간 본번을 빠뜨리지 않는다: `제1호부터 제3호의2까지` → 2호, 3호.
/// 시작점 가지번호 뒤(`제1호의3부터`의 `제1호의4`…)는 범위 표기만으로 존재를 알 수 없어
/// 만들지 않는다 (#874 판정 리뷰 비차단 5 앞쪽 반박: 다음이 곧바로 `제2호`일 수 있다).
fn mid_item_codes(lo: i64, hi: i64) -> Vec<i64> {
    if lo <= 0 || hi <= lo {
        return Vec::new();
    }
    let (lm, lb) = (lo / 1000, lo % 1000);
    let (hm, hb) = (hi / 1000, hi % 1000);
    let mut out = Vec::new();
    if lm == hm {
        if hi - lo <= 100 {
            // `제1호의1` 은 없으므로 본번(`% 1000 == 0`) 뒤 첫 가지번호는 `의2`(`+2`)부터다.
            let start = if lb == 0 { 2 } else { lb + 1 };
            for b in start..hb {
                out.push(lm * 1000 + b);
            }
        }
        return out;
    }
    if hm - lm > 200 {
        return Vec::new();
    }
    for m in (lm + 1)..=hm {
        if m == hm && hb == 0 {
            break; // 끝점인 본번은 범위 안이 아니다
        }
        out.push(m * 1000);
    }
    // 끝점이 가지번호(`제3호의2`)면 그 본번 아래 앞선 가지번호 중 본번 다음(`의2`)부터를 넣는다.
    if hb > 2 {
        for b in 2..hb {
            out.push(hm * 1000 + b);
        }
    }
    out
}

/// `별표 1 내지 3`, `별표 1·2` 처럼 `별표` 를 생략한 뒤따르는 숫자 뒤가 조사·구분자·끝인지 검사한다 (#582).
fn is_valid_bare_annex_tail(after: &str) -> bool {
    let trimmed = after.trim_start();
    const BAD_UNITS: &[&str] = &[
        "조",
        "항",
        "호",
        "목",
        "편",
        "장",
        "절",
        "관",
        "서식",
        "년",
        "개월",
        "월",
        "일",
        "시간",
        "시",
        "분",
        "초",
        "주",
        "원",
        "명",
        "인",
        "개",
        "회",
        "차",
        "배",
        "층",
        "급",
        "종",
        "퍼센트",
        "%",
        "㎡",
        "톤",
    ];
    for u in BAD_UNITS {
        if let Some(rest) = trimmed.strip_prefix(u) {
            if *u == "%" || !rest.chars().next().is_some_and(is_hangul) {
                return false;
            }
        }
    }
    if let Some(after_dot) = trimmed.strip_prefix('.') {
        if after_dot.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return false;
        }
    }
    let Some(c0) = after.chars().next() else {
        return true;
    };
    if is_space(c0)
        || matches!(
            c0,
            '.' | ',' | '·' | 'ㆍ' | ')' | '）' | ']' | '>' | '〉' | '~' | '∼' | '～'
        )
    {
        return true;
    }
    if !is_hangul(c0) {
        return false;
    }
    const PARTICLES: &[&str] = &[
        "까지의",
        "까지는",
        "까지를",
        "까지에",
        "까지와",
        "까지과",
        "까지도",
        "까지만",
        "까지",
        "에서는",
        "에서도",
        "에서만",
        "에서",
        "부터",
        "내지",
        "에는",
        "에도",
        "에만",
        "에의",
        "으로",
        "이나",
        "또는",
        "과의",
        "와의",
        "및",
        "의",
        "에",
        "을",
        "를",
        "은",
        "는",
        "이",
        "가",
        "과",
        "와",
        "도",
        "만",
        "로",
        "중",
    ];
    for p in PARTICLES {
        if let Some(rest) = after.strip_prefix(p) {
            if !rest.chars().next().is_some_and(is_hangul) {
                return true;
            }
        }
    }
    false
}

// ------------------------------------------------------------ 글자 단위 위치

/// 문자열과 글자 → 바이트 자리표. 파이썬의 `s[a:b]`, `m.start()` 는 글자 단위다.
struct T<'a> {
    s: &'a str,
    b: Vec<usize>,
}

impl<'a> T<'a> {
    fn new(s: &'a str) -> T<'a> {
        let mut b: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
        b.push(s.len());
        T { s, b }
    }
    fn n(&self) -> usize {
        self.b.len() - 1
    }
    /// `s[a:e]` (파이썬처럼 범위를 넘으면 자른다)
    fn sl(&self, a: usize, e: usize) -> &'a str {
        let n = self.n();
        let (a, e) = (a.min(n), e.min(n));
        if a >= e {
            return "";
        }
        &self.s[self.b[a]..self.b[e]]
    }
    fn ci(&self, byte: usize) -> usize {
        self.b.binary_search(&byte).expect("글자 경계")
    }
    fn byte(&self, c: usize) -> usize {
        self.b[c.min(self.n())]
    }
}

fn nchars(s: &str) -> usize {
    s.chars().count()
}

/// 10진 숫자 문자열(파이썬 `\d+`) → int. 아주 큰 값은 포화한다(그런 값은 모두 범위 검사에서 걸러진다).
fn dnum(s: &str) -> i64 {
    let mut v: i64 = 0;
    for c in s.chars() {
        let d = klaw_xml::py::decimal_value(c).unwrap_or(0) as i64;
        v = v.saturating_mul(10).saturating_add(d);
    }
    v
}

/// `artnum(no, branch)` (포화)
fn artnum(no: &str, br: Option<&str>) -> i64 {
    dnum(no)
        .saturating_mul(1000)
        .saturating_add(br.map_or(0, dnum))
}

fn ganada_index(s: &str) -> i64 {
    let c = s.chars().next().unwrap();
    relpi::GANADA.chars().position(|g| g == c).unwrap() as i64
}

// ------------------------------------------------------------ 작은 함수들

/// `AMEND_NOTE` 의 한 갈래가 맞는가: 여는 괄호 뒤 내용 `[^닫음]{0,lim}` + 낱말 + `[^닫음]{0,lim}` (내용에 닫는 괄호는 없다).
fn note_ok(content: &[char], kws: &[&[char]], lim: usize) -> bool {
    for k in 0..=content.len().min(lim) {
        for kw in kws {
            if content.len() >= k + kw.len()
                && &content[k..k + kw.len()] == *kw
                && content.len() - k - kw.len() <= lim
            {
                return true;
            }
        }
    }
    false
}

/// `mask_quotes(text)`.
///
/// 정규식 두 개(AMEND_NOTE, QUOTED)를 손으로 옮겼다. 반복 상한({0,80}, {1,200}?)이 있는 유니코드 부정 클래스는
/// regex 의 DFA 를 크게 만들어 느리다. 두 패턴 모두 내용에 닫는 글자가 올 수 없으므로 여는 글자 다음의 첫 닫는 글자에서
/// 맞춤이 끝난다. 그 길이와 낱말 자리만 보면 파이썬 re.sub 의 결과와 같다(시험 `mask_same_as_regex`).
pub fn mask_quotes(text: &str) -> String {
    let has_note = text.contains('[') || text.contains('<');
    let has_q = text.contains('"') || text.contains('“') || text.contains('‘');
    if !has_note && !has_q {
        return text.to_string();
    }
    let mut c: Vec<char> = text.chars().collect();
    let n = c.len();
    if has_note {
        const K1: &[&[char]] = &[
            &['종', '전'],
            &['본', '조', '신', '설'],
            &['이', '동'],
            &['전', '문', '개', '정'],
            &['제', '목', '개', '정'],
        ];
        const K2: &[&[char]] = &[&['개', '정'], &['신', '설'], &['이', '동']];
        let mut p = 0;
        while p < n {
            let (close, kws, lim) = match c[p] {
                '[' => (']', K1, 80),
                '<' => ('>', K2, 60),
                _ => {
                    p += 1;
                    continue;
                }
            };
            let lim_scan = (p + 2 + 2 * lim + 4).min(n);
            match c[p + 1..lim_scan].iter().position(|&x| x == close) {
                Some(off) if note_ok(&c[p + 1..p + 1 + off], kws, lim) => {
                    let q = p + 1 + off;
                    for x in &mut c[p..=q] {
                        *x = ' ';
                    }
                    p = q + 1;
                }
                _ => p += 1,
            }
        }
    }
    if has_q {
        let mut p = 0;
        while p < n {
            let (stop1, stop2, close) = match c[p] {
                '"' => ('"', '\n', '"'),
                '“' => ('“', '”', '”'),
                '‘' => ('‘', '’', '’'),
                _ => {
                    p += 1;
                    continue;
                }
            };
            let lim_scan = (p + 202).min(n);
            match c[p + 1..lim_scan]
                .iter()
                .position(|&x| x == stop1 || x == stop2)
            {
                Some(off) if off >= 1 && c[p + 1 + off] == close => {
                    let q = p + 1 + off;
                    for x in &mut c[p + 1..q] {
                        *x = ' ';
                    }
                    p = q + 1;
                }
                _ => p += 1,
            }
        }
    }
    c.into_iter().collect()
}

#[cfg(test)]
fn mask_quotes_regex(text: &str) -> String {
    let t = amend_note_rx().replace_all(text, |c: &Captures| " ".repeat(nchars(&c[0])));
    quoted_rx()
        .replace_all(&t, |c: &Captures| {
            let g = &c[0];
            let mut s = String::new();
            s.push(g.chars().next().unwrap());
            s.push_str(&" ".repeat(nchars(g) - 2));
            s.push(g.chars().last().unwrap());
            s
        })
        .into_owned()
}

/// `parse_subs(seg)`
fn parse_subs(seg: &str) -> Vec<[String; 2]> {
    let rest = match seg.find("준용한다") {
        Some(i) => &seg[i..],
        None => "",
    };
    if !jun_this_case_rx().is_match(rest) {
        return vec![];
    }
    let Some(k) = rest.find("본다") else {
        return vec![];
    };
    let head = &rest[..k + "본다".len()];
    sub_rx()
        .captures_iter(head)
        .map(|c| [strip(&c[1]).to_string(), strip(&c[2]).to_string()])
        .collect()
}

/// 괄호 안 병렬 항·호·목 목록을 읽는다 (#628, #861). 중첩 괄호(`제1항(가목·나목)`), 전각 괄호, 가지번호를 받는다.
fn parse_unit_list(inner: &str) -> Option<Vec<(i64, i64, i64)>> {
    parse_unit_list_depth(inner, 0)
}

fn parse_unit_list_depth(inner: &str, depth: usize) -> Option<Vec<(i64, i64, i64)>> {
    // #874: 머리말 괄호 안 깊은 중첩(`제1항(제1항(…))`)에서 재귀가 스택을 넘지 않게 상한을 둔다.
    if depth > 16 {
        return None;
    }
    let s = inner;
    let n = s.len();
    let ws = |mut p: usize| -> usize {
        while p < n {
            let c = s[p..].chars().next().unwrap();
            if is_space(c) {
                p += c.len_utf8();
            } else {
                break;
            }
        }
        p
    };
    let mut p = ws(0);
    if p >= n {
        return None;
    }
    let mut out: Vec<(i64, i64, i64)> = Vec::new();
    loop {
        if !out.is_empty() {
            p = ws(p);
            if p >= n {
                break;
            }
            // 단위 사이에는 구분자가 최소 하나 있어야 하며, 구분자만으로 끝나면 목록이 아니다 (#861).
            let mut saw_sep = false;
            loop {
                p = ws(p);
                if p >= n {
                    break;
                }
                let tail = &s[p..];
                let mut cut = 0usize;
                for w in ["·", "ㆍ", ","] {
                    if tail.starts_with(w) {
                        cut = w.len();
                        break;
                    }
                }
                if cut == 0 {
                    for w in ["그리고", "또는", "및", "이나", "나", "와", "과"] {
                        if tail.starts_with(w)
                            && tail[w.len()..].chars().next().is_some_and(is_space)
                        {
                            cut = w.len();
                            break;
                        }
                    }
                }
                if cut == 0 {
                    break;
                }
                saw_sep = true;
                p += cut;
            }
            p = ws(p);
            if !saw_sep || p >= n {
                return None;
            }
        }
        // 단위 하나
        let mut bp = 0i64;
        let mut bi = 0i64;
        let mut bm = 0i64;
        let c0 = s[p..].chars().next().unwrap();
        if c0 == '제' {
            p += '제'.len_utf8();
            p = ws(p);
            let ds = p;
            while p < n && klaw_xml::py::is_decimal(s[p..].chars().next().unwrap()) {
                p += s[p..].chars().next().unwrap().len_utf8();
            }
            if p == ds {
                return None;
            }
            let num = dnum(&s[ds..p]);
            p = ws(p);
            if s[p..].starts_with('항') {
                bp = num;
                p += '항'.len_utf8();
                // #874: 복합 단위 `제1항제1호`·`제1항제1호가목`도 한 항목으로 읽는다.
                let q = ws(p);
                if s[q..].starts_with('제') {
                    let q2 = ws(q + '제'.len_utf8());
                    let ds2 = q2;
                    let mut q3 = q2;
                    while q3 < n && klaw_xml::py::is_decimal(s[q3..].chars().next().unwrap()) {
                        q3 += s[q3..].chars().next().unwrap().len_utf8();
                    }
                    if q3 > ds2 {
                        let q4 = ws(q3);
                        if s[q4..].starts_with('호') {
                            let inum = dnum(&s[ds2..q3]);
                            p = q4 + '호'.len_utf8();
                            let q5 = ws(p);
                            let mut br = 0i64;
                            if s[q5..].starts_with('의') {
                                let mut q6 = ws(q5 + '의'.len_utf8());
                                let bs = q6;
                                while q6 < n
                                    && klaw_xml::py::is_decimal(s[q6..].chars().next().unwrap())
                                {
                                    q6 += s[q6..].chars().next().unwrap().len_utf8();
                                }
                                if q6 > bs {
                                    br = dnum(&s[bs..q6]);
                                    p = q6;
                                }
                            }
                            if br >= 1000 {
                                return None;
                            }
                            bi = inum.saturating_mul(1000).saturating_add(br);
                        }
                    }
                }
            } else if s[p..].starts_with('호') {
                p += '호'.len_utf8();
                let q = ws(p);
                let mut br = 0i64;
                if s[q..].starts_with('의') {
                    let mut q2 = ws(q + '의'.len_utf8());
                    let bs = q2;
                    while q2 < n && klaw_xml::py::is_decimal(s[q2..].chars().next().unwrap()) {
                        q2 += s[q2..].chars().next().unwrap().len_utf8();
                    }
                    if q2 > bs {
                        br = dnum(&s[bs..q2]);
                        p = q2;
                    }
                }
                if br >= 1000 {
                    return None;
                }
                bi = num.saturating_mul(1000).saturating_add(br);
            } else {
                return None;
            }
        } else if relpi::GANADA.contains(c0) {
            p += c0.len_utf8();
            let q = ws(p);
            if !s[q..].starts_with('목') {
                return None;
            }
            bm = ganada_index(&c0.to_string()) + 1;
            p = q + '목'.len_utf8();
        } else {
            return None;
        }
        if bm == 0 && (bp != 0 || bi != 0) {
            // #874: `제1호가목`·`제1항가목`의 목 꼬리.
            let q = ws(p);
            if q < n {
                let ch = s[q..].chars().next().unwrap();
                if relpi::GANADA.contains(ch) {
                    let q2 = ws(q + ch.len_utf8());
                    if s[q2..].starts_with('목') && mok_boundary_ok(&s[q2 + '목'.len_utf8()..]) {
                        bm = ganada_index(&ch.to_string()) + 1;
                        p = q2 + '목'.len_utf8();
                    }
                }
            }
        }
        // 선택적 괄호 하위 목록: `제1항(가목·나목)`
        let q = ws(p);
        let mut subs: Vec<(i64, i64, i64)> = Vec::new();
        if q < n && (s[q..].starts_with('(') || s[q..].starts_with('（')) {
            let (open, close) = if s[q..].starts_with('(') {
                ('(', ')')
            } else {
                ('（', '）')
            };
            let end = balanced_paren_end(&s[q..], open, close)?;
            let sub_inner = &s[q + open.len_utf8()..q + end - close.len_utf8()];
            subs = parse_unit_list_depth(sub_inner, depth + 1)?;
            p = q + end;
        }
        if subs.is_empty() {
            out.push((bp, bi, bm));
        } else if bm != 0 {
            return None;
        } else {
            for (sp, si, sm) in subs {
                let (np, ni) = if bp != 0 && si != 0 {
                    // #874: 항 아래 호 목록(`제1항(제1호·제2호)`)도 받는다.
                    (bp, si)
                } else if bp != 0 && sp != 0 {
                    return None;
                } else if bp != 0 {
                    (bp, si)
                } else if bi != 0 && sp != 0 {
                    return None;
                } else if bi != 0 {
                    // 제N호(가목…) / 제N호(제M호…) 는 호 아래 목·호만 받는다.
                    (0, bi)
                } else {
                    // 목 아래에는 아무것도 두지 않는다.
                    return None;
                };
                let _ = sp;
                if bi != 0 && si != 0 {
                    // 제N호(제M호(가목)): 바깥 호는 안쪽 호로 대체하지 않고 안쪽 호를 쓴다.
                    out.push((np, si, sm));
                } else {
                    out.push((np, ni, sm));
                }
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        // #874: 복합 단위 뒤 항목은 빠진 상위 단위를 물려받는다
        // (`제1항제1호·제2호`의 제2호는 제1항, `제1호가목·나목`의 나목은 제1호).
        for i in 1..out.len() {
            let prev = out[i - 1];
            if out[i].0 == 0 && out[i].1 != 0 && prev.0 != 0 && prev.1 != 0 {
                out[i].0 = prev.0;
            }
            if out[i].0 == 0
                && out[i].1 == 0
                && out[i].2 != 0
                && prev.2 != 0
                && (prev.0 != 0 || prev.1 != 0)
            {
                out[i].0 = prev.0;
                out[i].1 = prev.1;
            }
        }
        Some(out)
    }
}

/// `제3조(제1항·제2항)` 꼴에서 괄호 안 항·호·목 목록을 낸다 (#628, #861).
/// 전각 괄호(`제3조（제1항·제2항）`), 중첩 목(`제5조(제1항(가목·나목))`), 괄호 뒤 단위 꼬리(`제3조(제1항·제2항)제2항`)도 받는다.
fn trailing_paren_list(seg: &str) -> Option<Vec<(i64, i64, i64)>> {
    let mut i = 0usize;
    while i < seg.len() {
        let ch = seg[i..].chars().next().unwrap();
        let (open, close) = match ch {
            '(' => ('(', ')'),
            '（' => ('（', '）'),
            _ => {
                i += ch.len_utf8();
                continue;
            }
        };
        let end = balanced_paren_end(&seg[i..], open, close)?;
        let inner = &seg[i + open.len_utf8()..i + end - close.len_utf8()];
        if let Some(list) = parse_unit_list(inner) {
            let rest = seg[i + end..].trim_matches(is_space);
            if rest.is_empty() || parse_cite_tail(rest, 0).4 == rest.len() {
                return Some(list);
            }
        }
        i += end;
    }
    None
}

fn parent_names(name: &str) -> HashMap<&'static str, String> {
    let n = norm(name);
    let mut out = HashMap::new();
    let cut = |k: usize| -> String {
        let v: Vec<char> = n.chars().collect();
        v[..v.len() - k].iter().collect()
    };
    if n.ends_with("시행령") {
        let base = cut(3);
        let rule = base.clone() + "시행규칙";
        out.insert("법", base);
        out.insert("이법시행규칙", rule.clone());
        out.insert("법시행규칙", rule.clone());
        out.insert("영시행규칙", rule.clone());
        out.insert("규칙", rule.clone());
        out.insert("부령", rule);
    }
    if n.ends_with("조례시행규칙") {
        out.insert("조례", cut(4));
    } else if n.ends_with("시행규칙") {
        let base = cut(4);
        let dec = base.clone() + "시행령";
        out.insert("영", dec.clone());
        out.insert("이법시행령", dec.clone());
        out.insert("법시행령", dec);
        out.insert("법", base);
    } else if (n.ends_with("법") || n.ends_with("법률")) && !n.ends_with("헌법") {
        let dec = n.clone() + "시행령";
        let rule = n.clone() + "시행규칙";
        out.insert("이법시행령", dec.clone());
        out.insert("법시행령", dec);
        out.insert("이법시행규칙", rule.clone());
        out.insert("법시행규칙", rule.clone());
        out.insert("부령", rule);
    }
    out
}

/// 비정형 하위법령(`공무원보수규정`, `고시` 등)의 상위 모법을 명시 약칭 또는 제1조 유일 모법에서 추론한다 (#579).
fn infer_nonstandard_parents<C: CtxAccess>(
    l: &Law,
    aliases: &HashMap<String, String>,
    ctx: &C,
) -> HashMap<&'static str, String> {
    let mut out = HashMap::new();
    let own = norm(&l.name);
    if own.ends_with("법")
        || own.ends_with("법률")
        || own.ends_with("헌법")
        || own.ends_with("조례")
    {
        return out;
    }
    let mut base: Option<String> = aliases
        .get("법")
        .filter(|nm| ends_any(nm, LAW_ONLY_SUF))
        .cloned();
    if base.is_none() {
        let mut cands: Vec<String> = Vec::new();
        for a in &l.articles {
            if a.deleted || a.code.v != 1000 {
                continue;
            }
            let mut body = a.text.clone();
            for p in &a.paras {
                if !p.deleted {
                    body.push(' ');
                    body.push_str(&p.text);
                    // #861: 제1조의 호·목 본문에 적힌 모법도 본다.
                    for it in &p.items {
                        if !it.deleted {
                            body.push(' ');
                            body.push_str(&it.text);
                            for sb in &it.subs {
                                if !sb.deleted {
                                    body.push(' ');
                                    body.push_str(&sb.text);
                                }
                            }
                        }
                    }
                }
            }
            for c in lawname_rx().captures_iter(&body) {
                let nm = norm(&c[1]);
                if ends_any(&nm, LAW_ONLY_SUF) && !nm.ends_with("헌법") && !cands.contains(&nm) {
                    cands.push(nm);
                }
            }
            if cands.is_empty() {
                // 낫표가 없을 때는 ctx에 존재하는 bare 법령명을 제1조 본문에서 찾는다.
                for mm in kor_word_rx().find_iter(&body) {
                    let w = norm(mm.as_str());
                    if w.chars().count() >= 3
                        && ends_any(&w, LAW_ONLY_SUF)
                        && !w.ends_with("헌법")
                        && ctx.lookup_law_for(&w, &l.org).is_some()
                        && !cands.contains(&w)
                    {
                        cands.push(w);
                    }
                }
            }
        }
        // 복수 모법이 걸리면 고르지 않는다 (AGENTS.md 3절).
        if cands.len() == 1 {
            base = cands.into_iter().next();
        }
    }
    if let Some(b) = base {
        let dec = b.clone() + "시행령";
        let rule = b.clone() + "시행규칙";
        out.insert("법", b);
        out.insert("이법시행령", dec.clone());
        out.insert("법시행령", dec.clone());
        out.insert("영", dec);
        out.insert("이법시행규칙", rule.clone());
        out.insert("법시행규칙", rule.clone());
        out.insert("영시행규칙", rule.clone());
        out.insert("규칙", rule.clone());
        out.insert("부령", rule);
    }
    out
}

/// 본문에서 위임 표현(병렬/선택, `에서 정하는`, 별표/별지, 고시/훈령/예규/지침, `정하여 고시`)을 추출한다 (#579).
fn extract_delegs<'a>(
    text0: &'a str,
    t: &T<'_>,
    t0: &std::cell::OnceCell<T<'a>>,
    code: &PInt,
    pno: &PInt,
    out: &mut Vec<Deleg>,
) {
    let t0_ref = t0.get_or_init(|| T::new(text0));
    for dm in deleg_chain_rx().captures_iter(text0) {
        let g0 = dm.get(0).unwrap();
        // '이 조례가 정하는 바', '이 규칙으로 정하는 바', '같은 조례가 정하는' 등 자기 지시 표현은 하위 위임이 아니다 (#631).
        if self_deleg_prefix_rx().is_match(&text0[..g0.start()]) {
            continue;
        }
        let chain = dm.get(1).unwrap();
        let (s, e) = (t0_ref.ci(g0.start()), t0_ref.ci(g0.end()));
        let quote = t.sl(s.saturating_sub(40), e + 10).to_string();
        for tok_m in deleg_tok_rx().find_iter(chain.as_str()) {
            let tok = tok_m.as_str();
            let abs_start = chain.start() + tok_m.start();
            // 행정규칙(고시/훈령/예규/지침) 앞이 한글이면 복합어 오탐(`신고시` 등)으로 제외한다.
            if matches!(tok, "고시" | "훈령" | "예규" | "지침") {
                if let Some(prev) = text0[..abs_start].chars().next_back() {
                    if is_hangul(prev) {
                        continue;
                    }
                }
            }
            out.push(Deleg {
                art: code.clone(),
                para: pno.clone(),
                to: tok.to_string(),
                quote: quote.clone(),
            });
        }
    }
    if text0.contains("고시") {
        for dm in deleg_notice_rx().find_iter(text0) {
            let (s, e) = (t0_ref.ci(dm.start()), t0_ref.ci(dm.end()));
            out.push(Deleg {
                art: code.clone(),
                para: pno.clone(),
                to: "고시".to_string(),
                quote: t.sl(s.saturating_sub(40), e + 10).to_string(),
            });
        }
    }
}

fn ends_any(s: &str, sufs: &[&str]) -> bool {
    sufs.iter().any(|x| s.ends_with(x))
}
const LAW_SUF: &[&str] = &["법", "법률", "령", "규칙", "규정", "조례"];
const ADM_SUF: &[&str] = &[
    "지침", "기준", "고시", "요령", "지시", "세칙", "훈령", "예규",
];
const LAW_ONLY_SUF: &[&str] = &["법", "법률"];

/// `is_ext_law_before(text, pos, own)` (#265, #861)
fn is_ext_law_before(t: &T, pos: usize, own: &str) -> bool {
    let win = t.sl(pos.saturating_sub(60), pos);
    if ext_law_paren_rx().is_match(win) {
        let trimmed = win.trim_end_matches(is_space);
        let stem = trimmed.strip_suffix(['(', '（']).unwrap_or(trimmed);
        if !self_doc_tail_rx().is_match(stem)
            && !same_doc_tail_rx().is_match(stem)
            && (own.is_empty() || !ends_with_own_title(stem, own))
        {
            return true;
        }
    }
    let win = alias_paren_tail_rx().replace(win, "");
    let mut win_s = win.trim_end_matches(is_space);
    if let Some(rest) = win_s.strip_suffix("중") {
        if rest.chars().next_back().is_some_and(is_space) {
            win_s = rest.trim_end_matches(is_space);
        }
    } else if let Some(rest) = win_s.strip_suffix('의') {
        win_s = rest.trim_end_matches(is_space);
    }
    if self_doc_tail_rx().is_match(win_s)
        || same_doc_tail_rx().is_match(win_s)
        || (!own.is_empty() && ends_with_own_title(win_s, own))
    {
        return false;
    }
    ext_law_rx().is_match(win_s)
}

/// `갑법 중 시행령`·`「갑법」에 따른 시행령`에서 끼인 구를 벗긴 끝 위치 (#874).
fn sub_base_end(t: &T, pos: usize) -> usize {
    let win = t.sl(pos.saturating_sub(80), pos);
    match sub_gap_tail_rx().find(win) {
        Some(m) => pos - (nchars(win) - nchars(&win[..m.start()])),
        None => pos,
    }
}

/// `시행령`·`시행규칙` 바로 앞이 자기 문서가 아닌 다른 법령·조례 줄기인지 확인한다 (#861).
fn is_ext_sub_base_before(t: &T, pos: usize) -> bool {
    let pos = sub_base_end(t, pos);
    let win = t.sl(pos.saturating_sub(80), pos);
    let win = alias_paren_tail_rx().replace(win, "");
    if self_doc_tail_rx().is_match(&win) || same_doc_tail_rx().is_match(&win) {
        return false;
    }
    ext_sub_base_rx().is_match(&win)
}

/// 닫는 낫표·괄호 바로 뒤에 붙은 격조사·보조사를 벗긴다 (`「갑법」을 (이하 …)` 등, #861).
fn strip_closing_particle(s: &str) -> &str {
    let mut head = s.trim_end_matches(is_space);
    for p in [
        "에서는",
        "에서",
        "이란",
        "란",
        "을",
        "를",
        "은",
        "는",
        "이",
        "가",
        "의",
        "과",
        "와",
    ] {
        if let Some(rest) = head.strip_suffix(p) {
            let trimmed = rest.trim_end_matches(is_space);
            if trimmed.ends_with(['」', '｣', ')', '）']) {
                head = trimmed;
                break;
            }
        }
    }
    head
}

/// `(이하 …라 한다)` 바로 앞에서 대상 법령명을 추출한다 (#580, #632, #861).
fn extract_alias_target<C: CtxAccess>(before: &str, ctx: &C) -> Option<String> {
    let mut head = strip_closing_particle(before);
    if let Some(m) = alias_mid_paren_rx().find(head) {
        head = strip_closing_particle(&head[..m.start()]);
    }
    // 1) 낫표 법령명: 「법령명」 / ｢법령명｣
    if let Some(close) = head.chars().next_back().filter(|&c| c == '」' || c == '｣') {
        let open = if close == '」' { '「' } else { '｢' };
        let inner = &head[..head.len() - close.len_utf8()];
        if let Some(pos) = inner.rfind(open) {
            let nm = &inner[pos + open.len_utf8()..];
            let c = nm.chars().count();
            if (1..=80).contains(&c) && !nm.contains(close) {
                return Some(norm(nm));
            }
        }
        return None;
    }
    // 2) 무괄호 법령명: 앞 85자 창에서 한글 어절 최장 일치
    let win_start = head.char_indices().rev().nth(84).map_or(0, |(i, _)| i);
    let win = &head[win_start..];
    let mut spans: Vec<(usize, usize, &str)> = Vec::new();
    for mm in kor_word_rx().find_iter(win) {
        let w = mm.as_str().trim_matches(|c| c == 'ㆍ' || c == '·');
        if !w.is_empty() {
            spans.push((mm.start(), mm.end(), w));
        }
    }
    let last = *spans.last()?;
    if !strip(&win[last.1..]).is_empty() {
        return None;
    }
    let mut contig_from = spans.len() - 1;
    while contig_from > 0 {
        let gap = &win[spans[contig_from - 1].1..spans[contig_from].0];
        if gap.chars().any(|c| {
            matches!(
                c,
                '.' | '。'
                    | ','
                    | '，'
                    | ';'
                    | ':'
                    | '!'
                    | '?'
                    | '('
                    | ')'
                    | '（'
                    | '）'
                    | '['
                    | ']'
                    | '「'
                    | '」'
                    | '『'
                    | '』'
                    | '<'
                    | '>'
                    | '〈'
                    | '〉'
            )
        }) {
            break;
        }
        contig_from -= 1;
    }
    let words: Vec<&str> = spans[contig_from..].iter().map(|s| s.2).collect();
    for k in (1..=words.len().min(12)).rev() {
        let cand: String = words[words.len() - k..].concat();
        let mut cands = vec![cand.as_str()];
        if let Some(st) = cand.strip_suffix(['을', '를', '은', '는', '이', '가']) {
            if !st.is_empty() {
                cands.push(st);
            }
        }
        for cnd in cands {
            let inb = ctx.has_bare_name(cnd);
            if inb && (ends_any(cnd, LAW_SUF) || ends_any(cnd, ADM_SUF)) {
                return Some(cnd.to_string());
            }
        }
    }
    const FALLBACK_SUF: &[&str] = &[
        "기본법",
        "특별법",
        "특별조치법",
        "시행령",
        "시행규칙",
        "법률",
        "법",
        "조례",
        "규칙",
        "규정",
        "헌법",
        "고시",
        "훈령",
        "예규",
        "지침",
    ];
    const STOP_WORDS: &[&str] = &[
        "이", "그", "저", "같은", "당해", "해당", "다른", "타", "관련", "관계", "상위", "하위",
        "각", "및", "또는", "따라", "따른", "대한", "관한", "위한", "에서", "으로", "에게", "부터",
        "까지",
    ];
    const GENERIC_BARE: &[&str] = &[
        "법",
        "법률",
        "영",
        "령",
        "규칙",
        "조례",
        "규정",
        "고시",
        "훈령",
        "예규",
        "지침",
        "이법",
        "같은법",
        "이영",
        "같은영",
        "이규칙",
        "같은규칙",
        "이조례",
        "같은조례",
    ];
    let last_w = *words.last()?;
    if !ends_any(last_w, FALLBACK_SUF) {
        return None;
    }
    let mut start_idx = words.len() - 1;
    for idx in (words.len().saturating_sub(4)..words.len() - 1).rev() {
        let w = words[idx];
        // 앞 어절과 바로 뒤 어절 사이에 공백 외 문장부호가 있으면 끊는다.
        let gap = &win[spans[contig_from + idx].1..spans[contig_from + idx + 1].0];
        if !strip(gap).is_empty() {
            break;
        }
        if STOP_WORDS.contains(&w)
            || w.ends_with([
                '은', '는', '이', '가', '을', '를', '의', '에', '와', '과', '로',
            ])
        {
            break;
        }
        start_idx = idx;
    }
    let cand: String = words[start_idx..].concat();
    if cand.chars().count() < 2 || GENERIC_BARE.contains(&cand.as_str()) {
        return None;
    }
    Some(cand)
}

/// 약칭의 적용 범위 (#861).
#[derive(Clone, Copy, PartialEq, Debug)]
enum AliasScope {
    /// 문서 전체(기본, `이 법/영/규칙/조례에서`)
    Doc,
    /// 한 조 안(`이 조에서`). 장·절·관·편은 입력에 장 경계가 없어 보수적으로 이 조 경계로 제한한다.
    Art(i64),
    /// 한 항 안(`이 항에서`)
    Para(i64, i64),
    /// 한 호 안(`이 호에서`)
    Item(i64, i64, i64),
    /// 한 목 안(`이 목에서`): 목 단위 인덱스로 구분한다 (#874)
    Mok(usize),
    /// 범위를 확정할 수 없어 적용하지 않는다 (항·호·목 밖에서 쓴 `이 항/호/목에서`, #874)
    Never,
}

fn scope_kind(su: Option<&str>) -> u8 {
    match su {
        Some("조") | Some("장") | Some("절") | Some("관") | Some("편") => 1,
        Some("항") => 2,
        Some("호") => 3,
        Some("목") => 4,
        _ => 0,
    }
}

#[derive(Clone, Debug)]
struct AliasDef {
    unit: usize,
    /// 정의가 끝나는 단위 본문 글자 위치. 이 위치 뒤의 인용부터 새 정의를 쓴다 (#861).
    pos: usize,
    alias: String,
    target: String,
    alts: Vec<String>,
    scope: AliasScope,
}

impl AliasDef {
    fn applies(&self, art: i64, para: i64, item: i64, unit: usize) -> bool {
        match self.scope {
            AliasScope::Doc => true,
            AliasScope::Art(a) => a == art,
            AliasScope::Para(a, p) => a == art && p == para,
            AliasScope::Item(a, p, i) => a == art && p == para && i == item,
            AliasScope::Mok(u) => u == unit,
            AliasScope::Never => false,
        }
    }
}

/// 본문에서 괄호 약칭 정의(`(이하 …라 한다)`)를 모은다. (시작 바이트, 끝 바이트, 끝 글자 위치, 별칭, 대상, 범위 종류)
fn collect_aliases<C: CtxAccess>(
    text: &str,
    ctx: &C,
) -> Vec<(usize, usize, usize, String, String, u8)> {
    let mut out = Vec::new();
    if !text.contains("이하") {
        return out;
    }
    for c in alias_clause_rx().captures_iter(text) {
        let Some(m0) = c.get(0) else { continue };
        let alias_raw = if let Some(g1) = c.name("q") {
            g1.as_str()
        } else if let Some(g2) = c.name("b") {
            let s = g2.as_str();
            if matches!(s, "같" | "생략" | "다음" | "이것" | "그것" | "본") {
                continue;
            }
            s
        } else {
            continue;
        };
        let alias_key = norm(alias_raw);
        if alias_key.is_empty() {
            continue;
        }
        if let Some(target) = extract_alias_target(&text[..m0.start()], ctx) {
            out.push((
                m0.start(),
                m0.end(),
                nchars(&text[..m0.end()]),
                alias_key,
                target,
                scope_kind(c.name("su").map(|x| x.as_str())),
            ));
        }
    }
    out
}

/// 한 단위(또는 질의요지) 본문에서 약칭 정의를 우선순위 순서로 모은다 (#580, #632, #861).
/// 같은 별칭이 한 단위에 두 번 정의될 수 있으므로 별칭 이름이 아니라 바이트 구간 겹침으로 중복을 가린다.
/// `own_for_this` 는 `이 조(항·호·목)에서 "X"라 한다` 의 대상(그 조가 속한 법령)이다.
fn collect_defs_in_text<C: CtxAccess>(
    text: &str,
    unit: usize,
    art: i64,
    para: i64,
    item: i64,
    ctx: &C,
    own_for_this: &str,
    global: bool,
) -> Vec<AliasDef> {
    let mut out: Vec<AliasDef> = Vec::new();
    let mk =
        |pos: usize, alias: String, target: String, alts: Vec<String>, su_kind: u8| -> AliasDef {
            let scope = if global {
                AliasScope::Doc
            } else {
                match su_kind {
                    1 => AliasScope::Art(art),
                    // #874: 항·호·목 밖에서 쓴 범위 표지는 위로 강등해 넓히지 않고 버린다.
                    2 => {
                        if para != 0 {
                            AliasScope::Para(art, para)
                        } else {
                            AliasScope::Never
                        }
                    }
                    3 => {
                        if item != 0 {
                            AliasScope::Item(art, para, item)
                        } else {
                            AliasScope::Never
                        }
                    }
                    4 => {
                        if item != 0 {
                            AliasScope::Mok(unit)
                        } else {
                            AliasScope::Never
                        }
                    }
                    _ => AliasScope::Doc,
                }
            };
            AliasDef {
                unit,
                pos,
                alias,
                target,
                alts,
                scope,
            }
        };
    if !text.contains("이하")
        && !(text.contains('이') && (text.contains("에서") || text.contains("한다")))
    {
        return out;
    }
    let mut occupied: Vec<(usize, usize)> = Vec::new();
    let overlaps = |occ: &[(usize, usize)], s: usize, e: usize| -> bool {
        occ.iter().any(|&(os, oe)| s < oe && os < e)
    };
    // 1) 「A」 및 「B」를 이하 "X"라 한다 (복합 약칭이 단일 약칭 꼬리보다 먼저 자리잡는다)
    for c in alias_def_multi_rx().captures_iter(text) {
        let m0 = c.get(0).unwrap();
        let mut names: Vec<String> = vec![norm(c.name("nm").unwrap().as_str())];
        for m in lawname_rx().captures_iter(c.name("rest").unwrap().as_str()) {
            names.push(norm(&m[1]));
        }
        names.retain(|n| !n.is_empty());
        let al = norm(c.name("al").unwrap().as_str());
        if names.is_empty() || al.is_empty() {
            continue;
        }
        occupied.push((m0.start(), m0.end()));
        let pos = nchars(&text[..m0.end()]);
        let sk = scope_kind(c.name("su").map(|m| m.as_str()));
        out.push(mk(
            pos,
            al.clone(),
            names[0].clone(),
            names[1..].to_vec(),
            sk,
        ));
        // #874: 복합 맞춤 안쪽 괄호 약칭(`「을법」(이하 "기준법"이라 한다)`)도 건진다.
        let base = nchars(&text[..m0.start()]);
        for (_bs, _be, ipos, al2, target, sk2) in collect_aliases(m0.as_str(), ctx) {
            if al2 != al {
                out.push(mk(base + ipos, al2, target, vec![], sk2));
            }
        }
    }
    // 2) 「X」 … (이하 [이 조/항/호…에서] "별칭"이라 한다) — 괄호 유무·조사·범위 포함
    for c in alias_def_rx().captures_iter(text) {
        let m0 = c.get(0).unwrap();
        if overlaps(&occupied, m0.start(), m0.end()) {
            continue;
        }
        let nm = norm(c.name("nm").unwrap().as_str());
        let al = norm(c.name("al").unwrap().as_str());
        if nm.is_empty() || al.is_empty() {
            continue;
        }
        occupied.push((m0.start(), m0.end()));
        let pos = nchars(&text[..m0.end()]);
        let sk = scope_kind(c.name("su").map(|m| m.as_str()));
        out.push(mk(pos, al, nm, vec![], sk));
    }
    // 3) 낫표 없는 약칭·홑따옴표 약칭·`이하에서` 표기 (앞에 법령명이 있으면 `이 조에서` 단독 갈래보다 우선)
    for (bs, be, pos, al, target, sk) in collect_aliases(text, ctx) {
        if overlaps(&occupied, bs, be) {
            continue;
        }
        occupied.push((bs, be));
        out.push(mk(pos, al, target, vec![], sk));
    }
    // 4) `이하 이 조(항·호·목)에서 "X"라 한다`·`이 조에서는 "X"라 한다`
    for c in alias_def_this_rx().captures_iter(text) {
        let m0 = c.get(0).unwrap();
        if overlaps(&occupied, m0.start(), m0.end()) || own_for_this.is_empty() {
            continue;
        }
        let a = norm(c.name("al").unwrap().as_str());
        if a.is_empty() {
            continue;
        }
        occupied.push((m0.start(), m0.end()));
        let pos = nchars(&text[..m0.end()]);
        let sk = scope_kind(c.name("su").map(|m| m.as_str()));
        out.push(mk(pos, a, own_for_this.to_string(), vec![], sk));
    }
    out.sort_by_key(|d| d.pos); // stable: 같은 자리에서는 갈래 우선순위 유지
    if global {
        // #874: 질의요지 전역 약칭은 본문보다 앞선 정의라 첫 단위 맨 앞 인용에도 적용된다.
        // 질의요지 안 좌표를 그대로 두면 첫 단위 좌표와 우연히 비교돼 앞쪽 인용에서 누락된다.
        for d in &mut out {
            d.pos = 0;
        }
    }
    out
}

/// `bare_law_before(byname, text, pos, alias, dup, fold_id)`
/// 두 번째 값은 첫 원소가 주 대상인지 여부다(복합 약칭은 먼저 적힌 이름이 주 대상, #628).
/// 우측 별칭 상태는 별칭 → (대상, 나머지 법령 목록) 이다 (#861: 재정의가 나머지 목록도 지운다).
fn bare_law_before<C: CtxAccess>(
    ctx: &C,
    t: &T,
    pos: usize,
    alias: &HashMap<String, (String, Vec<String>)>,
) -> (Vec<String>, bool) {
    let mut scan_pos = pos;
    let alo = pos.saturating_sub(70);
    let awin = t.sl(alo, pos);
    if let Some(am) = alias_paren_tail_rx().find(awin) {
        scan_pos = t.ci(t.byte(alo) + am.start());
    }
    let lo = scan_pos.saturating_sub(85);
    let win = t.sl(lo, scan_pos);
    let base = t.byte(lo);
    let mut spans: Vec<(usize, usize, &str)> = Vec::new();
    for mm in kor_word_rx().find_iter(win) {
        let w = mm.as_str().trim_matches(|c| c == 'ㆍ' || c == '·');
        if !w.is_empty() {
            spans.push((t.ci(base + mm.start()), t.ci(base + mm.end()), w));
        }
    }
    // #874: 떼어낸 `중`은 인접 검사에서도 제외한다(`갑법 중 제5조`·`기준법 중 제5조`).
    let jung = if spans.last().map_or(false, |s| s.2 == "중") {
        spans.pop()
    } else {
        None
    };
    // 인접 검사: 마지막 이름과 인용 사이에 공백 말고 다른 글자가 없어야 한다 (#861: `갑법. 제5조` 과잉 연결 차단).
    let adjacent = match spans.last() {
        Some(s) => match jung {
            Some(j) => strip(t.sl(s.1, j.0)).is_empty() && strip(t.sl(j.1, scan_pos)).is_empty(),
            None => strip(t.sl(s.1, scan_pos)).is_empty(),
        },
        None => false,
    };
    let mut contig_from = spans.len().saturating_sub(1);
    while contig_from > 0 {
        let gap = t.sl(spans[contig_from - 1].1, spans[contig_from].0);
        if gap.chars().any(|c| {
            matches!(
                c,
                '.' | '。'
                    | ','
                    | '，'
                    | ';'
                    | ':'
                    | '!'
                    | '?'
                    | '('
                    | ')'
                    | '（'
                    | '）'
                    | '['
                    | ']'
                    | '「'
                    | '」'
                    | '『'
                    | '』'
                    | '<'
                    | '>'
                    | '〈'
                    | '〉'
            )
        }) {
            break;
        }
        contig_from -= 1;
    }
    let words: Vec<&str> = if spans.is_empty() {
        Vec::new()
    } else {
        spans[contig_from..].iter().map(|s| s.2).collect()
    };
    for k in (1..=words.len().min(12)).rev() {
        let cand: String = words[words.len() - k..].concat();
        // `갑법의 제5조`·`기준법의 제5조`: 소유격 조사 `의` 가 붙은 덩어리를 벗겨 본다 (#861).
        let mut cands: Vec<String> = vec![cand.clone()];
        if let Some(st) = cand.strip_suffix('의') {
            if !st.is_empty() {
                cands.push(st.to_string());
            }
        }
        for cnd in &cands {
            if !adjacent {
                continue;
            }
            let inb = ctx.has_bare_name(cnd);
            if inb && ends_any(cnd, LAW_SUF) {
                return (vec![cnd.clone()], false);
            }
            if let Some((a, alts)) = alias.get(cnd) {
                // 복합 약칭(`「A」 및 「B」를 이하 "양 법"`)이면 가리킬 수 있는 이름을 모두 낸다 (#628).
                // 먼저 적힌 이름이 주 대상이고 나머지가 alts 다.
                let mut out = vec![a.clone()];
                out.extend(alts.iter().cloned());
                return (out, true);
            }
            if inb && ends_any(cnd, ADM_SUF) {
                return (
                    if ctx.is_dup_name(cnd) {
                        vec![]
                    } else {
                        vec![cnd.clone()]
                    },
                    false,
                );
            }
            // #874: `기준법 시행령 제5조` 처럼 법·영으로 끝나는 줄기 뒤 하위법령은
            // 전체 이름이 컨텍스트에 없어도 줄기(약칭·등록 법령)에 접미사를 붙여 합성한다.
            // 줄기가 어느 쪽도 아니면 미등록 타법으로 보고 합성하지 않는다.
            for suf in ["시행령", "시행규칙"] {
                if let Some(stem) = cnd.strip_suffix(suf) {
                    if stem.is_empty() {
                        continue;
                    }
                    let synth = |base: &str| -> String {
                        if base.ends_with(suf) {
                            base.to_string()
                        } else if suf == "시행규칙" {
                            format!("{}시행규칙", base.strip_suffix("시행령").unwrap_or(base))
                        } else {
                            format!("{base}{suf}")
                        }
                    };
                    if let Some((a, alts)) = alias.get(stem) {
                        let mut out = vec![synth(a)];
                        out.extend(alts.iter().map(|x| synth(x)));
                        return (out, true);
                    }
                    if ctx.has_bare_name(stem) {
                        return (vec![synth(stem)], false);
                    }
                }
            }
        }
    }
    (vec![], false)
}

/// `이 법`·`이 영`·`이 규칙`·`이 조례`·`같은 법` 등이 가리키는 법령 이름 (#628, #861).
/// 시행령·시행규칙·조례시행규칙에서는 자기 문서가 아니라 상위 법령을 가리킨다.
/// 상위 법령 키가 없고 자기 문서가 그 종류도 아니면 `None`(모름)이다. 예전에는 무조건 자기 문서로 푼다.
fn parent_or_self(par: &HashMap<&'static str, String>, r: &str, own: &str) -> Option<String> {
    let key = match r {
        "이법" | "같은법" => "법",
        "이영" | "같은영" => "영",
        "이규칙" | "같은규칙" => "규칙",
        "이조례" => "조례",
        _ => return Some(own.to_string()),
    };
    if let Some(v) = par.get(key) {
        return Some(v.clone());
    }
    if own.is_empty() {
        // 결정례(own_name="")는 자기 문서로 연결하지 않되 인용 레코드는 남긴다(기존 동작).
        return Some(own.to_string());
    }
    let self_ok = match r {
        "이법" | "같은법" => ends_any(own, &["법", "법률"]),
        "이영" | "같은영" => own.ends_with('령'),
        "이규칙" | "같은규칙" => own.ends_with("규칙"),
        "이조례" => own.ends_with("조례"),
        _ => false,
    };
    if self_ok {
        Some(own.to_string())
    } else {
        None
    }
}

/// `「A」 및 「B」` 처럼 바로 앞에 이어진 「」 법령명들 (텍스트 순서).
fn quoted_parallel_before(t: &T, pos: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut end = pos;
    for _ in 0..4 {
        let lo = end.saturating_sub(100);
        let win = t.sl(lo, end);
        let Some(c) = chain_quoted_law_rx().captures(win) else {
            break;
        };
        let m0 = c.get(0).unwrap();
        out.insert(0, norm(&c[1]));
        // 창 안의 글자 자리로 옮긴다
        end = lo + nchars(&win[..m0.start()]);
    }
    out
}

/// `bare_law_before` 를 넓게: `AㆍB 제5조` 처럼 가운뎃점으로 이은 이름을 모두 돌려준다 (#628).
/// #861: 일부만 문맥에 있으면 그 조각(인접한 것)만 쓰고, 가운데가 법령 이름이 아닌 일반명사면
/// 가운뎃점 연쇄를 끊는다(일부 해소 조각을 버리거나 일반명사를 무시하고 병렬 처리하지 않는다).
fn bare_law_names_before<C: CtxAccess>(
    ctx: &C,
    t: &T,
    pos: usize,
    alias: &HashMap<String, (String, Vec<String>)>,
) -> (Vec<String>, bool) {
    let lo = pos.saturating_sub(85);
    let win = t.sl(lo, pos);
    if win.contains('ㆍ') || win.contains('·') {
        if let Some(mm) = kor_word_rx().find_iter(win).last() {
            let raw_w = mm.as_str().trim_matches(|c| c == 'ㆍ' || c == '·');
            let resolves = |p: &str| -> Option<String> {
                let n = norm(p);
                if let Some(a) = alias.get(&n) {
                    return Some(a.0.clone());
                }
                if ctx.lookup_law_for(&n, "").is_some() || ctx.has_fold_name(&n) {
                    return Some(n);
                }
                None
            };
            let lawish = |p: &str| -> bool {
                resolves(p).is_some() || ends_any(&norm(p), LAW_SUF) || ends_any(&norm(p), ADM_SUF)
            };
            // 가운뎃점이 포함된 단일 법령명(`유아교육ㆍ보육법`)이면 쪼개지 않고 단일 법령 경로로 넘긴다 (#861).
            let single_whole = resolves(raw_w).is_some()
                || raw_w
                    .strip_suffix('의')
                    .is_some_and(|st| !st.is_empty() && resolves(st).is_some());
            if !single_whole {
                let mut parts: Vec<&str> =
                    raw_w.split(['ㆍ', '·']).filter(|x| !x.is_empty()).collect();
                if parts.len() >= 2 {
                    let base = t.byte(lo);
                    let adj = strip(t.sl(t.ci(base + mm.end()), pos)).is_empty();
                    if adj {
                        // `갑법ㆍ을법의 제5조` 처럼 맨 끝 조각에 소유격 `의` 가 붙었으면 벗긴다 (#861).
                        if let Some(last) = parts.last_mut() {
                            if !lawish(last) {
                                if let Some(st) = last.strip_suffix('의') {
                                    if !st.is_empty() && lawish(st) {
                                        *last = st;
                                    }
                                }
                            }
                        }
                        // 인용에 인접한 쪽(오른쪽)부터 법령 이름 같은 조각을 모은다.
                        let mut run_start = parts.len();
                        while run_start > 0 && lawish(parts[run_start - 1]) {
                            run_start -= 1;
                        }
                        let run = &parts[run_start..];
                        let resolved: Vec<String> =
                            run.iter().filter_map(|p| resolves(p)).collect();
                        if !resolved.is_empty() {
                            if resolved.len() == run.len() && run.len() >= 2 {
                                // 모든 조각이 법령이면 병렬로 모두 낸다(마지막이 주 대상).
                                return (resolved, false);
                            }
                            // 일부만 알면 인용에 가장 가까운(오른쪽) 해소 조각만 쓴다.
                            return (vec![resolved[resolved.len() - 1].clone()], false);
                        }
                    }
                }
            }
        }
    }
    bare_law_before(ctx, t, pos, alias)
}

/// `“갑법”`·`"갑법"` 로 감싼 법령명을 `「갑법」` 으로 통일한다 (#628).
/// mask_quotes 가 큰따옴표 안을 지우기 전에 불러야 이름이 살아남는다. 이름이 실제 법령이 아니면 그대로 둔다.
fn unify_quoted_law_names<C: CtxAccess>(text: &str, ctx: &C, org: &str) -> Option<String> {
    if !text.contains('“') && !text.contains('"') {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    let mut changed = false;
    for c in quoted_any_law_rx().captures_iter(text) {
        let m0 = c.get(0).unwrap();
        let name = norm(&c[1]);
        if !name.is_empty() && ctx.lookup_law_for(&name, org).is_some() {
            out.push_str(&text[last..m0.start()]);
            out.push('「');
            out.push_str(&c[1]);
            out.push('」');
            last = m0.end();
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    out.push_str(&text[last..]);
    Some(out)
}

/// `alt_laws(text, pos, named, own)`
fn alt_laws(t: &T, pos: usize, named: &[(usize, String)], own: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (p0, nm) in named.iter().rev() {
        if *p0 < pos && nm != own && !out.contains(nm) {
            out.push(nm.clone());
        }
    }
    for c in alt_bare_rx().captures_iter(t.sl(0, pos)) {
        let nm = &c[1];
        if nm != own && !out.iter().any(|x| x == nm) {
            out.push(nm.to_string());
        }
    }
    // 후보를 임의 개수로 자르지 않는다 (#846): 잘린 후보는 소비자(check_ref)가 아예 시도할 수 없다.
    out
}

/// 균형 잡힌 괄호 쌍(`open`..`close`)의 닫는 괄호 직후 바이트 오프셋을 반환한다 (#632).
fn balanced_paren_end(s: &str, open: char, close: char) -> Option<usize> {
    if !s.starts_with(open) {
        return None;
    }
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i + c.len_utf8());
            }
        }
    }
    None
}

/// `의 N` 뒤가 수량·단위(`2분의 1`, `3년`, `2미터`, `300만원` 등)인지 확인한다 (#632, #861).
fn is_spaced_branch_unit_tail(tail: &str) -> bool {
    let c: Vec<char> = tail.chars().take(48).collect();
    relpi::is_branch_unit(&c, 0)
}

/// 목 뒤가 조사 연쇄이거나 글자 경계인지(`목적`·`목록`·`목표` 거부, `목인`·`목에게`·`목보다` 수용) 확인한다 (#632, #861).
fn mok_boundary_ok(tail: &str) -> bool {
    let c: Vec<char> = tail.chars().take(48).collect();
    relpi::is_mok_boundary(&c, 0)
}

/// 조문 본문 첫머리의 `제N조(의M)(제목)` 머리말을 벗긴다 (#632, #861).
/// `own_code` 는 이 조의 코드(`제N조`면 1000*N, `제N조의M`이면 1000*N+M)다. 첫머리의 조 번호가 이 조와
/// 다르면 다른 조를 가리키는 인용이므로 머리말로 벗기지 않는다. 괄호 안이 다른 조문 인용이거나
/// 항·호·목 목록이면 제목이 아니므로 조 번호까지 그대로 남긴다.
fn strip_art_heading<'a>(s: &'a str, own_code: &PInt) -> &'a str {
    if own_code.big.is_some() {
        return s;
    }
    let mut p = s.trim_start_matches(is_space);
    let Some(rest) = p.strip_prefix('제') else {
        return s;
    };
    p = rest.trim_start_matches(is_space);
    let d_end = p
        .find(|c: char| !klaw_xml::py::is_decimal(c))
        .unwrap_or(p.len());
    if d_end == 0 {
        return s;
    }
    let no = dnum(&p[..d_end]);
    p = p[d_end..].trim_start_matches(is_space);
    let Some(rest) = p.strip_prefix('조') else {
        return s;
    };
    let mut p = rest;
    let mut branch = 0i64;
    let after_sp = p.trim_start_matches(is_space);
    let mut consumed_branch_end: Option<usize> = None;
    if let Some(after_ui) = after_sp.strip_prefix('의') {
        let after_ui_sp = after_ui.trim_start_matches(is_space);
        let bd_end = after_ui_sp
            .find(|c: char| !klaw_xml::py::is_decimal(c))
            .unwrap_or(after_ui_sp.len());
        if bd_end > 0 {
            let spaced = after_sp.len() != p.len() || after_ui_sp.len() != after_ui.len();
            let tail = &after_ui_sp[bd_end..];
            if !spaced || !is_spaced_branch_unit_tail(tail) {
                branch = dnum(&after_ui_sp[..bd_end]);
                if branch >= 1000 {
                    return s;
                }
                consumed_branch_end = Some(tail.as_ptr() as usize - s.as_ptr() as usize);
            }
        }
    }
    let code = no.saturating_mul(1000).saturating_add(branch);
    if code != own_code.v {
        return s;
    }
    if let Some(end) = consumed_branch_end {
        p = &s[end..];
    }
    // #874: 머리말은 뒤가 공백·괄호·끝일 때만 벗긴다. `제3조에 따라…`(제3조, 제목 없음)처럼
    // 조사가 바로 붙으면 자기 조 인용이므로 남긴다.
    match p.chars().next() {
        None => return p,
        Some(c) if is_space(c) || c == '(' || c == '（' => {}
        Some(_) => return s,
    }
    let after_sp = p.trim_start_matches(is_space);
    if let Some((open, close)) = after_sp.chars().next().and_then(|c| match c {
        '(' => Some(('(', ')')),
        '（' => Some(('（', '）')),
        _ => None,
    }) {
        if let Some(end) = balanced_paren_end(after_sp, open, close) {
            let inner = &after_sp[open.len_utf8()..end - close.len_utf8()];
            let is_title =
                !art_cite_in_paren_rx().is_match(inner) && parse_unit_list(inner).is_none();
            if is_title {
                return &after_sp[end..];
            }
            // #874: 제목 아닌 괄호면 머리말 번호만 벗기고 괄호부터 남긴다(자기 간선 방지).
            return after_sp;
        }
    }
    p
}

/// `frag_tok_rx` 에 더해 중첩·장문 반각/전각 괄호 설명도 제거한다 (#632).
fn strip_frag_toks(s: &str) -> String {
    let mut no_parens = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < s.len() {
        let rest = &s[i..];
        if let Some((open, close)) = rest.chars().next().and_then(|c| match c {
            '(' => Some(('(', ')')),
            '（' => Some(('（', '）')),
            _ => None,
        }) {
            if let Some(end) = balanced_paren_end(rest, open, close) {
                if rest[..end].chars().count() <= 200 {
                    i += end;
                    continue;
                }
            }
        }
        let ch = rest.chars().next().unwrap();
        no_parens.push(ch);
        i += ch.len_utf8();
    }
    frag_tok_rx().replace_all(&no_parens, "").into_owned()
}

pub struct CiteMatch<'h> {
    pub start: usize,
    pub end: usize,
    pub law: Option<&'h str>,
    pub rel: Option<&'h str>,
    pub a: &'h str,
    pub ab: Option<&'h str>,
    pub p: Option<&'h str>,
    pub i: Option<&'h str>,
    pub ib: Option<&'h str>,
    pub m: Option<&'h str>,
}

fn take_ws_bytes(s: &str, mut pos: usize) -> usize {
    for (off, c) in s[pos..].char_indices() {
        if !is_space(c) {
            return pos + off;
        }
    }
    pos = s.len();
    pos
}

fn take_dec_bytes(s: &str, pos: usize) -> Option<(usize, usize)> {
    let rest = &s[pos..];
    let len = rest
        .find(|c: char| !klaw_xml::py::is_decimal(c))
        .unwrap_or(rest.len());
    if len == 0 {
        None
    } else {
        Some((pos, pos + len))
    }
}

/// `pos` 뒤의 `(?:\s*의\s*(\d+))?` 를 파싱한다. 공백이 끼인 경우 분수·수량 단위 가드를 적용한다.
fn parse_branch<'h>(text: &'h str, pos: usize) -> Option<(&'h str, usize)> {
    let p1 = take_ws_bytes(text, pos);
    let after_ui = text[p1..].strip_prefix('의')?;
    let ui_end = p1 + '의'.len_utf8();
    let p2 = take_ws_bytes(text, ui_end);
    let _ = after_ui;
    let (ds, de) = take_dec_bytes(text, p2)?;
    let spaced = p1 > pos || p2 > ui_end;
    if spaced && is_spaced_branch_unit_tail(&text[de..]) {
        return None;
    }
    Some((&text[ds..de], de))
}

/// `pos` 뒤의 선택적 `항`/`호`/`목` 꼬리를 파싱한다.
fn parse_cite_tail<'h>(
    text: &'h str,
    mut pos: usize,
) -> (
    Option<&'h str>,
    Option<&'h str>,
    Option<&'h str>,
    Option<&'h str>,
    usize,
) {
    let mut p_val = None;
    let mut i_val = None;
    let mut ib_val = None;
    let mut m_val = None;

    // (?:\s*제\s*(\d+)\s*항)?
    {
        let p1 = take_ws_bytes(text, pos);
        if text[p1..].starts_with('제') {
            let p2 = take_ws_bytes(text, p1 + '제'.len_utf8());
            if let Some((ds, de)) = take_dec_bytes(text, p2) {
                let p3 = take_ws_bytes(text, de);
                if text[p3..].starts_with('항') {
                    p_val = Some(&text[ds..de]);
                    pos = p3 + '항'.len_utf8();
                }
            }
        }
    }

    // (?:\s*제\s*(\d+)\s*호(?:\s*의\s*(\d+))?)?
    {
        let p1 = take_ws_bytes(text, pos);
        if text[p1..].starts_with('제') {
            let p2 = take_ws_bytes(text, p1 + '제'.len_utf8());
            if let Some((ds, de)) = take_dec_bytes(text, p2) {
                let p3 = take_ws_bytes(text, de);
                if text[p3..].starts_with('호') {
                    i_val = Some(&text[ds..de]);
                    pos = p3 + '호'.len_utf8();
                    if let Some((ib, end_ib)) = parse_branch(text, pos) {
                        ib_val = Some(ib);
                        pos = end_ib;
                    }
                }
            }
        }
    }

    // (?:\s*(목 글자 28자 GANADA)\s*목)? (#861: `[가-하]` 유니코드 범위가 아니라 GANADA 28자다)
    {
        let p1 = take_ws_bytes(text, pos);
        if let Some(ch) = text[p1..].chars().next() {
            if relpi::GANADA.contains(ch) {
                let ch_end = p1 + ch.len_utf8();
                let p2 = take_ws_bytes(text, ch_end);
                if text[p2..].starts_with('목') {
                    let mok_end = p2 + '목'.len_utf8();
                    // #861: 공백 여부와 무관하게 목 뒤 경계를 본다(`가목적`·`가 목적` 모두 거부).
                    if mok_boundary_ok(&text[mok_end..]) {
                        m_val = Some(&text[p1..ch_end]);
                        pos = mok_end;
                    }
                }
            }
        }
    }

    (p_val, i_val, ib_val, m_val, pos)
}

/// CITE.finditer(text): 뒤보기·가지번호·장문/중첩 조문 제목 괄호·공백 표기·경계 가드를 처리한다 (#632).
pub fn cite_iter<'h>(text: &'h str) -> Vec<CiteMatch<'h>> {
    let rx = cite_rx();
    let mut out = Vec::new();
    let mut pos = 0;
    while pos <= text.len() {
        let Some(c) = rx.captures_at(text, pos) else {
            break;
        };
        let m = c.get(0).unwrap();
        if let Some(rel) = c.name("rel") {
            // '같은…' 이 아닌 갈래(이 법·법·영·규칙·조례)는 앞 글자가 한글이면 안 된다
            if !rel.as_str().starts_with('같') {
                if let Some(p) = text[..m.start()].chars().next_back() {
                    if is_hangul(p) {
                        // #861: 거절한 rel 토막 전체만 건너뛴다. `건축법 시행령 제5조` 에서 `법 시행령` 이
                        // 거절된 뒤 `시행령` 만 다시 잡아 상대 갈래로 삼키는 것을 막고, `기준법 제14조` 의
                        // `제14조` 인용은 살린다.
                        pos = rel.end();
                        continue;
                    }
                }
            }
        }
        let mut end = m.end();
        let ab = if let Some((b, b_end)) = parse_branch(text, end) {
            end = b_end;
            Some(b)
        } else {
            None
        };
        // 선택적 조문 제목 괄호: 반각·전각·중첩·장문(<=200자) 지원, 내부에 타 조문 인용이 있으면 삼키지 않음
        let ws_after = take_ws_bytes(text, end);
        let rest_after = &text[ws_after..];
        if let Some((open, close)) = rest_after.chars().next().and_then(|ch| match ch {
            '(' => Some(('(', ')')),
            '（' => Some(('（', '）')),
            _ => None,
        }) {
            if let Some(p_end) = balanced_paren_end(rest_after, open, close) {
                let inner = &rest_after[open.len_utf8()..p_end - close.len_utf8()];
                let inner_chars = inner.chars().count();
                if (1..=200).contains(&inner_chars) && !inner.contains("다.") {
                    let cand_end = ws_after + p_end;
                    // #861: 짧은 반각 괄호라도 안에 다른 조문 인용(`제6조`, `제9조에 따른 기준`)이 있으면
                    // 제목 괄호로 삼키지 않는다. 예전에는 40자 이하 반각 괄호를 무조건 제목으로 보았다.
                    if ws_after == end {
                        if !art_cite_in_paren_rx().is_match(inner) {
                            end = cand_end;
                        }
                    } else if !art_cite_in_paren_rx().is_match(inner) {
                        let (tp, ti, _, tm, _) = parse_cite_tail(text, cand_end);
                        if tp.is_some()
                            || ti.is_some()
                            || tm.is_some()
                            || parse_unit_list(inner).is_some()
                        {
                            end = cand_end;
                        }
                    }
                }
            }
        }
        let (mut p, mut i, mut ib, mut m_mok, mut final_end) = parse_cite_tail(text, end);
        // #874: 항·호 뒤 괄호 병렬(`제3조제1항(제1호·제2호)가목`)도 인용 구간에 포함한다.
        // 목록이 아닌 괄호는 건드리지 않고, 괄호 뒤 꼬리(목 등)는 병합한다.
        for _ in 0..4 {
            let ws = take_ws_bytes(text, final_end);
            let rest = &text[ws..];
            let Some((open, close)) = rest.chars().next().and_then(|ch| match ch {
                '(' => Some(('(', ')')),
                '（' => Some(('（', '）')),
                _ => None,
            }) else {
                break;
            };
            let Some(p_end) = balanced_paren_end(rest, open, close) else {
                break;
            };
            let inner = &rest[open.len_utf8()..p_end - close.len_utf8()];
            if parse_unit_list(inner).is_none() {
                break;
            }
            let (tp, ti, tib, tm, te) = parse_cite_tail(text, ws + p_end);
            if tp.is_some() {
                p = tp;
            }
            if ti.is_some() {
                i = ti;
                ib = tib;
            }
            if tm.is_some() {
                m_mok = tm;
            }
            final_end = te.max(ws + p_end);
        }
        pos = final_end;
        out.push(CiteMatch {
            start: m.start(),
            end: final_end,
            law: c.name("law").map(|x| x.as_str()),
            rel: c.name("rel").map(|x| x.as_str()),
            a: c.name("a").unwrap().as_str(),
            ab,
            p,
            i,
            ib,
            m: m_mok,
        });
    }
    out
}

/// `units(law)`: (조코드, 항번호, 호번호, 텍스트, 조별 기준 법령명, 호 그룹)
/// 호 본문과 그 목들은 같은 호 그룹을 공유해 인용 사슬 상태를 이어받는다 (#874).
fn units(
    l: &Law,
) -> Vec<(
    &PInt,
    &PInt,
    PIntRef<'_>,
    String,
    Option<&str>,
    Option<usize>,
)> {
    let mut out = Vec::new();
    let mut group = 0usize;
    for a in &l.articles {
        // 시행 전(future)·효력 만료 조는 현행 참조 추출 대상이 아니다 (#840).
        if !l.art_live(a) {
            continue;
        }
        let a_own = a.own_name.as_deref().filter(|s| !s.is_empty());
        let h = strip_art_heading(&a.text, &a.code).to_string();
        out.push((&a.code, &ZERO, PIntRef::Zero, h, a_own, None));
        for p in &a.paras {
            if p.deleted || l.expired_at(a.code.v, p.no.v, 0) {
                continue;
            }
            out.push((&a.code, &p.no, PIntRef::Zero, p.text.clone(), a_own, None));
            for it in &p.items {
                // 삭제된 호와 그 목은 본문이 남아 있어도 인용으로 풀지 않는다 (#633, #762). 만료된 호도 뺀다 (#840).
                if it.deleted || l.expired_at(a.code.v, p.no.v, it.no.v) {
                    continue;
                }
                // #874: 목을 호 본문과 따로 단위로 둔다. `이 목에서` 약칭이 옆 목으로 새지 않는다.
                group += 1;
                out.push((
                    &a.code,
                    &p.no,
                    PIntRef::Some(&it.no),
                    it.text.clone(),
                    a_own,
                    Some(group),
                ));
                for sb in it.subs.iter().filter(|sb| !sb.deleted) {
                    out.push((
                        &a.code,
                        &p.no,
                        PIntRef::Some(&it.no),
                        sb.text.clone(),
                        a_own,
                        Some(group),
                    ));
                }
            }
        }
    }
    out
}

static ZERO: PInt = PInt { v: 0, big: None };

#[derive(Clone, Copy)]
enum PIntRef<'a> {
    Zero,
    Some(&'a PInt),
}
impl<'a> PIntRef<'a> {
    fn get(&self) -> &'a PInt {
        match self {
            PIntRef::Zero => &ZERO,
            PIntRef::Some(p) => p,
        }
    }
}

// ------------------------------------------------------------ 출력 레코드

pub enum Extra {
    Explicit,
    Doubt(&'static str),
    Bare,
    SameLaw,
    Alts(Vec<String>),
    Amb(&'static str),
    Relative,
    Range,
    Subs(Vec<[String; 2]>),
}

pub struct Ref {
    pub src_art: PInt,
    pub src_para: PInt,
    pub src_item: PInt,
    pub dst_name: String,
    pub dst_art: i64,
    pub dst_para: i64,
    pub dst_item: i64,
    pub dst_mok: i64,
    pub quote: String,
    pub dst: Option<String>,
    pub extra: Vec<Extra>,
}

pub struct Deleg {
    pub art: PInt,
    pub para: PInt,
    pub to: String,
    pub quote: String,
}

pub struct Annex {
    pub art: PInt,
    pub para: PInt,
    pub item: PInt,
    pub kind: i64,
    pub annex: Int,
    pub quote: String,
    pub to: Option<String>,
}

/// 법령 하나의 결과. junyong 은 refs 의 자리(파이썬에서는 같은 dict 객체).
pub struct LawOut {
    /// 원본 법령의 klaw-spec 정규 타입 `RecordId` 해시 참조 (#2).
    /// 소비자가 줄 위치가 아니라 정체성·판본으로 결과를 원본 법령에 대조할 수 있게
    /// `resolve_one_inner` 단일 생성 지점에서 원본 `Law::record_id` 로 채운다.
    /// 직렬화 산출물에는 싣지 않으므로 기존 출력 바이트는 바뀌지 않는다.
    pub record_id: klaw_spec::RecordId,
    pub refs: Vec<Ref>,
    pub deleg: Vec<Deleg>,
    pub junyong: Vec<usize>,
}

/// 파이썬 json.dumps(ensure_ascii=False) 의 문자열.
pub fn json_str(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn kv_str(out: &mut String, k: &str, v: &str) {
    out.push_str(", ");
    json_str(out, k);
    out.push_str(": ");
    json_str(out, v);
}
fn kv_int(out: &mut String, k: &str, v: i64) {
    out.push_str(", ");
    json_str(out, k);
    out.push_str(": ");
    out.push_str(&v.to_string());
}
fn kv_pint(out: &mut String, k: &str, v: &PInt) {
    out.push_str(", ");
    json_str(out, k);
    out.push_str(": ");
    v.write(out);
}

/// `{"kind": ...}` 꼬리표 없이 dict 하나를 한 줄로.
pub fn write_ref(out: &mut String, lid: &str, lname: &str, r: &Ref) {
    out.push_str("{\"src\": ");
    json_str(out, lid);
    kv_str(out, "src_name", lname);
    kv_pint(out, "src_art", &r.src_art);
    kv_pint(out, "src_para", &r.src_para);
    kv_pint(out, "src_item", &r.src_item);
    kv_str(out, "dst_name", &r.dst_name);
    kv_int(out, "dst_art", r.dst_art);
    kv_int(out, "dst_para", r.dst_para);
    kv_int(out, "dst_item", r.dst_item);
    kv_int(out, "dst_mok", r.dst_mok);
    kv_str(out, "quote", &r.quote);
    out.push_str(", \"dst\": ");
    match &r.dst {
        Some(d) => json_str(out, d),
        None => out.push_str("null"),
    }
    for e in &r.extra {
        match e {
            Extra::Explicit => out.push_str(", \"explicit\": true"),
            Extra::Doubt(s) => kv_str(out, "doubt", s),
            Extra::Bare => out.push_str(", \"bare\": true"),
            Extra::SameLaw => out.push_str(", \"same_law\": true"),
            Extra::Alts(v) => {
                out.push_str(", \"alts\": [");
                for (k, s) in v.iter().enumerate() {
                    if k > 0 {
                        out.push_str(", ");
                    }
                    json_str(out, s);
                }
                out.push(']');
            }
            Extra::Amb(s) => kv_str(out, "amb", s),
            Extra::Relative => out.push_str(", \"relative\": true"),
            Extra::Range => out.push_str(", \"range\": true"),
            Extra::Subs(v) => {
                out.push_str(", \"subs\": [");
                for (k, [a, b]) in v.iter().enumerate() {
                    if k > 0 {
                        out.push_str(", ");
                    }
                    out.push('[');
                    json_str(out, a);
                    out.push_str(", ");
                    json_str(out, b);
                    out.push(']');
                }
                out.push(']');
            }
        }
    }
    out.push_str("}\n");
}

pub fn write_deleg(out: &mut String, lid: &str, lname: &str, d: &Deleg) {
    out.push_str("{\"law\": ");
    json_str(out, lid);
    kv_str(out, "law_name", lname);
    kv_pint(out, "art", &d.art);
    kv_pint(out, "para", &d.para);
    kv_str(out, "to", &d.to);
    kv_str(out, "quote", &d.quote);
    out.push_str("}\n");
}

pub fn write_annex(out: &mut String, lid: &str, lname: &str, a: &Annex) {
    out.push_str("{\"law\": ");
    json_str(out, lid);
    kv_str(out, "law_name", lname);
    kv_pint(out, "art", &a.art);
    kv_pint(out, "para", &a.para);
    kv_pint(out, "item", &a.item);
    kv_int(out, "kind", a.kind);
    out.push_str(", \"annex\": ");
    a.annex.write(out);
    kv_str(out, "quote", &a.quote);
    if let Some(to) = &a.to {
        kv_str(out, "to", to);
    }
    out.push_str("}\n");
}

// ------------------------------------------------------------ _resolve_one_law

/// spans·anchors 의 한 칸: (시작, 끝, 대상, 조, 항, 호, 목, 단위). 위치는 글자 단위.
#[derive(Clone)]
struct Anchor {
    s: usize,
    e: usize,
    tgt: Option<String>,
    art: i64,
    para: i64,
    item: i64,
    mok: i64,
    unit: u8,
}

fn truthy(s: &Option<String>) -> bool {
    s.as_ref().map_or(false, |x| !x.is_empty())
}

/// 조약 본문에서 `이 협약 제5조`·`본 협정 제3조`의 조약 종류 추출 (`(?<![가-힣])` 수동 검사).
fn this_treaty_before<'a>(t: &'a T<'a>, pos: usize) -> Option<&'a str> {
    let lo = pos.saturating_sub(14);
    let win = t.sl(lo, pos);
    let caps = this_treaty_tail_rx().captures(win)?;
    let m0 = caps.get(0).unwrap();
    let abs_start = t.ci(t.byte(lo) + m0.start());
    if abs_start > 0
        && t.sl(abs_start - 1, abs_start)
            .chars()
            .next()
            .is_some_and(is_hangul)
    {
        return None;
    }
    caps.get(1).map(|m| m.as_str())
}

/// 조약 본문에서 타 조약 인용(`헌장 제3조`, `빈 협약 제5조`) 여부 (`(?<!이 )(?<!이)(?<!본 )(?<!본)` 수동 검사).
fn is_other_treaty_before(t: &T<'_>, pos: usize) -> bool {
    let lo = pos.saturating_sub(32);
    let win = t.sl(lo, pos);
    let Some(m0) = other_treaty_tail_rx().find(win) else {
        return false;
    };
    let abs_start = t.ci(t.byte(lo) + m0.start());
    let prev1 = if abs_start >= 1 {
        t.sl(abs_start - 1, abs_start)
    } else {
        ""
    };
    if prev1 == "이" || prev1 == "본" {
        return false;
    }
    let prev2 = if abs_start >= 2 {
        t.sl(abs_start - 2, abs_start)
    } else {
        ""
    };
    if prev2 == "이 " || prev2 == "본 " {
        return false;
    }
    true
}

/// 별표·서식 본문의 인용 하나를 현행 조로 단정할 수 없는 까닭 (`kdocs.annex_doubt`).
fn annex_doubt(
    t: &T<'_>,
    text: &str,
    start: usize,
    end: usize,
    has_rel: bool,
) -> Option<&'static str> {
    if old_before_rx().is_match(t.sl(start.saturating_sub(12), start))
        || old_after_rx().is_match(t.sl(end, end + 110))
    {
        return Some("oldVersion");
    }
    if t.sl(end, end + 1).starts_with('항') && garbled_branch_rx().is_match(t.sl(start, end)) {
        return Some("garbled");
    }
    if has_rel {
        let cite_head = t.sl(start, end).trim_start();
        if cite_head.starts_with("같은") || cite_head.starts_with('동') {
            let prefix = &text[..t.byte(start)];
            if let Some(q) = prefix.rfind('「') {
                let seg = &prefix[q..];
                if seg.matches(')').count() > seg.matches('(').count() {
                    return Some("sameLaw");
                }
            }
        }
    }
    None
}

struct Mk<'a, C: CtxAccess> {
    ctx: &'a C,
    lid: &'a str,
    doc: &'a str,
    own: String,
    own_override: bool,
    src_org: &'a str,
    refs: Vec<Ref>,
}

impl<'a, C: CtxAccess> Mk<'a, C> {
    #[allow(clippy::too_many_arguments)]
    fn mkref(
        &mut self,
        code: &PInt,
        pno: &PInt,
        ino: &PInt,
        t: &T,
        m0: usize,
        m1: usize,
        target: &str,
        art: i64,
        para: i64,
        item: i64,
        mok: i64,
    ) -> Option<usize> {
        if item / 1000 > 300 || para > 100 || art / 1000 > 2000 {
            return None;
        }
        // `own_override` 가 켜진 보조 문서(별표·신구법·삼단비교·연계조문 및 결정례 own_name="")는
        // 자기 자신(`self.lid`)이 아닌 컨텍스트 속 원 법령(빈 이름이면 None)으로 연결한다.
        let dst = if target == self.own && !self.own_override {
            Some(self.lid.to_string())
        } else {
            self.ctx.lookup_law_for(target, self.src_org)
        };
        // 조약의 '가.'(목 자리)는 항 바로 아래의 호 자리로 옮긴다 (`klawc.py:576`).
        let (dst_item, dst_mok) = if self.doc == "trty" && mok != 0 && item == 0 {
            (mok * 1000, 0)
        } else {
            (item, mok)
        };
        self.refs.push(Ref {
            src_art: code.clone(),
            src_para: pno.clone(),
            src_item: ino.clone(),
            dst_name: target.to_string(),
            dst_art: art,
            dst_para: para,
            dst_item,
            dst_mok,
            quote: t.sl(m0.saturating_sub(30), m1 + 30).to_string(),
            dst,
            extra: Vec::new(),
        });
        Some(self.refs.len() - 1)
    }
}

/// 목 사슬에서 이어받은 표시(doubt·bare·sameLaw)를 다음 인용에 옮긴다 (#639).
fn push_carry(extra: &mut Vec<Extra>, doubt: Option<&'static str>, bare: bool, same_law: bool) {
    if let Some(why) = doubt {
        extra.push(Extra::Doubt(why));
    }
    if bare {
        extra.push(Extra::Bare);
    }
    if same_law {
        extra.push(Extra::SameLaw);
    }
}

/// 인용이 제외 괄호 안에 있는가 (#24): `(제3호를 제외한다)`,
/// `(제3호에 해당되는 사업자는 제외한다)` 처럼 괄호가 인용 단위를 적용
/// 범위에서 빼는 표기다. 이런 인용은 실체 인용이 아니라 제외 대상의
/// 지시이므로 전개하지 않는다. 괄호 밖 제외 서술(`제3호를 제외한다`)과,
/// 제외 서술 뒤에 오는 인용(`(제3호를 제외하고 제4호를 적용한다)`의 제4호),
/// 중첩 괄호 안의 제외 서술(`(제3호(종전 규정은 제외한다)에 따른다)`)은
/// 실체 인용으로 남긴다. 제외를 부정하거나(`제외하지 아니한다`,
/// `제외 대상이 아니다`) 포함 연결형이 먼저 오는 경우
/// (`(제3호를 포함하고 제4호는 제외한다)`의 제3호)도 실체 인용이다.
/// 제외 대상을 수식하는 `포함하는`·`포함하여`는 제외로 남긴다.
/// 괄호를 400자 안에서 찾지 못하면 종전대로 전개한다.
fn in_exclusion_paren(t: &T, m_start: usize, m_end: usize) -> bool {
    const WIN: usize = 400;
    let lo = m_start.saturating_sub(WIN);
    let hi = m_end + WIN;
    let chars: Vec<char> = t.sl(lo, hi).chars().collect();
    let s = m_start - lo;
    let e = m_end - lo;
    // 인용을 감싸는 여는 괄호: 뒤로 가며 짝이 맞는 닫는 괄호를 건너뛴다.
    let mut depth = 0usize;
    let mut open = None;
    for i in (0..s).rev() {
        match chars[i] {
            ')' | '）' => depth += 1,
            '(' | '（' => {
                if depth == 0 {
                    open = Some(i);
                    break;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    if open.is_none() {
        return false;
    }
    // 같은 괄호의 닫는 자리와, 그 사이 깊이 0 에서의 `제외` 등장 위치.
    let mut depth = 0usize;
    let mut excl_at = None;
    let mut close_at = None;
    let mut i = e;
    while i < chars.len() {
        match chars[i] {
            '(' | '（' => depth += 1,
            ')' | '）' => {
                if depth == 0 {
                    close_at = Some(i);
                    break;
                }
                depth -= 1;
            }
            '제' if depth == 0 && excl_at.is_none() && chars.get(i + 1) == Some(&'외') => {
                excl_at = Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    let Some(close_at) = close_at else {
        return false;
    };
    let Some(excl_at) = excl_at else {
        return false;
    };
    // 제외 부정 가드 (#24 blk1): `제외하지 아니한다`, `제외 대상이 아니다`
    // 처럼 첫 제외 서술 자체가 부정되면 이 인용은 실체 인용이다. 뒤에
    // 실제 제외가 따로 있어도(`제외하지 아니하고 제4호는 제외한다`) 그
    // 제외는 뒤 인용의 몫이라 앞 인용을 접지 않는다. 판정은 첫 제외
    // 바로 뒤 꼬리만 본다(뒤 절의 부정을 끌어오지 않는다).
    let tail: String = chars[excl_at..close_at]
        .iter()
        .filter(|c| !c.is_whitespace())
        .collect();
    const NEGATED: &[&str] = &[
        "제외하지아니",
        "제외하지않",
        "제외하지는아니",
        "제외하지는않",
        "제외하지못",
        "제외되지아니",
        "제외되지않",
        "제외대상이아니",
        "제외대상은아니",
        "제외대상에해당하지",
        "제외대상에해당되지",
        "제외에해당하지",
        "제외에해당되지",
        "제외하는것은아니",
        "제외하는것이아니",
        "제외한다고볼수없",
        "제외한다고할수없",
        "제외로보지아니",
        "제외로보지않",
        "제외로볼수없",
        "제외할수없",
    ];
    if NEGATED.iter().any(|k| tail.starts_with(k)) {
        return false;
    }
    // 인용 뒤 제외 서술 사이에 적용·준용·포함 서술이나 단서가 끼면, 제외는
    // 다른 대상을 빼는 별도 절이고 이 인용은 실체 인용이다
    // (`(제3호를 적용하고 제4호는 제외한다)`,
    // `(제3호를 포함하고 제4호는 제외한다)`의 제3호). 포함 가드는 연결형
    // `포함하고`·`포함하며`만 본다 (#24 blk1): `포함하는 사업자는 제외한다`,
    // `포함하여 … 사업자는 제외한다` 는 제외 대상을 수식하는 말이라 이
    // 인용을 실체로 만들지 않는다.
    let between: String = chars[e..excl_at].iter().collect();
    !["적용하", "준용하", "포함하고", "포함하며", "다만", "그러나"]
        .iter()
        .any(|k| between.contains(k))
}

/// 조사 자리로 볼 수 있는 형태소 (#230 validNB3): 한 글자 조사와 복수
/// 글자 조사(`만으로는`·`에서는`·`까지`·`조차`)를 모두 인정한다.
const PARTICLE_FORMS: &[&str] = &[
    "을",
    "를",
    "은",
    "는",
    "이",
    "가",
    "에",
    "도",
    "만",
    "만으로는",
    "에서는",
    "까지",
    "조차",
];

/// 간격 전체가 조사 사슬인가. 백트래킹으로 한 글자·복수 글자 조합을 확인
/// 하고, 빈 문자열은 거부한다(조사 없는 간격).
fn particle_chain_all(s: &str) -> bool {
    PARTICLE_FORMS.iter().any(|p| {
        s.strip_prefix(p)
            .is_some_and(|rest| rest.is_empty() || particle_chain_all(rest))
    })
}

/// 제외 부정·포함 앵커와 뒤 상대 인용 사이의 간격이 같은 절 안 사슬인가 (#24 blk2).
///
/// `(제3호를 제외하지 아니하고 제4호를 적용한다)`, `(제3호를 포함하고
/// 제4호 …)` 처럼 제외를 부정하거나 포함 서술을 앞세운 앵커는 실체 인용으로
/// 남는데, 뒤 인용도 그 연결형 바로 뒤에서 이어지면 앞 인용의 대상·항을
/// 이어받아야 한다(제4호 소실 방지). 제외 술어 앞에는 조사만 오고, 절
/// 경계(`… 사업자는 다음 각 호 중 제4호`)·문장 경계(`.`)는 넘지 않는다.
/// 보조사 `도`·`만`(`제3호도 제외하지 아니하고`)과 짧은 주어 수식
/// `의 규정`+조사(`제3호의 규정은 제외하지 아니하고`)도 조사 자리로 본다
/// (#220 validNB). 잔여 복수 조사 형태 `만으로는`·`까지`·`조차`·`에서는`
/// (`제3호만으로는 제외하지 아니하고`)도 조사 자리로 본다(#230 validNB3).
/// `의 규정` 접두는 한 번만 걷는다: 반복 수식 `의 규정의 규정은`은 사슬을
/// 잇지 않는다(#230 validNB2).
fn neg_incl_anchor_gap_ok(gap: &str) -> bool {
    if gap.contains('.') || gap.contains('。') {
        return false;
    }
    let norm: String = gap
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',' && *c != '，')
        .map(|c| if c == '）' { ')' } else { c })
        .collect();
    let particle_only = |before: &str| {
        let b = before.strip_prefix("의규정").unwrap_or(before);
        particle_chain_all(b)
    };
    // 포함 연결형: `제3호를 포함하고`·`제3호를 포함하며` 뒤 인용.
    if let Some(at) = norm.rfind("포함") {
        if particle_only(&norm[..at])
            && matches!(
                &norm[at + "포함".len()..],
                "하고" | "하며" | "하고는" | "하고서"
            )
        {
            return true;
        }
    }
    // 제외 부정 연결형: `제외하지 아니하고/아니하며/않고/않으며`,
    // `제외 대상이 아니고/아니며` 꼴. `제외하지 아니한다) 및` 병렬도 잇는다.
    let Some(at) = norm.rfind("제외") else {
        return false;
    };
    if !particle_only(&norm[..at]) {
        return false;
    }
    let rest = &norm[at + "제외".len()..];
    const NEG_STEMS: &[&str] = &[
        "하지아니",
        "하지않",
        "하지는아니",
        "하지는않",
        "하지못",
        "되지아니",
        "되지않",
        "대상이아니",
        "대상은아니",
        "대상에해당하지",
        "대상에해당되지",
        "에해당하지",
        "에해당되지",
        "하는것은아니",
        "하는것이아니",
    ];
    const CONNS: &[&str] = &["하고", "하며", "하여", "고", "으며", "고는", "고서"];
    const PAR_CONNS: &[&str] = &["", "및", "또는", "와", "과", "그리고"];
    NEG_STEMS.iter().any(|stem| {
        let Some(tail) = rest.strip_prefix(stem) else {
            return false;
        };
        CONNS.contains(&tail)
            || tail
                .strip_prefix("한다)")
                .is_some_and(|t| PAR_CONNS.contains(&t))
            || tail
                .strip_prefix("함)")
                .is_some_and(|t| PAR_CONNS.contains(&t))
    })
}

/// 제외 앵커와 뒤 상대 인용 사이의 간격이 같은 절 안 사슬인가 (#24 blk2).
///
/// 의도 케이스만 잇는다: 괄호 안 `(제3호를 제외하고 제4호 …)` 처럼 제외
/// 연결형 바로 뒤에 인용이 오거나, `(제3호를 제외한다) 및 제4호` 처럼
/// 닫는 괄호 바로 뒤 병렬 연결어로 인용이 이어지는 경우다. 제외 대상
/// 수식구(`제3호에 해당되는 사업자는 제외한다) 및 …`)는 제외 앞이라
/// 허용한다. 반대로 `각 호(제3호를 제외한다)의 사업자는 다음 각 호 중
/// 제4호` 처럼 닫는 괄호 뒤에 절 경계가 끼면 앞 법령으로 귀속하지
/// 않는다. 문장 경계(`.`)를 넘는 사슬도 잇지 않는다(validNB6).
fn excl_anchor_gap_ok(gap: &str) -> bool {
    if gap.contains('.') || gap.contains('。') {
        return false;
    }
    let norm: String = gap
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',' && *c != '，')
        .map(|c| if c == '）' { ')' } else { c })
        .collect();
    let Some(at) = norm.rfind("제외") else {
        return false;
    };
    // 제외보다 앞에 닫는 괄호가 있으면, 그 뒤부터 제외까지는 조사뿐이어야
    // 한다(중첩 괄호 수식). `제외한다)의 사업자는 … 제외…` 처럼 절이
    // 새로 시작된 뒤의 제외로는 앞 앵커를 잇지 않는다.
    if let Some(close) = norm[..at].rfind(')') {
        let after_close = &norm[close + 1..at];
        if !after_close
            .chars()
            .all(|c| matches!(c, '을' | '를' | '은' | '는' | '이' | '가'))
        {
            return false;
        }
    }
    matches!(
        &norm[at + "제외".len()..],
        "하고"
            | "하며"
            | "하여"
            | "하고는"
            | "하고서"
            | "한"
            | "한뒤"
            | "한후"
            | "한뒤에"
            | "한후에"
            | "한다)"
            | "한다)및"
            | "한다)또는"
            | "한다)와"
            | "한다)과"
            | "한다)그리고"
            | "함)"
            | "함)및"
            | "함)또는"
            | "함)와"
            | "함)과"
    )
}

/// 직전 인용과 이번 인용 사이의 범위(`부터 … 까지`, `~`) 중간 단위를 전개한다 (#582, #861).
/// `prev_idx` 의 인용에서 `new_idx` 의 인용까지 조 범위 또는 같은 조 안 항·호 범위를 채우고, 만든 중간 인용의 자리들을 돌려준다.
#[allow(clippy::too_many_arguments)]
fn expand_chained_range<C: CtxAccess>(
    mk: &mut Mk<C>,
    code: &PInt,
    pno: &PInt,
    ino: &PInt,
    t: &T,
    m_start: usize,
    m_end: usize,
    target_name: &str,
    prev_target_name: &str,
    prev_idx: usize,
    new_idx: usize,
    junyong_ok: bool,
    subs: &[[String; 2]],
    cite_jun: &mut Vec<usize>,
) -> Vec<usize> {
    let mut made: Vec<usize> = Vec::new();
    let range_flags: Vec<Extra> = mk.refs[new_idx]
        .extra
        .iter()
        .filter_map(|e| match e {
            Extra::Explicit => Some(Extra::Explicit),
            Extra::Doubt(w) if matches!(*w, "oldVersion" | "sameLaw") => Some(Extra::Doubt(w)),
            Extra::Bare => Some(Extra::Bare),
            Extra::SameLaw => Some(Extra::SameLaw),
            _ => None,
        })
        .collect();
    let (p_dst, p_art, p_para, p_item) = {
        let p = &mk.refs[prev_idx];
        (p.dst.clone(), p.dst_art, p.dst_para, p.dst_item)
    };
    let (r_dst, r_art, r_para, r_item, r_mok) = {
        let r = &mk.refs[new_idx];
        (r.dst.clone(), r.dst_art, r.dst_para, r.dst_item, r.dst_mok)
    };
    let mut mid_units: Vec<(i64, i64)> = Vec::new(); // (조, 항, 호) 를 (조 or 호)로 담아 아래에서 나눈다
    let mut mid_arts: Vec<i64> = Vec::new();
    if truthy(&r_dst)
        && p_dst == r_dst
        && !(p_para != 0 || p_item != 0 || r_para != 0 || r_item != 0)
    {
        let (lo, hi) = (p_art, r_art);
        let dst = r_dst.as_ref().unwrap();
        // 모호한 id 의 공통 조만 쓰는 규칙과 증인 기록은 `range_labels` 가 함께 맡는다 (#388).
        for c in mk.ctx.range_labels(dst, lo, hi) {
            if c != lo && c != hi {
                mid_arts.push(c);
            }
        }
    } else if prev_target_name == target_name && p_art == r_art && r_mok == 0 {
        if p_item == 0 && r_item == 0 && p_para > 0 && p_para < r_para && r_para - p_para <= 200 {
            for mp in (p_para + 1)..r_para {
                mid_units.push((mp, 0));
            }
        } else if p_para == r_para && p_item > 0 && p_item < r_item {
            for mi in mid_item_codes(p_item, r_item) {
                mid_units.push((r_para, mi));
            }
        }
    }
    let mut push_mid = |mk: &mut Mk<C>, dst_art: i64, mp: i64, mi: i64, made: &mut Vec<usize>| {
        if let Some(r2) = mk.mkref(
            code,
            pno,
            ino,
            t,
            m_start,
            m_end,
            target_name,
            dst_art,
            mp,
            mi,
            0,
        ) {
            for fl in &range_flags {
                mk.refs[r2].extra.push(match fl {
                    Extra::Explicit => Extra::Explicit,
                    Extra::Doubt(w) => Extra::Doubt(w),
                    Extra::Bare => Extra::Bare,
                    Extra::SameLaw => Extra::SameLaw,
                    _ => unreachable!(),
                });
            }
            mk.refs[r2].extra.push(Extra::Range);
            if junyong_ok && truthy(&mk.refs[r2].dst) {
                mk.refs[r2].extra.push(Extra::Subs(subs.to_vec()));
                cite_jun.push(r2);
            }
            made.push(r2);
        }
    };
    for c in mid_arts {
        push_mid(mk, c, 0, 0, &mut made);
    }
    for (mp, mi) in mid_units {
        push_mid(mk, r_art, mp, mi, &mut made);
    }
    made
}

/// `_resolve_one_law(l)`
/// 호 본문에서 목 단위로 이어받는 인용 사슬 상태 (#874).
/// 약칭은 싣지 않는다: `이 목에서` 범위가 옆 목으로 새면 안 된다.
#[derive(Clone)]
struct UnitCarry {
    group: usize,
    prev_target: Option<String>,
    prev_ref: Option<usize>,
    prev_parallels: Vec<(String, usize)>,
    cite_tail: String,
    anchor_tail: String,
    anchor: Option<Anchor>,
    doubt: Option<&'static str>,
    bare: bool,
    same_law: bool,
}

/// 목 단위 머리 표지(`가. `·`가) `)를 벗긴다. 사슬 간격 합성에만 쓴다.
fn strip_mok_marker(s: &str) -> &str {
    let t = s.trim_start_matches(is_space);
    let mut ch = t.chars();
    if let Some(c) = ch.next() {
        if relpi::GANADA.contains(c) {
            let rest = ch.as_str().trim_start_matches(is_space);
            if let Some(r) = rest.strip_prefix(['.', ')']) {
                return r;
            }
        }
    }
    s
}

pub fn resolve_one(l: &Law, ctx: &Ctx) -> LawOut {
    resolve_one_inner(l, ctx)
}

/// `_resolve_one_law(l)` + 비국소 `Ctx` 의존성 증인(`ResolveWitness`) 동시 기록 (`#388` Part 3).
pub fn resolve_one_tracked(l: &Law, ctx: &Ctx) -> (LawOut, ResolveWitness) {
    let tracked = TrackedCtx::new(ctx);
    let out = resolve_one_inner(l, &tracked);
    (out, tracked.into_witness())
}

fn resolve_one_inner<C: CtxAccess>(l: &Law, ctx: &C) -> LawOut {
    let doc = l.doc.as_str();
    let is_case = klaw_xml::kdocs::is_case_kind(doc);
    let is_annex = klaw_xml::kdocs::is_annex_kind(doc);
    let doc_override = l.own_name.is_some();
    let doc_own_src = l.own_name.as_deref().unwrap_or(&l.name);
    let doc_own = norm(doc_own_src);
    let mut doc_par = parent_names(doc_own_src);
    let own_treaty: String = if doc == "trty" {
        treaty_kind_rx()
            .find_iter(&l.name)
            .last()
            .map(|m| m.as_str().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let mut mk = Mk {
        ctx,
        lid: &l.id,
        doc,
        own: doc_own.clone(),
        own_override: doc_override,
        src_org: &l.org,
        refs: Vec::new(),
    };
    let mut deleg = Vec::new();
    let mut junyong: Vec<usize> = Vec::new();

    let law_units = units(l);
    // #628/#861: 약칭 정의는 (단위, 단위 안 끝 글자 위치, 별칭, 대상, 나머지 법령, 범위) 로 모은다.
    // 적용은 그 위치 뒤의 인용부터이고, 범위(`이 조/항에서`) 밖에서는 쓰지 않는다. 재정의는 나머지 목록도 지운다.
    let mut alias_defs: HashMap<Option<&str>, Vec<AliasDef>> = HashMap::new();
    // 질의요지(expc alias_text)의 전역 약칭은 첫 단위부터 적용되도록 단위 0, 위치 0 으로 넣는다.
    if !l.alias_text.is_empty() {
        let defs = collect_defs_in_text(l.alias_text.as_str(), 0, 0, 0, 0, ctx, &doc_own, true);
        alias_defs.entry(None).or_default().extend(defs);
    }
    for (idx, u) in law_units.iter().enumerate() {
        let own_for_this = match u.4 {
            Some(n) => norm(n),
            None => doc_own.clone(),
        };
        let defs = collect_defs_in_text(
            &u.3,
            idx,
            u.0.v,
            u.1.v,
            u.2.get().v,
            ctx,
            &own_for_this,
            false,
        );
        if !defs.is_empty() {
            alias_defs.entry(u.4).or_default().extend(defs);
        }
    }
    if doc_par.is_empty() && !is_case && !is_annex && !doc_override {
        let mut doc_aliases: HashMap<String, String> = HashMap::new();
        if let Some(defs) = alias_defs.get(&None) {
            for d in defs {
                if d.scope == AliasScope::Doc {
                    doc_aliases.insert(d.alias.clone(), d.target.clone());
                }
            }
        }
        doc_par = infer_nonstandard_parents(l, &doc_aliases, ctx);
    }
    let mut own_items: HashMap<(&PInt, &PInt), bool> = HashMap::new();
    for a in &l.articles {
        for p in &a.paras {
            *own_items.entry((&a.code, &p.no)).or_insert(false) |= !p.items.is_empty();
        }
    }
    let mut last_explicit: Option<String> = None;
    let mut last_code: Option<&PInt> = None;
    let mut last_sub: HashMap<&'static str, String> = HashMap::new();
    let mut cur_art_own_raw: Option<&str> = None;
    let mut cur_own: String = doc_own.clone();
    let mut cur_par: HashMap<&'static str, String> = doc_par.clone();

    let mut carry: Option<UnitCarry> = None;
    for (unit_idx, (code, pno, ino, text0, unit_own, unit_group)) in law_units.iter().enumerate() {
        // #874: 같은 호 그룹 안에서만 사슬 상태를 이어받는다.
        let carry_in: Option<UnitCarry> = match (unit_group, &carry) {
            (Some(g), Some(c)) if c.group == *g => Some(c.clone()),
            _ => {
                carry = None;
                None
            }
        };
        let (code, pno, ino) = (*code, *pno, ino.get());
        if last_code != Some(code) || *unit_own != cur_art_own_raw {
            last_explicit = None;
            last_code = Some(code);
            last_sub.clear();
            if *unit_own != cur_art_own_raw {
                cur_art_own_raw = *unit_own;
                if let Some(an) = cur_art_own_raw {
                    cur_own = norm(an);
                    cur_par = parent_names(an);
                    mk.own = cur_own.clone();
                    mk.own_override = true;
                } else {
                    cur_own = doc_own.clone();
                    cur_par = doc_par.clone();
                    mk.own = doc_own.clone();
                    mk.own_override = doc_override;
                }
            }
        }
        let own = &cur_own;
        let par = &cur_par;
        // 이 단위에 들어오기 전에 정의된 약칭 가운데 이 단위의 (조, 항)에 적용되는 것만 되살린다.
        // 범위 밖으로 나가면 문서 전체 정의가 다시 보인다 (#861).
        let mut unit_alias: HashMap<String, (String, Vec<String>)> = HashMap::new();
        if let Some(defs) = alias_defs.get(&cur_art_own_raw) {
            for d in defs
                .iter()
                .filter(|d| d.unit < unit_idx && d.applies(code.v, pno.v, ino.v, unit_idx))
            {
                unit_alias.insert(d.alias.clone(), (d.target.clone(), d.alts.clone()));
            }
        }
        let unit_defs: Vec<&AliasDef> = alias_defs
            .get(&cur_art_own_raw)
            .map(|v| {
                v.iter()
                    .filter(|d| d.unit == unit_idx && d.applies(code.v, pno.v, ino.v, unit_idx))
                    .collect()
            })
            .unwrap_or_default();
        let mut unit_def_cursor = 0usize;
        if text0.is_empty() || text0.chars().all(is_space) {
            if carry_in.is_some() {
                carry = carry_in;
            }
            continue;
        }
        // `“갑법”`·`"갑법"` 처럼 큰따옴표로 감싼 법령명을 「」 로 통일한다 (mask_quotes 가 이름을 지우기 전에).
        let text_unified: std::borrow::Cow<str> = match unify_quoted_law_names(text0, ctx, &l.org) {
            Some(s) => std::borrow::Cow::Owned(s),
            None => std::borrow::Cow::Borrowed(text0),
        };
        let text0: &str = &text_unified;
        let mut text_s = mask_quotes(text0);
        if !is_case && amend_text_rx().is_match(&text_s) {
            text_s = " ".repeat(nchars(&text_s));
        }
        let t = T::new(&text_s);
        let t0: std::cell::OnceCell<T> = std::cell::OnceCell::new();
        let text: &str = &text_s;
        let mut spans: Vec<Anchor> = Vec::new();
        // 제외 괄호라 전개하지 않은 인용 자리 (#24). 뒤 실체 인용이 이 앵커를
        // 거쳐 같은 대상·항으로 이어질 수 있게 표시만 남긴다.
        let mut excl_spans: HashSet<(usize, usize)> = HashSet::new();
        let mut bare_spans: HashSet<(usize, usize)> = HashSet::new();
        let mut same_law_spans: HashSet<(usize, usize)> = HashSet::new();
        let mut doubt_spans: HashMap<(usize, usize), &'static str> = HashMap::new();
        // #874: 호 그룹 carry가 있으면 직전 인용 상태를 물려받는다. prev_end=0은
        // "직전 단위 꼬리에서 이어짐" 표지이며 조 인용 간격과 상대 인용 간격을 각각 직전 꼬리와 합성한다.
        let carry_cite_tail: Option<String> = carry_in.as_ref().map(|c| c.cite_tail.clone());
        let carry_anchor_tail: Option<String> = carry_in.as_ref().map(|c| c.anchor_tail.clone());
        let mut prev_end: Option<usize> = if carry_in.is_some() { Some(0) } else { None };
        let mut prev_target: Option<String> = carry_in.as_ref().and_then(|c| c.prev_target.clone());
        let mut prev_ref: Option<usize> = carry_in.as_ref().and_then(|c| c.prev_ref);
        // 직전 인용에서 같은 조를 함께 가리킨 병렬 법령들 (이름, ref 자리) (#861)
        let mut prev_parallels: Vec<(String, usize)> = carry_in
            .as_ref()
            .map(|c| c.prev_parallels.clone())
            .unwrap_or_default();
        if let Some(c) = &carry_in {
            if let Some(a) = &c.anchor {
                let mut seed = a.clone();
                seed.s = 0;
                seed.e = 0;
                spans.push(seed);
                if let Some(w) = c.doubt {
                    doubt_spans.insert((0, 0), w);
                }
                if c.bare {
                    bare_spans.insert((0, 0));
                }
                if c.same_law {
                    same_law_spans.insert((0, 0));
                }
            }
        }
        let mut qparen_end: Option<usize> = None;
        let named: Vec<(usize, String)> = if text.contains('「') {
            lawname_rx()
                .captures_iter(text)
                .map(|c| (t.ci(c.get(0).unwrap().start()), norm(&c[1])))
                .collect()
        } else {
            vec![]
        };
        let none_span = |s, e| Anchor {
            s,
            e,
            tgt: None,
            art: 0,
            para: 0,
            item: 0,
            mok: 0,
            unit: 0,
        };
        let partial_span = |s,
                            e,
                            tgt_name: &str,
                            art_code: i64,
                            ab_bad: bool,
                            para_no: i64,
                            unit_ch: u8|
         -> Anchor {
            if !ab_bad && art_code > 0 && art_code / 1000 <= 2000 {
                let vp = if para_no > 0 && para_no <= 100 {
                    para_no
                } else {
                    0
                };
                Anchor {
                    s,
                    e,
                    tgt: Some(tgt_name.to_string()),
                    art: art_code,
                    para: vp,
                    item: 0,
                    mok: 0,
                    unit: unit_ch,
                }
            } else {
                none_span(s, e)
            }
        };
        let is_in_paren = |head: &str| -> bool {
            let open_p = head.matches('(').count() + head.matches('（').count();
            let close_p = head.matches(')').count() + head.matches('）').count();
            open_p > close_p
        };
        // 준용 사슬이 이 자리에서 닫히는가: 남은 꼬리가 인용 토큰과 `준용한다` 뿐이면 그렇다 (#639).
        let junyong_tail = |end: usize| -> bool {
            let tail = t.sl(end, end + 300);
            if is_case || !tail.contains("준용") {
                return false;
            }
            let head = &text[..t.byte(end)];
            !is_in_paren(head) && junyong_obj_rx().is_match(tail)
        };
        // 치환쌍은 가리지 않은 원문(text0)에서 읽는다. mask_quotes 는 인용문 내용을 공백으로 바꾼다.
        let subs_at = |end: usize| -> Vec<[String; 2]> {
            parse_subs(t0.get_or_init(|| T::new(text0)).sl(end, end + 400))
        };
        // 자격 괄호 안 인용이 바깥 열거 머리(prev_target)를 덮지 않게 괄호 깊이별 상태를 쌓는다.
        // `「형법」 제286조(...제285조의 죄만 해당한다), 제347조` 에서 제347조는 형법이다.
        let mut paren_stack: Vec<(
            i32,
            Option<usize>,
            Option<String>,
            Option<usize>,
            Vec<(String, usize)>,
        )> = Vec::new();
        let mut last_cite_depth: Option<i32> = None;
        let mut depth_scan_byte = 0usize;
        let mut depth_scan_val = 0i32;
        for m in cite_iter(text) {
            let mut defaulted = false;
            let mut chained_cite = false;
            let mut chained_range = false;
            let mut paren_amb = false;
            let mut rel_paren_same = false;
            let lawname = m.law;
            let rel = m.rel;
            let (m_start, m_end) = (t.ci(m.start), t.ci(m.end));
            {
                let mb = t.byte(m_start);
                if mb >= depth_scan_byte {
                    for c in text[depth_scan_byte..mb].chars() {
                        match c {
                            '(' | '（' => depth_scan_val += 1,
                            ')' | '）' => depth_scan_val -= 1,
                            _ => {}
                        }
                    }
                    depth_scan_byte = mb;
                }
                let depth = depth_scan_val;
                if let Some(ld) = last_cite_depth {
                    if depth > ld {
                        paren_stack.push((
                            ld,
                            prev_end,
                            prev_target.clone(),
                            prev_ref,
                            prev_parallels.clone(),
                        ));
                    } else if depth < ld {
                        while let Some(frame) = paren_stack.pop() {
                            if frame.0 == depth {
                                prev_end = frame.1;
                                prev_target = frame.2;
                                prev_ref = frame.3;
                                prev_parallels = frame.4;
                                break;
                            }
                        }
                    }
                }
                last_cite_depth = Some(depth);
            }
            // 이 글자 위치 앞에서 이미 끝난 약칭 정의를 차례로 적용한다 (#861: 같은 항 안 재정의도 위치를 따른다).
            while unit_def_cursor < unit_defs.len() && unit_defs[unit_def_cursor].pos <= m_start {
                let d = unit_defs[unit_def_cursor];
                unit_alias.insert(d.alias.clone(), (d.target.clone(), d.alts.clone()));
                unit_def_cursor += 1;
            }
            if !named.is_empty() {
                if let Some((_, nm)) = named.iter().filter(|(p0, _)| *p0 < m_start).last() {
                    last_explicit = Some(nm.clone());
                }
            }
            if addenda_before_rx().is_match(t.sl(m_start.saturating_sub(140), m_start))
                || amend_tail_rx().is_match(t.sl(m_start.saturating_sub(20), m_start))
            {
                spans.push(none_span(m_start, m_end));
                prev_end = Some(m_end);
                prev_target = None;
                prev_ref = None;
                prev_parallels.clear();
                continue;
            }
            let has_lr = lawname.is_some() || rel.is_some();
            // #628: `「A」 및 「B」 제5조`·`AㆍB 제5조` 는 둘 다 같은 조를 가리킨다. 마지막 이름을 주 대상으로 쓰고 앞의 이름들은 따로 낸다.
            // `법`·`영`·`규칙`·`조례` 한 낱말짜리 rel 뒤라도 약칭 정의가 있으면 그쪽을 먼저 본다(`양 법 제5조`).
            // #861/#874: `시행령`·`시행규칙`·`*부령` 이 `cite_rx` 의 rel 로 먼저 잡혀도, 앞 어절과 합쳐 전체 법령명이 되거나
            // 타법 이름 뒤에 붙은 하위법령이면 자기 하위법령으로 가로채지 않는다.
            let rel_norm = rel.map(|r| norm(r).replace("법률", "법").replace("본법", "이법"));
            let generic_rel = rel_norm
                .as_deref()
                .is_some_and(|r| matches!(r, "법" | "영" | "규칙" | "조례"));
            let sub_rel = rel_norm.as_deref().is_some_and(|r| {
                matches!(
                    r,
                    "시행령"
                        | "시행규칙"
                        | "법시행령"
                        | "법시행규칙"
                        | "영시행규칙"
                        | "대통령령"
                        | "총리령"
                ) || r.ends_with("부령")
            });
            let (mut bare_names, primary_first): (Vec<String>, bool) = if !has_lr || generic_rel {
                let (mut bn, mut pf) = bare_law_names_before(ctx, &t, m_start, &unit_alias);
                if bn.is_empty() && generic_rel {
                    if let Some(r) = rel {
                        let re = m_start + nchars(r);
                        (bn, pf) = bare_law_names_before(ctx, &t, re, &unit_alias);
                    }
                }
                (bn, pf)
            } else if lawname.is_none() && sub_rel {
                let r = rel.unwrap();
                let re = m_start + nchars(r);
                let (mut bn, mut pf) = bare_law_names_before(ctx, &t, re, &unit_alias);
                if bn.is_empty() && matches!(rel_norm.as_deref(), Some("시행령" | "시행규칙"))
                {
                    let rn = rel_norm.as_deref().unwrap();
                    // #874: `갑법 중/에 따른 시행령`의 끼인 구를 벗긴 자리에서 선행사를 본다.
                    let base_end = sub_base_end(&t, m_start);
                    let w_before = t.sl(base_end.saturating_sub(100), base_end);
                    let mut w_trim = w_before.trim_end_matches(is_space);
                    if let Some(rest) = w_trim.strip_suffix('의') {
                        let r_trim = rest.trim_end_matches(is_space);
                        if r_trim.ends_with([')', '）']) {
                            w_trim = r_trim;
                        }
                    }
                    if let Some(pm) = alias_mid_paren_rx().find(w_trim) {
                        w_trim = w_trim[..pm.start()].trim_end_matches(is_space);
                    }
                    if let Some(qc) = annex_quoted_tail_rx().captures(w_trim) {
                        let qbase = norm(&qc[1]);
                        if !qbase.is_empty() {
                            bn = vec![format!("{qbase}{rn}")];
                            pf = false;
                        }
                    } else {
                        let (prev_laws, prev_pf) =
                            bare_law_names_before(ctx, &t, base_end, &unit_alias);
                        if !prev_laws.is_empty() {
                            bn = prev_laws
                                .into_iter()
                                .map(|pl| format!("{pl}{rn}"))
                                .collect();
                            pf = prev_pf;
                        } else if same_doc_tail_rx().is_match(w_trim) && last_explicit.is_some() {
                            bn = vec![format!("{}{rn}", last_explicit.as_deref().unwrap())];
                            pf = false;
                        } else if is_ext_sub_base_before(&t, m_start) {
                            spans.push(none_span(m_start, m_end));
                            prev_end = Some(m_end);
                            prev_target = None;
                            prev_ref = None;
                            prev_parallels.clear();
                            continue;
                        }
                    }
                }
                (bn, pf)
            } else {
                (Vec::new(), false)
            };
            let mut bare: Option<String> = if primary_first {
                bare_names.first().cloned()
            } else {
                bare_names.last().cloned()
            };
            let mut parallel: Vec<String> = if primary_first {
                bare_names.iter().skip(1).cloned().collect()
            } else if bare_names.len() > 1 {
                bare_names.drain(..bare_names.len() - 1).collect()
            } else {
                Vec::new()
            };
            // 복합 약칭의 나머지 이름은 글자 순서대로 주 대상 뒤에 낸다(주 대상이 먼저 적힌 법령이다).
            let mut parallel_after: Vec<String> = if primary_first {
                parallel.clone()
            } else {
                Vec::new()
            };
            if primary_first {
                parallel.clear();
            }
            let mut rel_paren: Option<String> = None;
            let in_qparen = qparen_end.map_or(false, |q| m_start < q);
            qparen_end = None;
            if !has_lr {
                let w = t.sl(m_start.saturating_sub(QUOTED_PAREN_WIN), m_start);
                let pm = quoted_paren_rx().captures(w);
                let pm_name = pm.as_ref().map(|c| norm(&c[1]));
                if pm_name
                    .as_ref()
                    .map_or(false, |n| ctx.lookup_law_for(n, &l.org).is_some())
                {
                    bare = pm_name;
                    parallel.clear();
                    parallel_after.clear();
                    qparen_end = text[t.byte(m_end)..]
                        .find([')', '）'])
                        .map(|b| t.ci(t.byte(m_end) + b));
                } else if bare.is_none() {
                    let w = t.sl(m_start.saturating_sub(REL_PAREN_WIN), m_start);
                    if let Some(rm) = rel_paren_rx().captures(w) {
                        let g1 = rm.get(1).unwrap();
                        let lb_ok = g1.as_str().starts_with('같')
                            || !w[..g1.start()].chars().next_back().is_some_and(is_hangul);
                        if lb_ok {
                            let r65 = norm(g1.as_str())
                                .replace("법률", "법")
                                .replace("본법", "이법");
                            if matches!(r65.as_str(), "이법" | "이영" | "이규칙" | "이조례")
                            {
                                rel_paren = parent_or_self(par, &r65, own);
                            } else if r65 == "같은영시행규칙" {
                                rel_paren = last_sub
                                    .get("영")
                                    .and_then(|v| {
                                        v.strip_suffix("시행령").map(|b| format!("{b}시행규칙"))
                                    })
                                    .or_else(|| {
                                        par.get("영시행규칙")
                                            .filter(|x| ctx.lookup_law_for(x, &l.org).is_some())
                                            .cloned()
                                    });
                                rel_paren_same = rel_paren.is_some();
                            } else if last_explicit.is_some() && r65.starts_with("같은법시행")
                            {
                                rel_paren =
                                    Some(last_explicit.clone().unwrap() + &r65["같은법".len()..]);
                                rel_paren_same = true;
                            } else if (r65 == "같은영" || r65 == "같은규칙")
                                && last_sub
                                    .get(&r65["같은".len()..])
                                    .map_or(false, |v| !v.is_empty())
                            {
                                rel_paren = Some(last_sub[&r65["같은".len()..]].clone());
                                rel_paren_same = true;
                            } else if last_explicit.is_some() && r65.starts_with("같은") {
                                rel_paren = last_explicit.clone();
                                rel_paren_same = true;
                            } else if r65.starts_with("같은") {
                                // 앞선 인용이 없는 시행령·시행규칙의 `같은 법(제5조)` 은 모법을 가리킨다 (#628).
                                if let Some(t2) = parent_or_self(par, &r65, own) {
                                    if t2 == *own || ctx.lookup_law_for(&t2, &l.org).is_some() {
                                        rel_paren = Some(t2);
                                        rel_paren_same = true;
                                    }
                                }
                            } else if let Some(x) = par
                                .get(r65.as_str())
                                .filter(|x| ctx.lookup_law_for(x, &l.org).is_some())
                            {
                                rel_paren = Some(x.clone());
                            }
                            if rel_paren.is_none() && !own.is_empty() {
                                spans.push(none_span(m_start, m_end));
                                prev_end = Some(m_end);
                                prev_target = None;
                                prev_ref = None;
                                prev_parallels.clear();
                                continue;
                            }
                        }
                    }
                }
            }
            // `「A」 및 「B」 제5조` — 「」 로 이어진 앞 이름들 (has_lr 인 경우)
            if lawname.is_some() || bare.is_some() {
                let qp = quoted_parallel_before(&t, m_start);
                if !qp.is_empty() {
                    parallel.splice(0..0, qp);
                }
            }
            let target: Option<String>;
            if let Some(ln) = lawname {
                let tg = norm(ln);
                last_explicit = Some(tg.clone());
                // 건너뛴 괄호가 조문 목록이면 안의 조도 같은 법의 인용으로 (#64)
                let seg = &text[t.byte(m_start)..t.byte(m_end)];
                if let Some(pm64) = paren_in_cite_rx().captures(seg) {
                    let g1 = pm64.get(1).unwrap();
                    if paren_arts_rx().is_match(g1.as_str()) {
                        let g1_start = t.ci(t.byte(m_start) + g1.start());
                        let tg1 = T::new(g1.as_str());
                        for am in paren_art_rx().captures_iter(g1.as_str()) {
                            if am.get(2).is_some_and(|b| dnum(b.as_str()) >= 1000) {
                                continue;
                            }
                            let a = am.get(0).unwrap();
                            let a0 = g1_start + tg1.ci(a.start());
                            let a1 = g1_start + tg1.ci(a.end());
                            mk.mkref(
                                code,
                                pno,
                                ino,
                                &t,
                                a0,
                                a1,
                                &tg,
                                artnum(&am[1], am.get(2).map(|x| x.as_str())),
                                0,
                                0,
                                0,
                            );
                        }
                    }
                }
                target = Some(tg);
            } else if truthy(&bare) {
                target = bare.clone();
                last_explicit = target.clone();
            } else if truthy(&rel_paren) {
                target = rel_paren.clone();
            } else if let Some(rel) = rel {
                let _ = rel;
                let r = rel_norm.clone().unwrap();
                // `위 규칙 제10조`의 위는 앞서 명시한 그 종류의 문서를 가리킨다.
                // 자기 문서로 보정하면 없는 조라는 오탐이 되므로, 후보가 없으면 억제한다.
                let wi_prefix = {
                    let before = t.sl(m_start.saturating_sub(6), m_start);
                    let b = before.trim_end_matches(is_space);
                    b.ends_with('위')
                        && !b[..b.len() - '위'.len_utf8()]
                            .chars()
                            .next_back()
                            .is_some_and(is_hangul)
                };
                if wi_prefix
                    && matches!(
                        r.as_str(),
                        "법" | "영"
                            | "규칙"
                            | "조례"
                            | "규정"
                            | "고시"
                            | "훈령"
                            | "예규"
                            | "지침"
                            | "시행령"
                            | "시행규칙"
                    )
                {
                    let key = match r.as_str() {
                        "시행령" => "영",
                        "시행규칙" => "규칙",
                        other => other,
                    };
                    let tg = last_sub.get(key).cloned().or_else(|| {
                        last_explicit.clone().filter(|le| {
                            le.ends_with(key) || (key == "법" && ends_any(le, LAW_ONLY_SUF))
                        })
                    });
                    match tg {
                        Some(tg) => {
                            last_explicit = Some(tg.clone());
                            target = Some(tg);
                        }
                        None => {
                            spans.push(none_span(m_start, m_end));
                            prev_end = Some(m_end);
                            prev_target = None;
                            prev_ref = None;
                            prev_parallels.clear();
                            continue;
                        }
                    }
                } else if matches!(r.as_str(), "이법" | "이영" | "이규칙" | "이조례") {
                    // #628: 시행령·시행규칙의 `이 법` 은 모법, 시행규칙의 `이 영` 은 모 시행령을 가리킨다.
                    // #861: 상위 법령 키도 없고 자기 문서가 그 종류도 아니면 자기 조로 단정하지 않고 건너뛴다.
                    let Some(tg) = parent_or_self(par, &r, own) else {
                        spans.push(none_span(m_start, m_end));
                        prev_end = Some(m_end);
                        prev_target = None;
                        prev_ref = None;
                        prev_parallels.clear();
                        continue;
                    };
                    target = Some(tg);
                } else if r == "같은영시행규칙" {
                    let tg = last_sub
                        .get("영")
                        .and_then(|v| v.strip_suffix("시행령").map(|b| format!("{b}시행규칙")))
                        .or_else(|| {
                            par.get("영시행규칙")
                                .filter(|x| ctx.lookup_law_for(x, &l.org).is_some())
                                .cloned()
                        });
                    let Some(tg) = tg else {
                        spans.push(none_span(m_start, m_end));
                        prev_end = Some(m_end);
                        prev_target = None;
                        prev_ref = None;
                        prev_parallels.clear();
                        continue;
                    };
                    target = Some(tg);
                } else if r.starts_with("같은법시행") {
                    let tg = last_explicit
                        .as_ref()
                        .map(|le| le.clone() + &r["같은법".len()..])
                        .or_else(|| {
                            par.get(&r["같은".len()..])
                                .filter(|x| ctx.lookup_law_for(x, &l.org).is_some())
                                .cloned()
                        });
                    let Some(tg) = tg else {
                        spans.push(none_span(m_start, m_end));
                        prev_end = Some(m_end);
                        prev_target = None;
                        prev_ref = None;
                        prev_parallels.clear();
                        continue;
                    };
                    target = Some(tg);
                } else if (r == "같은영" || r == "같은규칙")
                    && last_sub
                        .get(&r["같은".len()..])
                        .map_or(false, |v| !v.is_empty())
                {
                    target = Some(last_sub[&r["같은".len()..]].clone());
                } else if r == "같은영" || r == "같은규칙" {
                    let tg = par
                        .get(&r["같은".len()..])
                        .filter(|x| ctx.lookup_law_for(x, &l.org).is_some())
                        .cloned()
                        .or_else(|| last_explicit.clone());
                    let Some(tg) = tg else {
                        spans.push(none_span(m_start, m_end));
                        prev_end = Some(m_end);
                        prev_target = None;
                        prev_ref = None;
                        prev_parallels.clear();
                        continue;
                    };
                    target = Some(tg);
                } else if r.starts_with("같은") {
                    match last_explicit.clone() {
                        Some(le) => target = Some(le),
                        None => {
                            // 앞선 인용이 없는 시행령·시행규칙의 `같은 법` 은 모법을 가리킨다 (#628).
                            if let Some(t2) = parent_or_self(par, &r, own) {
                                if t2 == *own || ctx.lookup_law_for(&t2, &l.org).is_some() {
                                    target = Some(t2);
                                } else {
                                    spans.push(none_span(m_start, m_end));
                                    prev_end = Some(m_end);
                                    prev_target = None;
                                    prev_ref = None;
                                    prev_parallels.clear();
                                    continue;
                                }
                            } else {
                                spans.push(none_span(m_start, m_end));
                                prev_end = Some(m_end);
                                prev_target = None;
                                prev_ref = None;
                                prev_parallels.clear();
                                continue;
                            }
                        }
                    }
                } else {
                    // #861: 명시된 `*부령` 은 자기 시행규칙으로 갈아치우지 않는다. 문맥에 그 부령이 있으면
                    // 그 이름으로 잇고, 없으면 이름만 남긴다(dst 없음). 자기 규칙으로 보정하는 것은
                    // 맨 `부령` 과 자기 법 이름의 줄기와 맞는 `X부령`(환경시험법→환경부령) 뿐이다.
                    let mut tg = unit_alias.get(r.as_str()).map(|x| x.0.clone());
                    // #874: `「갑법」의 시행령 제5조`·`갑법의 시행령 제5조`처럼 소유 법령이 앞에
                    // 있으면 결합한 이름(`갑법시행령`)을 먼저 찾는다. 자기 모 시행령으로 가지 않는다.
                    if tg.is_none() && matches!(r.as_str(), "시행령" | "시행규칙") {
                        let (owners, _) = bare_law_before(ctx, &t, m_start, &unit_alias);
                        if let Some(owner) = owners.last() {
                            if ends_any(owner, LAW_ONLY_SUF) || owner.ends_with("조례") {
                                tg = Some(format!("{owner}{r}"));
                            }
                        }
                    }
                    if tg.is_none() {
                        if let Some(x) = par.get(r.as_str()) {
                            if ctx.lookup_law_for(x, &l.org).is_some()
                                && !(r == "법" && !ends_any(x, LAW_ONLY_SUF))
                            {
                                tg = Some(x.clone());
                            }
                        }
                    }
                    if tg.is_none() {
                        let keys: &[&str] = match r.as_str() {
                            "부령" => &["부령"],
                            // #874: 총리령은 부령 키로 갈아치우지 않는다. 종류가 맞는 키만 본다.
                            "총리령" => &["총리령"],
                            "대통령령" | "시행령" => &["영", "법시행령", "이법시행령"],
                            "시행규칙" => &["규칙", "법시행규칙", "이법시행규칙"],
                            _ => &[],
                        };
                        for k in keys {
                            if let Some(x) = par.get(k) {
                                if ctx.lookup_law_for(x, &l.org).is_some() {
                                    tg = Some(x.clone());
                                    break;
                                }
                            }
                        }
                    }
                    // 자기 참조 보정: 자기 문서가 그 종류면 자기 조다(#628: 규칙·영, #861: 법·조례·시행령·시행규칙).
                    if tg.is_none() {
                        let self_ok = match r.as_str() {
                            "법" => ends_any(own, &["법", "법률"]),
                            "영" => own.ends_with('령'),
                            // #874: 대통령령은 령으로 끝나는 아무 문서가 아니라 시행령·대통령령일 때만 자기 자신이다.
                            "시행령" => own.ends_with("시행령"),
                            "대통령령" => own.ends_with("시행령") || own.ends_with("대통령령"),
                            "총리령" => own.ends_with("총리령"),
                            "규칙" | "시행규칙" => own.ends_with("규칙"),
                            "조례" => own.ends_with("조례"),
                            _ => false,
                        };
                        if self_ok {
                            tg = Some(own.clone());
                        }
                    }
                    if tg.is_none() && r.ends_with("부령") && r != "부령" {
                        if ctx.lookup_law_for(&r, &l.org).is_some() {
                            tg = Some(r.clone());
                        } else {
                            let pfx = r.trim_end_matches("부령");
                            let own_rule = par.get("부령").filter(|x| {
                                !pfx.is_empty()
                                    && (x.starts_with(pfx) || own.starts_with(pfx))
                                    && ctx.lookup_law_for(x, &l.org).is_some()
                            });
                            tg = Some(match own_rule {
                                Some(x) => x.clone(),
                                None => r.clone(),
                            });
                        }
                    }
                    // #874: 종류가 맞는 대상이 없으면 명시 `*부령` 처리와 같이 이름만 남긴다.
                    if tg.is_none()
                        && matches!(
                            r.as_str(),
                            "대통령령" | "총리령" | "시행령" | "시행규칙" | "부령"
                        )
                    {
                        tg = Some(r.clone());
                    }
                    let Some(tg) = tg else {
                        prev_end = Some(m_end);
                        prev_target = None;
                        prev_ref = None;
                        prev_parallels.clear();
                        spans.push(none_span(m_start, m_end));
                        continue;
                    };
                    last_explicit = Some(tg.clone());
                    target = Some(tg);
                }
            } else if is_ext_law_before(&t, m_start, own) {
                spans.push(none_span(m_start, m_end));
                prev_end = Some(m_end);
                prev_target = None;
                prev_ref = None;
                prev_parallels.clear();
                continue;
            } else if prev_end.is_some() && {
                let gap = if prev_end == Some(0) && carry_cite_tail.is_some() {
                    // #874: 호→목 경계 간격은 직전 단위 조 인용 꼬리와 목 머리 합성이다.
                    strip_rel_toks(&format!(
                        "{} {}",
                        carry_cite_tail.as_deref().unwrap(),
                        strip_mok_marker(t.sl(0, m_start))
                    ))
                } else {
                    strip_rel_toks(&strip_balanced_parens(t.sl(prev_end.unwrap(), m_start)))
                };
                list_gap_rx().is_match(&gap)
                    || (prev_target.is_none() && {
                        // #874: 괄호로 닫힌 억제 인용 뒤 병렬·범위 끝점도 억제를 잇는다.
                        let g = gap.trim_start();
                        let rest = g.trim_start_matches([')', '）']);
                        rest.len() < g.len() && list_gap_rx().is_match(rest)
                    })
            } {
                target = prev_target.clone();
                chained_cite = true;
                if in_qparen && target.is_some() && target.as_deref() != Some(own.as_str()) {
                    qparen_end = text[t.byte(m_end)..]
                        .find([')', '）'])
                        .map(|b| t.ci(t.byte(m_end) + b));
                    paren_amb = true;
                }
                let gap_clean = if prev_end == Some(0) && carry_cite_tail.is_some() {
                    strip_rel_toks(&format!(
                        "{} {}",
                        carry_cite_tail.as_deref().unwrap(),
                        strip_mok_marker(t.sl(0, m_start))
                    ))
                } else {
                    strip_rel_toks(&strip_balanced_parens(t.sl(prev_end.unwrap(), m_start)))
                };
                chained_range = is_range_gap(&gap_clean, t.sl(m_end, m_end + 8));
                if target.is_none() {
                    spans.push(none_span(m_start, m_end));
                    prev_end = Some(m_end);
                    prev_target = None;
                    prev_ref = None;
                    prev_parallels.clear();
                    continue;
                }
            } else if !doc.is_empty()
                && broken_name_rx().is_match(t.sl(m_start.saturating_sub(12), m_start))
            {
                spans.push(none_span(m_start, m_end));
                prev_end = Some(m_end);
                prev_target = None;
                prev_ref = None;
                prev_parallels.clear();
                continue;
            } else if doc == "trty" && is_other_treaty_before(&t, m_start) {
                spans.push(none_span(m_start, m_end));
                prev_end = Some(m_end);
                prev_target = None;
                prev_ref = None;
                prev_parallels.clear();
                continue;
            } else {
                target = Some(own.clone());
                defaulted = true;
            }
            let target = target.unwrap();
            let art = artnum(m.a, m.ab);
            let para = m.p.map_or(0, dnum);
            let item = m.i.map_or(0, |i| artnum(i, m.ib));
            let mok = m.m.map_or(0, |x| ganada_index(x) + 1);
            let unit_here = if m.i.is_some() {
                b'i'
            } else if m.p.is_some() {
                b'p'
            } else {
                b'a'
            };
            let ab_bad = m.ab.map_or(false, |b| dnum(b) >= 1000);
            // #861: 가지번호가 1000 이상이면 다음 본번으로 넘어간다(`제5조의1000`→제6조). 인용으로 만들지 않고
            // 건너뛰되, 대상 법령(과 유효한 조·항 좌표)은 알고 있으므로 다음 인용으로 사슬을 잇는다.
            let branch_bad = ab_bad || m.ib.map_or(false, |b| dnum(b) >= 1000);
            if branch_bad {
                spans.push(partial_span(
                    m_start, m_end, &target, art, ab_bad, para, unit_here,
                ));
                prev_end = Some(m_end);
                prev_target = Some(target.clone());
                prev_ref = None;
                prev_parallels.clear();
                continue;
            }
            // 제외 괄호 안 인용(`(「갑법」 제5조를 제외한다)`)은 실체 인용으로
            // 전개하지 않는다 (#24). 대상·좌표 앵커는 남겨 뒤 사슬 인용이
            // 같은 법령으로 이어지게 한다.
            if in_exclusion_paren(&t, m_start, m_end) {
                excl_spans.insert((m_start, m_end));
                spans.push(Anchor {
                    s: m_start,
                    e: m_end,
                    tgt: Some(target.clone()),
                    art,
                    para,
                    item,
                    mok,
                    unit: unit_here,
                });
                prev_end = Some(m_end);
                prev_target = Some(target.clone());
                prev_ref = None;
                prev_parallels.clear();
                continue;
            }
            let tail_jun = t.sl(m_end, m_end + 300);
            let in_paren = is_in_paren(&text[..t.byte(m_start)]);
            // 같은 인용에서 나온 병렬·괄호 병렬 인용까지 준용 서술로 닫히면 모두 간선이다 (#639, #861).
            let junyong_ok = !is_case
                && tail_jun.contains("준용")
                && !in_paren
                && junyong_obj_rx().is_match(tail_jun);
            let subs_here = if junyong_ok { subs_at(m_end) } else { vec![] };
            let mut cite_jun: Vec<usize> = Vec::new();
            let mut next_parallels: Vec<(String, usize)> = Vec::new();
            let add_junyong = |mk: &mut Mk<C>, idx: usize, cite_jun: &mut Vec<usize>| {
                if junyong_ok && truthy(&mk.refs[idx].dst) {
                    mk.refs[idx].extra.push(Extra::Subs(subs_here.clone()));
                    cite_jun.push(idx);
                }
            };
            let paren_list = if !is_annex {
                trailing_paren_list(&text[t.byte(m_start)..t.byte(m_end)])
            } else {
                None
            };
            // #874: 바깥 호가 없고(`item == 0`) 괄호 병렬 호(`(제1호·제2호)`)가 목 꼬리(`가목`)를 가져갔다면,
            // 바깥 주 레코드에 `item=0, mok!=0` 을 남기지 않는다(Lean Refs.lean 및 klaw-check 에서 항상
            // `호 없이 가목이 없다` A등급 오탐이 되기 때문).
            let mok_distributed = item == 0
                && mok != 0
                && paren_list
                    .as_ref()
                    .is_some_and(|pl| pl.iter().any(|&(_, it, _)| it != 0));
            let primary_mok = if mok_distributed { 0 } else { mok };
            // `「A」 및 「B」 제5조`·`AㆍB 제5조`: 앞 이름들도 같은 조를 가리킨다 (#628). 준용 간선도 함께 붙인다 (#861).
            for nm in parallel.drain(..) {
                if nm == target {
                    continue;
                }
                if let Some(idx) = mk.mkref(
                    code,
                    pno,
                    ino,
                    &t,
                    m_start,
                    m_end,
                    &nm,
                    art,
                    para,
                    item,
                    primary_mok,
                ) {
                    add_junyong(&mut mk, idx, &mut cite_jun);
                    next_parallels.push((nm, idx));
                }
            }
            // 조 뒤 괄호 안의 병렬 항·호·목: `제3조(제1항·제2항)`, `제4조(제1호·제2호)`, `제5조(제1항(가목))` (#628, #861)
            if let Some(plist) = paren_list {
                for (pa, it, mk2) in plist {
                    let p2 = if pa != 0 { pa } else { para };
                    let i2 = if it != 0 { it } else { item };
                    // #874: 괄호 뒤 목 꼬리는 호 꼬리가 없을 때 병렬 항목에도 분배한다
                    // (`(제1호·제2호)가목`). 호 꼬리가 있으면 종전대로 주 레코드에만 둔다.
                    let mk3 = if mk2 != 0 {
                        mk2
                    } else if item == 0 {
                        mok
                    } else {
                        0
                    };
                    if let Some(idx) = mk.mkref(
                        code, pno, ino, &t, m_start, m_end, &target, art, p2, i2, mk3,
                    ) {
                        add_junyong(&mut mk, idx, &mut cite_jun);
                    }
                }
            }
            // 범위 끝점 목록. 직전 인용이 병렬 법령들을 함께 가리켰으면 그 법령들도 같은 범위를 갖는다 (#861).
            let mut range_specs: Vec<(String, Option<usize>, bool)> = Vec::new();
            if chained_range {
                for (nm, pidx) in prev_parallels.clone() {
                    if nm != target {
                        range_specs.push((nm, Some(pidx), false));
                    }
                }
            }
            range_specs.push((target.clone(), prev_ref, true));
            let mut primary_ri: Option<usize> = None;
            for (tname, pidx, is_primary) in range_specs {
                let Some(ep0) = mk.mkref(
                    code,
                    pno,
                    ino,
                    &t,
                    m_start,
                    m_end,
                    &tname,
                    art,
                    para,
                    item,
                    primary_mok,
                ) else {
                    continue;
                };
                let mut ep = ep0;
                if is_primary {
                    let ri = ep;
                    let has_explicit_target =
                        lawname.is_some() || truthy(&bare) || truthy(&rel_paren) || rel.is_some();
                    let prev_is_explicit = prev_ref.is_some_and(|pr| {
                        mk.refs[pr]
                            .extra
                            .iter()
                            .any(|e| matches!(e, Extra::Explicit))
                    });
                    if doc == "trty"
                        && !own_treaty.is_empty()
                        && (this_treaty_before(&t, m_start) == Some(own_treaty.as_str())
                            || (chained_cite && !has_explicit_target && prev_is_explicit))
                    {
                        mk.refs[ri].extra.push(Extra::Explicit);
                    }
                    if is_annex {
                        let prev_doubt = if chained_cite && !has_explicit_target {
                            prev_ref.and_then(|pr| {
                                mk.refs[pr].extra.iter().find_map(|e| match e {
                                    Extra::Doubt(w) if matches!(*w, "oldVersion" | "sameLaw") => {
                                        Some(*w)
                                    }
                                    _ => None,
                                })
                            })
                        } else {
                            None
                        };
                        if let Some(why) =
                            annex_doubt(&t, text, m_start, m_end, rel.is_some()).or(prev_doubt)
                        {
                            mk.refs[ri].extra.push(Extra::Doubt(why));
                            doubt_spans.insert((m_start, m_end), why);
                        }
                        let prev_is_bare = prev_ref.is_some_and(|pr| {
                            mk.refs[pr].extra.iter().any(|e| matches!(e, Extra::Bare))
                        });
                        if pno.v != 0 && (defaulted || (prev_is_bare && !has_explicit_target)) {
                            mk.refs[ri].extra.push(Extra::Bare);
                            bare_spans.insert((m_start, m_end));
                        }
                    }
                    let prev_is_same = prev_ref.is_some_and(|pr| {
                        mk.refs[pr]
                            .extra
                            .iter()
                            .any(|e| matches!(e, Extra::SameLaw))
                    });
                    if !doc.is_empty()
                        && (rel.is_some_and(|r| norm(r).starts_with("같은"))
                            || rel_paren_same
                            || (chained_cite && !has_explicit_target && prev_is_same))
                    {
                        mk.refs[ri].extra.push(Extra::SameLaw);
                        same_law_spans.insert((m_start, m_end));
                    }
                    if defaulted {
                        let alts = alt_laws(&t, m_start, &named, &own);
                        // 후보가 없으면 빈 `alts: []` 를 직렬화하지 않는다 (#846).
                        if !alts.is_empty() {
                            mk.refs[ri].extra.push(Extra::Alts(alts));
                        }
                    } else if paren_amb {
                        mk.refs[ri].extra.push(Extra::Alts(vec![own.clone()]));
                        mk.refs[ri].extra.push(Extra::Amb("paren_list"));
                    }
                }
                add_junyong(&mut mk, ep, &mut cite_jun);
                if chained_range {
                    if let Some(pidx) = pidx {
                        let mids = expand_chained_range(
                            &mut mk,
                            code,
                            pno,
                            ino,
                            &t,
                            m_start,
                            m_end,
                            &tname,
                            &tname,
                            pidx,
                            ep,
                            junyong_ok,
                            &subs_here,
                            &mut cite_jun,
                        );
                        if !mids.is_empty() {
                            // 중간 단위를 끝점 앞에 둔다(제5조, 제6조, 제7조 순서, #861).
                            let last = *mids.last().unwrap();
                            mk.refs[ep..=last].rotate_left(1);
                            for j in cite_jun.iter_mut() {
                                if *j == ep {
                                    *j = last;
                                } else if *j > ep && *j <= last {
                                    *j -= 1;
                                }
                            }
                            ep = last;
                        }
                    }
                }
                if is_primary {
                    primary_ri = Some(ep);
                } else {
                    next_parallels.push((tname, ep));
                }
            }
            // 복합 약칭에서 먼저 적힌 법령이 주 대상이면, 나머지 법령 인용은 글자 순서대로 그 뒤에 낸다.
            for nm in parallel_after.drain(..) {
                if nm != target {
                    if let Some(idx) = mk.mkref(
                        code,
                        pno,
                        ino,
                        &t,
                        m_start,
                        m_end,
                        &nm,
                        art,
                        para,
                        item,
                        primary_mok,
                    ) {
                        add_junyong(&mut mk, idx, &mut cite_jun);
                        next_parallels.push((nm, idx));
                    }
                }
            }
            let Some(ri) = primary_ri else {
                // 범위 상한 초과로 레코드를 만들지 못했다: 대상(과 유효한 상위 조·항 좌표)은 알고 있으므로 다음 인용으로 사슬을 잇는다 (#861).
                spans.push(partial_span(
                    m_start, m_end, &target, art, ab_bad, para, unit_here,
                ));
                prev_end = Some(m_end);
                prev_target = Some(target.clone());
                prev_ref = None;
                prev_parallels.clear();
                continue;
            };
            cite_jun.sort_unstable();
            junyong.extend(cite_jun);
            spans.push(Anchor {
                s: m_start,
                e: m_end,
                tgt: Some(target.clone()),
                art: mk.refs[ri].dst_art,
                para: mk.refs[ri].dst_para,
                item,
                mok: primary_mok,
                unit: if m.i.is_some() {
                    b'i'
                } else if m.p.is_some() {
                    b'p'
                } else {
                    b'a'
                },
            });
            prev_end = Some(m_end);
            prev_target = Some(target.clone());
            prev_ref = Some(ri);
            prev_parallels = next_parallels;
            if !target.is_empty() && target != *own {
                if target.ends_with("령") {
                    last_sub.insert("영", target.clone());
                } else if target.ends_with("규칙") {
                    last_sub.insert("규칙", target.clone());
                }
                for kind in ["조례", "규정", "고시", "훈령", "예규", "지침"] {
                    if target.ends_with(kind) {
                        last_sub.insert(kind, target.clone());
                    }
                }
                if ends_any(&target, LAW_ONLY_SUF) {
                    last_sub.insert("법", target.clone());
                }
            }
        }
        // 인용 자리를 공백으로 가린 본문 (글자 수는 그대로). 파이썬의 masked_parts 이어 붙이기와 같은 덮어쓰기
        let mut mc: Vec<char> = text.chars().collect();
        let mut cur = 0usize;
        for sp in &spans {
            if sp.e > cur {
                for x in &mut mc[sp.s.max(cur)..sp.e] {
                    *x = ' ';
                }
                cur = sp.e;
            }
        }
        let mstr = |a: usize, e: usize| -> String {
            mc[a.min(mc.len())..e.min(mc.len())].iter().collect()
        };
        let mut anchors = spans;
        for m in relpi::find_iter(&mc) {
            let (m_start, m_end) = (m.start, m.end);
            if not_rel_before_rx().is_match(&mstr(m_start.saturating_sub(8), m_start)) {
                // 별표·부칙·법률 공포번호 뒤 호(`별표 1 제2호가목, 제4호가목`)의 뒤 열거도
                // 같은 내부 인용이다. 머리 없는 앵커를 남겨 사슬로 이어진 호까지 억제한다.
                anchors.push(Anchor {
                    s: m_start,
                    e: m_end,
                    tgt: None,
                    art: 0,
                    para: 0,
                    item: 0,
                    mok: 0,
                    unit: 0,
                });
                continue;
            }
            let mut prev: Option<usize> = None;
            for (k, an) in anchors.iter().enumerate() {
                if an.e <= m_start && prev.map_or(true, |p| an.e > anchors[p].e) {
                    prev = Some(k);
                }
            }
            let want_unit = if m.p.is_some() { b'p' } else { b'i' };
            let mut chained = prev.map_or(false, |p| {
                let gap = if anchors[p].s == 0 && anchors[p].e == 0 && carry_anchor_tail.is_some() {
                    format!(
                        "{} {}",
                        carry_anchor_tail.as_deref().unwrap(),
                        strip_mok_marker(&mstr(0, m_start))
                    )
                } else {
                    mstr(anchors[p].e, m_start)
                };
                list_gap_rx().is_match(&gap)
                    || (list_gap_rx().is_match(&strip_frag_toks(&gap))
                        && anchors[p].unit == want_unit)
                    || gap_opens_qualifier_paren(&gap)
                    // `제5조제1항 각 호(제3호…)` 의 괄호 안 상대 인용은 앞
                    // 인용의 대상·조·항을 이어받는다 (#24).
                    || matches!(
                        gap.chars()
                            .filter(|c| !is_space(*c))
                            .collect::<String>()
                            .as_str(),
                        "각호(" | "각목(" | "각항(" | "각호" | "각목" | "각항"
                    )
                    // `제5조제1항 각 호에 따른 사업자(제3호…)` 처럼 각 호
                    // 수식구 뒤 괄호 첫머리의 상대 인용도 앞 인용의 대상·
                    // 조·항을 이어받는다 (#24 blk1). 제외 괄호이면 뒤에서
                    // 전개만 막고, 부정·포함이면 실체 인용으로 남는다.
                    // `다음 각 호` 새 열거와 문장 경계, 하위법령 위임
                    // 수식구는 잇지 않는다.
                    || {
                        let norm: String =
                            gap.chars().filter(|c| !is_space(*c)).collect();
                        anchors[p].art > 0
                            && anchors[p].para > 0
                            && norm.chars().count() <= 40
                            && (norm.ends_with('(') || norm.ends_with('（'))
                            && (norm.contains("각호")
                                || norm.contains("각목")
                                || norm.contains("각항"))
                            && !norm.contains("다음")
                            && !norm.contains('.')
                            && !norm.contains("대통령령")
                            && !norm.contains("총리령")
                            && !norm.contains("부령")
                    }
                    // 제외 괄호 앵커를 거친 실체 인용 (#24):
                    // `(제3호를 제외하고 제4호를 적용한다)`,
                    // `(제3호를 제외한다) 및 제4호` 의 제4호는 앞 인용의
                    // 대상·항을 이어받는다. 절·문장 경계를 넘으면 잇지
                    // 않는다(blk2, validNB6).
                    || (excl_spans.contains(&(anchors[p].s, anchors[p].e))
                        && anchors[p].unit == want_unit
                        && gap.chars().count() <= 60
                        && excl_anchor_gap_ok(&gap))
                    // 제외 부정·포함 앵커 뒤 사슬 (#24 blk2):
                    // `(제3호를 제외하지 아니하고 제4호를 적용한다)`,
                    // `(제3호를 포함하고 제4호…)` 의 제4호는 부정·포함
                    // 연결형 바로 뒤에서 앞 인용의 대상·항을 이어받는다.
                    || (anchors[p].unit == want_unit
                        && gap.chars().count() <= 60
                        && neg_incl_anchor_gap_ok(&gap))
            });
            let mut tgt: Option<String> = Some(own.clone());
            let mut art = code.v;
            let mut own_para0 = false;
            let same: String = m
                .same
                .map_or(String::new(), |s| mstr(s.0, s.1).replace(' ', ""));
            if same.starts_with('이') {
                chained = false;
            }
            let same0 = same.chars().next();
            let same_gd = matches!(same0, Some('같') | Some('동'));
            // 머리 없는 앵커(별표 내부 등)는 열거 사슬로 이어질 때만 억제를 전파한다.
            // `같은 항 제3호`처럼 명시 상대 지시가 있으면 자기 항으로 본다.
            // 머리 없는 앵커가 최신이어도 명시 상대 지시는
            // 가장 최근의 실체 앵커를 기준으로 풀고, 실체 앵커가 없으면 자기
            // 조·항으로 본다. 머리 없는 앵커의 para=0을 물려받아 인용이
            // 침묵 탈락하면 정탐이 가려진다 (INV-05).
            let prev_real = anchors
                .iter()
                .enumerate()
                .filter(|(_, a)| a.e <= m_start && a.tgt.is_some())
                .max_by_key(|(_, a)| a.e)
                .map(|(k, _)| k);
            let from_prev = (!same.is_empty() && same_gd && prev_real.is_some()) || chained;
            if from_prev {
                let a = if chained {
                    &anchors[prev.unwrap()]
                } else {
                    &anchors[prev_real.unwrap()]
                };
                tgt = a.tgt.clone();
                art = a.art;
            }
            let para: i64;
            let item: i64;
            let num = |s: Option<relpi::Span>| s.map(|s| mstr(s.0, s.1));
            if let Some(p) = num(m.p) {
                para = dnum(&p);
                item = match num(m.i) {
                    Some(i) => artnum(&i, num(m.ib).as_deref()),
                    None => 0,
                };
            } else {
                item = artnum(&num(m.i2).unwrap(), num(m.ib2).as_deref());
                let prev_para = prev.map(|p| anchors[p].para);
                let prev_real_para = prev_real.map(|p| anchors[p].para);
                if same.ends_with('항') && same_gd {
                    para = prev_real_para.unwrap_or(pno.v);
                } else if same.ends_with('항') {
                    para = pno.v;
                } else if chained {
                    para = prev_para.unwrap();
                } else if !same.is_empty() && same_gd {
                    para = prev_real_para.unwrap_or(pno.v);
                } else if !same.is_empty() {
                    para = pno.v;
                } else {
                    para = if own_items.get(&(code, pno)).copied().unwrap_or(false) {
                        pno.v
                    } else {
                        0
                    };
                    own_para0 =
                        *pno == ZERO && own_items.get(&(code, &ZERO)).copied().unwrap_or(false);
                }
                // #861: 조 단위 인용(`제5조제1호`)에 이어진 상대 호(`제3호의2`)는 앞 인용의 항(0일 수 있다)을 물려받는다.
                let prev_has_item = from_prev
                    && prev.map_or(false, |p| anchors[p].para == 0 && anchors[p].item > 0);
                if para == 0 && !own_para0 && !prev_has_item {
                    // 제외 괄호 안 호(`각 호(제3호를 제외한다)`)는 항을 물려받지
                    // 못해 여기서 걸러지더라도, 뒤 실체 인용이 앞 인용의
                    // 대상·조·항으로 이어질 수 있게 그 좌표로 앵커를 남긴다 (#24).
                    if in_exclusion_paren(&t, m_start, m_end) {
                        if let Some(p) = prev {
                            let a = &anchors[p];
                            let (atgt, aart, apara) = (a.tgt.clone(), a.art, a.para);
                            excl_spans.insert((m_start, m_end));
                            anchors.push(Anchor {
                                s: m_start,
                                e: m_end,
                                tgt: atgt,
                                art: aart,
                                para: apara,
                                item,
                                mok: 0,
                                unit: b'i',
                            });
                            continue;
                        }
                    }
                    anchors.push(Anchor {
                        s: m_start,
                        e: m_end,
                        tgt,
                        art,
                        para: 0,
                        item: 0,
                        mok: 0,
                        unit: b'i',
                    });
                    continue;
                }
            }
            let Some(tg) = tgt.clone() else {
                anchors.push(Anchor {
                    s: m_start,
                    e: m_end,
                    tgt: None,
                    art: 0,
                    para,
                    item: 0,
                    mok: 0,
                    unit: 0,
                });
                continue;
            };
            let mkc = m.m1.or(m.m2);
            let mok = mkc.map_or(0, |k| {
                relpi::GANADA.chars().position(|g| g == mc[k]).unwrap() as i64 + 1
            });
            // #861: 상대 호 인용의 가지번호도 1000 미만만 받는다(`제1호의1000` 이 제2호가 되지 않는다).
            let bad_br = num(m.ib).as_deref().map_or(false, |b| dnum(b) >= 1000)
                || num(m.ib2).as_deref().map_or(false, |b| dnum(b) >= 1000);
            if bad_br {
                let vp = if para > 0 && para <= 100 { para } else { 0 };
                let vu = if m.p.is_some() && m.i.is_none() {
                    b'p'
                } else {
                    b'i'
                };
                anchors.push(Anchor {
                    s: m_start,
                    e: m_end,
                    tgt,
                    art,
                    para: vp,
                    item: 0,
                    mok: 0,
                    unit: vu,
                });
                continue;
            }
            let prev_key = if from_prev {
                prev.map(|p| (anchors[p].s, anchors[p].e))
            } else {
                None
            };
            let doubt_prev = prev_key.and_then(|key| doubt_spans.get(&key).copied());
            let bare_prev = prev_key.is_some_and(|key| bare_spans.contains(&key));
            let same_law_prev = prev_key.is_some_and(|key| same_law_spans.contains(&key));
            let is_jun_rel = junyong_tail(m_end);
            let subs_rel = if is_jun_rel {
                subs_at(m_end)
            } else {
                Vec::new()
            };
            // 제외 괄호 안 상대 인용(`각 호(제3호를 제외한다)`)은 실체 인용으로
            // 전개하지 않는다 (#24). 앵커는 남겨 뒤 사슬이 이어지게 한다.
            if in_exclusion_paren(&t, m_start, m_end) {
                excl_spans.insert((m_start, m_end));
                // `각 호(제3호를 제외한다)` 처럼 사슬로 잇지 못한 제외 인용은
                // 앵커 좌표를 앞 인용에서 가져와 뒤 실체 인용이 이어지게 한다.
                let (tgt, art, para) = if !from_prev {
                    match prev {
                        Some(p)
                            if mstr(anchors[p].e, m_start).chars().count() <= 20
                                && mstr(anchors[p].e, m_start).contains('(') =>
                        {
                            let a = &anchors[p];
                            (
                                a.tgt.clone(),
                                a.art,
                                if m.p.is_some() { para } else { a.para },
                            )
                        }
                        _ => (tgt, art, para),
                    }
                } else {
                    (tgt, art, para)
                };
                anchors.push(Anchor {
                    s: m_start,
                    e: m_end,
                    tgt,
                    art,
                    para,
                    item,
                    mok,
                    unit: if m.p.is_some() && m.i.is_none() {
                        b'p'
                    } else {
                        b'i'
                    },
                });
                continue;
            }
            // 상대 항·호 범위 전개: `제5조제1항부터 제3항까지`, `제5조제1항제1호부터 제3호까지` 등 (#582)
            if chained {
                if let Some(p_idx) = prev {
                    let a = &anchors[p_idx];
                    let gap = if a.s == 0 && a.e == 0 && carry_anchor_tail.is_some() {
                        format!(
                            "{} {}",
                            carry_anchor_tail.as_deref().unwrap(),
                            strip_mok_marker(&mstr(0, m_start))
                        )
                    } else {
                        mstr(a.e, m_start)
                    };
                    if a.tgt.as_deref() == Some(tg.as_str())
                        && a.art == art
                        && a.mok == 0
                        && mok == 0
                        && is_range_gap(&gap, t.sl(m_end, m_end + 8))
                    {
                        let mid_units: Vec<(i64, i64)> = if m.p.is_some()
                            && item == 0
                            && a.item == 0
                            && a.para > 0
                            && a.para < para
                            && para - a.para <= 200
                        {
                            ((a.para + 1)..para).map(|mp| (mp, 0)).collect()
                        } else if item > 0 && a.para == para && a.item > 0 && a.item < item {
                            mid_item_codes(a.item, item)
                                .into_iter()
                                .map(|mi| (para, mi))
                                .collect()
                        } else {
                            Vec::new()
                        };
                        for (mp, mi) in mid_units {
                            if let Some(r2) =
                                mk.mkref(code, pno, ino, &t, m_start, m_end, &tg, art, mp, mi, 0)
                            {
                                mk.refs[r2].extra.push(Extra::Relative);
                                mk.refs[r2].extra.push(Extra::Range);
                                push_carry(
                                    &mut mk.refs[r2].extra,
                                    doubt_prev,
                                    bare_prev,
                                    same_law_prev,
                                );
                                if is_jun_rel && truthy(&mk.refs[r2].dst) {
                                    mk.refs[r2].extra.push(Extra::Subs(subs_rel.clone()));
                                    junyong.push(r2);
                                }
                            }
                        }
                    }
                }
            }
            let mut made: Option<usize> = None;
            if let Some(r) = mk.mkref(
                code, pno, ino, &t, m_start, m_end, &tg, art, para, item, mok,
            ) {
                mk.refs[r].extra.push(Extra::Relative);
                made = Some(r);
                if from_prev {
                    if let Some(why) = doubt_prev {
                        mk.refs[r].extra.push(Extra::Doubt(why));
                        doubt_spans.insert((m_start, m_end), why);
                    }
                    if bare_prev {
                        mk.refs[r].extra.push(Extra::Bare);
                        bare_spans.insert((m_start, m_end));
                    }
                    if same_law_prev {
                        mk.refs[r].extra.push(Extra::SameLaw);
                        same_law_spans.insert((m_start, m_end));
                    }
                }
            }
            // 사슬 끝이 준용 서술로 닫히면 이 원소도 준용 간선이다. 첫 인용만 간선을 내면
            // `제3조제1항 및 제2항`·`제1호가목 및 나목` 의 뒤 원소가 junyong.jsonl 에서 사라진다 (#639).
            if let (Some(r), true) = (made, is_jun_rel) {
                if truthy(&mk.refs[r].dst) {
                    mk.refs[r].extra.push(Extra::Subs(subs_rel));
                    junyong.push(r);
                }
            }
            anchors.push(Anchor {
                s: m_start,
                e: m_end,
                tgt,
                art,
                para,
                item,
                mok,
                unit: if m.p.is_some() && m.i.is_none() {
                    b'p'
                } else {
                    b'i'
                },
            });
        }
        // 목 단독·병렬·범위 (#628): `제1호 가목·나목 및 다목`, `같은 호 나목`, `가목부터 다목까지`
        // 준용 서술로 닫히는 사슬에서는 목 하나하나가 준용 간선이 된다 (#639).
        for m in relpi::find_mok_iter(&mc) {
            let (m_start, m_end) = (m.start, m.end);
            let mut prev: Option<usize> = None;
            for (k, an) in anchors.iter().enumerate() {
                if an.e <= m_start && prev.map_or(true, |p| an.e > anchors[p].e) {
                    prev = Some(k);
                }
            }
            let mok = relpi::GANADA
                .chars()
                .position(|g| g == mc[m.m])
                .map(|k| k as i64 + 1)
                .unwrap_or(0);
            if mok == 0 {
                continue;
            }
            let same: String = m.same.map_or(String::new(), |s| {
                mstr(s.0, s.1).chars().filter(|c| !is_space(*c)).collect()
            });
            let tgt: Option<String>;
            let (art, para, item);
            let mut range_from = 0i64;
            let from_prev: bool;
            if same.starts_with('이') {
                // `이 호 가목`·`이 항 가목`·`이 조 가목`: 앞선 타법 인용이 아니라 현재 조·항·호의 목이다 (#861).
                if is_case
                    || is_annex
                    || code.v <= 0
                    || (same.ends_with('호') && ino.v == 0)
                    || (same.ends_with('항') && pno.v == 0)
                {
                    continue;
                }
                from_prev = false;
                tgt = Some(own.clone());
                art = code.v;
                para = if same.ends_with('조') { 0 } else { pno.v };
                item = if same.ends_with('조') || same.ends_with('항') {
                    0
                } else {
                    ino.v
                };
            } else {
                let Some(p) = prev else { continue };
                let a = &anchors[p];
                from_prev = true;
                if !same.is_empty() {
                    // `같은 호 가목`·`같은 항 가목`·`같은 조 가목`
                    tgt = a.tgt.clone();
                    art = a.art;
                    para = if same.ends_with('조') { 0 } else { a.para };
                    item = if same.ends_with('조') || same.ends_with('항') {
                        0
                    } else {
                        a.item
                    };
                } else {
                    let gap = if a.s == 0 && a.e == 0 && carry_anchor_tail.is_some() {
                        format!(
                            "{} {}",
                            carry_anchor_tail.as_deref().unwrap(),
                            strip_mok_marker(&mstr(0, m_start))
                        )
                    } else {
                        mstr(a.e, m_start)
                    };
                    if !(gap.trim().is_empty() || list_gap_rx().is_match(&gap)) {
                        continue;
                    }
                    if a.mok == 0 {
                        // 목만 나열하는 사슬은 앞선 목이 있을 때만 잇는다 (`제1항 및 나목` 같은 오인 방지).
                        continue;
                    }
                    tgt = a.tgt.clone();
                    art = a.art;
                    para = a.para;
                    item = a.item;
                    // `가목부터 다목까지`·`가목~다목`·`가목에서 다목까지`
                    let range = is_range_gap(&gap, t.sl(m_end, m_end + 8));
                    if range && a.mok > 0 && a.mok < mok {
                        range_from = a.mok + 1;
                    }
                }
            }
            let Some(tg) = tgt.clone() else {
                anchors.push(Anchor {
                    s: m_start,
                    e: m_end,
                    tgt: None,
                    art: 0,
                    para,
                    item: 0,
                    mok: 0,
                    unit: 0,
                });
                continue;
            };
            // 앞 목의 표시(doubt·bare·sameLaw)를 이어받고, 이 목 자리도 기록해 뒤따르는 목(`나목·다목`)까지 전파한다 (#639).
            let prev_key = if from_prev {
                prev.map(|p| (anchors[p].s, anchors[p].e))
            } else {
                None
            };
            let doubt = prev_key.and_then(|key| doubt_spans.get(&key).copied());
            let bare_prev = prev_key.map_or(false, |key| bare_spans.contains(&key));
            let same_law_prev = prev_key.map_or(false, |key| same_law_spans.contains(&key));
            if let Some(why) = doubt {
                doubt_spans.insert((m_start, m_end), why);
            }
            if bare_prev {
                bare_spans.insert((m_start, m_end));
            }
            if same_law_prev {
                same_law_spans.insert((m_start, m_end));
            }
            // 사슬 끝이 준용 서술로 닫히면 이 목도 준용 간선이다. 다만 미등록 법령을 가리키는 목에는
            // 간선(치환쌍)을 붙이지 않고 relative 인용으로만 남긴다 (#639).
            let is_jun = junyong_tail(m_end);
            let subs = if is_jun { subs_at(m_end) } else { Vec::new() };
            // 제외 괄호 안 목 인용(`(나목을 제외한다)`)은 전개하지 않는다 (#24).
            if in_exclusion_paren(&t, m_start, m_end) {
                excl_spans.insert((m_start, m_end));
                anchors.push(Anchor {
                    s: m_start,
                    e: m_end,
                    tgt,
                    art,
                    para,
                    item,
                    mok,
                    unit: b'm',
                });
                continue;
            }
            if range_from > 0 {
                for k in range_from..mok {
                    if let Some(r2) =
                        mk.mkref(code, pno, ino, &t, m_start, m_end, &tg, art, para, item, k)
                    {
                        mk.refs[r2].extra.push(Extra::Relative);
                        mk.refs[r2].extra.push(Extra::Range);
                        push_carry(&mut mk.refs[r2].extra, doubt, bare_prev, same_law_prev);
                        if is_jun && truthy(&mk.refs[r2].dst) {
                            mk.refs[r2].extra.push(Extra::Subs(subs.clone()));
                            junyong.push(r2);
                        }
                    }
                }
            }
            if let Some(r) = mk.mkref(
                code, pno, ino, &t, m_start, m_end, &tg, art, para, item, mok,
            ) {
                mk.refs[r].extra.push(Extra::Relative);
                push_carry(&mut mk.refs[r].extra, doubt, bare_prev, same_law_prev);
                if is_jun && truthy(&mk.refs[r].dst) {
                    mk.refs[r].extra.push(Extra::Subs(subs.clone()));
                    junyong.push(r);
                }
            }
            anchors.push(Anchor {
                s: m_start,
                e: m_end,
                tgt,
                art,
                para,
                item,
                mok,
                unit: b'm',
            });
        }
        // 전항·전조·전호·본조 단독 상대참조 (#628)
        if !is_case && !is_annex {
            for pm in prev_ref_rx().find_iter(text) {
                let (s, e) = (t.ci(pm.start()), t.ci(pm.end()));
                // 낱말의 일부(`전조작`, `공전조`)를 걸러낸다.
                if s > 0 && t.sl(s - 1, s).chars().next().is_some_and(is_hangul) {
                    continue;
                }
                if !mok_boundary_ok(t.sl(e, e + 24)) {
                    continue;
                }
                let (art, para, item) = match pm.as_str() {
                    // 가지번호 조문(`제44조의2`)의 전조는 앞 번지수가 아니라 같은 번지수의 본조(`제44조`)다.
                    "전조" => (
                        if code.v % 1000 > 0 {
                            code.v - (code.v % 1000)
                        } else {
                            code.v - 1000
                        },
                        0,
                        0,
                    ),
                    "본조" => (code.v, 0, 0),
                    "전항" => {
                        if pno.v <= 1 {
                            continue;
                        }
                        (code.v, pno.v - 1, 0)
                    }
                    "전호" => {
                        // klaw-xml 의 호 번호(ino.v)는 artnum 규약(1000 배수, 가지번호 +1)을 따른다.
                        // `제1호의1` 은 없으므로 `제1호의2` 의 전호는 제1호다 (#861).
                        let prev_item = if ino.v >= 1000 {
                            let b = ino.v % 1000;
                            if b == 0 {
                                ino.v - 1000
                            } else if b == 2 {
                                ino.v - 2
                            } else {
                                ino.v - 1
                            }
                        } else {
                            0
                        };
                        if prev_item <= 0 {
                            continue;
                        }
                        (code.v, pno.v, prev_item)
                    }
                    _ => continue,
                };
                if art <= 0 {
                    continue;
                }
                if let Some(r) = mk.mkref(code, pno, ino, &t, s, e, own, art, para, item, 0) {
                    mk.refs[r].extra.push(Extra::Relative);
                }
            }
        }
        // 앞거르기: 결정례(CASE)는 위임 추출 대상이 아니며, '정' 과 대상 법령·행정규칙 표지가 있어야 맞는다 (#579)
        let may_deleg = !is_case
            && text0.contains('정')
            && (text0.contains('령')
                || text0.contains("조례")
                || text0.contains("규칙")
                || text0.contains("고시")
                || text0.contains("훈령")
                || text0.contains("예규")
                || text0.contains("지침"));
        if may_deleg {
            extract_delegs(text0, &t, &t0, code, pno, &mut deleg);
        }
        // #874: 같은 호 그룹의 다음 목 단위로 사슬 상태를 넘긴다.
        // 조 인용(`cite_iter`) 꼬리와 상대 인용(`anchors`) 꼬리를 따로 유지해, 중간 목의 자기 항·호 인용이
        // 앞선 타법 조 인용과의 비사슬 문맥(`에 따른 사항`)을 지워 버리지 않게 한다.
        carry = unit_group.map(|g| {
            let cite_end = prev_end.filter(|e| *e > 0).unwrap_or(0);
            let cite_tail = if cite_end > 0 {
                t.sl(cite_end, t.n()).to_string()
            } else if let Some(c) = &carry_in {
                format!("{} {}", c.cite_tail, strip_mok_marker(text))
            } else {
                text.to_string()
            };
            let last_real_anchor = anchors
                .iter()
                .filter(|a| a.e > 0)
                .max_by_key(|a| a.e)
                .cloned();
            let (anchor_tail, anchor, doubt, bare, same_law) = if let Some(la) = last_real_anchor {
                let k = (la.s, la.e);
                (
                    t.sl(la.e, t.n()).to_string(),
                    Some(la),
                    doubt_spans.get(&k).copied(),
                    bare_spans.contains(&k),
                    same_law_spans.contains(&k),
                )
            } else if let Some(c) = &carry_in {
                // 이 단위에 새 인용이 없으면 직전 꼬리와 표시를 그대로 이어 붙여 간격 판정을 유지한다.
                (
                    format!("{} {}", c.anchor_tail, strip_mok_marker(text)),
                    c.anchor.clone(),
                    c.doubt,
                    c.bare,
                    c.same_law,
                )
            } else {
                (text.to_string(), None, None, false, false)
            };
            UnitCarry {
                group: g,
                prev_target: prev_target.clone(),
                prev_ref,
                prev_parallels: prev_parallels.clone(),
                cite_tail,
                anchor_tail,
                doubt,
                bare,
                same_law,
                anchor,
            }
        });
    }
    LawOut {
        record_id: l.record_id(),
        refs: mk.refs,
        deleg,
        junyong,
    }
}

// ------------------------------------------------------------ annex_refs

/// `annex_refs([l])` 의 한 법령 몫.
/// ANNEX_A/B.finditer(text): 앞의 `(?<![가-힣])` 를 손으로 본다.
pub fn annex_iter<'h>(rx: &Regex, text: &'h str) -> Vec<Captures<'h>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos <= text.len() {
        let Some(c) = rx.captures_at(text, pos) else {
            break;
        };
        let m = c.get(0).unwrap();
        if let Some(p) = text[..m.start()].chars().next_back() {
            if is_hangul(p) {
                pos = m.start() + text[m.start()..].chars().next().unwrap().len_utf8();
                continue;
            }
        }
        pos = m.end();
        out.push(c);
    }
    out
}

/// 별표 종류 `1`(별표)·`2`(별지·서식)의 정규식. 그 밖의 값은 다른 종류로 조용히 바꾸지 않고 오류다 (#762).
pub fn annex_rx(kind: u8) -> Result<&'static Regex, String> {
    match kind {
        1 => Ok(annex_a_rx()),
        2 => Ok(annex_b_rx()),
        k => Err(format!(
            "별표 종류는 1(별표) 또는 2(별지·서식)만 됩니다: {}",
            k
        )),
    }
}

/// 별표·별지 코드(`1000 * 본번 + 가지번호`) 범위의 중간 값들 (#582, #861).
/// 끝점에 가지번호가 있어도 중간 본번을 빠뜨리지 않는다: `별표 1부터 별표 3의2까지` → 별표 2, 별표 3.
/// 시작점 가지번호 뒤는 호와 같은 이유로 만들지 않는다 (#874).
fn mid_annex_pairs(pm: i64, ps: i64, cm: i64, cs: i64) -> Vec<(i64, i64)> {
    if pm <= 0 || (cm, cs) <= (pm, ps) {
        return Vec::new();
    }
    if pm == cm {
        if cs > ps && cs - ps <= 100 {
            let start = if ps == 0 { 2 } else { ps + 1 };
            if start < cs {
                return (start..cs).map(|s| (cm, s)).collect();
            }
        }
        return Vec::new();
    }
    if cm - pm > 200 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for m in (pm + 1)..=cm {
        if m == cm && cs == 0 {
            break;
        }
        out.push((m, 0));
    }
    if cs > 2 {
        for s in 2..cs {
            out.push((cm, s));
        }
    }
    out
}

/// 별표 앞 창이 자기 문서를 가리키는가 (`이 법`, `「자기이름」`, 공백 뺀 자기 이름) (#861).
/// 별표 앞 창을 마지막 문장 끝에서 자른다 (#861).
/// 괄호·낫표 안의 날짜 점(`(2024. 1. 1. 시행)`)이나 숫자 뒤의 날짜 점(`2024. 1. 1.`)은 문장 끝으로 보지 않는다.
fn last_sentence_tail(window: &str) -> &str {
    let mut depth: i32 = 0;
    let mut prev: Option<char> = None;
    let mut last_cut = 0usize;
    let mut it = window.char_indices().peekable();
    while let Some((_, c)) = it.next() {
        match c {
            '(' | '（' | '[' | '「' | '『' | '<' | '〈' => depth += 1,
            ')' | '）' | ']' | '」' | '』' | '>' | '〉' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            _ => {}
        }
        if depth == 0 {
            let sent_end = matches!(c, '。' | '!' | '?')
                || (c == '.'
                    && prev.is_some_and(|p| {
                        is_hangul(p) || matches!(p, ')' | '）' | ']' | '」' | '』' | '>' | '〉')
                    }));
            if sent_end {
                if let Some(&(ws_idx, nxt)) = it.peek() {
                    if is_space(nxt) {
                        last_cut = ws_idx + nxt.len_utf8();
                    }
                }
            }
        }
        prev = Some(c);
    }
    &window[last_cut..]
}

/// `w` 끝이 `own`(공백 무시, 선택적 소유격 `의`)이고 앞 글자가 다른 한글 법령명의 일부가 아닌지 확인한다 (#861).
fn ends_with_own_title(w: &str, own: &str) -> bool {
    let s = w.trim_end_matches(is_space);
    if let Some(rest) = s.strip_suffix('의') {
        if ends_with_own_title_exact(rest.trim_end_matches(is_space), own) {
            return true;
        }
    }
    ends_with_own_title_exact(s, own)
}

fn ends_with_own_title_exact(s: &str, own: &str) -> bool {
    let mut own_it = own.chars().rev().peekable();
    let mut match_start = s.len();
    for (idx, wc) in s.char_indices().rev() {
        if own_it.peek().is_none() {
            break;
        }
        if is_space(wc) {
            continue;
        }
        if Some(wc) != own_it.next() {
            return false;
        }
        match_start = idx;
    }
    if own_it.peek().is_some() {
        return false;
    }
    !s[..match_start]
        .chars()
        .next_back()
        .is_some_and(|p| is_hangul(p) || matches!(p, 'ㆍ' | '·'))
}

/// 별표 앞 창이 자기 문서를 가리키는가 (`이 법`, `「자기이름」`, 자기 문맥의 `같은 법`, 어절 경계가 맞는 자기 이름) (#861).
fn annex_self_reference(window: &str, own: &str) -> bool {
    if own.is_empty() {
        return false;
    }
    let mut w = window.trim_end_matches(is_space);
    if let Some(rest) = w.strip_suffix('의') {
        let r_trim = rest.trim_end_matches(is_space);
        if r_trim.ends_with([')', '）']) {
            w = r_trim;
        }
    }
    if let Some(pm) = alias_mid_paren_rx().find(w) {
        let inner = &w[pm.start()..];
        if !inner.contains('「') && !inner.contains('｣') {
            w = w[..pm.start()].trim_end_matches(is_space);
        }
    }
    if let Some(c) = annex_quoted_tail_rx().captures(w) {
        return norm(&c[1]) == own;
    }
    let kind_ok = |k: &str| match k {
        "법" | "법률" => ends_any(own, &["법", "법률"]),
        "영" => own.ends_with('령'),
        "규칙" => own.ends_with("규칙"),
        "조례" => own.ends_with("조례"),
        _ => false,
    };
    if let Some(c) = annex_this_tail_rx().captures(w) {
        return kind_ok(&c[1]);
    }
    if let Some(c) = annex_same_tail_rx().captures(w) {
        let same_k = &c[1];
        if !kind_ok(same_k) {
            return false;
        }
        let before_same = &w[..c.get(0).unwrap().start()];
        // #874: 인용부호·자기 지시(`이 법`)·조사 붙은 어절 후보를 끝 위치로 통합해 가장 가까운 선행사만 본다.
        let mut cand: Option<(usize, String)> = lawname_rx()
            .captures_iter(before_same)
            .last()
            .map(|qc| (qc.get(0).unwrap().end(), norm(&qc[1])));
        for tc in annex_this_any_rx().captures_iter(before_same) {
            if kind_ok(&tc[1]) {
                let end = tc.get(0).unwrap().end();
                if cand.as_ref().map_or(true, |(pos, _)| *pos < end) {
                    cand = Some((end, own.to_string()));
                }
            }
        }
        let matches_same_kind = |stem: &str| match same_k {
            "법" | "법률" => ends_any(stem, &["법", "법률"]),
            "영" => stem.ends_with('령'),
            "규칙" => stem.ends_with("규칙"),
            "조례" => stem.ends_with("조례"),
            _ => false,
        };
        let is_generic_law_tok = |s: &str| {
            matches!(
                s,
                "법" | "법률"
                    | "영"
                    | "령"
                    | "규칙"
                    | "조례"
                    | "이법"
                    | "본법"
                    | "같은법"
                    | "동법"
                    | "이영"
                    | "같은영"
                    | "이규칙"
                    | "같은규칙"
                    | "이조례"
                    | "같은조례"
                    | "이법률"
                    | "본법률"
                    | "같은법률"
            )
        };
        let strip_law_josa = |s: &str| -> Option<String> {
            const JOSAS: &[&str] = &[
                "에서는",
                "에서도",
                "에서만",
                "에서의",
                "으로부터",
                "으로서",
                "으로써",
                "에서",
                "으로",
                "로서",
                "로써",
                "이나",
                "부터",
                "까지",
                "에는",
                "에도",
                "에만",
                "과의",
                "와의",
                "보다",
                "에게",
                "이란",
                "란",
                "의",
                "에",
                "을",
                "를",
                "은",
                "는",
                "이",
                "가",
                "과",
                "와",
                "도",
                "만",
                "로",
                "나",
            ];
            if matches_same_kind(s) && !is_generic_law_tok(s) && s.chars().count() >= 2 {
                return Some(s.to_string());
            }
            for j in JOSAS {
                if let Some(st) = s.strip_suffix(j) {
                    if matches_same_kind(st) && !is_generic_law_tok(st) && st.chars().count() >= 2 {
                        return Some(st.to_string());
                    }
                }
            }
            None
        };
        for mm in kor_word_rx()
            .find_iter(before_same)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            let wn = norm(mm.as_str().trim_matches(|ch| ch == 'ㆍ' || ch == '·'));
            if is_generic_law_tok(&wn) {
                continue;
            }
            if let Some(stem) = strip_law_josa(&wn) {
                if cand.as_ref().map_or(true, |(pos, _)| *pos < mm.end()) {
                    cand = Some((mm.end(), stem));
                }
                break;
            }
        }
        return match cand {
            Some((_, n)) => n == own,
            // #874: 선행사를 못 찾으면 자기 별표로 단정하지 않는다. 맨 조문 인용만 자기 문맥으로 본다.
            None => paren_art_rx().is_match(before_same),
        };
    }
    ends_with_own_title(w, own)
}

/// `annex_refs([l])` 의 한 법령 몫.
/// `None` 은 "별표 없음"이 아니라 "모름"이다: 문맥 전용 수준(`--ctx`)으로 읽은 법령은 별표단위를 읽지 않았으므로
/// 빈 목록과 구분해 돌려준다. `annex_known` 이 거짓인 법령은 별표단위가 아예 없는 것이라 빈 목록이 맞다 (#762).
pub fn annex_scan(l: &Law) -> Result<Option<Vec<Annex>>, String> {
    let mut out = Vec::new();
    if l.context {
        return Ok(None);
    }
    if !l.annex_known {
        return Ok(Some(out));
    }
    let is_case = klaw_xml::kdocs::is_case_kind(l.doc.as_str());
    let own_norm = norm(l.own_name.as_deref().unwrap_or(&l.name));
    for (code, pno, ino, text0, _, _) in units(l) {
        if !text0.contains("별표") && !text0.contains("별지") && !text0.contains("서식") {
            continue;
        }
        let text = mask_quotes(&text0);
        if !is_case && amend_text_rx().is_match(&text) {
            continue;
        }
        let t = T::new(&text);
        for (kd, ms) in [
            (1, annex_iter(annex_a_rx(), &text)),
            (2, annex_iter(annex_b_rx(), &text)),
            (2, annex_iter(annex_c_rx(), &text)),
        ] {
            let mut prev_annex: Option<(usize, i64, i64, Option<String>)> = None;
            for (idx, c) in ms.iter().enumerate() {
                let m = c.get(0).unwrap();
                let (s, e) = (t.ci(m.start()), t.ci(m.end()));
                let next_full_s = ms
                    .get(idx + 1)
                    .map(|nc| t.ci(nc.get(0).unwrap().start()))
                    .unwrap_or_else(|| t.n());
                let window = t.sl(s.saturating_sub(80), s);
                let window = last_sentence_tail(window);
                let tw = T::new(window);
                let w12 = tw.sl(tw.n().saturating_sub(12), tw.n());
                let mut sub_to: Option<String> = None;
                // #861: `이 법 별표 1`, `「시험법」 별표 1` 처럼 자기 문서의 별표는 타법 가드로 버리지 않는다.
                let self_ref = annex_self_reference(t.sl(0, s), &own_norm);
                if !self_ref
                    && (annex_other_rx().is_match(w12)
                        || window.contains('」')
                        || annex_after_cite_rx().is_match(window))
                {
                    // 하위법령 별표·별지 위임(`대통령령 별표 1에서 정하는 …`)은 타법 오탐으로 버리지 않고
                    // 대상 법종(`to`)을 붙여 보존한다 (#579).
                    if !window.contains('」') && !annex_after_cite_rx().is_match(window) {
                        if let Some(sc) = sub_annex_prefix_rx().captures(window) {
                            if sub_annex_deleg_tail_rx().is_match(t.sl(e, e + 24)) {
                                sub_to = Some(sc[1].to_string());
                            }
                        }
                    }
                    if sub_to.is_none() {
                        prev_annex = None;
                        continue;
                    }
                }
                let a = klaw_xml::py::py_int(&c[1])?;
                let b_match = c
                    .name("b")
                    .or_else(|| c.name("b1"))
                    .or_else(|| c.name("b2"))
                    .or_else(|| c.name("b3"))
                    .or_else(|| c.name("b4"));
                let b = match b_match {
                    Some(x) => klaw_xml::py::py_int(x.as_str())?,
                    None => Int::Small(0),
                };
                // #861: `별지 제1~3호서식`·`서식 제1~3호` 처럼 한 맞춤 안의 물결표 범위 끝점
                let range_end = match c.name("re") {
                    Some(x) => Some(klaw_xml::py::py_int(x.as_str())?),
                    None => None,
                };
                // #874: 범위 끝점 가지번호(`별지 제1호~제3호의2서식`)
                let range_branch = match c
                    .name("rb")
                    .or_else(|| c.name("rb1"))
                    .or_else(|| c.name("rb2"))
                {
                    Some(x) => klaw_xml::py::py_int(x.as_str())?,
                    None => Int::Small(0),
                };
                // #874: 별표·별지 가지번호 1000 이상은 다음 본번과 겹치므로 레코드를 만들지 않는다.
                // `서식 제1호의1000`(유니코드 Nd 포함)처럼 가지번호가 맞춤 밖에 남는 표기도 같은 이유로 거른다.
                let tail_branch_bad = {
                    let tail = t.sl(e, e + 16);
                    let tail = tail.trim_start_matches(is_space);
                    match tail.strip_prefix('의') {
                        Some(rest) => {
                            let digits: String = rest
                                .trim_start_matches(is_space)
                                .chars()
                                .take_while(|ch| klaw_xml::py::is_decimal(*ch))
                                .collect();
                            !digits.is_empty() && dnum(&digits) >= 1000
                        }
                        None => false,
                    }
                };
                let branch_bad = tail_branch_bad
                    || match &b {
                        Int::Small(v) => *v >= 1000,
                        Int::Big(_) => true,
                    }
                    || match &range_branch {
                        Int::Small(v) => *v >= 1000,
                        Int::Big(_) => true,
                    };
                if branch_bad {
                    prev_annex = None;
                    continue;
                }
                let cur_pair = match (&a, &b) {
                    (Int::Small(am), Int::Small(bm)) => Some((*am, *bm)),
                    _ => None,
                };
                // `별표 1부터 별표 3까지` 처럼 완전 표기끼리 범위로 이어진 경우 중간 번호를 전개한다 (#582).
                if let (Some((pe, pm, ps, ref pto)), Some((cm, cs))) = (&prev_annex, cur_pair) {
                    let gap = t.sl(*pe, s);
                    if *pto == sub_to
                        && list_gap_rx().is_match(gap)
                        && is_range_gap(gap, t.sl(e, e + 8))
                    {
                        for (mm, ms2) in mid_annex_pairs(*pm, *ps, cm, cs) {
                            out.push(Annex {
                                art: code.clone(),
                                para: pno.clone(),
                                item: ino.get().clone(),
                                kind: kd,
                                annex: klaw_xml::py::mul1000_add(&Int::Small(mm), &Int::Small(ms2)),
                                quote: t.sl(s.saturating_sub(30), e + 30).to_string(),
                                to: sub_to.clone(),
                            });
                        }
                    }
                }
                out.push(Annex {
                    art: code.clone(),
                    para: pno.clone(),
                    item: ino.get().clone(),
                    kind: kd,
                    annex: klaw_xml::py::mul1000_add(&a, &b),
                    quote: t.sl(s.saturating_sub(30), e + 30).to_string(),
                    to: sub_to.clone(),
                });
                let mut last_e = e;
                let mut last_pair = cur_pair;
                // #861: 한 맞춤 안의 범위(`별지 제1~3호서식`): 첫값·중간·끝값을 차례로 낸다.
                // #874: 역전 물결표 범위(`별지 제3~1호서식`)는 끝점을 만들지 않는다.
                if let (Some(Int::Small(rm)), Int::Small(am), Int::Small(bm), Int::Small(rs)) =
                    (&range_end, &a, &b, &range_branch)
                {
                    if (*rm, *rs) > (*am, *bm) {
                        for (mm, ms2) in mid_annex_pairs(*am, *bm, *rm, *rs) {
                            out.push(Annex {
                                art: code.clone(),
                                para: pno.clone(),
                                item: ino.get().clone(),
                                kind: kd,
                                annex: klaw_xml::py::mul1000_add(&Int::Small(mm), &Int::Small(ms2)),
                                quote: t.sl(s.saturating_sub(30), e + 30).to_string(),
                                to: sub_to.clone(),
                            });
                        }
                        out.push(Annex {
                            art: code.clone(),
                            para: pno.clone(),
                            item: ino.get().clone(),
                            kind: kd,
                            annex: klaw_xml::py::mul1000_add(&Int::Small(*rm), &Int::Small(*rs)),
                            quote: t.sl(s.saturating_sub(30), e + 30).to_string(),
                            to: sub_to.clone(),
                        });
                        last_pair = Some((*rm, *rs));
                    }
                }
                // `별표 1 내지 3`, `별표 1·2`, `별표 1부터 3까지` 처럼 `별표` 생략 목록·범위를 전개한다 (#582).
                if kd == 1 {
                    while let Some((pm, ps)) = last_pair {
                        if last_e >= next_full_s {
                            break;
                        }
                        let rest = &text[t.byte(last_e)..t.byte(next_full_s)];
                        let Some(bc) = annex_bare_step_rx().captures(rest) else {
                            break;
                        };
                        let bm0 = bc.get(0).unwrap();
                        let sep = bc.name("sep").unwrap().as_str();
                        let after = &rest[bm0.end()..];
                        if sep == "에서" && !after.trim_start().starts_with("까지") {
                            break;
                        }
                        if !is_valid_bare_annex_tail(after) {
                            break;
                        }
                        let na = klaw_xml::py::py_int(&bc["a"])?;
                        let nb = match bc.name("b") {
                            Some(x) => klaw_xml::py::py_int(x.as_str())?,
                            None => Int::Small(0),
                        };
                        if match &nb {
                            Int::Small(v) => *v >= 1000,
                            Int::Big(_) => true,
                        } {
                            break;
                        }
                        let step_e = t.ci(t.byte(last_e) + bm0.end());
                        let next_pair = match (&na, &nb) {
                            (Int::Small(am), Int::Small(bm)) => Some((*am, *bm)),
                            _ => None,
                        };
                        let is_rng =
                            matches!(sep, "부터" | "에서" | "내지" | "~" | "∼" | "～" | "–" | "—");
                        if let (true, Some((cm, cs))) = (is_rng, next_pair) {
                            for (mm, ms2) in mid_annex_pairs(pm, ps, cm, cs) {
                                out.push(Annex {
                                    art: code.clone(),
                                    para: pno.clone(),
                                    item: ino.get().clone(),
                                    kind: kd,
                                    annex: klaw_xml::py::mul1000_add(
                                        &Int::Small(mm),
                                        &Int::Small(ms2),
                                    ),
                                    quote: t.sl(s.saturating_sub(30), step_e + 30).to_string(),
                                    to: sub_to.clone(),
                                });
                            }
                        }
                        out.push(Annex {
                            art: code.clone(),
                            para: pno.clone(),
                            item: ino.get().clone(),
                            kind: kd,
                            annex: klaw_xml::py::mul1000_add(&na, &nb),
                            quote: t.sl(s.saturating_sub(30), step_e + 30).to_string(),
                            to: sub_to.clone(),
                        });
                        last_e = step_e;
                        last_pair = next_pair;
                    }
                }
                prev_annex = last_pair.map(|(lm, ls)| (last_e, lm, ls, sub_to));
            }
        }
    }
    Ok(Some(out))
}

/// `annex_scan` 의 옛 이름. "모름"을 빈 목록으로 접어 돌려준다.
pub fn annex_one(l: &Law) -> Result<Vec<Annex>, String> {
    Ok(annex_scan(l)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_cache_eviction_preserves_replaced_valid_entry_and_fails_closed_without_lock() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_resolve_evict_race_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let shard = dir.join("ab");
        std::fs::create_dir_all(&shard).unwrap();
        let entry = shard.join("deadbeef.pack");
        std::fs::write(&entry, b"CORRUPT").unwrap();
        let corrupt_md = std::fs::metadata(&entry).unwrap();
        evict_corrupt_cache_file(&entry, &corrupt_md);
        assert!(!entry.exists(), "unreplaced corrupt entry must be evicted");
        std::fs::write(&entry, b"CORRUPT_AGAIN").unwrap();
        let stale_md = std::fs::metadata(&entry).unwrap();
        let tmp = shard.join("valid.tmp");
        std::fs::write(&tmp, b"VALID_FROM_B").unwrap();
        publish_cache_file(&tmp, &entry).unwrap();
        evict_corrupt_cache_file(&entry, &stale_md);
        assert_eq!(
            std::fs::read(&entry).unwrap(),
            b"VALID_FROM_B",
            "delayed eviction must not delete a concurrently published valid entry"
        );
        let lock_path = shard.join(".resolve_repair.lock");
        let _ = std::fs::remove_file(&lock_path);
        std::fs::create_dir(&lock_path).unwrap();
        let valid_md = std::fs::metadata(&entry).unwrap();
        evict_corrupt_cache_file(&entry, &valid_md);
        assert!(
            entry.exists(),
            "eviction without repair lock must be skipped"
        );
        std::fs::write(&tmp, b"MUST_NOT_PUBLISH").unwrap();
        assert!(
            publish_cache_file(&tmp, &entry).is_err(),
            "publishing without repair lock must fail closed"
        );
        assert_eq!(std::fs::read(&entry).unwrap(), b"VALID_FROM_B");
        std::fs::remove_dir(&lock_path).unwrap();
        #[cfg(unix)]
        {
            let target = dir.join("corrupt_target.bin");
            std::fs::write(&target, b"CORRUPT_TARGET").unwrap();
            let _ = std::fs::remove_file(&entry);
            std::os::unix::fs::symlink(&target, &entry).unwrap();
            let target_md = std::fs::metadata(&entry).unwrap();
            evict_corrupt_cache_file(&entry, &target_md);
            assert!(
                std::fs::symlink_metadata(&entry).is_err(),
                "corrupt symlink must be evicted"
            );
            assert!(target.exists(), "eviction must remove only the link");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 작은 결정적 의사난수(xorshift)
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn mask_same_as_regex() {
        let pieces = [
            "[",
            "]",
            "<",
            ">",
            "\"",
            "“",
            "”",
            "‘",
            "’",
            "\n",
            " ",
            "종전",
            "이동",
            "개정",
            "신설",
            "본조신설",
            "전문개정",
            "가",
            "1",
            "제목개정",
        ];
        let mut r = Rng(0x9e3779b97f4a7c15);
        for _ in 0..20000 {
            let n = (r.next() % 60) as usize;
            let mut s = String::new();
            for _ in 0..n {
                let k = (r.next() % pieces.len() as u64) as usize;
                // 긴 내용(상한 근처)도 나오게
                if r.next() % 23 == 0 {
                    s.push_str(&"가".repeat((r.next() % 210) as usize));
                }
                s.push_str(pieces[k]);
            }
            assert_eq!(mask_quotes(&s), mask_quotes_regex(&s), "{:?}", s);
        }
    }

    #[test]
    fn relpi_backtracking() {
        let t = |s: &str| -> Vec<(usize, usize)> {
            let c: Vec<char> = s.chars().collect();
            relpi::find_iter(&c)
                .iter()
                .map(|m| (m.start, m.end))
                .collect()
        };
        // 앞보기가 실패하면 더 짧은 후보로 물러난다
        assert_eq!(t("제1항제2호서식"), vec![(0, 3)]);
        assert_eq!(t("제3호의12표"), vec![(0, 5)]);
        assert_eq!(t("제3호의2서식"), vec![]);
        // 뒤보기: 숫자·'항' 바로 뒤의 '제N호' 는 아니다
        assert_eq!(t("같은항제2호"), vec![]);
        assert_eq!(t("같은 항 제2호 가목"), vec![(0, 11)]);
    }

    #[test]
    fn non_context_law_takes_precedence_over_later_context_shadow() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "EFLAW_UPCOMING_001234_270001".into(),
            kind: "법률".into(),
            name: "시험예정법".into(),
            org: String::new(),
            context: false,
            articles: vec![
                ArtHead {
                    code: PInt::small(1000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(2000),
                    deleted: false,
                    future: false,
                },
            ],
            expired: Vec::new(),
        });
        ctx.add(&LawHead {
            id: "001234".into(),
            kind: "법률".into(),
            name: "시험예정법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead {
                code: PInt::small(1000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.finish();

        // 나중에 적재된 문맥(context: true) 구 현행법이 비문맥(!context) 시행예정법 바인딩을 덮어쓰면 안 되며,
        // dup_names 오염으로 bare 인용이 막혀서도 안 된다 (#496).
        assert_eq!(
            ctx.lookup_law(&norm("시험예정법")).map(String::as_str),
            Some("EFLAW_UPCOMING_001234_270001")
        );
        assert!(!ctx.dup_names.contains(&norm("시험예정법")));

        // 서로 다른 기관의 자치법규 샤드 문맥(org 가 다른 경우)은 기존처럼 byname_orgs 와 dup_names 를 유지해야 한다.
        let mut octx = Ctx::default();
        octx.add(&LawHead {
            id: "ORD_SEOUL".into(),
            kind: "C0001".into(),
            name: "행정기구 설치 조례".into(),
            org: "서울특별시".into(),
            context: false,
            articles: vec![ArtHead {
                code: PInt::small(1000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        octx.add(&LawHead {
            id: "ORD_BUSAN".into(),
            kind: "C0001".into(),
            name: "행정기구 설치 조례".into(),
            org: "부산광역시".into(),
            context: true,
            articles: vec![ArtHead {
                code: PInt::small(1000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        octx.finish();
        assert!(octx.dup_names.contains(&norm("행정기구 설치 조례")));
        assert_eq!(
            octx.lookup_law_for(&norm("행정기구 설치 조례"), "서울특별시")
                .map(String::as_str),
            Some("ORD_SEOUL")
        );
        assert_eq!(
            octx.lookup_law_for(&norm("행정기구 설치 조례"), "부산광역시")
                .map(String::as_str),
            Some("ORD_BUSAN")
        );
        assert_eq!(
            octx.lookup_law_for(&norm("행정기구 설치 조례"), "대전광역시"),
            None
        );
    }

    #[test]
    fn issue_21_ambiguous_same_name_without_org_does_not_resolve_to_last() {
        let mk = |id: &str, name: &str, org: &str| LawHead {
            id: id.into(),
            kind: "법률".into(),
            name: name.into(),
            org: org.into(),
            context: false,
            articles: vec![ArtHead {
                code: PInt::small(1000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        };
        // 기관이 둘 다 비어 구분할 수 없는 동명 법령 둘: 등록 순서와 무관하게
        // 마지막 등록이 침묵으로 이기면 안 된다 (#21). 이름 존재(inb)는 유지돼
        // 인용이 외부 인용으로 새지 않고 해소 불가로 남아야 한다.
        for order in [["LAW_A", "LAW_B"], ["LAW_B", "LAW_A"]] {
            let mut ctx = Ctx::default();
            for id in order {
                ctx.add(&mk(id, "시험·법", ""));
            }
            ctx.finish();
            assert_eq!(ctx.lookup_law(&norm("시험·법")), None, "order={order:?}");
            assert_eq!(ctx.lookup_law_for(&norm("시험·법"), "어느기관"), None);
            // 가운뎃점 변형(fold) 질의도 같은 모호함을 우회하면 안 된다.
            assert_eq!(
                ctx.lookup_law(&norm("시험ㆍ법")),
                None,
                "fold order={order:?}"
            );
            assert!(ctx.has_bare_name(&norm("시험·법")));
            assert!(ctx.dup_names.contains(&norm("시험·법")));
        }
        // 양성 대조: 유일한 이름은 그대로 해소되고, 기관으로 갈리는 동명은
        // 기관이 맞을 때만 해소되며, 같은 id 의 중복 기록은 모호하지 않다.
        let mut ctx = Ctx::default();
        ctx.add(&mk("LAW_ONLY", "유일법", ""));
        ctx.add(&mk("ORD_SEOUL", "행정기구 설치 조례", "서울특별시"));
        ctx.add(&mk("ORD_BUSAN", "행정기구 설치 조례", "부산광역시"));
        ctx.add(&mk("LAW_DUP", "중복기록법", "어느기관"));
        ctx.add(&mk("LAW_DUP", "중복기록법", "어느기관"));
        ctx.add(&mk("LAW_DUP_ORG", "기관상이중복법", "서울특별시"));
        ctx.add(&mk("LAW_DUP_ORG", "기관상이중복법", "부산광역시"));
        ctx.add(&mk("LAW_MIX_A", "혼합중복법", "어느기관"));
        ctx.add(&mk("LAW_MIX_A", "혼합중복법", "어느기관"));
        ctx.add(&mk("LAW_MIX_B", "혼합중복법", "다른기관"));
        ctx.finish();
        assert_eq!(
            ctx.lookup_law(&norm("유일법")).map(String::as_str),
            Some("LAW_ONLY")
        );
        assert_eq!(
            ctx.lookup_law_for(&norm("행정기구 설치 조례"), "서울특별시")
                .map(String::as_str),
            Some("ORD_SEOUL")
        );
        assert_eq!(ctx.lookup_law(&norm("행정기구 설치 조례")), None);
        assert_eq!(
            ctx.lookup_law_for(&norm("중복기록법"), "어느기관")
                .map(String::as_str),
            Some("LAW_DUP")
        );
        // 같은 id 중복은 기관이 비었거나 맞지 않아도 모호하지 않다. 이 단언이
        // 없으면 distinct-id 조건을 지워도 기관 일치 조회가 중복 제거로 통과한다.
        assert_eq!(
            ctx.lookup_law(&norm("중복기록법")).map(String::as_str),
            Some("LAW_DUP")
        );
        assert_eq!(
            ctx.lookup_law_for(&norm("중복기록법"), "다른기관")
                .map(String::as_str),
            Some("LAW_DUP")
        );
        // 같은 id 가 기관만 다르게 중복돼도 대상은 하나로 정해지므로 해소된다.
        assert_eq!(
            ctx.lookup_law(&norm("기관상이중복법")).map(String::as_str),
            Some("LAW_DUP_ORG")
        );
        assert_eq!(
            ctx.lookup_law_for(&norm("기관상이중복법"), "대전광역시")
                .map(String::as_str),
            Some("LAW_DUP_ORG")
        );
        // 같은 id 중복이 섞인 동명도 기관이 한 id 로 갈리면 해소되고,
        // 기관 없이는 서로 다른 id 가 남아 해소되지 않는다.
        assert_eq!(
            ctx.lookup_law_for(&norm("혼합중복법"), "어느기관")
                .map(String::as_str),
            Some("LAW_MIX_A")
        );
        assert_eq!(ctx.lookup_law(&norm("혼합중복법")), None);
    }

    #[test]
    fn own_name_resolves_to_context_law_instead_of_self() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "LAW100".into(),
            kind: "법률".into(),
            name: "테스트법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead {
                code: PInt { v: 3000, big: None },
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.add(&LawHead {
            id: "DEC200".into(),
            kind: "대통령령".into(),
            name: "테스트법 시행령".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead {
                code: PInt { v: 5000, big: None },
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.finish();

        // 문서 수준 own_name (별표/신구법비교) 및 조 수준 own_name (삼단비교/연계조문)
        let doc = Law {
            id: "THDCMP_1".into(),
            name: "테스트법 삼단비교".into(),
            doc: String::new(),
            own_name: Some("테스트법".into()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![
                Art {
                    code: PInt {
                        v: 100_000_001,
                        big: None,
                    },
                    text: String::new(),
                    deleted: false,
                    paras: vec![Para {
                        no: PInt { v: 1, big: None },
                        text: "제3조에 따른다.".into(),
                        deleted: false,
                        items: vec![],
                    }],
                    own_name: None,
                    future: false,
                },
                Art {
                    code: PInt {
                        v: 100_000_002,
                        big: None,
                    },
                    text: String::new(),
                    deleted: false,
                    paras: vec![Para {
                        no: PInt { v: 1, big: None },
                        text: "법 제3조에 따르고 제5조를 적용한다.".into(),
                        deleted: false,
                        items: vec![],
                    }],
                    own_name: Some("테스트법 시행령".into()),
                    future: false,
                },
                Art {
                    code: PInt {
                        v: 100_000_003,
                        big: None,
                    },
                    text: String::new(),
                    deleted: false,
                    paras: vec![Para {
                        no: PInt { v: 1, big: None },
                        text: "제1조에 따른다.".into(),
                        deleted: false,
                        items: vec![],
                    }],
                    own_name: Some("컨텍스트없는법".into()),
                    future: false,
                },
            ],
            expired: Vec::new(),
        };
        let out = resolve_one(&doc, &ctx);
        assert_eq!(out.refs.len(), 4);
        assert_eq!(out.refs[0].dst.as_deref(), Some("LAW100"));
        assert_eq!(out.refs[0].dst_art, 3000);
        assert_eq!(out.refs[1].dst.as_deref(), Some("LAW100"));
        assert_eq!(out.refs[1].dst_art, 3000);
        assert_eq!(out.refs[2].dst.as_deref(), Some("DEC200"));
        assert_eq!(out.refs[2].dst_art, 5000);
        // 컨텍스트에 없으면 자기 문서 ID("THDCMP_1")로 잘못 연결하지 않고 None 이어야 한다.
        assert_eq!(out.refs[3].dst, None);

        // 합본 문서에서 앞 조문 법령의 약칭 정의가 다른 own_name 조문의 인용을 오염시키지 않아야 한다.
        let mut ctx2 = Ctx::default();
        ctx2.add(&LawHead {
            id: "LAW_A".into(),
            kind: "법률".into(),
            name: "갑법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead {
                code: PInt { v: 2000, big: None },
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx2.add(&LawHead {
            id: "LAW_B".into(),
            kind: "법률".into(),
            name: "을법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead {
                code: PInt { v: 2000, big: None },
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx2.finish();
        let composite = Law {
            id: "LSTRM_1".into(),
            name: "연계조문".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![
                Art {
                    code: PInt { v: 100_000_001, big: None },
                    text: String::new(),
                    deleted: false,
                    paras: vec![Para {
                        no: PInt { v: 1, big: None },
                        text: "「갑법」(이하 \"기준법\"이라 한다) 제2조에 따르고 기준법 제2조를 준용한다.".into(),
                        deleted: false,
                        items: vec![],
                    }],
                    own_name: Some("갑법".into()), future: false, },
                Art {
                    code: PInt { v: 100_000_002, big: None },
                    text: String::new(),
                    deleted: false,
                    paras: vec![Para {
                        no: PInt { v: 1, big: None },
                        text: "기준법 제2조에도 불구하고 제2조를 적용한다.".into(),
                        deleted: false,
                        items: vec![],
                    }],
                    own_name: Some("을법".into()), future: false, },
            ], expired: Vec::new(), };
        let out2 = resolve_one(&composite, &ctx2);
        assert_eq!(out2.refs.len(), 3);
        assert_eq!(out2.refs[0].dst.as_deref(), Some("LAW_A"));
        assert_eq!(out2.refs[1].dst.as_deref(), Some("LAW_A"));
        // 을법 조문에서는 갑법의 약칭("기준법")이 누수되어 LAW_A 로 오연결되지 않고, 본문 인용만 을법(LAW_B)으로 해소된다.
        assert_eq!(out2.refs[2].dst.as_deref(), Some("LAW_B"));
    }

    #[test]
    fn kdocs_resolve_rules_cover_trty_explicit_case_isolation_and_annex_bare() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "LAW1".into(),
            kind: "법률".into(),
            name: "갑법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead {
                code: PInt::small(1000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.add(&LawHead {
            id: "DEC1".into(),
            kind: "대통령령".into(),
            name: "갑법 시행령".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead {
                code: PInt::small(8000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.finish();

        // 1) 조약(trty): '이 협정 제5조 가목' → explicit:true 및 mok->dst_item(1000) 보정, '빈 협약 제9조' 스킵, 독립절 '제2조'는 explicit 없음
        let trty = Law {
            id: "TRTY1".into(),
            name: "대한민국과 갑국 간의 항공협정".into(),
            doc: "trty".into(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(1000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "이 협정 제5조 가목과 이 협약 제90조를 보며, 빈 협약 제9조를 참고하되 제2조를 적용한다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None, future: false, }], expired: Vec::new(), };
        let tout = resolve_one(&trty, &ctx);
        assert_eq!(tout.refs.len(), 3);
        assert!(tout.refs[0]
            .extra
            .iter()
            .any(|e| matches!(e, Extra::Explicit)));
        assert_eq!(
            (
                tout.refs[0].dst_art,
                tout.refs[0].dst_item,
                tout.refs[0].dst_mok
            ),
            (5000, 1000, 0)
        );
        assert!(!tout.refs[1]
            .extra
            .iter()
            .any(|e| matches!(e, Extra::Explicit)));
        assert!(!tout.refs[2]
            .extra
            .iter()
            .any(|e| matches!(e, Extra::Explicit)));

        // 2) 결정례(Case): own_name=Some("") 이면 단독 '제3조'·'이 법 제5조'가 자기 문서로 연결되지 않고,
        //    준용·위임도 추출하지 않으며 '같은 법'과 이에 이어진 나열·괄호·상대 인용에도 same_law 부여
        let case_doc = Law {
            id: "PREC99".into(),
            name: "판례 2025다1".into(),
            doc: "prec".into(),
            own_name: Some(String::new()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(200_000_000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "제3조와 이 법 제5조는 불명이고, 「갑법」 제1조 및 같은 법 제2조제1항, 제2항 및 제4조, 같은 법(제7조)을 준용한다. 대통령령으로 정한다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None, future: false, }], expired: Vec::new(), };
        let cout = resolve_one(&case_doc, &ctx);
        assert_eq!(cout.refs.len(), 7);
        assert_eq!(cout.refs[0].dst, None);
        assert_eq!(cout.refs[1].dst, None);
        assert_eq!(cout.refs[2].dst.as_deref(), Some("LAW1"));
        assert!(!cout.refs[2]
            .extra
            .iter()
            .any(|e| matches!(e, Extra::SameLaw)));
        // 같은 법 제2조제1항(3), 및 제4조(4), 같은 법(제7조)(5), 상대 인용 제2항(6) 모두 same_law: true
        for idx in [3, 4, 5, 6] {
            assert!(
                cout.refs[idx]
                    .extra
                    .iter()
                    .any(|e| matches!(e, Extra::SameLaw)),
                "expected SameLaw on case ref #{idx}"
            );
        }
        assert!(cout.junyong.is_empty());
        assert!(cout.deleg.is_empty());

        // 3) 별표(Annex): 제목(pno=0) '(제8조 관련)'은 모법(DEC1) 연결 & bare 아님,
        //    본문(pno=1) '법 제1조'는 parent_names(own_name)으로 LAW1 연결,
        //    단독 '제6조'와 다단계 상대 인용('제2항 및 제3항')은 모두 bare:true, '종전의 법 제32조제1항 및 제2항'은 doubt="oldVersion" 전파
        let annex = Law {
            id: "BYL1".into(),
            name: "갑법 시행령 별표·서식".into(),
            doc: "licbyl".into(),
            own_name: Some("갑법 시행령".into()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(600_000_001),
                text: "[별표 1] 기준표(제8조 관련)".into(),
                deleted: false,
                paras: vec![
                    Para {
                        no: PInt::small(1),
                        text: "법 제1조에 따르되 제6조 및 제2항, 제3항을 참고한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(2),
                        text: "종전의 법 제32조제1항 및 제2항에 따른다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                ],
                own_name: None,
                future: false,
            }],
            expired: Vec::new(),
        };
        let aout = resolve_one(&annex, &ctx);
        assert_eq!(aout.refs[0].dst.as_deref(), Some("DEC1"));
        assert!(!aout.refs[0].extra.iter().any(|e| matches!(e, Extra::Bare)));
        assert_eq!(aout.refs[1].dst.as_deref(), Some("LAW1"));
        assert!(aout.refs[2].extra.iter().any(|e| matches!(e, Extra::Bare)));
        assert!(aout.refs[3].extra.iter().any(|e| matches!(e, Extra::Bare)));
        assert!(aout.refs[4].extra.iter().any(|e| matches!(e, Extra::Bare)));
        assert!(aout.refs[5]
            .extra
            .iter()
            .any(|e| matches!(e, Extra::Doubt("oldVersion"))));
        assert!(aout.refs[6]
            .extra
            .iter()
            .any(|e| matches!(e, Extra::Doubt("oldVersion"))));
    }

    #[test]
    fn parent_names_ordinance_rule_does_not_emit_decree_or_act() {
        let p = parent_names("서울특별시 수도 조례 시행규칙");
        assert_eq!(
            p.get("조례").map(|s| s.as_str()),
            Some("서울특별시수도조례")
        );
        assert!(
            !p.contains_key("영"),
            "조례시행규칙에서 '영' 키가 중복 생성되면 안 됨 (#543)"
        );
        assert!(
            !p.contains_key("법"),
            "조례시행규칙에서 '법' 키가 중복 생성되면 안 됨 (#543)"
        );

        let p2 = parent_names("건축법 시행규칙");
        assert_eq!(p2.get("영").map(|s| s.as_str()), Some("건축법시행령"));
        assert_eq!(p2.get("법").map(|s| s.as_str()), Some("건축법"));
    }

    #[test]
    fn resolve_long_parenthetical_case_amend_and_deleg_subject_particles() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "L1".into(),
            kind: "법률".into(),
            name: "건축법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead {
                code: PInt::small(1000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.finish();

        // #557: 40자 초과 괄호 주석 뒤 인용 + 결정례의 "다음과 같이 개정한다" 본문 미탈락
        let case_doc = Law {
            id: "PREC557".into(),
            name: "판례".into(),
            doc: "prec".into(),
            own_name: Some(String::new()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(200_000_000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "「건축법」(2024년 1월 1일 법률 제19999호로 일부개정되어 시행된 후 부칙에 따라 경과조치가 적용되는 것) 제1조를 다음과 같이 개정한다고 판시하였다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None, future: false, }], expired: Vec::new(), };
        let cout = resolve_one(&case_doc, &ctx);
        assert_eq!(
            cout.refs.len(),
            1,
            "긴 괄호 주석과 결정례 인용이 탈락하면 안 됨 (#557)"
        );
        assert_eq!(cout.refs[0].dst.as_deref(), Some("L1"));
        assert_eq!(cout.refs[0].dst_art, 1000);

        // #559: 주격 조사(`대통령령이 정하는`, `조례가 정하는`) 위임 추출 + 비개정문 '다음과 같이 한다' 미누락
        let statute = Law {
            id: "S559".into(),
            name: "위임법".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(1000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "「건축법」 제1조의 기준은 다음과 같이 한다. 세부사항은 대통령령이 정하는 바에 따르며, 지원범위는 조례가 정하는 바에 따른다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None, future: false, }], expired: Vec::new(), };
        let sout = resolve_one(&statute, &ctx);
        assert_eq!(
            sout.refs.len(),
            1,
            "'기준은 다음과 같이 한다' 문장이 개정문으로 오인되어 통째로 비워지면 안 됨 (#557)"
        );
        let deleg_tos: Vec<&str> = sout.deleg.iter().map(|d| d.to.as_str()).collect();
        assert!(
            deleg_tos.contains(&"대통령령"),
            "대통령령이 정하는 누락 (#559): {deleg_tos:?}"
        );
        assert!(
            deleg_tos.contains(&"조례"),
            "조례가 정하는 누락 (#559): {deleg_tos:?}"
        );

        // #631: '이 조례가 정하는 바', '이 규칙으로 정한다', '같은 조례가 정하는' 자기 지시는 위임으로 오추출하지 않는다.
        let self_ord = Law {
            id: "ORD631".into(),
            name: "시험조례".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(1000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "이 조례가 정하는 바에 따르며, 같은 조례가 정하는 절차와 이 규칙으로 정하는 서식을 쓰되, 필요한 사항은 규칙으로 정한다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None, future: false, }], expired: Vec::new(), };
        let oout = resolve_one(&self_ord, &ctx);
        let o_tos: Vec<&str> = oout.deleg.iter().map(|d| d.to.as_str()).collect();
        assert_eq!(o_tos, vec!["규칙"], "자기 지시 '이 조례/같은 조례/이 규칙'은 제외되고 실제 하위 위임 '규칙으로 정한다'만 남아야 함: {o_tos:?}");
    }

    #[test]
    fn resolve_supports_geo_through_heo_mok_citations() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "L621".into(),
            kind: "법률".into(),
            name: "목시험법".into(),
            org: String::new(),
            context: false,
            articles: vec![
                ArtHead {
                    code: PInt::small(1000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(2000),
                    deleted: false,
                    future: false,
                },
            ],
            expired: Vec::new(),
        });
        ctx.finish();
        let law = Law {
            id: "L621".into(),
            name: "목시험법".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(2000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "제1조제1항제1호거목 및 제1조제1항제1호허목과 같은 조 제1항제1호너목에 따른다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None, future: false, }], expired: Vec::new(), };
        let out = resolve_one(&law, &ctx);
        let moks: Vec<i64> = out.refs.iter().map(|r| r.dst_mok).collect();
        assert_eq!(moks, vec![15, 28, 16]);
    }

    /// #639: 병렬 항·호·목 준용 사슬의 모든 원소가 `junyong` 간선을 내고, 한글 목(`가목 및 나목`)도
    /// 인용으로 잡혀 피준용 목 좌표가 간선에 실려야 한다.
    #[test]
    fn junyong_edges_cover_parallel_para_and_mok_chain() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "001001".into(),
            kind: "법률".into(),
            name: "준용원본법".into(),
            org: String::new(),
            context: true,
            articles: vec![
                ArtHead {
                    code: PInt::small(3000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(4000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(5000),
                    deleted: false,
                    future: false,
                },
            ],
            expired: Vec::new(),
        });
        ctx.add(&LawHead {
            id: "001002".into(),
            kind: "대통령령".into(),
            name: "준용원본법 시행령".into(),
            org: String::new(),
            context: true,
            articles: vec![
                ArtHead {
                    code: PInt::small(10000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(13000),
                    deleted: false,
                    future: false,
                },
            ],
            expired: Vec::new(),
        });
        ctx.finish();
        let para = |t: &str| Para {
            no: PInt::small(1),
            text: t.into(),
            deleted: false,
            items: vec![],
        };
        let law = Law {
            id: "001002".into(),
            name: "준용원본법 시행령".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![
                Art {
                    code: PInt::small(10000),
                    text: String::new(),
                    deleted: false,
                    paras: vec![para("「준용원본법」 제3조제1항 및 제2항을 준용한다. 이 경우 \"위원장\"은 \"시장\"으로 본다.")],
                    own_name: None, future: false, },
                Art {
                    code: PInt::small(13000),
                    text: String::new(),
                    deleted: false,
                    paras: vec![para("「준용원본법」 제4조제1항제1호가목 및 나목을 준용한다. 이 경우 \"위원장\"은 \"시장\"으로 본다.")],
                    own_name: None, future: false, },
            ], expired: Vec::new(), };
        let out = resolve_one(&law, &ctx);
        assert_eq!(out.refs.len(), 4, "제2항·나목도 인용으로 잡혀야 함 (#639)");
        let edges: Vec<(i64, i64, i64, i64)> = out
            .junyong
            .iter()
            .map(|&i| {
                let r = &out.refs[i];
                (r.dst_art, r.dst_para, r.dst_item, r.dst_mok)
            })
            .collect();
        assert_eq!(
            edges,
            vec![
                (3000, 1, 0, 0),
                (3000, 2, 0, 0),
                (4000, 1, 1000, 1),
                (4000, 1, 1000, 2)
            ],
            "병렬 항·목 준용 간선이 모두 나와야 함 (#639): {edges:?}"
        );
        // 사슬의 모든 원소가 같은 치환쌍을 가진다
        for &i in &out.junyong {
            let subs = out.refs[i].extra.iter().find_map(|e| match e {
                Extra::Subs(v) => Some(v.clone()),
                _ => None,
            });
            assert_eq!(
                subs,
                Some(vec![["위원장".to_string(), "시장".to_string()]]),
                "간선마다 치환쌍이 실려야 함 (#639)"
            );
        }
        assert_eq!(out.refs[out.junyong[0]].src_art.v, 10000);
        assert_eq!(out.refs[out.junyong[2]].src_art.v, 13000);
        assert_eq!(
            out.refs[out.junyong[2]].src_item.v, 0,
            "조·항 단위 준용은 src_item=0"
        );

        // 미등록 법령을 가리키는 병렬 준용 사슬에서는 뒤 원소(제2항)도 junyong 간선에 들어가면 안 된다.
        let unres = Law {
            id: "001002".into(),
            name: "준용원본법 시행령".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(10000),
                text: String::new(),
                deleted: false,
                paras: vec![para("「미등록법」 제3조제1항 및 제2항을 준용한다.")],
                own_name: None,
                future: false,
            }],
            expired: Vec::new(),
        };
        let out_unres = resolve_one(&unres, &ctx);
        assert!(
            out_unres.junyong.is_empty(),
            "미등록 법령 병렬 준용은 간선을 내면 안 됨: {:?}",
            out_unres.junyong
        );

        // 미등록 법령의 목 사슬(`가목 및 나목`)도 준용 간선은 내지 않지만, 뒤 목은 relative 인용으로 남는다.
        let unres_mok = Law {
            id: "001002".into(),
            name: "준용원본법 시행령".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(13000),
                text: String::new(),
                deleted: false,
                paras: vec![para("「미등록법」 제4조제1항제1호가목 및 나목을 준용한다.")],
                own_name: None,
                future: false,
            }],
            expired: Vec::new(),
        };
        let out_um = resolve_one(&unres_mok, &ctx);
        assert!(
            out_um.junyong.is_empty(),
            "미등록 법령 목 준용은 간선을 내면 안 됨: {:?}",
            out_um.junyong
        );
        let nm = out_um
            .refs
            .iter()
            .find(|r| r.dst_mok == 2)
            .expect("나목 인용이 사라짐");
        assert!(
            nm.extra.iter().any(|e| matches!(e, Extra::Relative)),
            "나목 인용에 relative 표시가 없음"
        );
    }

    /// #639: 별표 문서의 목 준용 사슬(`가목 및 나목·다목`)에서 앞 목의 표시(bare·doubt)가 뒤 목까지 전파된다.
    #[test]
    fn junyong_mok_chain_propagates_flags() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "G2".into(),
            kind: "대통령령".into(),
            name: "갑법 시행령".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead {
                code: PInt::small(32000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.finish();
        let para = |t: &str| Para {
            no: PInt::small(1),
            text: t.into(),
            deleted: false,
            items: vec![],
        };
        let annex = Law {
            id: "A1".into(),
            name: "갑법 시행령 별표".into(),
            doc: "licbyl".into(),
            own_name: Some("갑법 시행령".into()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(600_000_001),
                text: "[별표 1] 기준표".into(),
                deleted: false,
                paras: vec![para("종전의 제32조제1항제1호가목 및 나목·다목을 준용한다.")],
                own_name: None,
                future: false,
            }],
            expired: Vec::new(),
        };
        let out = resolve_one(&annex, &ctx);
        assert_eq!(
            out.junyong.len(),
            3,
            "목 준용 간선 셋이 나와야 함: {:?}",
            out.junyong
        );
        for i in 1..out.refs.len() {
            let r = &out.refs[i];
            assert!(
                r.extra.iter().any(|e| matches!(e, Extra::Relative)),
                "ref#{i} relative 누락"
            );
            assert!(
                r.extra.iter().any(|e| matches!(e, Extra::Bare)),
                "ref#{i} bare 누락"
            );
            assert!(
                r.extra
                    .iter()
                    .any(|e| matches!(e, Extra::Doubt("oldVersion"))),
                "ref#{i} doubt 누락: {:?}",
                r.dst_mok
            );
        }
    }

    /// #639: `이 영`·`같은 규칙`·`각 목` 표기도 준용 서술로 인정해야 한다.
    #[test]
    fn junyong_tail_accepts_subordinate_law_and_each_mok() {
        let ok = |s: &str| junyong_obj_rx().is_match(s);
        assert!(ok("을 준용한다"));
        assert!(ok(" 및 제2항을 준용한다"));
        assert!(ok(" 및 나목을 준용한다"));
        assert!(ok(" 및 각 목을 준용한다"));
        assert!(ok(" 및 이 영 제3조를 준용한다"));
        assert!(ok(" 및 제2항을 각각 준용한다"));
        assert!(!ok(" 및 나목에 따른다"));
        assert!(!ok("에 따라 준용한다"));
    }

    #[test]
    fn resolve_case_explicit_law_decree_single_quote_and_expc_aliases_580() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "L_ARCH".into(),
            kind: "법률".into(),
            name: "건축법".into(),
            org: String::new(),
            context: true,
            articles: vec![
                ArtHead {
                    code: PInt::small(11000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(14000),
                    deleted: false,
                    future: false,
                },
            ],
            expired: Vec::new(),
        });
        ctx.add(&LawHead {
            id: "D_ARCH".into(),
            kind: "대통령령".into(),
            name: "건축법 시행령".into(),
            org: String::new(),
            context: true,
            articles: vec![
                ArtHead {
                    code: PInt::small(8000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(9000),
                    deleted: false,
                    future: false,
                },
            ],
            expired: Vec::new(),
        });
        ctx.finish();

        // 1) (이하 "법"/"영"이라 한다) 후속 인용 해소 (#580)
        let prec = Law {
            id: "PREC580".into(),
            name: "판례 580".into(),
            doc: "prec".into(),
            own_name: Some(String::new()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(200_000_000),
                text: String::new(),
                deleted: false,
                paras: vec![
                    Para {
                        no: PInt::small(1),
                        text: "「건축법」(이하 “법”이라 한다) 제11조에 따라 허가를 받고 법 제14조에 따라 신고하여야 한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(2),
                        text: "「건축법 시행령」(이하 “영”이라 한다) 제8조에 따라 기준을 정하고 영 제9조에 따른다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(3),
                        text: "「건축법」(이하 ‘기준법’이라 한다) 제11조에 따르고 기준법 제14조를 적용한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                ],
                own_name: None, future: false, }], expired: Vec::new(), };
        let out = resolve_one(&prec, &ctx);
        let pairs: Vec<(Option<&str>, i64)> = out
            .refs
            .iter()
            .map(|r| (r.dst.as_deref(), r.dst_art))
            .collect();
        assert_eq!(
            pairs,
            vec![
                (Some("L_ARCH"), 11000),
                (Some("L_ARCH"), 14000),
                (Some("D_ARCH"), 8000),
                (Some("D_ARCH"), 9000),
                (Some("L_ARCH"), 11000),
                (Some("L_ARCH"), 14000),
            ],
            "명시 약칭(법/영/홑따옴표) 후속 인용 누락 (#580)"
        );

        // 2) 해석례(expc) alias_text(질의요지)의 약칭이 회답 해소에 전달 (#580)
        let expc = Law {
            id: "EXPC580".into(),
            name: "해석례 580".into(),
            doc: "expc".into(),
            own_name: Some(String::new()),
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: "「건축법」(이하 “기준법”이라 한다) 제11조와 관련하여 문의한다.".into(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(500_000_000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "기준법 제14조에 따라 신고하여야 한다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None,
                future: false,
            }],
            expired: Vec::new(),
        };
        let eout = resolve_one(&expc, &ctx);
        assert_eq!(eout.refs.len(), 1);
        assert_eq!(eout.refs[0].dst.as_deref(), Some("L_ARCH"));
        assert_eq!(eout.refs[0].dst_art, 14000);
    }

    #[test]
    fn resolve_surface_variants_addenda_long_titles_aliases_and_dup_para_632() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "L632".into(),
            kind: "법률".into(),
            name: "표기변형시험법".into(),
            org: String::new(),
            context: false,
            articles: vec![
                ArtHead {
                    code: PInt::small(1000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(2000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(10002),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(10000),
                    deleted: false,
                    future: false,
                },
            ],
            expired: Vec::new(),
        });
        ctx.add(&LawHead {
            id: "L_EXT".into(),
            kind: "법률".into(),
            name: "건축법".into(),
            org: String::new(),
            context: true,
            articles: vec![ArtHead {
                code: PInt::small(11000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.finish();

        let law = Law {
            id: "L632".into(),
            name: "표기변형시험법".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![
                // 1) 공백·전각·중첩 괄호 조문 머리말 제거 + 부칙 공포번호/병렬 억제
                Art {
                    code: PInt::small(1000),
                    text: "제 1 조 （목적（세부）） 부칙 <법률 제12345호, 2020. 1. 1.> 제1조 및 제2조는 적용하지 아니하고, 부칙 법률 제9999호 제3조 및 제4조도 제외한다.".into(),
                    deleted: false,
                    paras: vec![
                        // 2) 공백 표기 인용 + 오탐 경계 반례(분수/단위/목적·목록)
                        Para {
                            no: PInt::small(1),
                            text: "제 10 조 의 2 제 1 항 제 3 호 의 2 가 목에 따르되, 제10조의 2분의 1과 제10조의 3년 및 제10조 제1호 다 목적과 제10조 제1호 가 목록은 구분한다.".into(),
                            deleted: false,
                            items: vec![],
                        },
                        // 3) 40자 초과/중첩 괄호 조문 제목 뒤 제2항이 제10조에 결합
                        Para {
                            no: PInt::small(2),
                            text: "제10조(장기요양급여의 종류 및 내용(방문요양 및 시설급여를 모두 포함한다)과 그 지급 기준에 관한 특례) 제2항에 따른다.".into(),
                            deleted: false,
                            items: vec![],
                        },
                        // 4) 무괄호 법령명·이하에서·무따옴표 약칭
                        Para {
                            no: PInt::small(3),
                            text: "건축법(이하에서 기준법이라 한다)에 따라 기준법 제11조를 적용한다.".into(),
                            deleted: false,
                            items: vec![],
                        },
                    ],
                    own_name: None, future: false, },
                // 5) 중복 항번호(para.no == 2 두 개, 앞 항에만 호 존재)에서 상대 호 인용 보존
                Art {
                    code: PInt::small(2000),
                    text: String::new(),
                    deleted: false,
                    paras: vec![
                        Para {
                            no: PInt::small(2),
                            text: "② 제 1 호 의 2 다 목에 따른다.".into(),
                            deleted: false,
                            items: vec![Item { no: PInt::small(1002), text: "1의2. 항목".into(), deleted: false, subs: vec![] }],
                        },
                        Para {
                            no: PInt::small(2),
                            text: "② 호가 없는 중복 항".into(),
                            deleted: false,
                            items: vec![],
                        },
                    ],
                    own_name: None, future: false, },
            ], expired: Vec::new(), };
        let out = resolve_one(&law, &ctx);

        // 조 1 머리말(제1조) 및 부칙 공포번호·병렬(제1~4조)은 0건이어야 한다.
        assert!(
            out.refs
                .iter()
                .all(|r| !(r.src_art.v == 1000 && r.src_para.v == 0)),
            "조문 머리말 또는 부칙 병렬 인용이 누출됨: {:?}",
            out.refs
                .iter()
                .filter(|r| r.src_art.v == 1000 && r.src_para.v == 0)
                .map(|r| (r.dst_art, &r.quote))
                .collect::<Vec<_>>()
        );

        // para 1: 제10조의2 제1항 제3호의2 가목 + 오탐 경계 반례 4건
        let p1: Vec<(i64, i64, i64, i64)> = out
            .refs
            .iter()
            .filter(|r| r.src_art.v == 1000 && r.src_para.v == 1)
            .map(|r| (r.dst_art, r.dst_para, r.dst_item, r.dst_mok))
            .collect();
        assert_eq!(
            p1,
            vec![
                (10002, 1, 3002, 1), // 제 10 조 의 2 제 1 항 제 3 호 의 2 가 목
                (10000, 0, 0, 0),    // 제10조의 2분의 1 -> 가지번호 아님
                (10000, 0, 0, 0),    // 제10조의 3년 -> 가지번호 아님
                (10000, 0, 1000, 0), // 제10조 제1호 다 목적 -> 목 아님
                (10000, 0, 1000, 0), // 제10조 제1호 가 목록 -> 목 아님
            ]
        );

        // para 2: 긴/중첩 괄호 조문 제목 뒤 제2항이 제10조에 결합
        let p2: Vec<(i64, i64)> = out
            .refs
            .iter()
            .filter(|r| r.src_art.v == 1000 && r.src_para.v == 2)
            .map(|r| (r.dst_art, r.dst_para))
            .collect();
        assert_eq!(p2, vec![(10000, 2)]);

        // para 3: 무괄호 법령명·이하에서·무따옴표 약칭 -> L_EXT 제11조
        let p3: Vec<(Option<&str>, i64)> = out
            .refs
            .iter()
            .filter(|r| r.src_art.v == 1000 && r.src_para.v == 3)
            .map(|r| (r.dst.as_deref(), r.dst_art))
            .collect();
        assert_eq!(p3, vec![(Some("L_EXT"), 11000)]);

        // art 2000: 중복 항번호에서도 상대 호 인용 제 1 호 의 2 다 목 해소
        let a2: Vec<(i64, i64, i64, i64)> = out
            .refs
            .iter()
            .filter(|r| r.src_art.v == 2000)
            .map(|r| (r.dst_art, r.dst_para, r.dst_item, r.dst_mok))
            .collect();
        assert_eq!(a2, vec![(2000, 2, 1002, 3)]);
    }

    #[test]
    fn resolve_delegation_hierarchy_and_nonstandard_parents_579() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "L_ENV".into(),
            kind: "법률".into(),
            name: "환경시험법".into(),
            org: String::new(),
            context: false,
            articles: vec![
                ArtHead {
                    code: PInt::small(1000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(5000),
                    deleted: false,
                    future: false,
                },
            ],
            expired: Vec::new(),
        });
        ctx.add(&LawHead {
            id: "D_ENV".into(),
            kind: "대통령령".into(),
            name: "환경시험법 시행령".into(),
            org: String::new(),
            context: false,
            articles: vec![ArtHead {
                code: PInt::small(3000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.add(&LawHead {
            id: "R_ENV".into(),
            kind: "부령".into(),
            name: "환경시험법 시행규칙".into(),
            org: String::new(),
            context: false,
            articles: vec![ArtHead {
                code: PInt::small(4000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.add(&LawHead {
            id: "L_CIV".into(),
            kind: "법률".into(),
            name: "국가공무원법".into(),
            org: String::new(),
            context: false,
            articles: vec![ArtHead {
                code: PInt::small(46000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.add(&LawHead {
            id: "L_LOC".into(),
            kind: "법률".into(),
            name: "지방공무원법".into(),
            org: String::new(),
            context: false,
            articles: vec![ArtHead {
                code: PInt::small(45000),
                deleted: false,
                future: false,
            }],
            expired: Vec::new(),
        });
        ctx.finish();

        // 1) 병렬/선택 위임, 에서 정하는, 별표 위임, 행정규칙 위임(고시/훈령/예규/지침, 정하여 고시), 복합 상대 인용, *부령
        let law = Law {
            id: "L_ENV".into(),
            name: "환경시험법".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: true,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(5000),
                text: String::new(),
                deleted: false,
                paras: vec![
                    Para {
                        no: PInt::small(1),
                        text: "세부기준은 대통령령 또는 환경부령으로 정하고, 절차는 훈령 및 고시에서 정한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(2),
                        text: "한도는 대통령령 별표 1에서 정하는 바에 따르고, 「건축법」 별표 2는 제외하며, 환경부장관이 정하여 고시한다. 신고시로 정하는 기간은 제외한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(3),
                        text: "이 법 시행령 제3조, 법 시행규칙 제4조 및 환경부령 제4조를 적용한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                ],
                own_name: None, future: false, }], expired: Vec::new(), };
        let out = resolve_one(&law, &ctx);
        let deleg_tos: Vec<&str> = out.deleg.iter().map(|d| d.to.as_str()).collect();
        assert_eq!(
            deleg_tos,
            vec!["대통령령", "환경부령", "훈령", "고시", "대통령령", "고시"],
            "병렬/행정규칙/별표/정하여고시 위임 추출 및 복합어 오탐 차단 (#579)"
        );
        let ref_targets: Vec<(Option<&str>, i64)> = out
            .refs
            .iter()
            .map(|r| (r.dst.as_deref(), r.dst_art))
            .collect();
        assert_eq!(
            ref_targets,
            vec![
                (Some("D_ENV"), 3000),
                (Some("R_ENV"), 4000),
                (Some("R_ENV"), 4000)
            ],
            "복합 상대 하위법령 인용 및 *부령 해소 (#579)"
        );

        // 하위법령 별표 위임은 to 를 붙여 보존하고 타법 별표는 계속 제외
        let annexes = annex_one(&law).unwrap();
        assert_eq!(annexes.len(), 1);
        assert_eq!(annexes[0].to.as_deref(), Some("대통령령"));
        assert_eq!(annexes[0].annex, Int::Small(1000));

        // 2) 시행령에서 '영 시행규칙 제4조', '같은 영 시행규칙 제4조' 해소
        let dec = Law {
            id: "D_ENV".into(),
            name: "환경시험법 시행령".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(3000),
                text: String::new(),
                deleted: false,
                paras: vec![Para {
                    no: PInt::small(1),
                    text: "영 시행규칙 제4조 및 같은 영 시행규칙 제4조에 따른다.".into(),
                    deleted: false,
                    items: vec![],
                }],
                own_name: None,
                future: false,
            }],
            expired: Vec::new(),
        };
        let dout = resolve_one(&dec, &ctx);
        let dtargets: Vec<(Option<&str>, i64)> = dout
            .refs
            .iter()
            .map(|r| (r.dst.as_deref(), r.dst_art))
            .collect();
        assert_eq!(dtargets, vec![(Some("R_ENV"), 4000), (Some("R_ENV"), 4000)]);

        // 3) 비정형 하위법령(공무원보수규정): 제1조 유일 모법이면 '법 제46조' 해소, 복수 모법이면 고르지 않음
        let pay_reg = Law {
            id: "D_PAY".into(),
            name: "공무원보수규정".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![
                Art {
                    code: PInt::small(1000),
                    text: "이 영은 「국가공무원법」에서 위임된 보수에 관한 사항을 규정한다.".into(),
                    deleted: false,
                    paras: vec![],
                    own_name: None,
                    future: false,
                },
                Art {
                    code: PInt::small(2000),
                    text: "법 제46조에 따라 보수를 지급한다.".into(),
                    deleted: false,
                    paras: vec![],
                    own_name: None,
                    future: false,
                },
            ],
            expired: Vec::new(),
        };
        let pout = resolve_one(&pay_reg, &ctx);
        assert_eq!(pout.refs.len(), 1);
        assert_eq!(pout.refs[0].dst.as_deref(), Some("L_CIV"));
        assert_eq!(pout.refs[0].dst_art, 46000);

        let ambig_reg = Law {
            id: "D_AMB".into(),
            name: "공무원수당등에관한규정".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![
                Art {
                    code: PInt::small(1000),
                    text: "이 영은 「국가공무원법」 및 「지방공무원법」에서 위임된 사항을 정한다."
                        .into(),
                    deleted: false,
                    paras: vec![],
                    own_name: None,
                    future: false,
                },
                Art {
                    code: PInt::small(2000),
                    text: "법 제46조에 따른다.".into(),
                    deleted: false,
                    paras: vec![],
                    own_name: None,
                    future: false,
                },
            ],
            expired: Vec::new(),
        };
        let aout = resolve_one(&ambig_reg, &ctx);
        assert!(
            aout.refs.is_empty(),
            "복수 모법이면 임의로 한쪽을 고르지 않음 (#579)"
        );
    }

    fn mk_head(id: &str, name: &str, org: &str, codes: &[i64]) -> LawHead {
        LawHead {
            id: id.into(),
            kind: String::new(),
            name: name.into(),
            org: org.into(),
            context: false,
            articles: codes
                .iter()
                .map(|&c| ArtHead {
                    code: PInt::small(c),
                    deleted: false,
                    future: false,
                })
                .collect(),
            expired: Vec::new(),
        }
    }

    fn build_ctx(heads: &[LawHead]) -> Ctx {
        let mut c = Ctx::default();
        for h in heads {
            c.add(h);
        }
        c.finish();
        c
    }

    #[test]
    fn resolve_witness_detects_external_to_ok_range_edit_dot_fold_and_org_overwrite() {
        let caller: Law = serde_json::from_str(
            r#"{
                "id": "001001",
                "name": "시험시행령",
                "org": "서울특별시",
                "articles": [
                    {
                        "code": 1000,
                        "text": "제1조 「미래법」 제2조, 「범위법」 제1조부터 제4조까지, 「초·중등규정」 제1조 및 「공통조례」 제3조를 준용한다.",
                        "deleted": false,
                        "paras": []
                    }
                ]
            }"#,
        )
        .unwrap();

        let base_heads = vec![
            mk_head("001001", "시험시행령", "서울특별시", &[1000]),
            mk_head("002000", "범위법", "", &[1000, 2000, 4000]),
            mk_head("003000", "초ㆍ중등규정", "", &[1000]),
            mk_head("004001", "공통조례", "서울특별시", &[3000]),
            mk_head("004002", "공통조례", "부산광역시", &[3000]),
        ];
        let ctx1 = build_ctx(&base_heads);
        let (out1, wit1) = resolve_one_tracked(&caller, &ctx1);
        assert!(wit1.is_valid(&ctx1));
        assert_eq!(out1.refs[0].dst, None); // 미래법 external

        // 무관한 제3의 법령이 추가되어도 증인은 그대로 유효해야 한다.
        let mut heads_unrel = base_heads.clone();
        heads_unrel.push(mk_head("009999", "전혀무관한법", "", &[1000]));
        let ctx_unrel = build_ctx(&heads_unrel);
        assert!(wit1.is_valid(&ctx_unrel));

        // 1) external -> ok: 미래법 신규 추가 시 증인 무효화
        let mut heads_ext_ok = base_heads.clone();
        heads_ext_ok.push(mk_head("005000", "미래법", "", &[2000]));
        assert!(!wit1.is_valid(&build_ctx(&heads_ext_ok)));

        // 2) live_labels 범위 내 조문(제3조=3000) 신설 시 증인 무효화, 범위 밖(제9조=9000) 신설 시 유효 유지
        let mut heads_range_in = base_heads.clone();
        heads_range_in[1] = mk_head("002000", "범위법", "", &[1000, 2000, 3000, 4000]);
        assert!(!wit1.is_valid(&build_ctx(&heads_range_in)));

        let mut heads_range_out = base_heads.clone();
        heads_range_out[1] = mk_head("002000", "범위법", "", &[1000, 2000, 4000, 9000]);
        assert!(wit1.is_valid(&build_ctx(&heads_range_out)));

        // 3) 가운뎃점 fold_id 충돌 발생(다른 ID 의 '초·중등규정' 또는 '초・중등규정' 추가) 시 증인 무효화
        let mut heads_fold_clash = base_heads.clone();
        heads_fold_clash.push(mk_head("003099", "초・중등규정", "", &[1000]));
        assert!(!wit1.is_valid(&build_ctx(&heads_fold_clash)));

        // 4) byname_orgs -> 빈 org 덮어쓰기 전환 시 증인 무효화
        let mut heads_empty_org = base_heads.clone();
        heads_empty_org[3] = mk_head("004001", "공통조례", "", &[3000]);
        heads_empty_org[4] = mk_head("004002", "공통조례", "", &[3000]);
        assert!(!wit1.is_valid(&build_ctx(&heads_empty_org)));
    }

    #[test]
    fn resolve_ranges_and_annex_lists_expand_intermediate_units_582() {
        let mut ctx = Ctx::default();
        ctx.add(&LawHead {
            id: "L582".into(),
            kind: "법률".into(),
            name: "범위시험법".into(),
            org: String::new(),
            context: false,
            articles: vec![
                ArtHead {
                    code: PInt::small(1000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(5000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(6000),
                    deleted: false,
                    future: false,
                },
                ArtHead {
                    code: PInt::small(7000),
                    deleted: false,
                    future: false,
                },
            ],
            expired: Vec::new(),
        });
        ctx.finish();

        let law = Law {
            id: "L582".into(),
            name: "범위시험법".into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: true,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: vec![Art {
                code: PInt::small(1000),
                text: String::new(),
                deleted: false,
                paras: vec![
                    Para {
                        no: PInt::small(1),
                        text: "제5조에서 제7조까지의 규정을 적용한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(2),
                        text: "제5조제1항부터 제3항까지의 규정을 적용한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(3),
                        text: "제5조제1항제1호부터 제3호까지에 따른다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(4),
                        text: "별표 1부터 별표 3까지의 기준을 따른다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(5),
                        text: "별표 1 내지 3과 별표 1·2의 구분에 따르되, 별표 1, 2일 및 별표 1, 2가지는 제외한다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(6),
                        text: "제5조에서 제7조를 인용하는 경우는 범위가 아니다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                    Para {
                        no: PInt::small(7),
                        text: "그 기준은 별표 1 내지 3. 다만, 별표 1, 2.5는 소수이다.".into(),
                        deleted: false,
                        items: vec![],
                    },
                ],
                own_name: None, future: false, }], expired: Vec::new(), };

        let out = resolve_one(&law, &ctx);
        let p1_arts: HashSet<i64> = out
            .refs
            .iter()
            .filter(|r| r.src_para.v == 1)
            .map(|r| r.dst_art)
            .collect();
        assert_eq!(
            p1_arts,
            HashSet::from([5000, 6000, 7000]),
            "제5조에서 제7조까지 중간 조 전개 누락"
        );
        assert!(out.refs.iter().any(|r| r.src_para.v == 1
            && r.dst_art == 6000
            && r.extra.iter().any(|e| matches!(e, Extra::Range))));

        let p2_paras: Vec<(i64, i64)> = out
            .refs
            .iter()
            .filter(|r| r.src_para.v == 2)
            .map(|r| (r.dst_art, r.dst_para))
            .collect();
        assert_eq!(
            p2_paras,
            vec![(5000, 1), (5000, 2), (5000, 3)],
            "제5조제1항부터 제3항까지 중간 항 전개 누락"
        );
        assert!(out.refs.iter().any(|r| r.src_para.v == 2
            && r.dst_para == 2
            && r.extra.iter().any(|e| matches!(e, Extra::Range))));

        let p3_items: Vec<(i64, i64, i64)> = out
            .refs
            .iter()
            .filter(|r| r.src_para.v == 3)
            .map(|r| (r.dst_art, r.dst_para, r.dst_item))
            .collect();
        assert_eq!(
            p3_items,
            vec![(5000, 1, 1000), (5000, 1, 2000), (5000, 1, 3000)],
            "제5조제1항제1호부터 제3호까지 중간 호 전개 누락"
        );
        assert!(out.refs.iter().any(|r| r.src_para.v == 3
            && r.dst_item == 2000
            && r.extra.iter().any(|e| matches!(e, Extra::Range))));

        // `에서` 뒤에 `까지`가 없는 처소격(`제5조에서 제7조를`)은 범위 전개를 하지 않는다.
        let p6_arts: HashSet<i64> = out
            .refs
            .iter()
            .filter(|r| r.src_para.v == 6)
            .map(|r| r.dst_art)
            .collect();
        assert_eq!(p6_arts, HashSet::from([5000, 7000]));

        let annexes = annex_one(&law).unwrap();
        let p4_annex: Vec<Int> = annexes
            .iter()
            .filter(|a| a.para.v == 4)
            .map(|a| a.annex.clone())
            .collect();
        assert_eq!(
            p4_annex,
            vec![Int::Small(1000), Int::Small(2000), Int::Small(3000)],
            "별표 1부터 별표 3까지 중간 별표 누락"
        );

        let p5_annex: Vec<Int> = annexes
            .iter()
            .filter(|a| a.para.v == 5)
            .map(|a| a.annex.clone())
            .collect();
        assert_eq!(
            p5_annex,
            vec![
                Int::Small(1000),
                Int::Small(2000),
                Int::Small(3000),
                Int::Small(1000),
                Int::Small(2000),
                Int::Small(1000),
                Int::Small(1000),
            ],
            "별표 1 내지 3 / 별표 1·2 전개 및 단위/명사 오탐 차단: {p5_annex:?}"
        );

        let p7_annex: Vec<Int> = annexes
            .iter()
            .filter(|a| a.para.v == 7)
            .map(|a| a.annex.clone())
            .collect();
        assert_eq!(
            p7_annex,
            vec![
                Int::Small(1000),
                Int::Small(2000),
                Int::Small(3000),
                Int::Small(1000)
            ],
            "문장 끝 마침표 뒤 별표 범위 전개 및 소수점(2.5) 오탐 차단: {p7_annex:?}"
        );
    }

    // ---------------------------------------------------------- #762 입력·문맥 경계

    fn head(id: &str, kind: &str, name: &str, org: &str, context: bool, codes: &[i64]) -> LawHead {
        LawHead {
            id: id.into(),
            kind: kind.into(),
            name: name.into(),
            org: org.into(),
            context,
            articles: codes
                .iter()
                .map(|&c| ArtHead {
                    code: PInt::small(c),
                    deleted: false,
                    future: false,
                })
                .collect(),
            expired: Vec::new(),
        }
    }

    fn law_with(id: &str, name: &str, articles: Vec<Art>) -> Law {
        Law {
            id: id.into(),
            name: name.into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles,
            expired: Vec::new(),
        }
    }

    fn art(code: i64, text: &str, paras: Vec<Para>) -> Art {
        Art {
            code: PInt::small(code),
            text: text.into(),
            deleted: false,
            paras,
            own_name: None,
            future: false,
        }
    }

    fn para(no: i64, text: &str, items: Vec<Item>) -> Para {
        Para {
            no: PInt::small(no),
            text: text.into(),
            deleted: false,
            items,
        }
    }

    fn item(no: i64, text: &str, deleted: bool, subs: Vec<Sub>) -> Item {
        Item {
            no: PInt::small(no),
            text: text.into(),
            deleted,
            subs,
        }
    }

    #[test]
    fn issue_762_pint_keeps_big_and_negative_numbers_but_rejects_non_integers() {
        assert_eq!(
            serde_json::from_str::<PInt>("1000").unwrap(),
            PInt::small(1000)
        );
        assert_eq!(
            serde_json::from_str::<PInt>("-12").unwrap(),
            PInt::small(-12)
        );
        // i64 밖 음수도 양수처럼 자릿수를 들고 포화한다 (예전에는 실행 전체가 죽었다).
        let neg: PInt = serde_json::from_str("-123456789012345678901234567890").unwrap();
        assert_eq!(neg.v, i64::MIN);
        assert_eq!(neg.big.as_deref(), Some("-123456789012345678901234567890"));
        let pos: PInt = serde_json::from_str("123456789012345678901234567890").unwrap();
        assert_eq!(pos.v, i64::MAX);
        // 10진 정수가 아닌 표기는 조용히 0 이 되지 않고 오류다(호출부가 파일:줄을 붙인다).
        assert!(serde_json::from_str::<PInt>("1.0").is_err());
        assert!(serde_json::from_str::<PInt>("1e3").is_err());
    }

    #[test]
    fn issue_762_deleted_item_and_mok_text_is_not_scanned() {
        let l = law_with(
            "T",
            "시험법",
            vec![art(
                1000,
                "제1조(목적) 이 법은 시험을 목적으로 한다.",
                vec![para(
                    1,
                    "① 항 본문",
                    vec![
                        item(
                            1,
                            "1. 살아 있는 호는 제2조에 따른다.",
                            false,
                            vec![Sub {
                                text: "가목은 제3조에 따른다.".into(),
                                deleted: false,
                            }],
                        ),
                        item(2, "2. 삭제된 호는 제4조에 따른다.", true, vec![]),
                        item(
                            3,
                            "3. 살아 있는 호는 제5조에 따른다.",
                            false,
                            vec![Sub {
                                text: "나목은 제6조에 따른다.".into(),
                                deleted: true,
                            }],
                        ),
                    ],
                )],
            )],
        );
        let mut ctx = Ctx::default();
        ctx.finish();
        let out = resolve_one(&l, &ctx);
        let arts: Vec<i64> = out.refs.iter().map(|r| r.dst_art).collect();
        // 삭제된 호(제4조)와 삭제된 목(제6조) 본문은 인용으로 풀지 않는다 (#633, #762).
        assert_eq!(arts, vec![2000, 3000, 5000], "{arts:?}");
    }

    #[test]
    fn issue_762_promotion_drops_the_context_copy_old_name() {
        let mut ctx = Ctx::default();
        ctx.add(&head("001000", "법률", "갑법", "", true, &[1000]));
        ctx.add(&head(
            "001000",
            "법률",
            "갑법 전부개정",
            "",
            false,
            &[1000, 2000],
        ));
        ctx.finish();
        // 승격된 본본이 이름을 바꿨으면 문맥 사본의 옛 이름은 남지 않는다.
        assert_eq!(ctx.lookup_law(&norm("갑법")), None, "옛 이름이 남았다");
        assert_eq!(
            ctx.lookup_law(&norm("갑법 전부개정")).map(String::as_str),
            Some("001000")
        );
        assert_eq!(
            ctx.live_labels.get("001000").map(Vec::as_slice),
            Some(&[1000, 2000][..])
        );
        assert!(!ctx.dup_names.contains(&norm("갑법 전부개정")));
    }

    #[test]
    fn issue_762_empty_name_is_not_registered() {
        let mut ctx = Ctx::default();
        ctx.add(&head("E1", "법률", "", "", false, &[1000]));
        ctx.add(&head("E2", "법률", "", "", false, &[1000]));
        ctx.finish();
        assert!(!ctx.byname_id.contains_key(""));
        assert!(ctx.dup_names.is_empty(), "빈 이름이 중복 이름으로 잡혔다");
        assert!(ctx.byname_orgs.is_empty());
        assert_eq!(
            ctx.live_labels.get("E1").map(Vec::as_slice),
            Some(&[1000][..])
        );
    }

    #[test]
    fn issue_762_same_id_with_two_kinds_keeps_only_common_articles_for_ranges() {
        let mut ctx = Ctx::default();
        ctx.add(&head(
            "000102",
            "대통령령",
            "검사견본법 시행령",
            "",
            false,
            &[1000, 2000],
        ));
        ctx.add(&head(
            "000102",
            "법률",
            "견본회사특례법",
            "",
            false,
            &[1000, 3000],
        ));
        ctx.finish();
        assert!(ctx.ambiguous_ids.contains("000102"));
        assert_eq!(
            ctx.live_labels.get("000102").map(Vec::as_slice),
            Some(&[1000, 2000, 3000][..])
        );
        assert_eq!(
            ctx.shared_labels.get("000102").map(Vec::as_slice),
            Some(&[1000][..])
        );

        // 범위 중간 조(2000)는 한쪽 법종에만 있으므로 지어내지 않는다.
        let l = law_with(
            "T",
            "시험법",
            vec![art(
                1000,
                "제1조(목적) 이 법은 시험을 목적으로 한다.",
                vec![para(
                    1,
                    "① 「견본회사특례법」 제1조부터 제3조까지에 따른다.",
                    vec![],
                )],
            )],
        );
        let out = resolve_one(&l, &ctx);
        let arts: Vec<i64> = out.refs.iter().map(|r| r.dst_art).collect();
        assert_eq!(arts, vec![1000, 3000], "{arts:?}");
        assert!(out.refs.iter().all(|r| r.dst.as_deref() == Some("000102")));
    }

    #[test]
    #[should_panic(expected = "finish")]
    fn issue_762_add_after_finish_is_refused() {
        let mut ctx = Ctx::default();
        ctx.add(&head("A1", "법률", "갑법", "", false, &[1000]));
        ctx.finish();
        ctx.add(&head("A2", "법률", "을법", "", false, &[1000]));
    }

    #[test]
    fn cache_key_matches_pre_move_bytes_971() {
        // 기존 사용자 캐시가 계속 맞도록 키 바이트를 고정한다 (klaw-lean4#971).
        assert_eq!(
            cache_key_hex(false, true, "{\"id\":\"000100\"}"),
            "14b103996d16fcceb8395a35c0e6a5c5a679678db2867d27899bb3d79f372c8d"
        );
    }

    #[test]
    fn issue_762_annex_kind_is_checked_and_unknown_is_not_empty() {
        assert!(annex_rx(1).is_ok());
        assert!(annex_rx(2).is_ok());
        assert!(annex_rx(0).is_err());
        assert!(annex_rx(3).is_err());

        let mut l = law_with(
            "A1",
            "갑법",
            vec![art(1000, "제1조(목적) 별표 1에 따른다.", vec![])],
        );
        l.annex_known = true;
        assert_eq!(annex_scan(&l).unwrap().map(|v| v.len()), Some(1));
        // 문맥 전용은 별표단위를 읽지 않았다: "모름"으로 돌려준다.
        l.context = true;
        assert!(annex_scan(&l).unwrap().is_none());
        // 별표단위가 아예 없는 법령은 "별표 없음"이다.
        l.context = false;
        l.annex_known = false;
        assert_eq!(annex_scan(&l).unwrap().map(|v| v.len()), Some(0));
    }

    fn law_840_json() -> serde_json::Value {
        serde_json::json!({"id": "L1", "name": "시험법", "articles": [
            {"code": 1000, "text": "제1조 제1항에 따른다.", "paras": [{"no": 1, "text": "제2조에 따른다.", "items": []}]},
            {"code": 2000, "text": "제3조 시행 전", "future": true, "paras": []},
            {"code": 3000, "text": "제4조 만료", "paras": []},
            {"code": 4000, "text": "제5조 부분 만료", "paras": [
                {"no": 1, "text": "만료 항 제1조", "items": []},
                {"no": 2, "text": "현행 항 제1조", "items": []}
            ]}
        ], "expired": [[3000, 0, 0, [2020, 1, 1], true], [4000, 1, 0, [2020, 1, 1], true]]})
    }

    /// #840: 시행 전(future)·효력 만료 조·항은 resolve 단위 스캔에서 빠진다.
    #[test]
    fn issue_840_units_skip_future_and_expired() {
        let l: Law = serde_json::from_str(&law_840_json().to_string()).expect("law");
        let got: Vec<(i64, i64)> = units(&l)
            .into_iter()
            .map(|(a, p, _, _, _, _)| (a.v, p.v))
            .collect();
        assert!(
            got.contains(&(1000, 0)) && got.contains(&(1000, 1)),
            "{got:?}"
        );
        assert!(
            !got.iter().any(|(a, _)| *a == 2000),
            "future 조 제외: {got:?}"
        );
        assert!(
            !got.iter().any(|(a, _)| *a == 3000),
            "만료 조 제외: {got:?}"
        );
        assert!(!got.contains(&(4000, 1)), "만료 항 제외: {got:?}");
        assert!(got.contains(&(4000, 2)), "현행 항 유지: {got:?}");
        // 양성 대조: expired·future 표지가 없으면 모두 살아 있다
        let mut ok = law_840_json();
        ok.as_object_mut().unwrap().remove("expired");
        ok["articles"][1].as_object_mut().unwrap().remove("future");
        let l2: Law = serde_json::from_str(&ok.to_string()).expect("law");
        let got2: Vec<(i64, i64)> = units(&l2)
            .into_iter()
            .map(|(a, p, _, _, _, _)| (a.v, p.v))
            .collect();
        assert!(
            got2.contains(&(2000, 0)) && got2.contains(&(3000, 0)) && got2.contains(&(4000, 1))
        );
    }

    /// #840: live_labels 가 future 조와 조 전체가 만료된 조를 빼고, 호·항만 만료된 조는 살린다.
    #[test]
    fn issue_840_live_labels_skip_future_and_whole_expired() {
        let mut ctx = Ctx::default();
        let head: LawHead = serde_json::from_str(&serde_json::json!({
            "id": "L1", "name": "시험법", "kind": "법률",
            "articles": [{"code": 1000}, {"code": 2000, "future": true}, {"code": 3000}, {"code": 4000}],
            "expired": [[3000, 0, 0, [2020, 1, 1], true], [4000, 1, 0, [2020, 1, 1], true]]
        }).to_string())
        .expect("head");
        ctx.add(&head);
        ctx.finish();
        assert_eq!(
            ctx.live_labels.get("L1"),
            Some(&vec![1000, 4000]),
            "future·전체 만료 조 제외"
        );
        // 양성 대조: 만료·future 표지가 없으면 네 조 모두 살아 있다
        let mut ctx2 = Ctx::default();
        let h2: LawHead = serde_json::from_str(
            &serde_json::json!({
                "id": "L1", "name": "시험법", "kind": "률",
                "articles": [{"code": 1000}, {"code": 2000}, {"code": 3000}, {"code": 4000}]
            })
            .to_string(),
        )
        .expect("head");
        ctx2.add(&h2);
        ctx2.finish();
        assert_eq!(
            ctx2.live_labels.get("L1"),
            Some(&vec![1000, 2000, 3000, 4000])
        );
    }

    /// #840: 모양·달력 오류 expired 는 역직렬화에서 오류다.
    #[test]
    fn issue_840_bad_expired_is_deserialize_error() {
        for bad in [
            serde_json::json!([[1000, 0, 0, [2020, 13, 1], true]]),
            serde_json::json!([[1000, 0, 0, [2020, 1, 1], "yes"]]),
            serde_json::json!({"not": "list"}),
            serde_json::json!([[1000, 0, 0, [2020, 1, 1], true, "junk"]]),
            serde_json::json!([[-5, -1, -2, [0, 2, 29], true]]),
        ] {
            let mut v = law_840_json();
            v["expired"] = bad.clone();
            assert!(
                serde_json::from_str::<Law>(&v.to_string()).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn resolve_envelope_loaders_enforce_size_cap_and_evict_all_corrupt_branches_68() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_resolve_env68_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let line = r#"{"id":"000100","name":"기본법","articles":[]}"#;
        let law_path = resolve_cache_entry_path(&dir, false, true, line);
        let ckey = law_cache_key_from_path(&law_path).unwrap().to_string();
        let valid_entry = CachedResolveLaw {
            witness: ResolveWitness::default(),
            cited_targets_head_hash: "a".repeat(64),
            r: "{\"ref\":1}\n".into(),
            d: String::new(),
            j: String::new(),
            a: String::new(),
            counts: [1, 0, 0, 0],
        };

        write_resolve_cache_atomic(&law_path, &valid_entry).unwrap();
        let valid_bytes = std::fs::read(&law_path).unwrap();
        let exact_len = valid_bytes.len() as u64;
        assert_eq!(
            load_resolve_cache_entry(&law_path),
            Some(valid_entry.clone())
        );
        assert_eq!(
            load_resolve_cache_entry_with_max(&law_path, exact_len),
            Some(valid_entry.clone()),
            "exact max_envelope_bytes boundary must load"
        );
        assert!(law_path.is_file(), "valid law envelope must remain on disk");
        assert_eq!(
            load_resolve_cache_entry_with_max(&law_path, exact_len - 1),
            None,
            "valid envelope exceeding max_envelope_bytes by 1 byte must be rejected"
        );
        assert!(
            !law_path.exists(),
            "valid envelope exceeding max_envelope_bytes must be evicted"
        );

        {
            let f = std::fs::File::create(&law_path).unwrap();
            f.set_len(MAX_RESOLVE_LAW_ENVELOPE_BYTES + 1).unwrap();
        }
        assert_eq!(load_resolve_cache_entry(&law_path), None);
        assert!(
            !law_path.exists(),
            "oversize law envelope (> 64 MiB) must be evicted without loading payload"
        );

        std::fs::create_dir_all(&law_path).unwrap();
        assert_eq!(load_resolve_cache_entry(&law_path), None);
        assert!(
            law_path.is_dir(),
            "non-regular directory entry must not be unlinked"
        );
        std::fs::remove_dir(&law_path).unwrap();

        let mut bad_magic = valid_bytes.clone();
        bad_magic[0] ^= 0xff;
        let mut bad_len = valid_bytes.clone();
        let fake_len = ((valid_bytes.len() - LAW_ENVELOPE_HEADER_LEN + 1) as u64).to_le_bytes();
        bad_len[8..16].copy_from_slice(&fake_len);
        let mut bad_digest = valid_bytes.clone();
        let last_idx = bad_digest.len() - 1;
        bad_digest[last_idx] ^= 0x01;
        let bad_json_payload = b"{not_valid_json";
        let mut bad_json = Vec::with_capacity(LAW_ENVELOPE_HEADER_LEN + bad_json_payload.len());
        bad_json.extend_from_slice(LAW_ENVELOPE_MAGIC);
        bad_json.extend_from_slice(&(bad_json_payload.len() as u64).to_le_bytes());
        bad_json.extend_from_slice(&law_envelope_digest(&ckey, bad_json_payload));
        bad_json.extend_from_slice(bad_json_payload);

        for (label, corrupt_bytes) in [
            ("short_header", &b"KLWRL01\0short"[..]),
            ("bad_magic", bad_magic.as_slice()),
            ("bad_stored_len", bad_len.as_slice()),
            ("bad_sha256", bad_digest.as_slice()),
            ("valid_envelope_bad_json", bad_json.as_slice()),
        ] {
            std::fs::write(&law_path, corrupt_bytes).unwrap();
            assert_eq!(load_resolve_cache_entry(&law_path), None, "{label}");
            assert!(
                !law_path.exists(),
                "corrupt branch `{label}` must evict pack"
            );
        }

        let h = head("000100", "법률", "기본법", "", false, &[1000]);
        store_resolve_head_cache_atomic(&dir, false, line, &h).unwrap();
        let head_path = resolve_head_cache_entry_path(&dir, false, line);
        assert!(load_resolve_head_cache(&dir, false, line).is_some());
        assert!(head_path.is_file());

        {
            let f = std::fs::File::create(&head_path).unwrap();
            f.set_len(MAX_RESOLVE_HEAD_ENVELOPE_BYTES + 1).unwrap();
        }
        assert!(load_resolve_head_cache(&dir, false, line).is_none());
        assert!(
            !head_path.exists(),
            "oversize LawHead envelope must be evicted"
        );

        let hkey = head_cache_key_hex(false, line);
        let mut head_bad_json =
            Vec::with_capacity(HEAD_ENVELOPE_HEADER_LEN + bad_json_payload.len());
        head_bad_json.extend_from_slice(HEAD_ENVELOPE_MAGIC);
        head_bad_json.extend_from_slice(&(bad_json_payload.len() as u64).to_le_bytes());
        head_bad_json.extend_from_slice(&head_envelope_digest(&hkey, bad_json_payload));
        head_bad_json.extend_from_slice(bad_json_payload);
        std::fs::write(&head_path, &head_bad_json).unwrap();
        assert!(load_resolve_head_cache(&dir, false, line).is_none());
        assert!(!head_path.exists(), "LawHead bad JSON must be evicted");

        let _ = std::fs::remove_dir_all(&dir);
    }
    /// `#68` validNB-1/3: FIFO·심링크→FIFO는 open 없이 즉시 미스+퇴거, 심링크→정규
    /// 파일은 정상 로드, head 봉투 `== 16 MiB` 경계 양성/`+1` 음성 대조 (INV-10).
    #[test]
    fn cache_loaders_fifo_precheck_and_head_exact_cap_boundary_68() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_resolve_fifo68_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let line = r#"{"id":"000100","name":"기본법","articles":[]}"#;
        let law_path = resolve_cache_entry_path(&dir, false, true, line);
        let head_path = resolve_head_cache_entry_path(&dir, false, line);
        std::fs::create_dir_all(law_path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(head_path.parent().unwrap()).unwrap();

        // head == MAX(16 MiB) 유효 봉투는 로드되고, MAX+1 유효 봉투는 퇴거된다.
        // `>`를 `>=`로 바꾸는 뮤테이션을 이 양성 대조가 사살한다.
        let hkey = head_cache_key_hex(false, line);
        let make_head_envelope = |total_len: u64| -> Vec<u8> {
            let payload_len = (total_len - HEAD_ENVELOPE_HEADER_LEN as u64) as usize;
            let base = CachedLawHead {
                id: "000100".into(),
                kind: "법률".into(),
                name: String::new(),
                org: String::new(),
                context: false,
                expired: Vec::new(),
                articles: Vec::new(),
            };
            let base_len = serde_json::to_vec(&base).unwrap().len();
            let padded = CachedLawHead {
                name: "x".repeat(payload_len - base_len),
                ..base
            };
            let payload = serde_json::to_vec(&padded).unwrap();
            assert_eq!(payload.len(), payload_len);
            let mut env = Vec::with_capacity(total_len as usize);
            env.extend_from_slice(HEAD_ENVELOPE_MAGIC);
            env.extend_from_slice(&(payload.len() as u64).to_le_bytes());
            env.extend_from_slice(&head_envelope_digest(&hkey, &payload));
            env.extend_from_slice(&payload);
            assert_eq!(env.len() as u64, total_len);
            env
        };
        std::fs::write(
            &head_path,
            make_head_envelope(MAX_RESOLVE_HEAD_ENVELOPE_BYTES),
        )
        .unwrap();
        let loaded = load_resolve_head_cache(&dir, false, line)
            .expect("head envelope exactly at 16 MiB cap must load");
        assert_eq!(loaded.id, "000100");
        assert!(head_path.is_file(), "exact-cap head envelope must remain");
        std::fs::write(
            &head_path,
            make_head_envelope(MAX_RESOLVE_HEAD_ENVELOPE_BYTES + 1),
        )
        .unwrap();
        assert!(
            load_resolve_head_cache(&dir, false, line).is_none(),
            "head envelope at cap + 1 must be rejected"
        );
        assert!(!head_path.exists(), "cap + 1 head envelope must be evicted");

        #[cfg(unix)]
        {
            let mkfifo = |p: &std::path::Path| {
                use std::os::unix::ffi::OsStrExt as _;
                let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
                assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
            };
            // 직접 놓인 FIFO: 멈추지 않고 즉시 미스+퇴거 (law·head 모두).
            mkfifo(&law_path);
            assert_eq!(load_resolve_cache_entry(&law_path), None);
            assert!(
                std::fs::symlink_metadata(&law_path).is_err(),
                "FIFO law entry must be evicted without opening it"
            );
            mkfifo(&head_path);
            assert!(load_resolve_head_cache(&dir, false, line).is_none());
            assert!(
                std::fs::symlink_metadata(&head_path).is_err(),
                "FIFO head entry must be evicted without opening it"
            );
            // 심링크→FIFO: 링크만 퇴거하고 FIFO 대상은 보존한다.
            let fifo_target = dir.join("fifo_target");
            mkfifo(&fifo_target);
            std::os::unix::fs::symlink(&fifo_target, &law_path).unwrap();
            assert_eq!(load_resolve_cache_entry(&law_path), None);
            assert!(
                std::fs::symlink_metadata(&law_path).is_err(),
                "symlink to FIFO must be evicted"
            );
            assert!(
                std::fs::symlink_metadata(&fifo_target).is_ok(),
                "FIFO target must be preserved"
            );
            // 끊긴 심링크: 링크만 퇴거한다.
            std::os::unix::fs::symlink(dir.join("missing_target"), &law_path).unwrap();
            assert_eq!(load_resolve_cache_entry(&law_path), None);
            assert!(
                std::fs::symlink_metadata(&law_path).is_err(),
                "dangling symlink must be evicted"
            );
            // 심링크→정규 파일(유효 봉투)은 정상 로드되고 링크·대상 모두 남는다.
            let valid_entry = CachedResolveLaw {
                witness: ResolveWitness::default(),
                cited_targets_head_hash: "a".repeat(64),
                r: String::new(),
                d: String::new(),
                j: String::new(),
                a: String::new(),
                counts: [0, 0, 0, 0],
            };
            let real_path = dir.join("real_entry.pack");
            // 파일명 stem이 ckey와 달라 다이제스트 바인딩에 걸리므로, 유효 봉투를
            // law_path에 쓴 뒤 대상 파일로 옮기고 링크를 건다.
            write_resolve_cache_atomic(&law_path, &valid_entry).unwrap();
            std::fs::rename(&law_path, &real_path).unwrap();
            std::os::unix::fs::symlink(&real_path, &law_path).unwrap();
            assert_eq!(load_resolve_cache_entry(&law_path), Some(valid_entry));
            assert!(std::fs::symlink_metadata(&law_path).is_ok());
            assert!(real_path.is_file());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
    /// `#68` validNB-1 TOCTOU 회귀: 선확인을 통과한 경로가 `open` 직전에 FIFO로 교체된
    /// 상황을 실제 FIFO로 재현해 `open_regular_cache_file`을 직접 통과시킨다.
    /// `O_NONBLOCK` open이므로 쓰기 쪽이 없어도 즉시 반환하고, 디스크립터 메타데이터의
    /// `is_file()` 재확인으로 미스+즉시 신원 대조 퇴거되어야 한다(INV-10). `O_NONBLOCK`을
    /// 떼면 open이 무기한 블록되어 이 시험이 시간 초과로 실패한다(뮤테이션 사살).
    #[cfg(unix)]
    #[test]
    fn open_regular_cache_file_fifo_toctou_nonblocking_eviction_68() {
        use std::os::unix::ffi::OsStrExt as _;
        let dir = std::env::temp_dir().join(format!(
            "klaw_resolve_fifo_toctou68_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mkfifo = |p: &std::path::Path| {
            let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        };
        let open_with_timeout =
            |p: &std::path::Path, was_symlink: bool, precheck_md: &std::fs::Metadata| -> bool {
                let (tx, rx) = std::sync::mpsc::channel();
                let path = p.to_path_buf();
                let precheck_md = precheck_md.clone();
                let worker = std::thread::spawn(move || {
                    let _ = tx.send(
                        open_regular_cache_file_after_precheck(&path, was_symlink, &precheck_md)
                            .is_some(),
                    );
                });
                let opened = rx
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .expect("FIFO open must return immediately via O_NONBLOCK");
                worker.join().unwrap();
                opened
            };

        // 선확인 시점엔 정규 파일을 통과시키고, open 직전 FIFO로 교체한 상태.
        let entry = dir.join("entry.pack");
        std::fs::write(&entry, b"placeholder").unwrap();
        let (precheck_md, was_symlink) = precheck_regular_cache_file_info(&entry).unwrap();
        std::fs::remove_file(&entry).unwrap();
        mkfifo(&entry);
        assert!(
            !open_with_timeout(&entry, was_symlink, &precheck_md),
            "FIFO replacement must be rejected as non-regular"
        );
        assert!(
            std::fs::symlink_metadata(&entry).is_err(),
            "FIFO replacement must be evicted immediately"
        );

        // 심링크→FIFO 교체: 링크만 퇴거하고 FIFO 대상은 보존한다.
        let fifo_target = dir.join("fifo_target");
        mkfifo(&fifo_target);
        std::os::unix::fs::symlink(&fifo_target, &entry).unwrap();
        assert!(
            open_regular_cache_file(&entry).is_none(),
            "symlink to FIFO must be rejected as non-regular"
        );
        assert!(
            std::fs::symlink_metadata(&entry).is_err(),
            "symlink to FIFO must be evicted"
        );
        assert!(
            std::fs::symlink_metadata(&fifo_target).is_ok(),
            "FIFO target must be preserved"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 폴백 `/tmp`·`/var/tmp` 임시 디렉터리 심볼릭 링크를 정상 반환·조기 오류·언와인드 전 경로에서
    /// 즉시 제거하는 RAII 가드 (#262, validNB-1).
    #[cfg(unix)]
    struct TempSymlinkGuard(std::path::PathBuf);

    #[cfg(unix)]
    impl Drop for TempSymlinkGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[cfg(unix)]
    static SUN_SAFE_PROC_FD_BINDS: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    #[cfg(unix)]
    static SUN_SAFE_PROC_FD_ERR_RETRIES: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    #[cfg(unix)]
    static SUN_SAFE_FALLBACK_BINDS: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);

    #[cfg(unix)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum SunSafeBindMode {
        AllowProcFd,
        ForceSymlinkFallback,
        SimulateProcFdBindError,
    }

    #[cfg(unix)]
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum SunSafeBindRoute {
        ProcSelfFd,
        ShortSymlinkFallback {
            link_path: std::path::PathBuf,
            link_ino: u64,
            proc_fd_err_retried: bool,
        },
    }

    #[cfg(unix)]
    fn collect_residual_sun_fallback_symlinks(prefix: &str) -> Vec<std::path::PathBuf> {
        let mut out = Vec::new();
        for root in [
            std::path::Path::new("/tmp"),
            std::path::Path::new("/var/tmp"),
        ] {
            if let Ok(rd) = std::fs::read_dir(root) {
                for ent in rd.flatten() {
                    if ent.file_name().to_string_lossy().starts_with(prefix) {
                        out.push(ent.path());
                    }
                }
            }
        }
        out.sort();
        out
    }

    /// `TMPDIR` 경로 길이가 `sockaddr_un.sun_path` 상한(`SUN_LEN`: Linux 108B, BSD/macOS 104B)을
    /// 넘더라도 `target`이 놓인 동일 파일시스템·동일 부모 디렉터리 안에 실제 `AF_UNIX` 소켓을
    /// 원자적으로 바인드·배치한다 (#258, #262, INV-06/INV-07).
    #[cfg(unix)]
    fn bind_unix_listener_sun_safe(
        target: &std::path::Path,
    ) -> std::io::Result<std::os::unix::net::UnixListener> {
        bind_unix_listener_sun_safe_with_mode(target, true)
    }

    #[cfg(unix)]
    fn bind_unix_listener_sun_safe_with_mode(
        target: &std::path::Path,
        allow_proc_fd: bool,
    ) -> std::io::Result<std::os::unix::net::UnixListener> {
        let mode = if allow_proc_fd {
            SunSafeBindMode::AllowProcFd
        } else {
            SunSafeBindMode::ForceSymlinkFallback
        };
        bind_unix_listener_sun_safe_detailed(target, mode).map(|(listener, _)| listener)
    }

    #[cfg(unix)]
    fn bind_unix_listener_sun_safe_detailed(
        target: &std::path::Path,
        mode: SunSafeBindMode,
    ) -> std::io::Result<(std::os::unix::net::UnixListener, SunSafeBindRoute)> {
        bind_unix_listener_sun_safe_with_roots(
            target,
            mode,
            std::path::Path::new("/proc/self/fd"),
            &[
                std::path::Path::new("/tmp"),
                std::path::Path::new("/var/tmp"),
            ],
        )
    }

    #[cfg(unix)]
    fn bind_unix_listener_sun_safe_with_roots(
        target: &std::path::Path,
        mode: SunSafeBindMode,
        proc_fd_root: &std::path::Path,
        short_roots: &[&std::path::Path],
    ) -> std::io::Result<(std::os::unix::net::UnixListener, SunSafeBindRoute)> {
        use std::os::unix::fs::MetadataExt as _;
        use std::os::unix::io::AsRawFd as _;
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

        let parent = target.parent().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "AF_UNIX target must have a parent directory",
            )
        })?;
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stage_name = format!(".s{seq:x}");
        let stage_real = parent.join(&stage_name);
        let _ = std::fs::remove_file(&stage_real);

        let bound =
            (|| -> std::io::Result<(std::os::unix::net::UnixListener, SunSafeBindRoute)> {
                let mut proc_fd_err_retried = false;
                if matches!(
                    mode,
                    SunSafeBindMode::AllowProcFd | SunSafeBindMode::SimulateProcFdBindError
                ) {
                    match std::fs::File::open(parent) {
                        Ok(dir_fd) => {
                            let proc_dir = proc_fd_root.join(dir_fd.as_raw_fd().to_string());
                            if proc_dir.exists() {
                                let proc_res =
                                    if matches!(mode, SunSafeBindMode::SimulateProcFdBindError) {
                                        let _ = std::fs::write(&stage_real, b"partial-stage");
                                        Err(std::io::Error::new(
                                            std::io::ErrorKind::PermissionDenied,
                                            "simulated /proc/self/fd bind rejection",
                                        ))
                                    } else {
                                        std::os::unix::net::UnixListener::bind(
                                            proc_dir.join(&stage_name),
                                        )
                                    };
                                match proc_res {
                                    Ok(listener) => {
                                        SUN_SAFE_PROC_FD_BINDS
                                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        return Ok((listener, SunSafeBindRoute::ProcSelfFd));
                                    }
                                    Err(_) => {
                                        SUN_SAFE_PROC_FD_ERR_RETRIES
                                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        proc_fd_err_retried = true;
                                        let _ = std::fs::remove_file(&stage_real);
                                    }
                                }
                            } else if matches!(mode, SunSafeBindMode::SimulateProcFdBindError) {
                                return Err(std::io::Error::new(
                                    std::io::ErrorKind::Unsupported,
                                    "SimulateProcFdBindError requires mounted /proc/self/fd (<fd> absent; non-Linux unix)",
                                ));
                            }
                        }
                        Err(e) => {
                            if matches!(mode, SunSafeBindMode::SimulateProcFdBindError) {
                                return Err(e);
                            }
                        }
                    }
                }
                let short_root = short_roots
                    .iter()
                    .copied()
                    .find(|root| root.is_dir())
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "no usable short temporary directory (/tmp or /var/tmp) found",
                        )
                    })?;
                let link_dir = short_root.join(format!(".k68r_{}_{seq:x}", std::process::id()));
                let _ = std::fs::remove_file(&link_dir);
                std::os::unix::fs::symlink(parent, &link_dir)?;
                let _link_guard = TempSymlinkGuard(link_dir.clone());
                let link_md = std::fs::symlink_metadata(&link_dir)?;
                debug_assert!(link_md.file_type().is_symlink());
                let listener = std::os::unix::net::UnixListener::bind(link_dir.join(&stage_name))?;
                SUN_SAFE_FALLBACK_BINDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok((
                    listener,
                    SunSafeBindRoute::ShortSymlinkFallback {
                        link_path: link_dir,
                        link_ino: link_md.ino(),
                        proc_fd_err_retried,
                    },
                ))
            })();

        let (listener, route) = match bound {
            Ok(pair) => pair,
            Err(e) => {
                let _ = std::fs::remove_file(&stage_real);
                return Err(e);
            }
        };
        if let Err(e) = std::fs::rename(&stage_real, target) {
            drop(listener);
            let _ = std::fs::remove_file(&stage_real);
            return Err(e);
        }
        Ok((listener, route))
    }

    #[cfg(unix)]
    #[test]
    fn open_error_eviction_and_concurrent_reader_race_68() {
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("kr68_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shard = dir.join("01");
        std::fs::create_dir_all(&shard).unwrap();
        let law_path =
            shard.join("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.json");

        // 1) TOCTOU AF_UNIX socket + symlink-to-socket (target preserved, link evicted)
        std::fs::write(&law_path, b"placeholder").unwrap();
        let (socket_precheck_md, socket_was_symlink) =
            precheck_regular_cache_file_info(&law_path).unwrap();
        std::fs::remove_file(&law_path).unwrap();
        let sock = bind_unix_listener_sun_safe(&law_path).unwrap();
        assert!(open_regular_cache_file_after_precheck(
            &law_path,
            socket_was_symlink,
            &socket_precheck_md,
        )
        .is_none());
        assert!(
            std::fs::symlink_metadata(&law_path).is_err(),
            "AF_UNIX socket must be evicted"
        );
        drop(sock);

        let sock_target = dir.join("ext_sock");
        let _sock2 = bind_unix_listener_sun_safe(&sock_target).unwrap();
        std::os::unix::fs::symlink(&sock_target, &law_path).unwrap();
        assert!(open_regular_cache_file(&law_path).is_none());
        assert!(
            std::fs::symlink_metadata(&law_path).is_err(),
            "symlink to socket must be evicted"
        );
        assert!(
            std::fs::symlink_metadata(&sock_target).is_ok(),
            "external socket target must be preserved"
        );
        drop(_sock2);

        // 2) TOCTOU dangling & ELOOP self-symlink
        std::fs::write(&law_path, b"placeholder").unwrap();
        let (link_precheck_md, link_was_symlink) =
            precheck_regular_cache_file_info(&law_path).unwrap();
        std::fs::remove_file(&law_path).unwrap();
        std::os::unix::fs::symlink(dir.join("missing"), &law_path).unwrap();
        assert!(open_regular_cache_file_after_precheck(
            &law_path,
            link_was_symlink,
            &link_precheck_md,
        )
        .is_none());
        assert!(
            std::fs::symlink_metadata(&law_path).is_err(),
            "dangling symlink must be evicted"
        );

        std::fs::write(&law_path, b"placeholder").unwrap();
        let (loop_precheck_md, loop_was_symlink) =
            precheck_regular_cache_file_info(&law_path).unwrap();
        std::fs::remove_file(&law_path).unwrap();
        std::os::unix::fs::symlink(&law_path, &law_path).unwrap();
        assert!(open_regular_cache_file_after_precheck(
            &law_path,
            loop_was_symlink,
            &loop_precheck_md,
        )
        .is_none());
        assert!(
            std::fs::symlink_metadata(&law_path).is_err(),
            "ELOOP self-symlink must be evicted"
        );

        // 3) 0o000 unreadable regular file via full public load_resolve_cache_entry (klaw-g1-gate read-only path)
        let valid_entry = CachedResolveLaw {
            witness: ResolveWitness::default(),
            cited_targets_head_hash: "a".repeat(64),
            r: String::new(),
            d: String::new(),
            j: String::new(),
            a: String::new(),
            counts: [1, 0, 0, 0],
        };
        write_resolve_cache_atomic(&law_path, &valid_entry).unwrap();
        std::fs::set_permissions(&law_path, std::fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(load_resolve_cache_entry(&law_path), None);
        assert!(
            std::fs::symlink_metadata(&law_path).is_err(),
            "0o000 unreadable entry must be evicted on first miss"
        );

        // 4) Concurrent full-reader swap race (load_resolve_cache_entry vs atomic swaps)
        write_resolve_cache_atomic(&law_path, &valid_entry).unwrap();
        let valid_bytes = std::fs::read(&law_path).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_w = std::sync::Arc::clone(&stop);
        let shard_w = shard.clone();
        let law_w = law_path.clone();
        let writer = std::thread::spawn(move || {
            for step in 0..120u32 {
                let stage = shard_w.join(format!(".swap_{step}"));
                let _ = std::fs::remove_file(&stage);
                match step % 4 {
                    0 => {
                        std::fs::write(&stage, &valid_bytes).unwrap();
                    }
                    1 => {
                        let c = std::ffi::CString::new(stage.as_os_str().as_bytes()).unwrap();
                        unsafe { libc::mkfifo(c.as_ptr(), 0o600) };
                    }
                    2 => {
                        let _s = bind_unix_listener_sun_safe(&stage).unwrap();
                    }
                    _ => {
                        let _ = std::os::unix::fs::symlink(shard_w.join("nonexistent"), &stage);
                    }
                }
                let _ = std::fs::rename(&stage, &law_w);
            }
            stop_w.store(true, std::sync::atomic::Ordering::Release);
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let law_r = law_path.clone();
        let expected_r = valid_entry.clone();
        let reader = std::thread::spawn(move || {
            let mut reads = 0usize;
            while !stop.load(std::sync::atomic::Ordering::Acquire) || reads < 40 {
                if let Some(ent) = load_resolve_cache_entry(&law_r) {
                    assert_eq!(ent, expected_r);
                }
                reads += 1;
            }
            let _ = tx.send(reads);
        });
        let reads = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("concurrent load_resolve_cache_entry must not block");
        assert!(reads >= 40);
        writer.join().unwrap();
        reader.join().unwrap();

        // 5) INV-10 (#258): 기본 짧은 TMPDIR(/tmp) 실행에서도 SUN_LEN(>108B) 초과 장문 경로를
        //    직접 구성해 소켓·심링크·0o000 비정규 엔트리 즉시 퇴거(음성)와 정상 엔트리 보존(양성)을 검증한다.
        use std::os::unix::fs::FileTypeExt as _;
        let long_shard = dir
            .join(format!("sun_len_guard_{}", "x".repeat(110)))
            .join("01");
        std::fs::create_dir_all(&long_shard).unwrap();
        let long_law = long_shard
            .join("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.json");
        assert!(
            long_law.as_os_str().as_bytes().len() > 180,
            "regression path must exceed SUN_LEN"
        );
        let raw_err = std::os::unix::net::UnixListener::bind(&long_law)
            .expect_err("raw UnixListener::bind must reject >SUN_LEN path");
        assert_eq!(raw_err.kind(), std::io::ErrorKind::InvalidInput);

        let fallback_prefix = format!(".k68r_{}_", std::process::id());
        // 비공허 감시(INV-03/INV-10, #262 validNB-1 + #265 validNB-A):
        // 잔재 스캐너가 `/tmp` 와 `/var/tmp` 두 루트를 모두 실제로 순회·정렬·탐지하고
        // 각 TempSymlinkGuard Drop 단계마다 2건 -> 1건(/var/tmp 단독) -> 0건으로 수렴하는지 고정한다.
        #[cfg(target_os = "linux")]
        {
            assert!(
                std::path::Path::new("/tmp").is_dir()
                    && std::path::Path::new("/var/tmp").is_dir(),
                "Linux must expose both /tmp and /var/tmp for dual-root residual scanner verification (#265)"
            );
        }
        if std::path::Path::new("/tmp").is_dir() && std::path::Path::new("/var/tmp").is_dir() {
            let probe_tmp =
                std::path::Path::new("/tmp").join(format!("{fallback_prefix}probe_tmp"));
            let probe_vartmp =
                std::path::Path::new("/var/tmp").join(format!("{fallback_prefix}probe_vartmp"));
            let _ = std::fs::remove_file(&probe_tmp);
            let _ = std::fs::remove_file(&probe_vartmp);
            std::os::unix::fs::symlink(&long_shard, &probe_vartmp).unwrap();
            let probe_vartmp_guard = TempSymlinkGuard(probe_vartmp.clone());
            std::os::unix::fs::symlink(&long_shard, &probe_tmp).unwrap();
            let probe_tmp_guard = TempSymlinkGuard(probe_tmp.clone());
            assert_eq!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix),
                vec![probe_tmp.clone(), probe_vartmp.clone()],
                "residual symlink scanner must detect and sort both /tmp and /var/tmp fallback symlinks (#265 validNB-A)"
            );
            drop(probe_tmp_guard);
            assert_eq!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix),
                vec![probe_vartmp.clone()],
                "residual symlink scanner must independently detect /var/tmp symlink after /tmp guard drops (#265 validNB-A)"
            );
            drop(probe_vartmp_guard);
            assert!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
                "TempSymlinkGuard drop must remove /var/tmp fallback symlink immediately (#265 validNB-A)"
            );

            // `/tmp` 부재 시 `/var/tmp` 폴백 바인드 루트도 실제로 소켓을 생성하고 심링크를 0건으로 정리해야 한다 (#265 validNB-A).
            let vartmp_sock_path = long_shard.join("vartmp_fallback_sock");
            let absent_tmp_root = dir.join("absent_tmp_root");
            let (vartmp_sock, vartmp_route) = bind_unix_listener_sun_safe_with_roots(
                &vartmp_sock_path,
                SunSafeBindMode::ForceSymlinkFallback,
                std::path::Path::new("/proc/self/fd"),
                &[absent_tmp_root.as_path(), std::path::Path::new("/var/tmp")],
            )
            .expect("/var/tmp short-symlink fallback root must bind >SUN_LEN socket when primary /tmp is absent (#265 validNB-A)");
            let SunSafeBindRoute::ShortSymlinkFallback {
                link_path: vartmp_link_path,
                proc_fd_err_retried: vartmp_retried,
                ..
            } = vartmp_route
            else {
                panic!("ForceSymlinkFallback via /var/tmp must report ShortSymlinkFallback");
            };
            assert!(
                vartmp_link_path.starts_with("/var/tmp"),
                "fallback link must be placed under /var/tmp when primary root is absent, got {vartmp_link_path:?}"
            );
            assert!(!vartmp_retried);
            assert!(std::fs::symlink_metadata(&vartmp_link_path).is_err());
            assert!(std::fs::symlink_metadata(&vartmp_sock_path)
                .unwrap()
                .file_type()
                .is_socket());
            assert!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
                "/var/tmp fallback bind must leave zero residual symlinks (#265 validNB-A)"
            );
            drop(vartmp_sock);
            std::fs::remove_file(&vartmp_sock_path).unwrap();
        } else {
            let short_probe_root = if std::path::Path::new("/tmp").is_dir() {
                std::path::Path::new("/tmp")
            } else {
                std::path::Path::new("/var/tmp")
            };
            let probe_link = short_probe_root.join(format!("{fallback_prefix}probe"));
            let _ = std::fs::remove_file(&probe_link);
            std::os::unix::fs::symlink(&long_shard, &probe_link).unwrap();
            let probe_guard = TempSymlinkGuard(probe_link.clone());
            assert_eq!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix),
                vec![probe_link.clone()],
                "residual symlink scanner must detect live fallback symlink before guard drop"
            );
            drop(probe_guard);
            assert!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
                "TempSymlinkGuard drop must remove fallback symlink immediately"
            );
        }

        std::fs::write(&long_law, b"placeholder").unwrap();
        let (long_sock_md, long_sock_sym) = precheck_regular_cache_file_info(&long_law).unwrap();
        std::fs::remove_file(&long_law).unwrap();
        let pf_before_primary = SUN_SAFE_PROC_FD_BINDS.load(std::sync::atomic::Ordering::Relaxed);
        let fb_before_primary = SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed);
        let (long_sock, primary_route) =
            bind_unix_listener_sun_safe_detailed(&long_law, SunSafeBindMode::AllowProcFd).unwrap();
        if std::path::Path::new("/proc/self/fd").is_dir() {
            assert_eq!(
                primary_route,
                SunSafeBindRoute::ProcSelfFd,
                "AllowProcFd must bind via /proc/self/fd when available"
            );
            assert_eq!(
                SUN_SAFE_PROC_FD_BINDS.load(std::sync::atomic::Ordering::Relaxed)
                    - pf_before_primary,
                1
            );
            assert_eq!(
                SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed)
                    - fb_before_primary,
                0
            );
        }
        assert!(
            std::fs::symlink_metadata(&long_law)
                .unwrap()
                .file_type()
                .is_socket(),
            "bind_unix_listener_sun_safe must materialize a real AF_UNIX socket at >SUN_LEN path"
        );
        assert!(
            open_regular_cache_file_after_precheck(&long_law, long_sock_sym, &long_sock_md)
                .is_none()
        );
        assert!(
            std::fs::symlink_metadata(&long_law).is_err(),
            "AF_UNIX socket at >SUN_LEN path must be evicted"
        );
        drop(long_sock);

        let long_ext_sock = long_shard.join("ext_sock");
        let pf_before_fb = SUN_SAFE_PROC_FD_BINDS.load(std::sync::atomic::Ordering::Relaxed);
        let fb_before_fb = SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed);
        let _long_sock2 = bind_unix_listener_sun_safe_with_mode(&long_ext_sock, false).unwrap();
        assert_eq!(
            SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed) - fb_before_fb,
            1,
            "allow_proc_fd=false must execute short-symlink fallback branch (#262 validNB-2)"
        );
        assert_eq!(
            SUN_SAFE_PROC_FD_BINDS.load(std::sync::atomic::Ordering::Relaxed) - pf_before_fb,
            0,
            "allow_proc_fd=false must not take /proc/self/fd branch (#262 validNB-2)"
        );
        let fb_residuals = collect_residual_sun_fallback_symlinks(&fallback_prefix);
        assert!(
            fb_residuals.is_empty(),
            "short-symlink fallback must leave zero residual /tmp symlinks (#262 validNB-1): {fb_residuals:?}"
        );
        std::os::unix::fs::symlink(&long_ext_sock, &long_law).unwrap();
        assert!(open_regular_cache_file(&long_law).is_none());
        assert!(
            std::fs::symlink_metadata(&long_law).is_err(),
            "symlink-to-socket at >SUN_LEN path must be evicted"
        );
        assert!(
            std::fs::symlink_metadata(&long_ext_sock).is_ok(),
            "external socket target at >SUN_LEN path must be preserved"
        );
        drop(_long_sock2);

        // 5b) /proc/self/fd/<fd> 가 존재하더라도 bind 실패 시 부분 스테이지를 정리하고
        //     /tmp 심볼릭 링크 폴백으로 재시도해 소켓을 생성·정리해야 한다 (#262 validNB-1,2).
        //     비-Linux unix(/proc/self/fd 부재)에서는 공허 통과 대신 Unsupported 오류로 명시 고정한다 (#265 validNB-B, INV-03).
        use std::os::unix::fs::MetadataExt as _;
        #[cfg(target_os = "linux")]
        assert!(
            std::path::Path::new("/proc/self/fd").is_dir(),
            "Linux must expose /proc/self/fd so step 5b cannot skip error-injection verification (#265 validNB-B)"
        );
        let retry_sock_path = long_shard.join("retry_after_proc_bind_err_sock");
        if std::path::Path::new("/proc/self/fd").is_dir() {
            let fb_before_retry =
                SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed);
            let er_before_retry =
                SUN_SAFE_PROC_FD_ERR_RETRIES.load(std::sync::atomic::Ordering::Relaxed);
            let (retry_sock, retry_route) = bind_unix_listener_sun_safe_detailed(
                &retry_sock_path,
                SunSafeBindMode::SimulateProcFdBindError,
            )
            .expect(
                "/proc/self/fd bind failure must retry via short-symlink fallback (#262 validNB-2)",
            );
            let SunSafeBindRoute::ShortSymlinkFallback {
                link_path: retry_link_path,
                link_ino: retry_link_ino,
                proc_fd_err_retried,
            } = retry_route
            else {
                panic!(
                    "proc-fd bind failure retry must report ShortSymlinkFallback, got {retry_route:?}"
                );
            };
            assert!(
                proc_fd_err_retried,
                "step 5b must actually enter the /proc/self/fd bind-error cleanup branch (#265 validNB-B)"
            );
            assert_eq!(
                SUN_SAFE_PROC_FD_ERR_RETRIES.load(std::sync::atomic::Ordering::Relaxed)
                    - er_before_retry,
                1,
                "SimulateProcFdBindError must record exactly one proc-fd error retry (#265 validNB-B)"
            );
            assert_ne!(retry_link_ino, 0);
            assert_ne!(
                retry_link_ino,
                std::fs::metadata(&long_shard).unwrap().ino(),
                "fallback symlink must allocate its own symlink inode distinct from target parent"
            );
            assert!(
                std::fs::symlink_metadata(&retry_link_path).is_err(),
                "fallback symlink path must be unlinked before helper returns (#262 validNB-1)"
            );
            assert_eq!(
                SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed)
                    - fb_before_retry,
                1
            );
            assert!(
                std::fs::symlink_metadata(&retry_sock_path)
                    .unwrap()
                    .file_type()
                    .is_socket(),
                "fallback retry after proc-fd bind error must materialize AF_UNIX socket"
            );
            assert!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
                "fallback retry must leave zero residual /tmp symlinks (#262 validNB-1)"
            );
            drop(retry_sock);
            std::fs::remove_file(&retry_sock_path).unwrap();
        } else {
            let unsupported_err = match bind_unix_listener_sun_safe_detailed(
                &retry_sock_path,
                SunSafeBindMode::SimulateProcFdBindError,
            ) {
                Ok(_) => panic!(
                    "SimulateProcFdBindError must not vacuously pass when /proc/self/fd is absent (#265 validNB-B)"
                ),
                Err(e) => e,
            };
            assert_eq!(unsupported_err.kind(), std::io::ErrorKind::Unsupported);
            assert!(
                unsupported_err.to_string().contains("non-Linux unix"),
                "non-Linux unix skip/rejection reason must be pinned explicitly: {unsupported_err}"
            );
            assert!(std::fs::symlink_metadata(&retry_sock_path).is_err());
        }

        // 5b-nonlinux) Linux 위에서도 `/proc/self/fd` 부재(비-Linux unix) 조건을 직접 주입해
        // SimulateProcFdBindError 의 공허 통과 차단(음성)과 AllowProcFd 의 정상 심링크 폴백(양성)을 쌍으로 고정한다 (#265 validNB-B, INV-03/INV-10).
        let absent_proc_root = dir.join("absent_proc_self_fd");
        let no_proc_sim_sock = long_shard.join("no_proc_sim_err_sock");
        let er_before_noproc =
            SUN_SAFE_PROC_FD_ERR_RETRIES.load(std::sync::atomic::Ordering::Relaxed);
        let fb_before_noproc = SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed);
        let no_proc_err = match bind_unix_listener_sun_safe_with_roots(
            &no_proc_sim_sock,
            SunSafeBindMode::SimulateProcFdBindError,
            &absent_proc_root,
            &[std::path::Path::new("/tmp"), std::path::Path::new("/var/tmp")],
        ) {
            Ok(_) => panic!(
                "SimulateProcFdBindError with absent proc_fd_root must fail closed instead of vacuously falling back (#265 validNB-B)"
            ),
            Err(e) => e,
        };
        assert_eq!(no_proc_err.kind(), std::io::ErrorKind::Unsupported);
        assert!(no_proc_err.to_string().contains("non-Linux unix"));
        assert_eq!(
            SUN_SAFE_PROC_FD_ERR_RETRIES.load(std::sync::atomic::Ordering::Relaxed)
                - er_before_noproc,
            0
        );
        assert_eq!(
            SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed) - fb_before_noproc,
            0
        );
        assert!(std::fs::symlink_metadata(&no_proc_sim_sock).is_err());

        let no_proc_allow_sock_path = long_shard.join("no_proc_allow_fallback_sock");
        let (no_proc_allow_sock, no_proc_allow_route) = bind_unix_listener_sun_safe_with_roots(
            &no_proc_allow_sock_path,
            SunSafeBindMode::AllowProcFd,
            &absent_proc_root,
            &[std::path::Path::new("/tmp"), std::path::Path::new("/var/tmp")],
        )
        .expect("AllowProcFd without /proc/self/fd must fall back cleanly to short symlink (#265 validNB-B)");
        let SunSafeBindRoute::ShortSymlinkFallback {
            proc_fd_err_retried: no_proc_retried,
            ..
        } = no_proc_allow_route
        else {
            panic!("AllowProcFd without /proc/self/fd must report ShortSymlinkFallback");
        };
        assert!(
            !no_proc_retried,
            "absent /proc/self/fd fallback must not claim proc_fd_err_retried"
        );
        assert!(
            collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
            "absent /proc/self/fd fallback must leave zero residual symlinks"
        );
        drop(no_proc_allow_sock);
        std::fs::remove_file(&no_proc_allow_sock_path).unwrap();

        // 5c) 폴백 bind 자체가 조기 실패(비디렉터리 부모 ENOTDIR)하더라도 RAII Drop 가드가
        //     생성된 /tmp 심볼릭 링크를 누수 없이 제거해야 한다 (#262 validNB-1).
        let not_a_dir_parent = long_shard.join("not_a_dir_parent");
        std::fs::write(&not_a_dir_parent, b"regular-file").unwrap();
        let err_sock_target = not_a_dir_parent.join("impossible.sock");
        assert!(
            bind_unix_listener_sun_safe_with_mode(&err_sock_target, false).is_err(),
            "binding under regular-file parent must return an error"
        );
        let err_residuals = collect_residual_sun_fallback_symlinks(&fallback_prefix);
        assert!(
            err_residuals.is_empty(),
            "RAII TempSymlinkGuard must clean up /tmp symlink even on bind error (#262 validNB-1): {err_residuals:?}"
        );
        std::fs::remove_file(&not_a_dir_parent).unwrap();

        // 5d) 비-root 환경에서 부모 디렉터리가 0o300(-wx------)이면 File::open(parent)가 커널 EACCES로
        //     거부되므로 기본 bind_unix_listener_sun_safe 도 자동으로 폴백 분기를 타야 한다 (#262 validNB-2).
        if unsafe { libc::geteuid() } != 0 {
            let wx_parent = long_shard.join("wx_only_parent");
            std::fs::create_dir_all(&wx_parent).unwrap();
            std::fs::set_permissions(&wx_parent, std::fs::Permissions::from_mode(0o300)).unwrap();
            assert!(
                std::fs::File::open(&wx_parent).is_err(),
                "0o300 directory must reject File::open under non-root"
            );
            let wx_sock_path = wx_parent.join("wx_fallback.sock");
            let fb_before_wx = SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed);
            let wx_sock = bind_unix_listener_sun_safe(&wx_sock_path)
                .expect("0o300 parent must fall back cleanly to short symlink");
            assert_eq!(
                SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed) - fb_before_wx,
                1
            );
            assert!(std::fs::symlink_metadata(&wx_sock_path)
                .unwrap()
                .file_type()
                .is_socket());
            assert!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
                "0o300 kernel fallback must leave zero residual /tmp symlinks"
            );
            drop(wx_sock);
            std::fs::set_permissions(&wx_parent, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::remove_dir_all(&wx_parent).unwrap();
        }

        std::os::unix::fs::symlink(long_shard.join("missing"), &long_law).unwrap();
        assert_eq!(load_resolve_cache_entry(&long_law), None);
        assert!(
            std::fs::symlink_metadata(&long_law).is_err(),
            "dangling symlink at >SUN_LEN path must be evicted"
        );

        if unsafe { libc::geteuid() } != 0 {
            write_resolve_cache_atomic(&long_law, &valid_entry).unwrap();
            std::fs::set_permissions(&long_law, std::fs::Permissions::from_mode(0o000)).unwrap();
            assert_eq!(load_resolve_cache_entry(&long_law), None);
            assert!(
                std::fs::symlink_metadata(&long_law).is_err(),
                "0o000 unreadable entry at >SUN_LEN path must be evicted"
            );
        }

        // 양성 대조: 동일 >SUN_LEN 장문 경로의 정상 캐시 엔트리는 퇴거되지 않고 정확히 읽힌다.
        write_resolve_cache_atomic(&long_law, &valid_entry).unwrap();
        assert_eq!(
            load_resolve_cache_entry(&long_law),
            Some(valid_entry.clone()),
            "valid cache entry at >SUN_LEN path must be read cleanly"
        );
        assert!(
            long_law.is_file(),
            "valid cache entry at >SUN_LEN path must remain intact"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_error_eviction_is_bound_to_precheck_identity_68() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_resolve_precheck_identity68_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let shard = dir.join("01");
        std::fs::create_dir_all(&shard).unwrap();
        let entry =
            shard.join("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef.json");
        let expected = CachedResolveLaw {
            witness: ResolveWitness::default(),
            cited_targets_head_hash: "a".repeat(64),
            r: String::new(),
            d: String::new(),
            j: String::new(),
            a: String::new(),
            counts: [1, 0, 0, 0],
        };
        let permission_denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "probe");

        // Positive control: the exact prechecked inode is still evicted on PermissionDenied.
        std::fs::write(&entry, b"unreadable-entry").unwrap();
        let (same_md, _) = precheck_regular_cache_file_info(&entry).unwrap();
        handle_open_cache_error(&entry, &permission_denied, &same_md);
        assert!(std::fs::symlink_metadata(&entry).is_err());

        // Negative control (INV-10): atomically publish a new valid file after precheck;
        // a delayed PermissionDenied for the old inode must not evict the replacement.
        std::fs::write(&entry, b"stale-entry").unwrap();
        let (stale_md, _) = precheck_regular_cache_file_info(&entry).unwrap();
        write_resolve_cache_atomic(&entry, &expected).unwrap();
        handle_open_cache_error(&entry, &permission_denied, &stale_md);
        assert!(
            entry.is_file(),
            "delayed error must preserve the concurrent cache publish"
        );
        assert_eq!(load_resolve_cache_entry(&entry), Some(expected));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_prechecked_symlink_is_miss_without_opening_68() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_resolve_windows_link68_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("entry.pack");
        std::fs::write(&entry, b"regular target stays intact").unwrap();
        let precheck_md = std::fs::metadata(&entry).unwrap();
        assert!(open_regular_cache_file_checked(&entry, true, &precheck_md).is_none());
        assert_eq!(
            std::fs::read(&entry).unwrap(),
            b"regular target stays intact"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #2: record_id KAT(klaw-num #83과 동일 해시)와 INV-10 양성·음성 대조.
    #[test]
    fn record_id_matches_num_kat_and_edition_rules() {
        let base =
            serde_json::json!({"id": "L1", "name": "시험법", "kind": "법률", "articles": []});
        let mk = |v: serde_json::Value| -> Law { serde_json::from_value(v).expect("law") };
        let a = mk(base.clone());
        assert_eq!(
            a.record_id().0,
            "68110ca5816417f6145313ddf80d18d1f4b4ad4636b9e5c4e3a710089bfbd68b",
            "klaw-num KAT와 같은 정체성 해시여야 한다"
        );
        for (key, val) in [
            ("effective", serde_json::json!("20260101")),
            ("doc_date", serde_json::json!("20251225")),
            ("mst", serde_json::json!("123456")),
            ("prom_date", serde_json::json!("20250101")),
            ("old_version", serde_json::json!(true)),
            ("context", serde_json::json!(true)),
            ("doc", serde_json::json!("thdCmp_cite")),
        ] {
            let mut v = base.clone();
            v[key] = val;
            assert_ne!(
                mk(v).record_id(),
                a.record_id(),
                "{key} 변경은 정체성을 가른다"
            );
        }
        for key in ["effective", "doc_date", "mst", "prom_date"] {
            for val in [serde_json::Value::Null, serde_json::json!("")] {
                let mut v = base.clone();
                v[key] = val;
                assert_eq!(
                    mk(v).record_id(),
                    a.record_id(),
                    "{key} null/빈값은 누락과 같다"
                );
            }
        }
        let mut eff_int = base.clone();
        eff_int["effective"] = serde_json::json!(20260101);
        let mut eff_str = base.clone();
        eff_str["effective"] = serde_json::json!("20260101");
        assert_eq!(
            mk(eff_int).record_id(),
            mk(eff_str).record_id(),
            "effective 정수=십진 문자열"
        );
        let mut nfd = base.clone();
        nfd["name"] =
            serde_json::json!("\u{1109}\u{1175}\u{1112}\u{1165}\u{11b7}\u{1107}\u{1165}\u{11b8}");
        nfd["kind"] = serde_json::json!("\u{1107}\u{1165}\u{11b8}\u{1105}\u{1172}\u{11af}");
        assert_eq!(
            mk(nfd).record_id(),
            a.record_id(),
            "NFD 이름·종류는 NFC 원본과 같다"
        );
        // 판본 칸을 서로 다른 비어 있지 않은 값으로 모두 채운 KAT (#85 validNB2):
        // 칸 순열·교환 뮤턴트는 빈 칸 기준 `!=` 대조로는 잡히지 않으므로 정확한 해시를 고정한다.
        let mut full = base.clone();
        full["effective"] = serde_json::json!("20260101");
        full["doc_date"] = serde_json::json!("20251225");
        full["mst"] = serde_json::json!("123456");
        full["prom_date"] = serde_json::json!("20250101");
        assert_eq!(
            mk(full).record_id().0,
            "9c9f241284168d2e345e83f71cc07c94b223b1a0fdd18fc4d41a2de5486e8f3c",
            "판본 만재 KAT는 타 크레이트와 같은 해시여야 한다"
        );
        // 정체성 칸 null 접기 (#85 validNB1): kind/doc null = "", old_version/context null = false = 누락.
        let empty = serde_json::json!({"id": "L1", "name": "시험법", "kind": "", "doc": "",
            "old_version": false, "context": false, "articles": []});
        let missing = serde_json::json!({"id": "L1", "name": "시험법", "articles": []});
        assert_eq!(
            mk(empty.clone()).record_id(),
            mk(missing).record_id(),
            "빈값·거짓은 누락과 같다"
        );
        for key in ["kind", "doc", "old_version", "context"] {
            let mut v = empty.clone();
            v[key] = serde_json::Value::Null;
            assert_eq!(
                mk(v).record_id(),
                mk(empty.clone()).record_id(),
                "{key} null은 빈값·거짓과 같다"
            );
        }
        // 음성 대조: null 접기가 다른 형까지 삼키면 안 된다.
        for (key, val) in [
            ("kind", serde_json::json!(3)),
            ("doc", serde_json::json!(3)),
            ("old_version", serde_json::json!("false")),
            ("context", serde_json::json!(0)),
        ] {
            let mut v = empty.clone();
            v[key] = val;
            assert!(
                serde_json::from_value::<Law>(v).is_err(),
                "{key} 비문자열·비참거짓은 오류다"
            );
        }
        for key in ["effective", "doc_date", "mst", "prom_date"] {
            let mut v = empty.clone();
            v[key] = serde_json::json!(1.5);
            assert!(
                serde_json::from_value::<Law>(v).is_err(),
                "{key} 실수 판본 값은 오류다"
            );
        }
        // 1차 패스 LawHead도 Law와 같은 kind/context null 접기 규약을 따른다 (#90 validNB-1).
        let mut head_null = empty.clone();
        head_null["kind"] = serde_json::Value::Null;
        head_null["context"] = serde_json::Value::Null;
        let parsed_head: LawHead =
            serde_json::from_value(head_null).expect("LawHead kind/context null 접기");
        assert_eq!(parsed_head.kind, "");
        assert!(!parsed_head.context);
        for (key, val) in [
            ("kind", serde_json::json!(3)),
            ("context", serde_json::json!("false")),
            ("context", serde_json::json!(0)),
        ] {
            let mut bad = empty.clone();
            bad[key] = val;
            assert!(
                serde_json::from_value::<LawHead>(bad).is_err(),
                "LawHead {key} 비문자열·비참거짓은 오류다"
            );
        }
    }

    /// #2: `LawOut` 정체성 칸은 원본 `Law` 의 `RecordId` 를 그대로 싣는다(INV-10 양성/음성 대조).
    /// 양성: 본문만 다른 같은 정체성은 같은 KAT 해시를 받고 `resolve_one_tracked` 도 같다.
    /// 음성: `prom_date` 판본만 다르면 결과 정체성이 갈린다(줄 위치·본문에 결합하지 않는다).
    #[test]
    fn law_out_record_id_binds_source_law_identity() {
        // PInt 는 RawValue 역직렬화라 from_value 가 아닌 실제 입력 모양(from_str)으로 읽는다.
        let mk =
            |v: serde_json::Value| -> Law { serde_json::from_str(&v.to_string()).expect("law") };
        let ctx = Ctx::default();
        let base = serde_json::json!({"id": "L1", "name": "시험법", "kind": "법률",
            "articles": [{"code": 1000, "text": "제1조(목적) 이 법은 시험을 목적으로 한다.", "paras": []}]});
        let law = mk(base.clone());
        let out = resolve_one(&law, &ctx);
        assert_eq!(
            out.record_id,
            law.record_id(),
            "LawOut은 원본 Law의 RecordId를 싣는다"
        );
        assert_eq!(
            out.record_id.0, "68110ca5816417f6145313ddf80d18d1f4b4ad4636b9e5c4e3a710089bfbd68b",
            "LawOut 정체성은 klaw-num KAT와 같은 해시여야 한다"
        );
        let (tracked, _witness) = resolve_one_tracked(&law, &ctx);
        assert_eq!(
            tracked.record_id, out.record_id,
            "tracked 경로도 같은 정체성을 싣는다"
        );
        // 양성 대조: 조 본문만 바뀌어도 결과 정체성은 유지된다.
        let mut body = base.clone();
        body["articles"][0]["text"] = serde_json::json!("제1조(목적) 전혀 다른 본문이다.");
        assert_eq!(
            resolve_one(&mk(body), &ctx).record_id,
            out.record_id,
            "본문 변경은 LawOut 정체성을 바꾸지 않는다"
        );
        // 음성 대조: 같은 id라도 판본(prom_date)이 다르면 결과 정체성이 갈린다.
        let mut edition = base.clone();
        edition["prom_date"] = serde_json::json!("20250101");
        assert_ne!(
            resolve_one(&mk(edition), &ctx).record_id,
            out.record_id,
            "prom_date 판본 변경은 LawOut 정체성을 가른다"
        );
    }

    /// #2 BLK-1: `klaw-xml` 실제 출력 모양 그대로인 행정규칙 두 판본의 충돌 방지(INV-10 양성/음성 대조).
    /// 공포일자(`prom_date`)만 다른 두 판본이 다른 `record_id` 를 받고, 같은 판본은 파일 이름·
    /// 조문 본문에 흔들리지 않는다. 4크레이트 정렬을 위해 해시를 `klaw-num` 과 같이 고정한다.
    #[test]
    fn record_id_admrul_prom_date_separates_editions_from_xml_shape() {
        let mk = |s: &str| -> Law { serde_json::from_str(s).expect("law") };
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
        let out = |file: &str, prom: &str, body: &str| -> String {
            let law =
                klaw_xml::parse_law_bytes(file, xml(prom, body).as_bytes(), false, None, false)
                    .expect("klaw-xml parse");
            serde_json::to_string(&law).expect("klaw-xml json")
        };
        let body = "제1조(목적) 이 훈령은 시험을 목적으로 한다.";
        let a = out("2100000276532.xml", "20260326", body);
        let b = out("2100000289876.xml", "20261217", body);
        let ja: serde_json::Value = serde_json::from_str(&a).unwrap();
        let jb: serde_json::Value = serde_json::from_str(&b).unwrap();
        for j in [&ja, &jb] {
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
        assert_eq!(ja["id"], jb["id"], "두 입력은 같은 행정규칙ID 다");
        assert_ne!(
            ja["prom_date"], jb["prom_date"],
            "두 판본은 공포일만 다르다"
        );
        let ra = mk(&a).record_id();
        let rb = mk(&b).record_id();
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
            mk(&a2).record_id(),
            ra,
            "같은 판본은 파일 이름·본문에 결합하지 않는다"
        );
        assert_eq!(
            ra.0, "5b0705dadfa71aafb5b94248764d84a62a5b83ec3504fa17061e62e10a7ad2af",
            "klaw-xml 행정규칙 판본 KAT가 타 크레이트와 같아야 한다"
        );
    }

    #[test]
    fn law_identity_key_typos_are_rejected_but_known_and_new_keys_pass() {
        // 음성: 정체성·판본 칸 오타는 기본값으로 접히지 않고 거부된다 (#21).
        for (raw, want) in [
            (r#"{"id":"B","contex":true,"articles":[]}"#, "context"),
            (r#"{"id":"B","conetxt":true,"articles":[]}"#, "context"),
            (r#"{"id":"B","Context":true,"articles":[]}"#, "context"),
            (r#"{"id":"B","CONTEXT":true,"articles":[]}"#, "context"),
            (
                r#"{"id":"B","old_versoin":true,"articles":[]}"#,
                "old_version",
            ),
            (r#"{"id":"B","knd":"법률","articles":[]}"#, "kind"),
            (
                r#"{"id":"B","prom_dat":"20260101","articles":[]}"#,
                "prom_date",
            ),
            (
                "{\"id\":\"B\",\"conte\\u0078\":true,\"articles\":[]}",
                "context",
            ),
            // 짧은 칸(한계 1)은 인접 전위 오타도 거부된다.
            (r#"{"id":"B","dco":"x","articles":[]}"#, "doc"),
            (r#"{"id":"B","odc":"x","articles":[]}"#, "doc"),
            (r#"{"id":"B","mts":"1","articles":[]}"#, "mst"),
            (r#"{"id":"B","ogr":"x","articles":[]}"#, "org"),
        ] {
            let e = check_law_identity_key_typos(raw).unwrap_err();
            assert!(e.contains(want), "{raw} -> {e}");
        }
        // 양성: 바른 칸, 생산자 칸(`expiry` 는 `expired` 와 거리 2), 새 칸, 중첩 칸은 통과한다.
        for raw in [
            r#"{"id":"B","context":true,"old_version":false,"kind":"법률","articles":[]}"#,
            r#"{"id":"B","expiry":null,"annexes":[],"addendum":null,"level":1,"articles":[]}"#,
            r#"{"id":"B","future_producer_field":1,"articles":[]}"#,
            r#"{"id":"B","articles":[{"code":1000,"contex":true}]}"#,
            "{\"id\":\"B\",\"conte\\u0078t\":true,\"articles\":[]}",
            r#"{"id":"B","name":"제1조 \"contex\" 인용","articles":[]}"#,
            // 짧은 칸 거리 2는 오타로 보지 않는다(한계 1 고정).
            r#"{"id":"B","dk":1,"kd":1,"ox":1,"err":null,"articles":[]}"#,
            "not json",
            "{}",
        ] {
            assert!(check_law_identity_key_typos(raw).is_ok(), "{raw}");
        }
        // 모르는 컨테이너 안 문자열에 닫힘 괄호가 들어도 뒤 오타 키를 놓치지 않는다.
        for raw in [
            r#"{"id":"B","junk":["a]b"],"contex":true,"articles":[]}"#,
            r#"{"id":"B","junk":{"a":"a}b"},"contex":true,"articles":[]}"#,
        ] {
            let e = check_law_identity_key_typos(raw).unwrap_err();
            assert!(e.contains("context"), "{raw} -> {e}");
        }
        // 깊은 중첩 값(50,000)도 스택 오버플로 없이 건너뛰고, 그 뒤 오타 키는 거부한다.
        let deep = "[".repeat(50_000) + &"]".repeat(50_000);
        let ok = format!(r#"{{"id":"B","junk":{deep},"articles":[]}}"#);
        assert!(check_law_identity_key_typos(&ok).is_ok());
        let typo = format!(r#"{{"id":"B","junk":{deep},"contex":true,"articles":[]}}"#);
        let e = check_law_identity_key_typos(&typo).unwrap_err();
        assert!(e.contains("context"), "{e}");
    }

    /// findings 오탐 슬라이스 3: 타법 열거·모법 제외 괄호·별표 내부 인용의 머리 귀속.
    /// 합성 픽스처만 쓴다. 양성(오탐 해소)과 음성(자법 정탐 유지)을 함께 고정한다 (INV-10).
    #[test]
    fn enumeration_head_survives_qualification_paren_annex_and_exclusion() {
        let head = |id: &str, name: &str, arts: &[i64]| LawHead {
            id: id.into(),
            kind: "법률".into(),
            name: name.into(),
            org: String::new(),
            context: true,
            articles: arts
                .iter()
                .map(|&code| ArtHead {
                    code: PInt::small(code),
                    deleted: false,
                    future: false,
                })
                .collect(),
            expired: Vec::new(),
        };
        let mut ctx = Ctx::default();
        ctx.add(&head(
            "CRIM",
            "형법",
            &[
                283000, 284000, 285000, 286000, 347000, 349000, 350000, 351000, 355000, 356000,
            ],
        ));
        ctx.add(&head("PAR", "시험산업법", &[51000]));
        ctx.add(&head("OWN", "시험산업법 시행령", &[3000, 4000, 5000, 6000]));
        ctx.add(&head("RULE", "민사소송규칙", &[9000, 10000, 13000, 16000]));
        ctx.add(&head("COST", "민사소송비용규칙", &[4000]));
        ctx.finish();
        let para = |t: &str| Para {
            no: PInt::small(1),
            text: t.into(),
            deleted: false,
            items: vec![Item {
                no: PInt::small(1000),
                text: "1. 기준 항목".into(),
                deleted: false,
                subs: vec![],
            }],
        };
        let mk_law = |id: &str, name: &str, arts: Vec<(i64, &str)>| Law {
            id: id.into(),
            name: name.into(),
            doc: String::new(),
            own_name: None,
            org: String::new(),
            context: false,
            annex_known: false,
            alias_text: String::new(),
            kind: String::new(),
            old_version: false,
            effective: String::new(),
            doc_date: String::new(),
            mst: String::new(),
            prom_date: String::new(),
            articles: arts
                .into_iter()
                .map(|(code, t)| Art {
                    code: PInt::small(code),
                    text: String::new(),
                    deleted: false,
                    paras: vec![para(t)],
                    own_name: None,
                    future: false,
                })
                .collect(),
            expired: Vec::new(),
        };
        let law = mk_law(
            "OWN",
            "시험산업법 시행령",
            vec![
                // 양성 1: 자격 괄호 안 인용 뒤에도 바깥 열거 머리는 형법이다.
                (3000, "「형법」 제286조(미수범)(제283조제1항, 제284조 및 제285조의 죄만 해당한다), 제347조(사기), 제351조(상습범)(제347조ㆍ제349조 및 제350조의 죄만 해당한다), 제355조(횡령ㆍ배임) 또는 제356조의 죄를 범한 사람"),
                // 양성 2: 별표 내부 호 열거는 자법 호 인용이 아니다.
                (4000, "별표 1 제2호가목, 제4호가목 및 제5호에 따른 기준"),
                // 양성 3: 모법 조항 뒤 제외 괄호 안 호는 전개하지 않는다 (#24 병합 의미).
                (5000, "법 제51조제1항(제4호의2, 제4호의3 및 제6호는 제외한다)에 따른 수수료"),
                // 음성: 문장이 끊긴 자법 인용과 자법 제외 괄호는 자법으로 남는다.
                (6000, "제99조에 따른다. 제3조제1항(제9호는 제외한다)을 적용하고, 별표 1의 기준과 제2호의 사항을 본다."),
            ],
        );
        let out = resolve_one(&law, &ctx);
        let by_src = |src: i64| -> Vec<(String, i64, i64, i64, i64)> {
            out.refs
                .iter()
                .filter(|r| r.src_art.v == src)
                .map(|r| {
                    (
                        r.dst_name.clone(),
                        r.dst_art,
                        r.dst_para,
                        r.dst_item,
                        r.dst_mok,
                    )
                })
                .collect()
        };
        let e3000 = by_src(3000);
        for art in [
            286000, 283000, 284000, 285000, 347000, 351000, 349000, 350000, 355000, 356000,
        ] {
            assert!(
                e3000.iter().any(|r| r.0 == "형법" && r.1 == art),
                "형법 제{}조 열거 귀속 실패: {e3000:?}",
                art / 1000
            );
        }
        assert!(
            !e3000.iter().any(|r| r.0 == "시험산업법시행령"),
            "형법 열거가 자법으로 오해소됨: {e3000:?}"
        );
        let e4000 = by_src(4000);
        assert!(
            !e4000.iter().any(|r| [2000, 4000, 5000].contains(&r.3)),
            "별표 내부 호가 자법 호로 오해소됨: {e4000:?}"
        );
        // 제외 괄호 안 호는 실체 인용이 아니므로 전개하지 않는다 (#24
        // 제외 괄호 슬라이스와 병합된 의미). 모법 본 인용만 남고, 제외된
        // 호가 자법 호로 오해소되지도 않는다.
        let e5000 = by_src(5000);
        assert!(
            e5000
                .iter()
                .any(|r| r.0 == "시험산업법" && r.1 == 51000 && r.2 == 1),
            "모법 본 인용 소실: {e5000:?}"
        );
        for item in [4002, 4003, 6000] {
            assert!(
                !e5000.iter().any(|r| r.3 == item),
                "모법 제외 괄호 호 {item}가 전개됨: {e5000:?}"
            );
        }
        let e6000 = by_src(6000);
        assert!(
            e6000
                .iter()
                .any(|r| r.0 == "시험산업법시행령" && r.1 == 99000),
            "자법 없는 조 정탐이 사라짐: {e6000:?}"
        );
        assert!(
            e6000
                .iter()
                .any(|r| r.0 == "시험산업법시행령" && r.1 == 3000 && r.2 == 1),
            "자법 본 인용 소실: {e6000:?}"
        );
        assert!(
            !e6000.iter().any(|r| r.3 == 9000),
            "자법 제외 괄호 호가 전개됨: {e6000:?}"
        );
        assert!(
            e6000
                .iter()
                .any(|r| r.0 == "시험산업법시행령" && r.1 == 6000 && r.3 == 2000),
            "별표 언급 뒤 자법 호가 억제됨: {e6000:?}"
        );

        // 양성 4: `위 규칙`은 앞서 명시한 규칙이지 자기 규칙이 아니다.
        let cost = mk_law(
            "COST",
            "민사소송비용규칙",
            vec![(4000, "「민사소송규칙」 제9조에 따른 기준에 의한다. 다만, 위 규칙 제10조 내지 제13조 및 제16조제1항에 정한 금액")],
        );
        // blk 회귀: 별표 머리 없는 앵커 뒤 명시 상대 지시는 침묵 탈락하지 않는다.
        let headless = mk_law(
            "HEADLESS",
            "시험법",
            vec![
                (
                    6000,
                    "별표 1 제2호의 기준에 따르고, 같은 항 제9호의 사항을 본다.",
                ),
                (
                    7000,
                    "별표 1 제2호의 기준에 따르고, 이 조 제9호의 사항을 본다.",
                ),
                (
                    8000,
                    "제3조제2항에 따르고, 별표 1 제2호의 기준과 같은 항 제9호의 사항을 본다.",
                ),
                (
                    9000,
                    "법 제51조제1항(제4호의2의 경우만 해당한다)에 따른 수수료",
                ),
            ],
        );
        let out = resolve_one(&headless, &ctx);
        let hsrc = |src: i64| -> Vec<(String, i64, i64, i64)> {
            out.refs
                .iter()
                .filter(|r| r.src_art.v == src)
                .map(|r| (r.dst_name.clone(), r.dst_art, r.dst_para, r.dst_item))
                .collect()
        };
        assert!(
            hsrc(6000)
                .iter()
                .any(|r| r.1 == 6000 && r.2 == 1 && r.3 == 9000),
            "같은 항 탈락: {:?}",
            hsrc(6000)
        );
        assert!(
            hsrc(7000)
                .iter()
                .any(|r| r.1 == 7000 && r.2 == 1 && r.3 == 9000),
            "이 조 탈락: {:?}",
            hsrc(7000)
        );
        assert!(
            hsrc(8000)
                .iter()
                .any(|r| r.1 == 3000 && r.2 == 2 && r.3 == 9000),
            "실체 앵커 기준 같은 항 탈락: {:?}",
            hsrc(8000)
        );
        // validNB 핀: 비제외 자격 괄호 안 호는 모법으로 귀속된다.
        assert!(
            hsrc(9000)
                .iter()
                .any(|r| r.1 == 51000 && r.2 == 1 && r.3 == 4002),
            "자격 괄호 호 귀속 실패: {:?}",
            hsrc(9000)
        );
        // validNB 핀: 후보 없는 위 규칙은 자기 규칙으로 되돌리지 않고 억제한다.
        let nocand = mk_law(
            "NOCAND",
            "민사소송비용규칙",
            vec![(4000, "위 규칙 제10조에 따른 금액")],
        );
        let out = resolve_one(&nocand, &ctx);
        assert!(
            out.refs.is_empty(),
            "후보 없는 위 규칙이 전개됨: {:?}",
            out.refs.len()
        );

        let out = resolve_one(&cost, &ctx);
        for art in [10000, 13000, 16000] {
            assert!(
                out.refs
                    .iter()
                    .any(|r| r.dst_name == "민사소송규칙" && r.dst_art == art),
                "위 규칙 제{}조 귀속 실패: {:?}",
                art / 1000,
                out.refs
                    .iter()
                    .map(|r| (r.dst_name.clone(), r.dst_art))
                    .collect::<Vec<_>>()
            );
        }
    }

    /// #223 validNB 후속: strip_balanced_parens 의 긴 자격 괄호(80자 초과)·
    /// 중첩 괄호·전각 괄호·짝 없는 괄호 경계를 고정한다. 열거 간격 판정이
    /// 긴 괄호 때문에 끊기거나, 짝 없는 닫는 괄호가 사라져 열거로
    /// 오인되면 안 된다.
    #[test]
    fn strip_balanced_parens_long_nested_and_unbalanced_bounds() {
        // 80자 초과 자격 괄호도 공백 하나로 접힌다
        let long = format!(", ({}) 및 ", "자격 요건에 관한 긴 설명 ".repeat(10));
        assert!(long.chars().count() > 80);
        assert_eq!(strip_balanced_parens(&long), ",   및 ");
        // 중첩 괄호는 바깥 그룹 전체가 한 공백으로 접힌다
        assert_eq!(strip_balanced_parens(", (바깥 (안쪽) 꼬리) 및 "), ",   및 ");
        // 전각 괄호도 같은 규칙이다
        assert_eq!(strip_balanced_parens(", （자격） 및 "), ",   및 ");
        // 짝 없는 닫는 괄호는 남겨 열거 간격으로 오인하지 않는다
        assert_eq!(strip_balanced_parens(") 및 "), ") 및 ");
        assert_eq!(strip_balanced_parens(", (자격)) 및 "), ",  ) 및 ");
        // 짝 없는 여는 괄호 뒤는 괄호 안으로 보고 접는다(현재 동작 고정)
        assert_eq!(strip_balanced_parens(", (자격 및 "), ",  ");
        // 괄호 없는 간격과 빈 문자열은 그대로다
        assert_eq!(strip_balanced_parens(", 및 "), ", 및 ");
        assert_eq!(strip_balanced_parens(""), "");
    }
}
