//! `klaw-tables` 10개 서브패스 개별 결과 캐시 (`#39`).
//! 키: `(subpass_name, subpass_code_hash, input_sha)`.
//! 원자적 임시 파일 + rename (`INV-07`)으로 부분 기록을 방지하고,
//! 특정 서브패스(예: `kquorum`) 단독 변경 시 나머지 9개 서브패스는 캐시에서 복원된다.

#![allow(dead_code)]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

pub const SUBPASSES: [&str; 10] = [
    "ktax", "kequiv", "kcap", "kdeleg", "ksurch",
    "klimit", "kmirror", "kamend", "kquorum", "khours",
];

pub fn subpass_key(subpass: &str, code_hash: &str, input_sha: &str) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x1000_0000_01b3_1991;
    for part in [subpass, code_hash, input_sha] {
        for b in part.as_bytes() {
            h1 ^= u64::from(*b);
            h1 = h1.wrapping_mul(0x0100_0000_01b3);
            h2 ^= u64::from(*b).rotate_left(17);
            h2 = h2.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
        h1 ^= 0u64;
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h1:016x}{h2:016x}")
}

pub fn subpass_path(cache_dir: &Path, subpass: &str, sig: &str) -> PathBuf {
    cache_dir.join(format!("{subpass}_{sig}.bin"))
}

pub fn load_subpass(cache_dir: &Path, subpass: &str, sig: &str) -> Option<Vec<u8>> {
    let p = subpass_path(cache_dir, subpass, sig);
    let mut f = File::open(&p).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(buf)
}

pub fn store_subpass(cache_dir: &Path, subpass: &str, sig: &str, payload: &[u8]) -> Result<(), String> {
    fs::create_dir_all(cache_dir).map_err(|e| format!("mkdir {}: {e}", cache_dir.display()))?;
    let dst = subpass_path(cache_dir, subpass, sig);
    let tmp = cache_dir.join(format!(".{subpass}_{sig}.{}.tmp", std::process::id()));
    let res = (|| -> Result<(), String> {
        let mut f = File::create(&tmp).map_err(|e| format!("create {}: {e}", tmp.display()))?;
        f.write_all(payload).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, &dst).map_err(|e| format!("rename {}: {e}", dst.display()))?;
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
