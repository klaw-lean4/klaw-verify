//! `klaw-norm` 64-버킷 결정적 결과 캐시 (`#39`).
//! 키: `(norm_src_hash, full_flag, norm_b_sha, qty_b_sha, def_b_sha, dl_b_sha)`.
//! 원자적 임시 파일 + rename (`INV-07`)으로 부분 기록을 방지하고,
//! `INV-10` 대조 테스트용 히트/미스 카운터를 제공한다.

#![allow(dead_code)]

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// 버킷 입력 지문으로 128-bit 결정적 16진 키를 계산한다.
pub fn bucket_key(
    norm_src_hash: &str,
    full_flag: bool,
    norm_b_sha: &str,
    qty_b_sha: &str,
    def_b_sha: &str,
    dl_b_sha: &str,
) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x1000_0000_01b3_1991;
    let full = if full_flag { "1" } else { "0" };
    for part in [norm_src_hash, full, norm_b_sha, qty_b_sha, def_b_sha, dl_b_sha] {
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

pub fn bucket_path(cache_dir: &Path, bucket: usize, sig: &str) -> PathBuf {
    cache_dir.join(format!("bucket_{bucket:02}_{sig}.bin"))
}

pub fn load_bucket(cache_dir: &Path, bucket: usize, sig: &str) -> Option<Vec<u8>> {
    let p = bucket_path(cache_dir, bucket, sig);
    let mut f = File::open(&p).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(buf)
}

pub fn store_bucket(cache_dir: &Path, bucket: usize, sig: &str, payload: &[u8]) -> Result<(), String> {
    fs::create_dir_all(cache_dir).map_err(|e| format!("mkdir {}: {e}", cache_dir.display()))?;
    let dst = bucket_path(cache_dir, bucket, sig);
    let tmp = cache_dir.join(format!(
        ".bucket_{bucket:02}_{sig}.{}.tmp",
        std::process::id()
    ));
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
pub struct BucketStats {
    pub hits: usize,
    pub misses: usize,
}

/// 버킷 배열을 순서대로 실행하거나 캐시에서 복원해 결정적으로 병합한다 (`INV-06`).
pub fn run_buckets_cached<F>(
    cache_dir: &Path,
    keys: &[String],
    mut compute: F,
) -> Result<(Vec<u8>, BucketStats), String>
where
    F: FnMut(usize) -> Result<Vec<u8>, String>,
{
    let mut out = Vec::new();
    let mut stats = BucketStats::default();
    for (b, sig) in keys.iter().enumerate() {
        if let Some(hit) = load_bucket(cache_dir, b, sig) {
            stats.hits += 1;
            out.extend_from_slice(&hit);
        } else {
            stats.misses += 1;
            let bytes = compute(b)?;
            store_bucket(cache_dir, b, sig, &bytes)?;
            out.extend_from_slice(&bytes);
        }
    }
    Ok((out, stats))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inv10_norm_bucket_cache_skips_unchanged_and_recomputes_only_changed() {
        let dir = std::env::temp_dir().join(format!("klaw_norm_bcache_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let keys_v1: Vec<String> = (0..64)
            .map(|b| bucket_key("src_v1", false, &format!("n{b}"), &format!("q{b}"), &format!("d{b}"), &format!("l{b}")))
            .collect();

        // 콜드 실행: 64개 모두 미스
        let (cold, st1) = run_buckets_cached(&dir, &keys_v1, |b| Ok(format!("b{b:02}\n").into_bytes())).unwrap();
        assert_eq!(st1, BucketStats { hits: 0, misses: 64 });

        // 무변경 재실행: 64개 모두 히트, 재계산 0회
        let (warm, st2) = run_buckets_cached(&dir, &keys_v1, |_| panic!("무변경 버킷 재계산 금지")).unwrap();
        assert_eq!(st2, BucketStats { hits: 64, misses: 0 });
        assert_eq!(cold, warm);

        // 버킷 17번만 입력 해시 변경: 63개 히트, 1개 미스
        let mut keys_v2 = keys_v1.clone();
        keys_v2[17] = bucket_key("src_v1", false, "n17_changed", "q17", "d17", "l17");
        let (inc, st3) = run_buckets_cached(&dir, &keys_v2, |b| {
            assert_eq!(b, 17, "변경된 버킷 17만 재계산되어야 함");
            Ok(b"b17_new\n".to_vec())
        }).unwrap();
        assert_eq!(st3, BucketStats { hits: 63, misses: 1 });

        // 새 빈 캐시 디렉터리 콜드 실행과 바이트 0-Diff
        let cold_dir = std::env::temp_dir().join(format!("klaw_norm_bcache_cold_{}", std::process::id()));
        let _ = fs::remove_dir_all(&cold_dir);
        let (cold2, _) = run_buckets_cached(&cold_dir, &keys_v2, |b| {
            if b == 17 { Ok(b"b17_new\n".to_vec()) } else { Ok(format!("b{b:02}\n").into_bytes()) }
        }).unwrap();
        assert_eq!(inc, cold2);

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&cold_dir);
    }

    #[test]
    fn stage0_repro_norm_bucket_cache_rejects_empty_keys_and_corrupt_entries() {
        let dir = std::env::temp_dir().join(format!("klaw_norm_stage0_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        // 반례 1 (INV-03): 빈 키 목록(또는 64개가 아닌 키 목록)은 공허 Ok 대신 오류여야 함
        let empty_res = run_buckets_cached(&dir, &[], |_| Ok(Vec::new()));
        assert!(empty_res.is_err(), "empty bucket keys must not vacuously succeed");

        // 반례 2 (INV-02/05): 손상·무봉투 캐시 파일이 무조건 히트되어 쓰레기 바이트를 병합하면 안 됨
        let keys: Vec<String> = (0..64)
            .map(|b| bucket_key("src_v1", false, &format!("n{b}"), "q", "d", "l"))
            .collect();
        fs::create_dir_all(&dir).unwrap();
        fs::write(bucket_path(&dir, 0, &keys[0]), b"CORRUPT_RAW_WITHOUT_ENVELOPE").unwrap();
        let (out, st) = run_buckets_cached(&dir, &keys, |b| Ok(format!("valid_{b:02}\n").into_bytes())).unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(st.hits, 0, "corrupt cache file without valid integrity envelope must miss");
        assert!(out.starts_with(b"valid_00\n"), "corrupt bucket 0 must be recomputed");
    }
}
