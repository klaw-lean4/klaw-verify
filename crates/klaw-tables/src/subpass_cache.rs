//! `klaw-tables` 10개 서브패스 개별 결과 캐시 (`#39`, Slice 1 모듈).
//! 키: SHA-256(`subpass_name`, `subpass_code_hash`, `input_sha`).
//! 무결성 봉투(`KLWTS01\0` + 길이 + SHA-256 다이제스트)와
//! 고유 임시 파일 + `sync_all` + `rename` (`INV-07`)으로 손상·절단·공허 통과(`INV-03`)를 차단한다.

#![allow(dead_code)]

use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const SUBPASSES: [&str; 10] = [
    "ktax", "kequiv", "ktrty", "kdeleg", "ksurch",
    "klimit", "kmirror", "kamend", "kquorum", "khours",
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

pub fn load_subpass(cache_dir: &Path, subpass: &str, sig: &str) -> Option<Vec<u8>> {
    if !is_valid_subpass(subpass) || !is_valid_sig(sig) {
        return None;
    }
    let p = subpass_path(cache_dir, subpass, sig);
    let mut f = File::open(&p).ok()?;
    let mut buf = Vec::new();
    if let Err(e) = f.read_to_end(&mut buf) {
        eprintln!("klaw-tables: subpass_cache 읽기 실패({}): {e} — 미스로 처리합니다", p.display());
        return None;
    }
    if buf.len() < ENVELOPE_HEADER_LEN || &buf[..8] != ENVELOPE_MAGIC {
        eprintln!(
            "klaw-tables: subpass_cache 무결성 불일치({}): 매직/헤더 손상(len={}) — 재계산합니다",
            p.display(),
            buf.len()
        );
        let _ = fs::remove_file(&p);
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
        let _ = fs::remove_file(&p);
        return None;
    }
    let expected_hash = envelope_digest(subpass, sig, payload);
    if stored_hash != expected_hash {
        eprintln!(
            "klaw-tables: subpass_cache 체크섬 불일치({}) — 손상 캐시를 폐기하고 재계산합니다",
            p.display()
        );
        let _ = fs::remove_file(&p);
        return None;
    }
    Some(payload.to_vec())
}

pub fn store_subpass(cache_dir: &Path, subpass: &str, sig: &str, payload: &[u8]) -> Result<(), String> {
    if !is_valid_subpass(subpass) {
        return Err(format!("unknown subpass name: {subpass:?}"));
    }
    if !is_valid_sig(sig) {
        return Err(format!("invalid subpass cache signature: {sig:?}"));
    }
    fs::create_dir_all(cache_dir).map_err(|e| format!("mkdir {}: {e}", cache_dir.display()))?;
    let dst = subpass_path(cache_dir, subpass, sig);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = cache_dir.join(format!(
        ".{subpass}_{sig}.{}.{seq}.tmp",
        std::process::id()
    ));
    let digest = envelope_digest(subpass, sig, payload);
    let res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("create {}: {e}", tmp.display()))?;
        f.write_all(ENVELOPE_MAGIC).map_err(|e| e.to_string())?;
        f.write_all(&(payload.len() as u64).to_le_bytes()).map_err(|e| e.to_string())?;
        f.write_all(&digest).map_err(|e| e.to_string())?;
        f.write_all(payload).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| format!("sync {}: {e}", tmp.display()))?;
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, &dst) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("rename {}: {e}", dst.display()));
    }
    Ok(())
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubpassStats {
    pub hits: usize,
    pub misses: usize,
}

pub fn run_subpasses_cached<F>(
    cache_dir: &Path,
    keys: &[(&str, String)],
    mut compute: F,
) -> Result<(Vec<(String, Vec<u8>)>, SubpassStats), String>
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
            return Err(format!("subpass_cache: invalid hex signature for {name}: {sig:?}"));
        }
    }
    let mut out = Vec::with_capacity(keys.len());
    let mut stats = SubpassStats::default();
    for (name, sig) in keys {
        if let Some(hit) = load_subpass(cache_dir, name, sig) {
            stats.hits += 1;
            out.push(((*name).to_string(), hit));
        } else {
            stats.misses += 1;
            let bytes = compute(name)?;
            store_subpass(cache_dir, name, sig, &bytes)?;
            out.push(((*name).to_string(), bytes));
        }
    }
    Ok((out, stats))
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
        let (r1, s1) = run_subpasses_cached(&dir, &k1, |n| Ok(format!("{n}:v1").into_bytes())).unwrap();
        assert_eq!(s1, SubpassStats { hits: 0, misses: 10 });
        assert_eq!(r1.len(), 10);

        // kquorum 코드 해시만 변경: 나머지 9개 서브패스는 캐시 히트, kquorum 만 재계산
        let k2 = make_keys("v2");
        let (r2, s2) = run_subpasses_cached(&dir, &k2, |n| {
            assert_eq!(n, "kquorum", "kquorum 외 서브패스 재계산 금지");
            Ok(b"kquorum:v2".to_vec())
        }).unwrap();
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
        let (rows, st) = run_subpasses_cached(&dir, &keys, |n| Ok(format!("REAL:{n}").into_bytes())).unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(st.hits, 0, "0-byte unsealed cache file must miss");
        assert_eq!(rows[0].1, format!("REAL:{}", keys[0].0).into_bytes());
    }
}
