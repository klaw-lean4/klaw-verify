//! `klaw-tables` 10개 서브패스 개별 결과 캐시 (`#39`, Slice 1 모듈).
//! 키: SHA-256(`subpass_name`, `subpass_code_hash`, `input_sha`).
//! 무결성 봉투(`KLWTS01\0` + 길이 + 기대 키 바인딩 SHA-256 다이제스트),
//! 고유 임시 파일(`create_new`) + `flush` + `close` + 잠금 `rename` (`INV-07` 등급 B),
//! 그리고 `(dev, ino)` 신원 대조 퇴거로 손상·절단·동시 복구 레이스·공허 통과(`INV-03`)를 차단한다.

use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const SUBPASSES: [&str; 10] = [
    "ktax", "kequiv", "ktrty", "kdeleg", "ksurch", "klimit", "kmirror", "kamend", "kquorum",
    "khours",
];

const ENVELOPE_MAGIC: &[u8; 8] = b"KLWTS01\0";
const ENVELOPE_HEADER_LEN: usize = 8 + 8 + 32;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn is_valid_subpass(subpass: &str) -> bool {
    SUBPASSES.contains(&subpass)
}

pub fn is_valid_sig(sig: &str) -> bool {
    !sig.is_empty() && sig.len() <= 128 && sig.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn subpass_key(subpass: &str, code_hash: &str, input_sha: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-tables-subpass-key-v2\0");
    for part in [subpass, code_hash, input_sha] {
        h.update((part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    let digest = h.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn envelope_digest(subpass: &str, sig: &str, payload: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"klaw-tables-subpass-envelope-v1\0");
    h.update((subpass.len() as u64).to_le_bytes());
    h.update(subpass.as_bytes());
    h.update((sig.len() as u64).to_le_bytes());
    h.update(sig.as_bytes());
    h.update((payload.len() as u64).to_le_bytes());
    h.update(payload);
    h.finalize().into()
}

pub fn subpass_path(cache_dir: &Path, subpass: &str, sig: &str) -> PathBuf {
    cache_dir.join(format!("{subpass}_{sig}.pack"))
}

fn acquire_repair_lock(cache_dir: &Path) -> Option<File> {
    let lock_path = cache_dir.join(".subpass_repair.lock");
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(lock_path)
        .ok()?;
    f.lock().ok()?;
    Some(f)
}

#[cfg(unix)]
fn same_file_identity(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file_identity(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.len() == b.len()
        && a.modified().ok().is_some()
        && a.modified().ok() == b.modified().ok()
        && a.created().ok().is_some()
        && a.created().ok() == b.created().ok()
}

/// 열었던 손상 팩(`opened_md`)과 현재 경로 `path` 의 파일 신원(`dev`/`ino`)을 `.subpass_repair.lock`
/// 배타 잠금 아래에서 재확인해, 동시 실행 프로세스가 이미 유효 팩으로 원자 교체(`rename`)한 경우에는
/// 새 유효 팩을 삭제하지 않는다 (`#66`, `klaw-norm` `#62` 와 동일 규율).
/// 잠금 획득에 실패하면 퇴거를 건너뛰고 미스로만 처리한다(fail-closed).
pub fn evict_corrupt_if_same_file(cache_dir: &Path, path: &Path, opened_md: &fs::Metadata) {
    let Some(_guard) = acquire_repair_lock(cache_dir) else {
        return;
    };
    let Ok(link_md) = fs::symlink_metadata(path) else {
        return;
    };
    let cur_md = if link_md.file_type().is_symlink() {
        match fs::metadata(path) {
            Ok(md) => md,
            Err(_) => return,
        }
    } else {
        link_md
    };
    if same_file_identity(opened_md, &cur_md) {
        let _ = fs::remove_file(path);
    }
}

pub fn load_subpass_with_meta(
    cache_dir: &Path,
    subpass: &str,
    sig: &str,
) -> Option<(Vec<u8>, fs::Metadata)> {
    if !is_valid_subpass(subpass) || !is_valid_sig(sig) {
        return None;
    }
    let p = subpass_path(cache_dir, subpass, sig);
    let mut f = File::open(&p).ok()?;
    let opened_md = match f.metadata() {
        Ok(md) => md,
        Err(e) => {
            eprintln!(
                "klaw-tables: subpass_cache 메타 읽기 실패({}): {e} — 미스로 처리합니다",
                p.display()
            );
            return None;
        }
    };
    let mut buf = Vec::new();
    if let Err(e) = f.read_to_end(&mut buf) {
        eprintln!(
            "klaw-tables: subpass_cache 읽기 실패({}): {e} — 미스로 처리합니다",
            p.display()
        );
        return None;
    }
    drop(f);
    if buf.len() < ENVELOPE_HEADER_LEN || &buf[..8] != ENVELOPE_MAGIC {
        eprintln!(
            "klaw-tables: subpass_cache 무결성 불일치({}): 매직/헤더 손상(len={}) — 재계산합니다",
            p.display(),
            buf.len()
        );
        evict_corrupt_if_same_file(cache_dir, &p, &opened_md);
        return None;
    }
    let stored_len = u64::from_le_bytes([
        buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
    ]);
    let stored_hash = &buf[16..48];
    let payload = &buf[ENVELOPE_HEADER_LEN..];
    if stored_len != payload.len() as u64 {
        eprintln!(
            "klaw-tables: subpass_cache 무결성 불일치({}): 길이 불일치 — 재계산합니다",
            p.display()
        );
        evict_corrupt_if_same_file(cache_dir, &p, &opened_md);
        return None;
    }
    let expected_hash = envelope_digest(subpass, sig, payload);
    if stored_hash != expected_hash {
        eprintln!(
            "klaw-tables: subpass_cache 체크섬 불일치({}) — 손상 캐시를 폐기하고 재계산합니다",
            p.display()
        );
        evict_corrupt_if_same_file(cache_dir, &p, &opened_md);
        return None;
    }
    Some((payload.to_vec(), opened_md))
}

pub fn load_subpass(cache_dir: &Path, subpass: &str, sig: &str) -> Option<Vec<u8>> {
    load_subpass_with_meta(cache_dir, subpass, sig).map(|(b, _)| b)
}

/// `KLWTS01\0` 해시 봉투 캐시 팩을 원자적으로 기록한다 (`INV-07` 등급 B: 파일당 `sync_all` 생략, `.subpass_repair.lock` 잠금 발행).
pub fn store_subpass(
    cache_dir: &Path,
    subpass: &str,
    sig: &str,
    payload: &[u8],
) -> Result<(), String> {
    if !is_valid_subpass(subpass) {
        return Err(format!("unknown subpass name: {subpass:?}"));
    }
    if !is_valid_sig(sig) {
        return Err(format!("invalid subpass cache signature: {sig:?}"));
    }
    fs::create_dir_all(cache_dir).map_err(|e| format!("mkdir {}: {e}", cache_dir.display()))?;
    let dst = subpass_path(cache_dir, subpass, sig);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = cache_dir.join(format!(".{subpass}_{sig}.{}.{seq}.tmp", std::process::id()));
    let digest = envelope_digest(subpass, sig, payload);
    let res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("create {}: {e}", tmp.display()))?;
        f.write_all(ENVELOPE_MAGIC).map_err(|e| e.to_string())?;
        f.write_all(&(payload.len() as u64).to_le_bytes())
            .map_err(|e| e.to_string())?;
        f.write_all(&digest).map_err(|e| e.to_string())?;
        f.write_all(payload).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    {
        let Some(_guard) = acquire_repair_lock(cache_dir) else {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "repair lock unavailable; skip publishing {}",
                dst.display()
            ));
        };
        if let Err(e) = fs::rename(&tmp, &dst) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("rename {}: {e}", dst.display()));
        }
    }
    Ok(())
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubpassStats {
    pub hits: usize,
    pub misses: usize,
}

#[cfg(test)]
pub type SubpassRows = Vec<(String, Vec<u8>)>;
pub type SubpassMetaRows = Vec<(String, Vec<u8>, Option<fs::Metadata>)>;

pub fn run_subpasses_cached_with_meta<F>(
    cache_dir: &Path,
    keys: &[(&str, String)],
    mut compute: F,
) -> Result<(SubpassMetaRows, SubpassStats), String>
where
    F: FnMut(&str) -> Result<Vec<u8>, String>,
{
    if keys.len() != SUBPASSES.len() {
        return Err(format!(
            "subpass_cache: expected exactly {} subpasses, got {}",
            SUBPASSES.len(),
            keys.len()
        ));
    }
    let mut seen: HashSet<&str> = HashSet::with_capacity(SUBPASSES.len());
    for (name, sig) in keys {
        if !is_valid_subpass(name) {
            return Err(format!("subpass_cache: unknown subpass {name:?}"));
        }
        if !seen.insert(*name) {
            return Err(format!("subpass_cache: duplicate subpass {name:?}"));
        }
        if !is_valid_sig(sig) {
            return Err(format!(
                "subpass_cache: invalid hex signature for {name}: {sig:?}"
            ));
        }
    }
    let mut out = Vec::with_capacity(keys.len());
    let mut stats = SubpassStats::default();
    for (name, sig) in keys {
        if let Some((hit, md)) = load_subpass_with_meta(cache_dir, name, sig) {
            stats.hits += 1;
            out.push(((*name).to_string(), hit, Some(md)));
        } else {
            stats.misses += 1;
            let bytes = compute(name)?;
            store_subpass(cache_dir, name, sig, &bytes)?;
            out.push(((*name).to_string(), bytes, None));
        }
    }
    Ok((out, stats))
}

#[cfg(test)]
pub fn run_subpasses_cached<F>(
    cache_dir: &Path,
    keys: &[(&str, String)],
    compute: F,
) -> Result<(SubpassRows, SubpassStats), String>
where
    F: FnMut(&str) -> Result<Vec<u8>, String>,
{
    let (rows, stats) = run_subpasses_cached_with_meta(cache_dir, keys, compute)?;
    let plain = rows.into_iter().map(|(n, b, _)| (n, b)).collect();
    Ok((plain, stats))
}

const PACK_MAGIC: &[u8; 8] = b"KLWTPK1\0";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubpassPack {
    pub summary_json: String,
    pub extra_jsons: Vec<String>,
    pub mods: Vec<String>,
    pub warnings: Vec<String>,
    pub files: Vec<(String, Vec<u8>)>,
}

fn put_u32(out: &mut Vec<u8>, n: usize) -> Result<(), String> {
    let v = u32::try_from(n).map_err(|_| format!("subpass pack count overflow: {n}"))?;
    out.extend_from_slice(&v.to_le_bytes());
    Ok(())
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) -> Result<(), String> {
    let v = u64::try_from(b.len()).map_err(|_| "subpass pack len overflow".to_string())?;
    out.extend_from_slice(&v.to_le_bytes());
    out.extend_from_slice(b);
    Ok(())
}

fn take_u32(buf: &[u8], cur: &mut usize) -> Result<usize, String> {
    if *cur + 4 > buf.len() {
        return Err("truncated u32 in subpass pack".into());
    }
    let v = u32::from_le_bytes([buf[*cur], buf[*cur + 1], buf[*cur + 2], buf[*cur + 3]]) as usize;
    *cur += 4;
    Ok(v)
}

fn take_bytes<'a>(buf: &'a [u8], cur: &mut usize) -> Result<&'a [u8], String> {
    if *cur + 8 > buf.len() {
        return Err("truncated len in subpass pack".into());
    }
    let n_u64 = u64::from_le_bytes([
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
    let n = usize::try_from(n_u64).map_err(|_| "subpass pack slice len overflow".to_string())?;
    if *cur + n > buf.len() {
        return Err("truncated slice in subpass pack".into());
    }
    let s = &buf[*cur..*cur + n];
    *cur += n;
    Ok(s)
}

fn take_str(buf: &[u8], cur: &mut usize) -> Result<String, String> {
    let b = take_bytes(buf, cur)?;
    std::str::from_utf8(b)
        .map(String::from)
        .map_err(|e| format!("invalid utf-8 in subpass pack: {e}"))
}

fn validate_rel_path(rel: &str) -> Result<(), String> {
    if rel.is_empty()
        || rel.starts_with('/')
        || rel.starts_with('\\')
        || rel.contains('\\')
        || rel.contains('\0')
    {
        return Err(format!("invalid relative path in subpass pack: {rel:?}"));
    }
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("unsafe path segment in subpass pack: {rel:?}"));
        }
    }
    Ok(())
}

fn validate_json_text(label: &str, s: &str) -> Result<(), String> {
    if s.trim().is_empty() {
        return Err(format!("empty {label} in subpass pack"));
    }
    serde_json::from_str::<serde::de::IgnoredAny>(s)
        .map(|_| ())
        .map_err(|e| format!("invalid JSON in {label} of subpass pack: {e}"))
}

impl SubpassPack {
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        validate_json_text("summary_json", &self.summary_json)?;
        let mut out = Vec::with_capacity(256);
        out.extend_from_slice(PACK_MAGIC);
        put_bytes(&mut out, self.summary_json.as_bytes())?;
        put_u32(&mut out, self.extra_jsons.len())?;
        for s in &self.extra_jsons {
            validate_json_text("extra_json", s)?;
            put_bytes(&mut out, s.as_bytes())?;
        }
        put_u32(&mut out, self.mods.len())?;
        for m in &self.mods {
            put_bytes(&mut out, m.as_bytes())?;
        }
        put_u32(&mut out, self.warnings.len())?;
        for w in &self.warnings {
            put_bytes(&mut out, w.as_bytes())?;
        }
        put_u32(&mut out, self.files.len())?;
        let mut seen_rels: HashSet<&str> = HashSet::with_capacity(self.files.len());
        for (rel, bytes) in &self.files {
            validate_rel_path(rel)?;
            if !seen_rels.insert(rel.as_str()) {
                return Err(format!("duplicate relative path in subpass pack: {rel:?}"));
            }
            put_bytes(&mut out, rel.as_bytes())?;
            put_bytes(&mut out, bytes)?;
        }
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, String> {
        if buf.is_empty() {
            return Err("empty subpass pack".into());
        }
        if buf.len() < 8 || &buf[..8] != PACK_MAGIC {
            return Err("subpass pack magic mismatch".into());
        }
        let mut cur = 8usize;
        let summary_json = take_str(buf, &mut cur)?;
        validate_json_text("summary_json", &summary_json)?;
        let n_extra = take_u32(buf, &mut cur)?;
        let mut extra_jsons = Vec::with_capacity(n_extra.min(64));
        for _ in 0..n_extra {
            let ej = take_str(buf, &mut cur)?;
            validate_json_text("extra_json", &ej)?;
            extra_jsons.push(ej);
        }
        let n_mods = take_u32(buf, &mut cur)?;
        let mut mods = Vec::with_capacity(n_mods.min(1024));
        for _ in 0..n_mods {
            mods.push(take_str(buf, &mut cur)?);
        }
        let n_warns = take_u32(buf, &mut cur)?;
        let mut warnings = Vec::with_capacity(n_warns.min(128));
        for _ in 0..n_warns {
            warnings.push(take_str(buf, &mut cur)?);
        }
        let n_files = take_u32(buf, &mut cur)?;
        let mut files = Vec::with_capacity(n_files.min(1024));
        let mut seen_rels: HashSet<String> = HashSet::with_capacity(n_files.min(1024));
        for _ in 0..n_files {
            let rel = take_str(buf, &mut cur)?;
            validate_rel_path(&rel)?;
            if !seen_rels.insert(rel.clone()) {
                return Err(format!("duplicate relative path in subpass pack: {rel:?}"));
            }
            let b = take_bytes(buf, &mut cur)?.to_vec();
            files.push((rel, b));
        }
        if cur != buf.len() {
            return Err("trailing bytes in subpass pack".into());
        }
        Ok(Self {
            summary_json,
            extra_jsons,
            mods,
            warnings,
            files,
        })
    }
}

fn harvest_walk(
    root: &Path,
    cur: &Path,
    ancestors: &mut HashSet<PathBuf>,
    paths: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let canon =
        fs::canonicalize(cur).map_err(|e| format!("canonicalize {}: {e}", cur.display()))?;
    if !ancestors.insert(canon.clone()) {
        return Err(format!(
            "symlink directory cycle in stage dir: {}",
            cur.display()
        ));
    }
    let res = (|| -> Result<(), String> {
        let rd = fs::read_dir(cur).map_err(|e| format!("read_dir {}: {e}", cur.display()))?;
        for ent in rd {
            let ent = ent.map_err(|e| format!("read_dir entry {}: {e}", cur.display()))?;
            let p = ent.path();
            // fs::metadata 로 심볼릭 링크 대상까지 일관되게 추적하며 깨진 링크는 오류로 거른다 (#51 N3).
            let md = fs::metadata(&p).map_err(|e| format!("metadata {}: {e}", p.display()))?;
            if md.is_dir() {
                harvest_walk(root, &p, ancestors, paths)?;
            } else if md.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .map_err(|e| e.to_string())?
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                validate_rel_path(&rel)?;
                paths.push((rel, p));
            }
        }
        Ok(())
    })();
    ancestors.remove(&canon);
    res
}

pub fn harvest_stage_files(dir: &Path) -> Result<Vec<(String, Vec<u8>)>, String> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut paths = Vec::new();
    let mut ancestors = HashSet::new();
    harvest_walk(dir, dir, &mut ancestors, &mut paths)?;
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::with_capacity(paths.len());
    for (rel, p) in paths {
        let bytes = fs::read(&p).map_err(|e| format!("read {}: {e}", p.display()))?;
        out.push((rel, bytes));
    }
    Ok(out)
}

pub fn materialize_stage_files(
    stage_dir: &Path,
    files: &[(String, Vec<u8>)],
) -> Result<(), String> {
    let mut seen_rels: HashSet<&str> = HashSet::with_capacity(files.len());
    for (rel, _) in files {
        validate_rel_path(rel)?;
        if !seen_rels.insert(rel.as_str()) {
            return Err(format!(
                "duplicate relative path in materialize_stage_files: {rel:?}"
            ));
        }
    }
    for (rel, bytes) in files {
        let dst = stage_dir.join(rel);
        let parent = dst
            .parent()
            .ok_or_else(|| format!("missing parent for {}", dst.display()))?;
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let fname = dst
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "out".into());
        let tmp = parent.join(format!(".{fname}.{}.{seq}.tmp", std::process::id()));
        let write_res = (|| -> Result<(), String> {
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .map_err(|e| format!("create {}: {e}", tmp.display()))?;
            f.write_all(bytes).map_err(|e| e.to_string())?;
            f.flush().map_err(|e| e.to_string())?;
            // stage_dir 은 Stage::commit 이 최종 --out 산출물로 rename 하는 등급 A 스테이징이므로 sync_all 을 유지한다 (INV-07).
            f.sync_all()
                .map_err(|e| format!("sync {}: {e}", tmp.display()))?;
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = fs::rename(&tmp, &dst) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("rename {}: {e}", dst.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inv10_tables_subpass_cache_invalidates_only_changed_pass() {
        let dir = std::env::temp_dir().join(format!("klaw_tbl_scache_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let make_keys = |kquorum_ver: &str| -> Vec<(&'static str, String)> {
            SUBPASSES
                .iter()
                .map(|&name| {
                    let ch = if name == "kquorum" { kquorum_ver } else { "v1" };
                    (name, subpass_key(name, ch, "in_sha_1"))
                })
                .collect()
        };

        let k1 = make_keys("v1");
        let (r1, s1) =
            run_subpasses_cached(&dir, &k1, |n| Ok(format!("{n}:v1").into_bytes())).unwrap();
        assert_eq!(
            s1,
            SubpassStats {
                hits: 0,
                misses: 10
            }
        );
        assert_eq!(r1.len(), 10);

        // kquorum 코드 해시만 변경: 나머지 9개 서브패스는 캐시 히트, kquorum 만 재계산
        let k2 = make_keys("v2");
        let (r2, s2) = run_subpasses_cached(&dir, &k2, |n| {
            assert_eq!(n, "kquorum", "kquorum 외 서브패스 재계산 금지");
            Ok(b"kquorum:v2".to_vec())
        })
        .unwrap();
        assert_eq!(s2, SubpassStats { hits: 9, misses: 1 });
        assert_eq!(
            r2.iter().find(|(n, _)| n == "kquorum").unwrap().1,
            b"kquorum:v2"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage0_repro_tables_subpasses_list_and_corrupt_cache_rejection() {
        // 반례 1: SUBPASSES 목록은 존재하지 않는 kcap 이 아니라 실제 모듈 ktrty 를 포함해야 함
        assert!(
            SUBPASSES.contains(&"ktrty"),
            "SUBPASSES must include actual module `ktrty`"
        );
        assert!(
            !SUBPASSES.contains(&"kcap"),
            "SUBPASSES must not include non-existent `kcap` (owned by klaw-num)"
        );

        let dir = std::env::temp_dir().join(format!("klaw_tbl_stage0_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        // 반례 2 (INV-03): 빈 키 목록 공허 통과 금지
        assert!(
            run_subpasses_cached(&dir, &[], |_| Ok(Vec::new())).is_err(),
            "empty subpass list must not vacuously succeed"
        );

        // 반례 3: 무결성 봉투 없는 손상/0바이트 파일 무조건 히트 금지
        let keys: Vec<(&'static str, String)> = SUBPASSES
            .iter()
            .map(|&n| (n, subpass_key(n, "v1", "in1")))
            .collect();
        fs::create_dir_all(&dir).unwrap();
        fs::write(subpass_path(&dir, keys[0].0, &keys[0].1), b"").unwrap();
        let (rows, st) =
            run_subpasses_cached(&dir, &keys, |n| Ok(format!("REAL:{n}").into_bytes())).unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(st.hits, 0, "0-byte unsealed cache file must miss");
        assert_eq!(rows[0].1, format!("REAL:{}", keys[0].0).into_bytes());
    }

    #[test]
    fn inv10_subpasses_declaration_matches_main_rs_and_handles_mutations() {
        let main_src = include_str!("main.rs");
        let mut declared: Vec<&str> = main_src
            .lines()
            .filter_map(|line| {
                let t = line.trim();
                let name = t.strip_prefix("mod ")?.strip_suffix(";")?;
                if name.starts_with("k") {
                    Some(name)
                } else {
                    None
                }
            })
            .collect();
        declared.sort_unstable();
        let mut listed: Vec<&str> = SUBPASSES.to_vec();
        listed.sort_unstable();
        assert_eq!(
            listed, declared,
            "SUBPASSES must match `mod k*;` declarations in crates/klaw-tables/src/main.rs 1:1"
        );

        let k_base = subpass_key("ktax", "code1", "in1");
        assert_eq!(k_base.len(), 64);
        assert_ne!(k_base, subpass_key("kequiv", "code1", "in1"));
        assert_ne!(k_base, subpass_key("ktax", "code2", "in1"));
        assert_ne!(k_base, subpass_key("ktax", "code1", "in2"));
        assert_ne!(
            subpass_key("ktax", "ab", "c"),
            subpass_key("ktax", "a", "bc"),
        );

        let dir = std::env::temp_dir().join(format!(
            "klaw_tbl_inv10_mut_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let valid_keys: Vec<(&'static str, String)> = SUBPASSES
            .iter()
            .map(|&n| (n, subpass_key(n, "c1", "in1")))
            .collect();
        assert!(run_subpasses_cached(&dir, &valid_keys[..9], |_| Ok(Vec::new())).is_err());
        let mut dup_keys = valid_keys.clone();
        dup_keys[1].0 = dup_keys[0].0;
        assert!(run_subpasses_cached(&dir, &dup_keys, |_| Ok(Vec::new())).is_err());
        let mut unknown_keys = valid_keys.clone();
        unknown_keys[0].0 = "kcap";
        assert!(run_subpasses_cached(&dir, &unknown_keys, |_| Ok(Vec::new())).is_err());
        let mut bad_sig_keys = valid_keys.clone();
        bad_sig_keys[0].1 = "../escape".into();
        assert!(run_subpasses_cached(&dir, &bad_sig_keys, |_| Ok(Vec::new())).is_err());

        let cold_dir = dir.join("cold");
        let inc_dir = dir.join("inc");
        let (cold_rows, st_cold) = run_subpasses_cached(&cold_dir, &valid_keys, |n| {
            if n == "ktrty" {
                Ok(Vec::new())
            } else {
                Ok(format!("payload:{n}\n").into_bytes())
            }
        })
        .unwrap();
        assert_eq!(
            st_cold,
            SubpassStats {
                hits: 0,
                misses: 10
            }
        );

        let (_, _) = run_subpasses_cached(&inc_dir, &valid_keys, |n| {
            if n == "ktrty" {
                Ok(Vec::new())
            } else {
                Ok(format!("payload:{n}\n").into_bytes())
            }
        })
        .unwrap();

        let (_, st_warm) = run_subpasses_cached(&inc_dir, &valid_keys, |_| {
            panic!("all 10 subpasses including empty ktrty payload must hit cache")
        })
        .unwrap();
        assert_eq!(
            st_warm,
            SubpassStats {
                hits: 10,
                misses: 0
            }
        );

        let p_tax = subpass_path(&inc_dir, valid_keys[0].0, &valid_keys[0].1);
        let mut b_tax = fs::read(&p_tax).unwrap();
        *b_tax.last_mut().unwrap() ^= 0xff;
        fs::write(&p_tax, &b_tax).unwrap();

        let p_deleg = subpass_path(&inc_dir, valid_keys[3].0, &valid_keys[3].1);
        fs::write(&p_deleg, b"KLWTS01\0short").unwrap();

        let (healed_rows, st_healed) = run_subpasses_cached(&inc_dir, &valid_keys, |n| {
            if n == "ktrty" {
                Ok(Vec::new())
            } else {
                Ok(format!("payload:{n}\n").into_bytes())
            }
        })
        .unwrap();
        assert_eq!(st_healed, SubpassStats { hits: 8, misses: 2 });
        assert_eq!(healed_rows, cold_rows);

        let err_keys: Vec<(&'static str, String)> = SUBPASSES
            .iter()
            .map(|&n| (n, subpass_key(n, "c_err", "in_err")))
            .collect();
        assert!(run_subpasses_cached(&inc_dir, &err_keys, |_| Err("subpass fail".into())).is_err());
        assert!(!subpass_path(&inc_dir, err_keys[0].0, &err_keys[0].1).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv03_empty_pack_invalid_json_duplicate_rel_and_symlink_harvest() {
        // 빈 버퍼 디코드 공허 통과 차단 (#51 N1 / INV-03)
        assert!(SubpassPack::decode(&[]).is_err());

        let empty_sum = SubpassPack {
            summary_json: String::new(),
            ..Default::default()
        };
        assert!(empty_sum.encode().is_err());

        let bad_json = SubpassPack {
            summary_json: "{broken".into(),
            ..Default::default()
        };
        assert!(bad_json.encode().is_err());

        let dup_files = SubpassPack {
            summary_json: "{\"ok\":1}".into(),
            extra_jsons: Vec::new(),
            mods: Vec::new(),
            warnings: Vec::new(),
            files: vec![
                ("a.jsonl".into(), b"1\n".to_vec()),
                ("a.jsonl".into(), b"2\n".to_vec()),
            ],
        };
        assert!(dup_files.encode().is_err());

        let dir = std::env::temp_dir().join(format!(
            "klaw_tbl_pack_strict_{}_{}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(materialize_stage_files(&dir, &dup_files.files).is_err());

        let ok_pack = SubpassPack {
            summary_json: "{\"rows\":2}".into(),
            extra_jsons: vec!["[]".into()],
            mods: vec!["KLawC.Tables.T0".into()],
            warnings: Vec::new(),
            files: vec![("sub/out.jsonl".into(), b"{\"r\":1}\n".to_vec())],
        };
        let enc = ok_pack.encode().unwrap();
        let dec = SubpassPack::decode(&enc).unwrap();
        assert_eq!(dec, ok_pack);

        let stage_in = dir.join("stage_in");
        fs::create_dir_all(&stage_in).unwrap();
        materialize_stage_files(&stage_in, &dec.files).unwrap();
        #[cfg(unix)]
        {
            let ext_target = dir.join("external_sym.txt");
            fs::write(&ext_target, b"from-symlink\n").unwrap();
            std::os::unix::fs::symlink(&ext_target, stage_in.join("linked.txt")).unwrap();
        }
        let harvested = harvest_stage_files(&stage_in).unwrap();
        assert!(harvested
            .iter()
            .any(|(r, b)| r == "sub/out.jsonl" && b == b"{\"r\":1}\n"));
        #[cfg(unix)]
        assert!(harvested
            .iter()
            .any(|(r, b)| r == "linked.txt" && b == b"from-symlink\n"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_corrupt_repair_does_not_delete_newly_published_valid_pack() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_tbl_scache_race_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sig = subpass_key("ktax", "code_race", "in_race");
        let p = subpass_path(&dir, "ktax", &sig);

        // 1) A가 열었을 때는 내측 KLWTPK1 패킷이 깨진 구 inode였고, 디코딩 실패 직전 B가 유효 팩을 원자 발행한 경우:
        //    A의 신원 대조 퇴거는 B가 발행한 새 유효 팩 inode를 지우면 안 된다.
        store_subpass(&dir, "ktax", &sig, b"BAD_INNER_SUBPASS_PACK").unwrap();
        let (raw_a, opened_corrupt_md) =
            load_subpass_with_meta(&dir, "ktax", &sig).expect("outer envelope valid");
        assert!(SubpassPack::decode(&raw_a).is_err());

        let valid_pack = SubpassPack {
            summary_json: "{\"rows\":7}".into(),
            extra_jsons: vec!["[]".into()],
            mods: Vec::new(),
            warnings: Vec::new(),
            files: vec![("brackets.jsonl".into(), b"{\"ok\":1}\n".to_vec())],
        };
        let valid_enc = valid_pack.encode().unwrap();
        store_subpass(&dir, "ktax", &sig, &valid_enc).unwrap();

        evict_corrupt_if_same_file(&dir, &p, &opened_corrupt_md);
        assert!(
            p.exists(),
            "stale reader A must NOT delete writer B's newly renamed valid subpass pack"
        );
        let reloaded = load_subpass(&dir, "ktax", &sig).expect("B's valid pack must hit");
        assert_eq!(SubpassPack::decode(&reloaded).unwrap(), valid_pack);

        // 2) 대조(양성): 교체 없이 동일한 손상 inode가 남아 있을 때는 정상 퇴거되어야 한다.
        fs::write(&p, b"KLWTS01\0SHORT").unwrap();
        assert!(load_subpass(&dir, "ktax", &sig).is_none());
        assert!(
            !p.exists(),
            "unreplaced corrupt subpass pack must be evicted"
        );

        // 3) 외측 체크섬 불일치 경합: 열었던 손상 메타데이터와 현재 교체된 유효 파일 메타데이터가 다르면 보존
        let mut corrupt_outer = vec![0u8; ENVELOPE_HEADER_LEN + 32];
        corrupt_outer[..8].copy_from_slice(ENVELOPE_MAGIC);
        corrupt_outer[8..16].copy_from_slice(&32u64.to_le_bytes());
        corrupt_outer[16..48].copy_from_slice(&[0xeeu8; 32]);
        fs::write(&p, &corrupt_outer).unwrap();
        let stale_outer_md = fs::symlink_metadata(&p).unwrap();
        store_subpass(&dir, "ktax", &sig, &valid_enc).unwrap();
        evict_corrupt_if_same_file(&dir, &p, &stale_outer_md);
        assert_eq!(
            load_subpass(&dir, "ktax", &sig).as_deref(),
            Some(valid_enc.as_slice()),
            "evict_corrupt_if_same_file must preserve atomically replaced valid pack"
        );

        // 4) 잠금 획득 실패 시 fail-closed: 잠금 경로를 디렉터리로 막으면 무잠금 퇴거/발행 금지 + .tmp 잔재 0건
        let lock_path = dir.join(".subpass_repair.lock");
        let _ = fs::remove_file(&lock_path);
        fs::create_dir(&lock_path).unwrap();
        let cur_valid_md = fs::metadata(&p).unwrap();
        evict_corrupt_if_same_file(&dir, &p, &cur_valid_md);
        assert!(p.exists(), "eviction without repair lock must be skipped");
        assert!(
            store_subpass(&dir, "ktax", &sig, b"MUST_NOT_PUBLISH").is_err(),
            "publish without repair lock must fail closed"
        );
        assert_eq!(
            load_subpass(&dir, "ktax", &sig).as_deref(),
            Some(valid_enc.as_slice())
        );
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "failed-closed publish must remove tmp file"
        );
        fs::remove_dir(&lock_path).unwrap();

        // 5) 심링크(unix): 손상 대상을 가리키는 링크만 제거하고 원본 파일 보존, 유효 대상으로 바뀐 링크 보존
        #[cfg(unix)]
        {
            let corrupt_target = dir.join("corrupt_target.bin");
            fs::write(&corrupt_target, b"KLWTS01\0SHORT").unwrap();
            let _ = fs::remove_file(&p);
            std::os::unix::fs::symlink(&corrupt_target, &p).unwrap();
            assert!(load_subpass(&dir, "ktax", &sig).is_none());
            assert!(fs::symlink_metadata(&p).is_err());
            assert!(corrupt_target.exists());

            let valid_target = dir.join("valid_target.bin");
            store_subpass(&dir, "ktax", &sig, &valid_enc).unwrap();
            fs::rename(&p, &valid_target).unwrap();
            std::os::unix::fs::symlink(&valid_target, &p).unwrap();
            let stale_md = fs::metadata(&corrupt_target).unwrap();
            evict_corrupt_if_same_file(&dir, &p, &stale_md);
            assert_eq!(
                load_subpass(&dir, "ktax", &sig).as_deref(),
                Some(valid_enc.as_slice())
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv07_tier_b_four_corruption_classes_miss_evict_and_zero_diff() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_tbl_tier_b_inv07_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);

        let keys: Vec<(&'static str, String)> = SUBPASSES
            .iter()
            .map(|&n| (n, subpass_key(n, "code_v1", "input_v1")))
            .collect();
        // 다중 4KiB 페이지(>12KiB) KLWTPK1 SubpassPack 생성
        let make_pack_bytes = |name: &str| -> Vec<u8> {
            let mut body = Vec::with_capacity(14 * 1024);
            for i in 0..700 {
                body.extend_from_slice(format!("{{\"sub\":\"{name}\",\"row\":{i}}}\n").as_bytes());
            }
            SubpassPack {
                summary_json: format!("{{\"subpass\":\"{name}\",\"count\":700}}"),
                extra_jsons: vec!["[]".into()],
                mods: vec![format!("KLawC.Tables.{name}")],
                warnings: Vec::new(),
                files: vec![(format!("{name}.jsonl"), body)],
            }
            .encode()
            .unwrap()
        };

        let cold_dir = dir.join("cold");
        let (cold_rows, st_cold) =
            run_subpasses_cached(&cold_dir, &keys, |n| Ok(make_pack_bytes(n))).unwrap();
        assert_eq!(
            st_cold,
            SubpassStats {
                hits: 0,
                misses: 10
            }
        );

        let cdir = dir.join("tier_b");
        let (seed_rows, _) =
            run_subpasses_cached(&cdir, &keys, |n| Ok(make_pack_bytes(n))).unwrap();
        assert_eq!(seed_rows, cold_rows);

        // (a) 0B 빈 파일 (keys[0] = ktax)
        fs::write(subpass_path(&cdir, keys[0].0, &keys[0].1), b"").unwrap();

        // (b-1) 헤더 중간 절단 (keys[1] = kequiv) 및 (b-2) 페이로드 중간 절단 (keys[2] = ktrty)
        let p1 = subpass_path(&cdir, keys[1].0, &keys[1].1);
        fs::write(&p1, &fs::read(&p1).unwrap()[..15]).unwrap();
        let p2 = subpass_path(&cdir, keys[2].0, &keys[2].1);
        fs::write(&p2, &fs::read(&p2).unwrap()[..ENVELOPE_HEADER_LEN + 4096]).unwrap();

        // (c) 파일 길이·외측 헤더·내측 KLWTPK1 헤더/푸터는 유지된 채 내부 4KiB 페이지가 0x00 인 비순차 플러시 손상 (keys[3] = kdeleg)
        let p3 = subpass_path(&cdir, keys[3].0, &keys[3].1);
        let mut raw3 = fs::read(&p3).unwrap();
        assert!(raw3.len() > ENVELOPE_HEADER_LEN + 8192 + 512);
        for byte in &mut raw3[ENVELOPE_HEADER_LEN + 4096..ENVELOPE_HEADER_LEN + 8192] {
            *byte = 0;
        }
        fs::write(&p3, &raw3).unwrap();

        // (d-1) 다른 입력 서명(sig)으로 생성된 유효 봉투 복사 치환 (keys[4] = ksurch)
        let other_sig = subpass_key("ksurch", "code_v1", "other_input");
        store_subpass(&cdir, "ksurch", &other_sig, &make_pack_bytes("ksurch")).unwrap();
        let other_p = subpass_path(&cdir, "ksurch", &other_sig);
        fs::copy(&other_p, subpass_path(&cdir, keys[4].0, &keys[4].1)).unwrap();
        fs::remove_file(&other_p).unwrap();

        // (d-2) 다른 서브패스(klimit = keys[5])의 유효 봉투를 kmirror(keys[6]) 경로로 복사 치환
        fs::copy(
            subpass_path(&cdir, keys[5].0, &keys[5].1),
            subpass_path(&cdir, keys[6].0, &keys[6].1),
        )
        .unwrap();

        for &idx in &[0usize, 1, 2, 3, 4, 6] {
            assert!(
                load_subpass(&cdir, keys[idx].0, &keys[idx].1).is_none(),
                "corrupted subpass {} must miss safely",
                keys[idx].0
            );
            assert!(
                !subpass_path(&cdir, keys[idx].0, &keys[idx].1).exists(),
                "corrupted subpass {} must be evicted",
                keys[idx].0
            );
        }

        let (healed_rows, st_heal) =
            run_subpasses_cached(&cdir, &keys, |n| Ok(make_pack_bytes(n))).unwrap();
        assert_eq!(st_heal, SubpassStats { hits: 4, misses: 6 });
        assert_eq!(
            healed_rows, cold_rows,
            "Tier B self-heal must be 0-Diff vs cold"
        );
        for (_, raw) in &healed_rows {
            assert!(SubpassPack::decode(raw).is_ok());
        }

        let (_, st_post) = run_subpasses_cached(&cdir, &keys, |_| {
            panic!("all 10 subpasses must hit after Tier B self-heal")
        })
        .unwrap();
        assert_eq!(
            st_post,
            SubpassStats {
                hits: 10,
                misses: 0
            }
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
