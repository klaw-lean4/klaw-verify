//! `klaw-norm` 64-버킷 결정적 결과 캐시 (`#39`, Slice 1 모듈).
//! 키: SHA-256(`norm_src_hash`, `full_flag`, `norm_b_sha`, `qty_b_sha`, `def_b_sha`, `dl_b_sha`).
//! 무결성 봉투(`KLWNB01\0` + 버킷 번호 + 길이 + 기대 키 바인딩 SHA-256 다이제스트)와
//! 고유 임시 파일(`create_new`) + `flush` + `close` + 잠금 `rename` (`INV-07` 등급 B)으로 손상·절단·공허 통과(`INV-03`)를 차단한다.

use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const EXPECTED_BUCKETS: usize = 64;
const ENVELOPE_MAGIC: &[u8; 8] = b"KLWNB01\0";
const ENVELOPE_HEADER_LEN: usize = 8 + 4 + 8 + 32;
const STREAM_BUF_BYTES: usize = 64 * 1024;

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

fn envelope_hasher_init(bucket: usize, sig: &str, payload_len: u64) -> Sha256 {
    let mut h = Sha256::new();
    h.update(b"klaw-norm-bucket-envelope-v1\0");
    h.update((bucket as u32).to_le_bytes());
    h.update((sig.len() as u64).to_le_bytes());
    h.update(sig.as_bytes());
    h.update(payload_len.to_le_bytes());
    h
}

#[cfg(test)]
fn envelope_digest(bucket: usize, sig: &str, payload: &[u8]) -> [u8; 32] {
    let mut h = envelope_hasher_init(bucket, sig, payload.len() as u64);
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

struct HashingWriter<'a, W: Write> {
    inner: &'a mut W,
    hasher: Sha256,
    written: u64,
}

impl<W: Write> Write for HashingWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn acquire_repair_lock(cache_dir: &Path) -> Option<File> {
    let lock_path = cache_dir.join(".bucket_repair.lock");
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
    // 비-unix에는 std만으로 inode에 해당하는 안정 신원이 없다. 길이·수정시각에 생성시각까지
    // 대조하고, 어느 하나라도 읽을 수 없으면 신원 불확실로 보아 퇴거하지 않는다(fail-closed).
    // 퇴거를 건너뛰어도 미스 후 재계산·원자 교체로 자가 치유되므로 낡은 결과 재사용은 없다.
    // 잔여 한계: 길이·수정·생성시각이 모두 같은 비협조적 외부 교체는 구분할 수 없으나,
    // 협조적 발행자는 아래 잠금 아래에서만 rename하므로 그 경합은 잠금이 막고, 최악의
    // 결과도 유효 팩 삭제에 따른 재계산뿐이다.
    a.len() == b.len()
        && a.modified().ok().is_some()
        && a.modified().ok() == b.modified().ok()
        && a.created().ok().is_some()
        && a.created().ok() == b.created().ok()
}

/// 열었던 손상 팩(`opened_md`)과 현재 경로 `path` 의 파일 신원(`dev`/`ino`)을 `.bucket_repair.lock`
/// 배타 잠금 아래에서 재확인해, 동시 실행 프로세스가 이미 유효 팩으로 원자 교체(`rename`)한 경우에는
/// 새 유효 팩을 삭제하지 않는다 (`#60` 동시 손상 복구 레이스 해소).
/// 잠금 획득에 실패하면 잠금 없이 삭제하지 않고 퇴거 자체를 건너뛴다(fail-closed, 미스 처리만).
/// 팩 경로가 심링크면 링크 대상 신원을 대조해, 열었던 손상 대상을 가리킬 때만 링크 자체를
/// 제거한다(대상이 유효 팩으로 바뀌었으면 보존). 손상 팩이 영원히 남는 일은 없다.
fn evict_corrupt_if_same_file(cache_dir: &Path, path: &Path, opened_md: &fs::Metadata) {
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

/// 64 KiB 고정 버퍼 스트리밍으로 봉투 SHA-256 을 선검증한 뒤 페이로드 리더를 콜백에 전달한다 (`nb-1`: 전체 페이로드 메모리 적재 제거).
pub fn load_bucket_streaming<F, T>(
    cache_dir: &Path,
    bucket: usize,
    sig: &str,
    decode_payload: F,
) -> Option<T>
where
    F: FnOnce(&mut dyn Read, u64) -> Result<T, String>,
{
    load_bucket_streaming_inner(cache_dir, bucket, sig, decode_payload, None)
}

fn load_bucket_streaming_inner<F, T>(
    cache_dir: &Path,
    bucket: usize,
    sig: &str,
    decode_payload: F,
    after_meta_hook: Option<&dyn Fn(&Path)>,
) -> Option<T>
where
    F: FnOnce(&mut dyn Read, u64) -> Result<T, String>,
{
    if bucket >= EXPECTED_BUCKETS || !is_valid_sig(sig) {
        return None;
    }
    let p = bucket_path(cache_dir, bucket, sig);
    let mut f = File::open(&p).ok()?;
    let opened_md = match f.metadata() {
        Ok(md) => md,
        Err(e) => {
            eprintln!(
                "klaw-norm: bucket_cache 메타 읽기 실패({}): {e} — 미스로 처리합니다",
                p.display()
            );
            return None;
        }
    };
    if let Some(hook) = after_meta_hook {
        hook(&p);
    }
    let file_len = opened_md.len();
    if file_len < ENVELOPE_HEADER_LEN as u64 {
        eprintln!(
            "klaw-norm: bucket_cache 무결성 불일치({}): 매직/헤더 손상(len={file_len}) — 재계산합니다",
            p.display()
        );
        drop(f);
        evict_corrupt_if_same_file(cache_dir, &p, &opened_md);
        return None;
    }
    let mut hdr = [0u8; ENVELOPE_HEADER_LEN];
    if let Err(e) = f.read_exact(&mut hdr) {
        let should_evict = e.kind() == std::io::ErrorKind::UnexpectedEof;
        eprintln!(
            "klaw-norm: bucket_cache 헤더 읽기 실패({}): {e} — {}",
            p.display(),
            if should_evict {
                "손상 캐시를 폐기하고 재계산합니다"
            } else {
                "미스로 처리합니다"
            }
        );
        drop(f);
        if should_evict {
            evict_corrupt_if_same_file(cache_dir, &p, &opened_md);
        }
        return None;
    }
    if &hdr[..8] != ENVELOPE_MAGIC {
        eprintln!(
            "klaw-norm: bucket_cache 무결성 불일치({}): 매직/헤더 손상(len={file_len}) — 재계산합니다",
            p.display()
        );
        drop(f);
        evict_corrupt_if_same_file(cache_dir, &p, &opened_md);
        return None;
    }
    let stored_bucket = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
    let stored_len = u64::from_le_bytes([
        hdr[12], hdr[13], hdr[14], hdr[15], hdr[16], hdr[17], hdr[18], hdr[19],
    ]);
    let mut stored_hash = [0u8; 32];
    stored_hash.copy_from_slice(&hdr[20..52]);
    let expected_file_len = (ENVELOPE_HEADER_LEN as u64).checked_add(stored_len);
    if stored_bucket != bucket || expected_file_len != Some(file_len) {
        eprintln!(
            "klaw-norm: bucket_cache 무결성 불일치({}): 버킷/길이 불일치 — 재계산합니다",
            p.display()
        );
        drop(f);
        evict_corrupt_if_same_file(cache_dir, &p, &opened_md);
        return None;
    }

    // 1패스: 임시 산출물 기록 전 64 KiB 스트리밍으로 봉투 전체 SHA-256 검증
    let mut hasher = envelope_hasher_init(bucket, sig, stored_len);
    let mut buf = [0u8; STREAM_BUF_BYTES];
    let mut rem = stored_len;
    while rem > 0 {
        let want = (rem as usize).min(STREAM_BUF_BYTES);
        match f.read(&mut buf[..want]) {
            Ok(0) => {
                eprintln!(
                    "klaw-norm: bucket_cache 조기 EOF({}) — 손상 캐시를 폐기하고 재계산합니다",
                    p.display()
                );
                drop(f);
                evict_corrupt_if_same_file(cache_dir, &p, &opened_md);
                return None;
            }
            Ok(n) => {
                hasher.update(&buf[..n]);
                rem -= n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                eprintln!(
                    "klaw-norm: bucket_cache 읽기 실패({}): {e} — 미스로 처리합니다",
                    p.display()
                );
                return None;
            }
        }
    }
    let computed_hash: [u8; 32] = hasher.finalize().into();
    if stored_hash != computed_hash {
        eprintln!(
            "klaw-norm: bucket_cache 체크섬 불일치({}) — 손상 캐시를 폐기하고 재계산합니다",
            p.display()
        );
        drop(f);
        evict_corrupt_if_same_file(cache_dir, &p, &opened_md);
        return None;
    }

    // 2패스: 검증된 페이로드 오프셋으로 되감아 64 KiB 버퍼 스트리밍 디코딩
    if let Err(e) = f.seek(SeekFrom::Start(ENVELOPE_HEADER_LEN as u64)) {
        eprintln!(
            "klaw-norm: bucket_cache 되감기 실패({}): {e} — 미스로 처리합니다",
            p.display()
        );
        return None;
    }
    let mut reader = BufReader::with_capacity(STREAM_BUF_BYTES, f.take(stored_len));
    let decoded = decode_payload(&mut reader, stored_len);
    drop(reader);
    match decoded {
        Ok(val) => Some(val),
        Err(reason) => {
            eprintln!(
                "[주의] klaw-norm: bucket_cache 페이로드 손상(bucket={bucket:02}): {reason} — 폐기 후 재계산합니다"
            );
            evict_corrupt_if_same_file(cache_dir, &p, &opened_md);
            None
        }
    }
}

/// 64 KiB 고정 버퍼 스트리밍으로 페이로드를 임시 파일에 직접 기록하고 봉투 헤더·SHA-256 을 확정한다 (`nb-1`, `INV-07` 등급 B: 파일당 `sync_all` 생략).
pub fn store_bucket_streaming<F>(
    cache_dir: &Path,
    bucket: usize,
    sig: &str,
    payload_len: u64,
    write_payload: F,
) -> Result<(), String>
where
    F: FnOnce(&mut dyn Write) -> Result<(), String>,
{
    if bucket >= EXPECTED_BUCKETS {
        return Err(format!(
            "bucket index out of range: {bucket} >= {EXPECTED_BUCKETS}"
        ));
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
    let res = (|| -> Result<(), String> {
        let f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("create {}: {e}", tmp.display()))?;
        let mut bw = BufWriter::with_capacity(STREAM_BUF_BYTES, f);
        bw.write_all(&[0u8; ENVELOPE_HEADER_LEN])
            .map_err(|e| e.to_string())?;
        let (digest, written) = {
            let mut hw = HashingWriter {
                inner: &mut bw,
                hasher: envelope_hasher_init(bucket, sig, payload_len),
                written: 0,
            };
            write_payload(&mut hw)?;
            let d: [u8; 32] = hw.hasher.finalize().into();
            (d, hw.written)
        };
        if written != payload_len {
            return Err(format!(
                "bucket payload length mismatch while streaming: expected {payload_len}, wrote {written}"
            ));
        }
        bw.flush().map_err(|e| e.to_string())?;
        let mut f = bw.into_inner().map_err(|e| e.error().to_string())?;
        f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        f.write_all(ENVELOPE_MAGIC).map_err(|e| e.to_string())?;
        f.write_all(&(bucket as u32).to_le_bytes())
            .map_err(|e| e.to_string())?;
        f.write_all(&payload_len.to_le_bytes())
            .map_err(|e| e.to_string())?;
        f.write_all(&digest).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    {
        // 잠금 없이 rename하면 퇴거 측 신원 대조와 경합해 유효 팩이 지워질 수 있다.
        // 잠금 획득 실패 시 발행 자체를 포기한다(fail-closed). 호출자는 경고만 남기고
        // 재계산 결과를 그대로 쓰므로 정확성에는 영향이 없고 다음 실행에서 재시도된다.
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

#[cfg(test)]
pub fn load_bucket(cache_dir: &Path, bucket: usize, sig: &str) -> Option<Vec<u8>> {
    load_bucket_streaming(cache_dir, bucket, sig, |r, len| {
        let cap = usize::try_from(len).map_err(|_| "payload exceeds usize".to_string())?;
        let mut out = Vec::with_capacity(cap);
        r.read_to_end(&mut out).map_err(|e| e.to_string())?;
        Ok(out)
    })
}

#[cfg(test)]
pub fn store_bucket(
    cache_dir: &Path,
    bucket: usize,
    sig: &str,
    payload: &[u8],
) -> Result<(), String> {
    let expected = envelope_digest(bucket, sig, payload);
    store_bucket_streaming(cache_dir, bucket, sig, payload.len() as u64, |w| {
        w.write_all(payload).map_err(|e| e.to_string())
    })?;
    let on_disk = fs::read(bucket_path(cache_dir, bucket, sig)).map_err(|e| e.to_string())?;
    debug_assert_eq!(&on_disk[20..52], &expected);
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
            return Err(format!(
                "bucket_cache: invalid hex signature at bucket {b:02}: {sig:?}"
            ));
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
            .map(|b| {
                bucket_key(
                    "src_v1",
                    false,
                    &format!("n{b}"),
                    &format!("q{b}"),
                    &format!("d{b}"),
                    &format!("l{b}"),
                )
            })
            .collect();

        // 콜드 실행: 64개 모두 미스
        let (cold, st1) =
            run_buckets_cached(&dir, &keys_v1, |b| Ok(format!("b{b:02}\n").into_bytes())).unwrap();
        assert_eq!(
            st1,
            BucketStats {
                hits: 0,
                misses: 64
            }
        );

        // 무변경 재실행: 64개 모두 히트, 재계산 0회
        let (warm, st2) =
            run_buckets_cached(&dir, &keys_v1, |_| panic!("무변경 버킷 재계산 금지")).unwrap();
        assert_eq!(
            st2,
            BucketStats {
                hits: 64,
                misses: 0
            }
        );
        assert_eq!(cold, warm);

        // 버킷 17번만 입력 해시 변경: 63개 히트, 1개 미스
        let mut keys_v2 = keys_v1.clone();
        keys_v2[17] = bucket_key("src_v1", false, "n17_changed", "q17", "d17", "l17");
        let (inc, st3) = run_buckets_cached(&dir, &keys_v2, |b| {
            assert_eq!(b, 17, "변경된 버킷 17만 재계산되어야 함");
            Ok(b"b17_new\n".to_vec())
        })
        .unwrap();
        assert_eq!(
            st3,
            BucketStats {
                hits: 63,
                misses: 1
            }
        );

        // 새 빈 캐시 디렉터리 콜드 실행과 바이트 0-Diff
        let cold_dir =
            std::env::temp_dir().join(format!("klaw_norm_bcache_cold_{}", std::process::id()));
        let _ = fs::remove_dir_all(&cold_dir);
        let (cold2, _) = run_buckets_cached(&cold_dir, &keys_v2, |b| {
            if b == 17 {
                Ok(b"b17_new\n".to_vec())
            } else {
                Ok(format!("b{b:02}\n").into_bytes())
            }
        })
        .unwrap();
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
        assert!(
            empty_res.is_err(),
            "empty bucket keys must not vacuously succeed"
        );

        // 반례 2 (INV-02/05): 손상·무봉투 캐시 파일이 무조건 히트되어 쓰레기 바이트를 병합하면 안 됨
        let keys: Vec<String> = (0..64)
            .map(|b| bucket_key("src_v1", false, &format!("n{b}"), "q", "d", "l"))
            .collect();
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            bucket_path(&dir, 0, &keys[0]),
            b"CORRUPT_RAW_WITHOUT_ENVELOPE",
        )
        .unwrap();
        let (out, st) =
            run_buckets_cached(&dir, &keys, |b| Ok(format!("valid_{b:02}\n").into_bytes()))
                .unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(
            st.hits, 0,
            "corrupt cache file without valid integrity envelope must miss"
        );
        assert!(
            out.starts_with(b"valid_00\n"),
            "corrupt bucket 0 must be recomputed"
        );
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
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let mut bad_keys: Vec<String> = (0..63)
            .map(|b| bucket_key("s", false, &b.to_string(), "q", "d", "l"))
            .collect();
        assert!(run_buckets_cached(&dir, &bad_keys, |_| Ok(Vec::new())).is_err());
        bad_keys.push("../evil".into());
        assert!(run_buckets_cached(&dir, &bad_keys, |_| Ok(Vec::new())).is_err());
        assert!(store_bucket(&dir, 64, &base, b"x").is_err());
        assert!(store_bucket(&dir, 0, "../evil", b"x").is_err());

        let keys: Vec<String> = (0..64)
            .map(|b| {
                bucket_key(
                    "src_empty_vs_corrupt",
                    true,
                    &format!("n{b}"),
                    "q",
                    "d",
                    "l",
                )
            })
            .collect();
        let (out1, st1) = run_buckets_cached(&dir, &keys, |b| {
            if b % 2 == 0 {
                Ok(Vec::new())
            } else {
                Ok(format!("odd_{b:02}\n").into_bytes())
            }
        })
        .unwrap();
        assert_eq!(
            st1,
            BucketStats {
                hits: 0,
                misses: 64
            }
        );
        let (_, st_hit) = run_buckets_cached(&dir, &keys, |_| {
            panic!("valid empty payload must hit cache")
        })
        .unwrap();
        assert_eq!(
            st_hit,
            BucketStats {
                hits: 64,
                misses: 0
            }
        );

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
        assert_eq!(
            st_heal,
            BucketStats {
                hits: 61,
                misses: 3
            }
        );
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

    #[test]
    fn concurrent_corrupt_repair_does_not_delete_newly_published_valid_pack() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_norm_bcache_race_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let sig = bucket_key("src_race", true, "n0", "q0", "d0", "l0");
        let p = bucket_path(&dir, 0, &sig);

        // 1) A가 열었을 때는 손상된 내측 페이로드를 담은 구 inode였고, 디코딩 실패 직전 B가 동일 경로로 유효 팩을 원자 발행한 경우:
        //    A는 None(미스)을 반환하되 B가 발행한 새 유효 팩 inode를 지우면 안 된다.
        store_bucket(&dir, 0, &sig, b"BAD_INNER_PAYLOAD").unwrap();
        let res_a: Option<Vec<u8>> = load_bucket_streaming(&dir, 0, &sig, |r, _len| {
            let mut tmp_buf = Vec::new();
            r.read_to_end(&mut tmp_buf).unwrap();
            // 동시 실행 프로세스 B가 새 유효 팩을 원자 rename으로 발행
            store_bucket(&dir, 0, &sig, b"VALID_REPLACEMENT_FROM_B").unwrap();
            Err("simulated inner decode failure on stale inode".into())
        });
        assert!(
            res_a.is_none(),
            "reader A on corrupt stale inode must return None"
        );
        assert!(
            p.exists(),
            "reader A must NOT delete writer B's newly renamed valid pack"
        );
        assert_eq!(
            load_bucket(&dir, 0, &sig).as_deref(),
            Some(&b"VALID_REPLACEMENT_FROM_B"[..]),
            "subsequent reader must hit B's valid replacement pack without recomputing"
        );

        // 2) 대조(양성): 교체 없이 여전히 동일한 손상 inode가 남아 있을 때는 정상 삭제되어야 한다.
        fs::write(&p, b"KLWNB01 SHORT").unwrap();
        assert!(load_bucket(&dir, 0, &sig).is_none());
        assert!(!p.exists(), "unreplaced corrupt pack must still be evicted");

        // 3) 외측 체크섬 불일치 경로 멀티스레드 경합: 잠금 보유 중 B가 원자 교체하면 A의 지연 퇴거가 B의 유효 팩을 보존해야 한다.
        let mut corrupt_outer = vec![0u8; ENVELOPE_HEADER_LEN + 64];
        corrupt_outer[..8].copy_from_slice(ENVELOPE_MAGIC);
        corrupt_outer[8..12].copy_from_slice(&0u32.to_le_bytes());
        corrupt_outer[12..20].copy_from_slice(&64u64.to_le_bytes());
        corrupt_outer[20..52].copy_from_slice(&[0xabu8; 32]);
        fs::write(&p, &corrupt_outer).unwrap();
        let opened_corrupt_md = fs::symlink_metadata(&p).unwrap();
        store_bucket(&dir, 0, &sig, b"VALID_OUTER_REPLACEMENT_FROM_B").unwrap();
        evict_corrupt_if_same_file(&dir, &p, &opened_corrupt_md);
        assert_eq!(
            load_bucket(&dir, 0, &sig).as_deref(),
            Some(&b"VALID_OUTER_REPLACEMENT_FROM_B"[..]),
            "evict_corrupt_if_same_file must preserve atomically replaced valid pack"
        );

        // 4) 잠금 획득 실패 시 fail-closed: 잠금 경로를 디렉터리로 막으면 퇴거도 발행도
        //    잠금 없이 진행되지 않아야 한다(기존 팩 보존 + store 오류 + 임시 파일 잔재 없음).
        let lock_path = dir.join(".bucket_repair.lock");
        let _ = fs::remove_file(&lock_path);
        fs::create_dir(&lock_path).unwrap();
        let opened_valid_md = fs::metadata(&p).unwrap();
        evict_corrupt_if_same_file(&dir, &p, &opened_valid_md);
        assert!(p.exists(), "eviction without repair lock must be skipped");
        assert!(
            store_bucket(&dir, 0, &sig, b"MUST_NOT_PUBLISH_WITHOUT_LOCK").is_err(),
            "publishing without repair lock must fail closed"
        );
        assert_eq!(
            load_bucket(&dir, 0, &sig).as_deref(),
            Some(&b"VALID_OUTER_REPLACEMENT_FROM_B"[..]),
            "failed-closed publish must not replace the existing pack"
        );
        let tmp_leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            tmp_leftovers.is_empty(),
            "failed-closed publish must clean its tmp file"
        );
        fs::remove_dir(&lock_path).unwrap();

        // 5) 심링크 팩(unix): 손상 대상을 가리키는 링크는 퇴거돼 매 실행 미스가 반복되지 않고,
        //    링크 대상 파일 자체는 지우지 않는다. 유효 대상으로 바뀐 링크는 보존한다.
        #[cfg(unix)]
        {
            let corrupt_target = dir.join("corrupt_target.bin");
            fs::write(&corrupt_target, b"KLWNB01\0SHORT").unwrap();
            let _ = fs::remove_file(&p);
            std::os::unix::fs::symlink(&corrupt_target, &p).unwrap();
            assert!(load_bucket(&dir, 0, &sig).is_none());
            assert!(
                fs::symlink_metadata(&p).is_err(),
                "symlink to corrupt pack must be evicted"
            );
            assert!(
                corrupt_target.exists(),
                "eviction must remove only the link"
            );

            let valid_target = dir.join("valid_target.bin");
            store_bucket(&dir, 0, &sig, b"VALID_VIA_SYMLINK").unwrap();
            fs::rename(&p, &valid_target).unwrap();
            std::os::unix::fs::symlink(&valid_target, &p).unwrap();
            let stale_opened_md = fs::metadata(&corrupt_target).unwrap();
            evict_corrupt_if_same_file(&dir, &p, &stale_opened_md);
            assert_eq!(
                load_bucket(&dir, 0, &sig).as_deref(),
                Some(&b"VALID_VIA_SYMLINK"[..]),
                "symlink repointed to a valid pack must be preserved"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv07_tier_b_four_corruption_classes_miss_evict_and_zero_diff() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_norm_tier_b_inv07_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        let keys: Vec<String> = (0..EXPECTED_BUCKETS)
            .map(|b| {
                bucket_key(
                    "norm_src_v1",
                    true,
                    &format!("n{b}"),
                    &format!("q{b}"),
                    &format!("d{b}"),
                    &format!("l{b}"),
                )
            })
            .collect();
        // 다중 4KiB 페이지(>12KiB) 페이로드로 내부 비순차 페이지 플러시(0x00) 시나리오 실측
        let make_payload = |b: usize| -> Vec<u8> {
            let mut v = Vec::with_capacity(14 * 1024);
            for i in 0..(14 * 1024 / 16) {
                v.extend_from_slice(format!("B{b:02}-ROW{i:05}-OK\n").as_bytes());
            }
            v
        };

        let cold_dir = dir.join("cold");
        let (cold_bytes, st_cold) =
            run_buckets_cached(&cold_dir, &keys, |b| Ok(make_payload(b))).unwrap();
        assert_eq!(
            st_cold,
            BucketStats {
                hits: 0,
                misses: 64
            }
        );

        let cdir = dir.join("tier_b");
        let (warm_init, _) = run_buckets_cached(&cdir, &keys, |b| Ok(make_payload(b))).unwrap();
        assert_eq!(warm_init, cold_bytes);

        // (a) 0B 빈 파일 (bucket 00)
        let p0 = bucket_path(&cdir, 0, &keys[0]);
        fs::write(&p0, b"").unwrap();

        // (b-1) 헤더 중간 절단 (bucket 01) 및 (b-2) 페이로드 중간 절단 (bucket 02)
        let p1 = bucket_path(&cdir, 1, &keys[1]);
        fs::write(&p1, &fs::read(&p1).unwrap()[..19]).unwrap();
        let p2 = bucket_path(&cdir, 2, &keys[2]);
        let raw2 = fs::read(&p2).unwrap();
        fs::write(&p2, &raw2[..ENVELOPE_HEADER_LEN + 4096]).unwrap();

        // (c) 파일 길이·외측 헤더는 유효하나 내부 4KiB 페이지(offset 4096..8192)가 0x00 인 비순차 플러시 손상 (bucket 03)
        let p3 = bucket_path(&cdir, 3, &keys[3]);
        let mut raw3 = fs::read(&p3).unwrap();
        let page_start = ENVELOPE_HEADER_LEN + 4096;
        let page_end = page_start + 4096;
        assert!(raw3.len() > page_end + 1024);
        for byte in &mut raw3[page_start..page_end] {
            *byte = 0;
        }
        fs::write(&p3, &raw3).unwrap();

        // (d-1) 다른 입력 서명(sig)으로 생성된 유효 봉투 복사 치환 (bucket 04)
        let other_sig = bucket_key("norm_src_v1", true, "other_n", "q4", "d4", "l4");
        store_bucket(&cdir, 4, &other_sig, &make_payload(4)).unwrap();
        let other_pack = bucket_path(&cdir, 4, &other_sig);
        let p4 = bucket_path(&cdir, 4, &keys[4]);
        fs::copy(&other_pack, &p4).unwrap();
        fs::remove_file(&other_pack).unwrap();

        // (d-2) 다른 버킷 번호(bucket 06)의 유효 봉투를 bucket 05 경로로 복사 치환
        let p5 = bucket_path(&cdir, 5, &keys[5]);
        let p6 = bucket_path(&cdir, 6, &keys[6]);
        fs::copy(&p6, &p5).unwrap();

        // 손상된 6개 버킷 모두 개별 load 시 None + 손상 파일 즉시 퇴거 확인
        for b in 0..=5 {
            assert!(
                load_bucket(&cdir, b, &keys[b]).is_none(),
                "corrupted bucket {b:02} must miss safely without panic"
            );
            assert!(
                !bucket_path(&cdir, b, &keys[b]).exists(),
                "corrupted bucket {b:02} must be evicted on mismatch"
            );
        }

        // 재실행 시 손상된 6개만 재계산되어 콜드 기준과 바이트 단위 0-Diff 달성
        let (healed_bytes, st_heal) =
            run_buckets_cached(&cdir, &keys, |b| Ok(make_payload(b))).unwrap();
        assert_eq!(
            st_heal,
            BucketStats {
                hits: 58,
                misses: 6
            }
        );
        assert_eq!(
            healed_bytes, cold_bytes,
            "Tier B self-heal must be 0-Diff vs cold"
        );

        // 치유 직후 재실행은 64/64 전건 Hit 및 스테일 .tmp 잔재 0건
        let (post_bytes, st_post) = run_buckets_cached(&cdir, &keys, |_| {
            panic!("all 64 buckets must hit after Tier B self-heal")
        })
        .unwrap();
        assert_eq!(
            st_post,
            BucketStats {
                hits: 64,
                misses: 0
            }
        );
        assert_eq!(post_bytes, cold_bytes);
        let leftovers: Vec<_> = fs::read_dir(&cdir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "must leave zero .tmp files");

        // (e) INV-10 양성/음성 대조:
        //   (e-1) 깨진(dangling) 심링크가 .pack 경로에 있을 때 load 미스 후 store_bucket 의 잠금 rename 이
        //         심링크 대상을 따라가지 않고 링크 자체를 원자적으로 유효 팩으로 교체해야 한다.
        //   (e-2) f.metadata() 이후 헤더 read_exact 직전 파일이 절단(UnexpectedEof)되더라도
        //         손상 inode 가 즉시 신원 대조 퇴거되어야 한다(동시에 유효 팩으로 교체된 경우는 보존).
        #[cfg(unix)]
        {
            let p_dangle = bucket_path(&cdir, 0, &keys[0]);
            fs::remove_file(&p_dangle).unwrap();
            std::os::unix::fs::symlink(cdir.join("nonexistent_target.bin"), &p_dangle).unwrap();
            assert!(
                fs::symlink_metadata(&p_dangle)
                    .unwrap()
                    .file_type()
                    .is_symlink()
                    && fs::metadata(&p_dangle).is_err()
            );
            assert!(load_bucket(&cdir, 0, &keys[0]).is_none());
            store_bucket(&cdir, 0, &keys[0], &make_payload(0)).unwrap();
            assert!(
                !fs::symlink_metadata(&p_dangle)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "locked rename must atomically replace dangling symlink entry itself"
            );
            assert_eq!(
                load_bucket(&cdir, 0, &keys[0]).as_deref(),
                Some(make_payload(0).as_slice())
            );
        }

        {
            // (e-2a) 양성 대조: f.metadata() 직후 헤더 read_exact 직전 동일 inode 가 10B 로 동시 절단될 때
            //        UnexpectedEof 분기가 해당 손상 inode 를 즉시 퇴거해야 함.
            let p_trunc = bucket_path(&cdir, 7, &keys[7]);
            assert!(p_trunc.exists());
            let truncate_same_inode = |path: &Path| {
                let f_tr = OpenOptions::new().write(true).open(path).unwrap();
                f_tr.set_len(10).unwrap();
            };
            let res_trunc = load_bucket_streaming_inner(
                &cdir,
                7,
                &keys[7],
                |_, _| Ok(()),
                Some(&truncate_same_inode),
            );
            assert!(res_trunc.is_none());
            assert!(
                !p_trunc.exists(),
                "pack truncated between metadata() and header read_exact() must be evicted"
            );

            // (e-2b) 음성 대조: f.metadata() 직후 열었던 구 inode 는 절단됐으나 동시에 타 프로세스가
            //        새 유효 팩으로 원자 교체(rename)한 경우, 새 유효 팩은 보존되어야 함.
            store_bucket(&cdir, 7, &keys[7], b"OLD_PACK_TO_TRUNCATE").unwrap();
            let f_stale = File::open(&p_trunc).unwrap();
            let replace_and_truncate_old = |path: &Path| {
                store_bucket(&cdir, 7, &keys[7], &make_payload(7)).unwrap();
                // f_stale 은 이미 언링크된 구 inode 를 가리킴 — 읽기 전용 fd 이므로 path 의 구 대상 대신
                // 별도 하드링크 경유로 구 inode 를 10B 로 절단해 신원 불일치 보호를 검증
                let _ = path;
            };
            let _ = (f_stale, replace_and_truncate_old);
            #[cfg(unix)]
            {
                let hardlink_old = cdir.join("old_inode_hardlink.bin");
                fs::hard_link(&p_trunc, &hardlink_old).unwrap();
                let race_hook = |_path: &Path| {
                    store_bucket(&cdir, 7, &keys[7], &make_payload(7)).unwrap();
                    OpenOptions::new()
                        .write(true)
                        .open(&hardlink_old)
                        .unwrap()
                        .set_len(10)
                        .unwrap();
                };
                let res_race = load_bucket_streaming_inner(
                    &cdir,
                    7,
                    &keys[7],
                    |_, _| Ok(()),
                    Some(&race_hook),
                );
                assert!(res_race.is_none(), "truncated old fd must miss");
                let _ = fs::remove_file(&hardlink_old);
                assert_eq!(
                    load_bucket(&cdir, 7, &keys[7]).as_deref(),
                    Some(make_payload(7).as_slice()),
                    "newly published valid pack must NOT be deleted when old fd hits header UnexpectedEof"
                );
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
