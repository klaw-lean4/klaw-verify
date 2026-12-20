//! `klaw-norm` 64-버킷 결정적 결과 캐시 (`#39`, Slice 1 모듈).
//! 키: SHA-256(`norm_src_hash`, `full_flag`, `norm_b_sha`, `qty_b_sha`, `def_b_sha`, `dl_b_sha`).
//! 무결성 봉투(`KLWNB01\0` + 버킷 번호 + 길이 + SHA-256 다이제스트)와
//! 고유 임시 파일 + `sync_all` + `rename` (`INV-07`)으로 손상·절단·공허 통과(`INV-03`)를 차단한다.

use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const EXPECTED_BUCKETS: usize = 64;
const ENVELOPE_MAGIC: &[u8; 8] = b"KLWNB01\0";
const ENVELOPE_HEADER_LEN: usize = 8 + 4 + 8 + 32;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn is_valid_sig(sig: &str) -> bool {
    !sig.is_empty() && sig.len() <= 128 && sig.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 버킷 입력 지문으로 256-bit SHA-256 결정적 16진 키(64자)를 계산한다.
pub fn bucket_key(
    norm_src_hash: &str,
    full_flag: bool,
    norm_b_sha: &str,
    qty_b_sha: &str,
    def_b_sha: &str,
    dl_b_sha: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-norm-bucket-key-v2\0");
    h.update([u8::from(full_flag)]);
    for part in [norm_src_hash, norm_b_sha, qty_b_sha, def_b_sha, dl_b_sha] {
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

fn envelope_digest(bucket: usize, sig: &str, payload: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"klaw-norm-bucket-envelope-v1\0");
    h.update((bucket as u32).to_le_bytes());
    h.update((sig.len() as u64).to_le_bytes());
    h.update(sig.as_bytes());
    h.update((payload.len() as u64).to_le_bytes());
    h.update(payload);
    h.finalize().into()
}

pub fn bucket_path(cache_dir: &Path, bucket: usize, sig: &str) -> PathBuf {
    cache_dir.join(format!("bucket_{bucket:02}_{sig}.pack"))
}

/// `--cache-dir <cache>` 와 `--cache-dir <cache>/norm`(`klaw-build` 하위 디렉터리 전달) 모두
/// `<cache>/norm/bucket_<b>_<sig>.pack` 정본 경로로 수렴시킨다 (`INV-01`).
pub fn norm_cache_dir(cache_root: &Path) -> PathBuf {
    if cache_root.file_name() == Some(std::ffi::OsStr::new("norm")) {
        cache_root.to_path_buf()
    } else {
        cache_root.join("norm")
    }
}

pub fn load_bucket(cache_dir: &Path, bucket: usize, sig: &str) -> Option<Vec<u8>> {
    if bucket >= EXPECTED_BUCKETS || !is_valid_sig(sig) {
        return None;
    }
    let p = bucket_path(cache_dir, bucket, sig);
    let mut f = File::open(&p).ok()?;
    let mut buf = Vec::new();
    if let Err(e) = f.read_to_end(&mut buf) {
        eprintln!("klaw-norm: bucket_cache 읽기 실패({}): {e} — 미스로 처리합니다", p.display());
        return None;
    }
    if buf.len() < ENVELOPE_HEADER_LEN || &buf[..8] != ENVELOPE_MAGIC {
        eprintln!(
            "klaw-norm: bucket_cache 무결성 불일치({}): 매직/헤더 손상(len={}) — 재계산합니다",
            p.display(),
            buf.len()
        );
        let _ = fs::remove_file(&p);
        return None;
    }
    let stored_bucket = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]) as usize;
    let stored_len = u64::from_le_bytes([
        buf[12], buf[13], buf[14], buf[15], buf[16], buf[17], buf[18], buf[19],
    ]);
    let stored_hash = &buf[20..52];
    let payload = &buf[ENVELOPE_HEADER_LEN..];
    if stored_bucket != bucket || stored_len != payload.len() as u64 {
        eprintln!(
            "klaw-norm: bucket_cache 무결성 불일치({}): 버킷/길이 불일치 — 재계산합니다",
            p.display()
        );
        let _ = fs::remove_file(&p);
        return None;
    }
    let expected_hash = envelope_digest(bucket, sig, payload);
    if stored_hash != expected_hash {
        eprintln!(
            "klaw-norm: bucket_cache 체크섬 불일치({}) — 손상 캐시를 폐기하고 재계산합니다",
            p.display()
        );
        let _ = fs::remove_file(&p);
        return None;
    }
    Some(payload.to_vec())
}

pub fn store_bucket(cache_dir: &Path, bucket: usize, sig: &str, payload: &[u8]) -> Result<(), String> {
    if bucket >= EXPECTED_BUCKETS {
        return Err(format!("bucket index out of range: {bucket} >= {EXPECTED_BUCKETS}"));
    }
    if !is_valid_sig(sig) {
        return Err(format!("invalid bucket cache signature: {sig:?}"));
    }
    fs::create_dir_all(cache_dir).map_err(|e| format!("mkdir {}: {e}", cache_dir.display()))?;
    let dst = bucket_path(cache_dir, bucket, sig);
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = cache_dir.join(format!(
        ".bucket_{bucket:02}_{sig}.{}.{seq}.tmp",
        std::process::id()
    ));
    let digest = envelope_digest(bucket, sig, payload);
    let res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("create {}: {e}", tmp.display()))?;
        f.write_all(ENVELOPE_MAGIC).map_err(|e| e.to_string())?;
        f.write_all(&(bucket as u32).to_le_bytes()).map_err(|e| e.to_string())?;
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
pub struct BucketStats {
    pub hits: usize,
    pub misses: usize,
}

/// 64개 버킷 배열을 순서대로 실행하거나 무결성 검증된 캐시에서 복원해 결정적으로 병합한다 (`INV-03`, `INV-06`).
#[cfg(test)]
pub fn run_buckets_cached<F>(
    cache_dir: &Path,
    keys: &[String],
    mut compute: F,
) -> Result<(Vec<u8>, BucketStats), String>
where
    F: FnMut(usize) -> Result<Vec<u8>, String>,
{
    if keys.len() != EXPECTED_BUCKETS {
        return Err(format!(
            "bucket_cache: expected exactly {EXPECTED_BUCKETS} bucket keys, got {}",
            keys.len()
        ));
    }
    for (b, sig) in keys.iter().enumerate() {
        if !is_valid_sig(sig) {
            return Err(format!("bucket_cache: invalid hex signature at bucket {b:02}: {sig:?}"));
        }
    }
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

    #[test]
    fn inv10_norm_bucket_cache_all_key_fields_legit_empty_corruption_and_path_guards() {
        let base = bucket_key("src1", false, "n", "q", "d", "l");
        assert_eq!(base.len(), 64);
        assert_ne!(base, bucket_key("src2", false, "n", "q", "d", "l"));
        assert_ne!(base, bucket_key("src1", true, "n", "q", "d", "l"));
        assert_ne!(base, bucket_key("src1", false, "n2", "q", "d", "l"));
        assert_ne!(base, bucket_key("src1", false, "n", "q2", "d", "l"));
        assert_ne!(base, bucket_key("src1", false, "n", "q", "d2", "l"));
        assert_ne!(base, bucket_key("src1", false, "n", "q", "d", "l2"));
        assert_ne!(
            bucket_key("src", false, "ab", "c", "d", "l"),
            bucket_key("src", false, "a", "bc", "d", "l"),
            "length-framed fields must prevent boundary shift collisions"
        );

        let dir = std::env::temp_dir().join(format!(
            "klaw_norm_inv10_mut_{}_{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        ));

        let mut bad_keys: Vec<String> = (0..63).map(|b| bucket_key("s", false, &b.to_string(), "q", "d", "l")).collect();
        assert!(run_buckets_cached(&dir, &bad_keys, |_| Ok(Vec::new())).is_err());
        bad_keys.push("../evil".into());
        assert!(run_buckets_cached(&dir, &bad_keys, |_| Ok(Vec::new())).is_err());
        assert!(store_bucket(&dir, 64, &base, b"x").is_err());
        assert!(store_bucket(&dir, 0, "../evil", b"x").is_err());

        let keys: Vec<String> = (0..64)
            .map(|b| bucket_key("src_empty_vs_corrupt", true, &format!("n{b}"), "q", "d", "l"))
            .collect();
        let (out1, st1) = run_buckets_cached(&dir, &keys, |b| {
            if b % 2 == 0 {
                Ok(Vec::new())
            } else {
                Ok(format!("odd_{b:02}\n").into_bytes())
            }
        })
        .unwrap();
        assert_eq!(st1, BucketStats { hits: 0, misses: 64 });
        let (_, st_hit) = run_buckets_cached(&dir, &keys, |_| panic!("valid empty payload must hit cache")).unwrap();
        assert_eq!(st_hit, BucketStats { hits: 64, misses: 0 });

        let p1 = bucket_path(&dir, 1, &keys[1]);
        let mut bytes1 = fs::read(&p1).unwrap();
        *bytes1.last_mut().unwrap() ^= 0x01;
        fs::write(&p1, &bytes1).unwrap();

        let p2 = bucket_path(&dir, 2, &keys[2]);
        fs::write(&p2, &fs::read(&p2).unwrap()[..10]).unwrap();

        let p3_src = bucket_path(&dir, 3, &keys[3]);
        let p5_dst = bucket_path(&dir, 5, &keys[5]);
        fs::copy(&p3_src, &p5_dst).unwrap();

        let (healed, st_heal) = run_buckets_cached(&dir, &keys, |b| {
            if b % 2 == 0 {
                Ok(Vec::new())
            } else {
                Ok(format!("odd_{b:02}\n").into_bytes())
            }
        })
        .unwrap();
        assert_eq!(st_heal, BucketStats { hits: 61, misses: 3 });
        assert_eq!(healed, out1);

        let err_keys: Vec<String> = (0..64)
            .map(|b| bucket_key("src_err", false, &format!("e{b}"), "q", "d", "l"))
            .collect();
        let err_res = run_buckets_cached(&dir, &err_keys, |b| {
            if b == 0 {
                Err("boom".into())
            } else {
                Ok(b"ok".to_vec())
            }
        });
        assert!(err_res.is_err());
        assert!(!bucket_path(&dir, 0, &err_keys[0]).exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
