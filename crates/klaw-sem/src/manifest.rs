//! `sem/_manifest.jsonl` 및 `shards/_manifest.jsonl` 결정적 머클 매니페스트 방출 (#35).
//!
//! 하위 소비자(`klaw-store ingest`)가 수만 개의 `sem/*.jsonl`·`shards/*.jsonl` 을
//! 다시 열어 해싱하지 않고 O(1) 로 내용 변경을 감지할 수 있도록,
//! 정렬된 `(id/file, sha256, rows, byte_len)` 레코드와 최종 `_merkle_root` 레코드를
//! 원자적 임시 파일 교체(`.tmp-<pid>-<seq>` + `sync_all` + `rename`)로 기록한다.

use crate::pyjson::{self, Style};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

pub const SEM_MANIFEST_FILE: &str = "_manifest.jsonl";
pub const SHARDS_MANIFEST_FILE: &str = "_manifest.jsonl";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemManifestEntry {
    pub law_id: String,
    pub sem_sha256: String,
    pub rows: u64,
    pub byte_len: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardManifestEntry {
    pub shard_file: String,
    pub sha256: String,
    pub rows: u64,
    pub byte_len: u64,
}

/// `_` 접두 메타 파일(`_manifest.jsonl`, `_rec_index.pkl` 등) 여부를 반환한다.
pub fn is_meta_jsonl(file_name: &str) -> bool {
    file_name.starts_with('_')
}

pub fn sha256_hex_digest(d: &[u8]) -> String {
    let mut s = String::with_capacity(d.len() * 2);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// `sem/<id>.jsonl` 또는 `shards/*.jsonl` 파일을 스트리밍으로 읽어 `(sha256_hex, total_lines, byte_len)` 을 반환한다.
pub fn hash_file_stream(path: &Path) -> Result<(String, u64, u64), String> {
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut reader = BufReader::with_capacity(64 * 1024, f);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut lines: u64 = 0;
    let mut byte_len: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        hasher.update(chunk);
        byte_len += n as u64;
        lines += chunk.iter().filter(|&&b| b == b'\n').count() as u64;
    }
    Ok((sha256_hex_digest(&hasher.finalize()), lines, byte_len))
}

/// `sem/<id>.jsonl` 파일의 `(sha256_hex, data_rows, byte_len)` 을 반환한다 (`_meta` 1행 제외).
pub fn hash_sem_file(law_id: &str, path: &Path) -> Result<SemManifestEntry, String> {
    let (sha, total_lines, byte_len) = hash_file_stream(path)?;
    Ok(SemManifestEntry {
        law_id: law_id.to_string(),
        sem_sha256: sha,
        rows: total_lines.saturating_sub(1),
        byte_len,
    })
}

/// 정렬된 `sem` 매니페스트 엔트리들의 도메인 분리 머클 루트(SHA-256 hex)를 계산한다.
pub fn merkle_root_sem(entries: &[SemManifestEntry]) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-sem-manifest-v1\n");
    for e in entries {
        h.update(e.law_id.as_bytes());
        h.update(b"\t");
        h.update(e.sem_sha256.as_bytes());
        h.update(b"\t");
        h.update(e.rows.to_string().as_bytes());
        h.update(b"\t");
        h.update(e.byte_len.to_string().as_bytes());
        h.update(b"\n");
    }
    sha256_hex_digest(&h.finalize())
}

/// 정렬된 `shards` 매니페스트 엔트리들의 도메인 분리 머클 루트(SHA-256 hex)를 계산한다.
pub fn merkle_root_shards(entries: &[ShardManifestEntry]) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-shards-manifest-v1\n");
    for e in entries {
        h.update(e.shard_file.as_bytes());
        h.update(b"\t");
        h.update(e.sha256.as_bytes());
        h.update(b"\t");
        h.update(e.rows.to_string().as_bytes());
        h.update(b"\t");
        h.update(e.byte_len.to_string().as_bytes());
        h.update(b"\n");
    }
    sha256_hex_digest(&h.finalize())
}

fn next_tmp_seq() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

/// 임시 파일(`.tmp-<pid>-<seq>`)에 쓴 뒤 `sync_all` + `rename` 으로 원자적 교체한다 (`INV-07`).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(format!(".tmp-{}-{}", std::process::id(), next_tmp_seq()));
    let tmp_path = Path::new(&tmp);
    let res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(tmp_path)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        f.write_all(bytes)
            .and_then(|_| f.flush())
            .and_then(|_| f.sync_all())
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        drop(f);
        fs::rename(tmp_path, path)
            .map_err(|e| format!("{} -> {}: {e}", tmp_path.display(), path.display()))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(tmp_path);
    }
    res
}

/// `sem/_manifest.jsonl` 을 `law_id` 오름차순으로 정렬해 원자적으로 기록하고 머클 루트를 반환한다.
pub fn write_sem_manifest(
    sem_dir: &Path,
    mut entries: Vec<SemManifestEntry>,
) -> Result<String, String> {
    entries.sort_by(|a, b| a.law_id.cmp(&b.law_id));
    entries.dedup_by(|b, a| {
        if a.law_id == b.law_id {
            // 동일 ID가 중복될 일은 없지만 방어적으로 뒤 항목을 남긴다.
            *a = b.clone();
            true
        } else {
            false
        }
    });
    let root = merkle_root_sem(&entries);
    let mut out = Vec::with_capacity(entries.len() * 140 + 160);
    let mut total_rows: u64 = 0;
    let mut total_bytes: u64 = 0;
    for e in &entries {
        total_rows += e.rows;
        total_bytes += e.byte_len;
        let v: Value = json!({
            "law_id": e.law_id,
            "sem_sha256": e.sem_sha256,
            "rows": e.rows,
            "byte_len": e.byte_len,
        });
        pyjson::write(&mut out, &v, Style::Std);
        out.push(b'\n');
    }
    let meta: Value = json!({
        "_merkle_root": root,
        "count": entries.len(),
        "total_rows": total_rows,
        "total_bytes": total_bytes,
    });
    pyjson::write(&mut out, &meta, Style::Std);
    out.push(b'\n');
    write_atomic(&sem_dir.join(SEM_MANIFEST_FILE), &out)?;
    Ok(root)
}

/// `shards/_manifest.jsonl` 을 `shard_file` 오름차순으로 정렬해 원자적으로 기록하고 머클 루트를 반환한다.
pub fn write_shards_manifest(
    shards_dir: &Path,
    mut entries: Vec<ShardManifestEntry>,
) -> Result<String, String> {
    entries.sort_by(|a, b| a.shard_file.cmp(&b.shard_file));
    entries.dedup_by(|b, a| {
        if a.shard_file == b.shard_file {
            *a = b.clone();
            true
        } else {
            false
        }
    });
    let root = merkle_root_shards(&entries);
    let mut out = Vec::with_capacity(entries.len() * 140 + 160);
    let mut total_rows: u64 = 0;
    let mut total_bytes: u64 = 0;
    for e in &entries {
        total_rows += e.rows;
        total_bytes += e.byte_len;
        let v: Value = json!({
            "shard_file": e.shard_file,
            "sha256": e.sha256,
            "rows": e.rows,
            "byte_len": e.byte_len,
        });
        pyjson::write(&mut out, &v, Style::Std);
        out.push(b'\n');
    }
    let meta: Value = json!({
        "_merkle_root": root,
        "count": entries.len(),
        "total_rows": total_rows,
        "total_bytes": total_bytes,
    });
    pyjson::write(&mut out, &meta, Style::Std);
    out.push(b'\n');
    write_atomic(&shards_dir.join(SHARDS_MANIFEST_FILE), &out)?;
    Ok(root)
}

/// `shards/` 디렉터리의 모든 데이터 샤드(`_` 접두 제외 `*.jsonl`)를 스캔해 `_manifest.jsonl` 을 갱신한다.
/// 준용 전파(`propagate_junyong`)가 샤드를 수정한 경우 최종 디스크 상태와 100% 일치시키기 위해 사용한다.
pub fn build_shards_manifest_from_dir(shards_dir: &Path) -> Result<(String, Vec<ShardManifestEntry>), String> {
    let mut entries = Vec::new();
    let rd = fs::read_dir(shards_dir).map_err(|e| format!("{}: {e}", shards_dir.display()))?;
    for e in rd {
        let e = e.map_err(|err| format!("{}: {err}", shards_dir.display()))?;
        let Ok(ft) = e.file_type() else { continue };
        if !ft.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().into_owned();
        if is_meta_jsonl(&name) {
            continue;
        }
        let is_jsonl = Path::new(&name)
            .extension()
            .map(|x| x.to_string_lossy().eq_ignore_ascii_case("jsonl"))
            .unwrap_or(false);
        if !is_jsonl {
            continue;
        }
        let (sha, rows, byte_len) = hash_file_stream(&e.path())?;
        entries.push(ShardManifestEntry {
            shard_file: name,
            sha256: sha,
            rows,
            byte_len,
        });
    }
    entries.sort_by(|a, b| a.shard_file.cmp(&b.shard_file));
    let root = write_shards_manifest(shards_dir, entries.clone())?;
    Ok((root, entries))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "klaw_sem_manifest_{tag}_{}_{}",
            std::process::id(),
            next_tmp_seq()
        ));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// INV-10 음성 대조: 입력 순서가 달라도(스레드 스케줄링 차이) 매니페스트 바이트와 머클 루트가 100% 동일해야 한다.
    #[test]
    fn inv10_negative_order_independent_byte_identical_manifests() {
        let d1 = tmp_dir("ord1");
        let d2 = tmp_dir("ord2");

        let e_a = SemManifestEntry {
            law_id: "000100".into(),
            sem_sha256: "aaaa".into(),
            rows: 3,
            byte_len: 120,
        };
        let e_b = SemManifestEntry {
            law_id: "000200".into(),
            sem_sha256: "bbbb".into(),
            rows: 5,
            byte_len: 250,
        };
        let e_c = SemManifestEntry {
            law_id: "000300".into(),
            sem_sha256: "cccc".into(),
            rows: 1,
            byte_len: 60,
        };

        let r1 = write_sem_manifest(&d1, vec![e_c.clone(), e_a.clone(), e_b.clone()]).unwrap();
        let r2 = write_sem_manifest(&d2, vec![e_b, e_c, e_a]).unwrap();
        assert_eq!(r1, r2);
        let b1 = fs::read(d1.join(SEM_MANIFEST_FILE)).unwrap();
        let b2 = fs::read(d2.join(SEM_MANIFEST_FILE)).unwrap();
        assert_eq!(b1, b2);

        let _ = fs::remove_dir_all(&d1);
        let _ = fs::remove_dir_all(&d2);
    }

    /// INV-10 양성 대조: 동일 바이트 길이의 3글자 치환 또는 법령 1건 삭제 시 항목 해시와 머클 루트가 즉시 달라진다.
    #[test]
    fn inv10_positive_same_byte_len_edit_and_delete_change_merkle_root() {
        let d = tmp_dir("pos");
        let f1 = d.join("L001.jsonl");
        let f2 = d.join("L002.jsonl");
        fs::write(&f1, "{\"_meta\":true}\n{\"txt\":\"abc\"}\n").unwrap();
        fs::write(&f2, "{\"_meta\":true}\n{\"txt\":\"xyz\"}\n").unwrap();

        let m1_a = hash_sem_file("L001", &f1).unwrap();
        let m1_b = hash_sem_file("L002", &f2).unwrap();
        assert_eq!(m1_a.rows, 1);
        let root_orig = write_sem_manifest(&d, vec![m1_a.clone(), m1_b.clone()]).unwrap();

        // 동일 바이트 길이 3글자 치환: "abc" -> "def"
        fs::write(&f1, "{\"_meta\":true}\n{\"txt\":\"def\"}\n").unwrap();
        let m2_a = hash_sem_file("L001", &f1).unwrap();
        assert_eq!(m1_a.byte_len, m2_a.byte_len);
        assert_ne!(m1_a.sem_sha256, m2_a.sem_sha256);
        let root_edited = write_sem_manifest(&d, vec![m2_a, m1_b.clone()]).unwrap();
        assert_ne!(root_orig, root_edited);

        // 법령 1건 삭제 시 머클 루트 변경 및 잔재 미포함
        let root_deleted = write_sem_manifest(&d, vec![m1_b]).unwrap();
        assert_ne!(root_orig, root_deleted);
        assert_ne!(root_edited, root_deleted);
        let content = fs::read_to_string(d.join(SEM_MANIFEST_FILE)).unwrap();
        assert!(!content.contains("L001"));
        assert!(content.contains("L002"));

        let _ = fs::remove_dir_all(&d);
    }

    /// `_manifest.jsonl` 등 언더스코어 접두 메타 파일은 샤드 열거에서 제외되어야 한다.
    #[test]
    fn shards_manifest_excludes_meta_jsonl_and_tracks_exact_counts() {
        let d = tmp_dir("shards");
        fs::write(d.join("norm-00.jsonl"), "{\"a\":1}\n{\"a\":2}\n").unwrap();
        fs::write(d.join("qty-01.jsonl"), "{\"q\":1}\n").unwrap();
        // 기존 _manifest.jsonl 이 있어도 자기 자신을 엔트리로 넣지 않는다.
        fs::write(d.join(SHARDS_MANIFEST_FILE), "{\"stale\":true}\n").unwrap();

        let (root1, entries1) = build_shards_manifest_from_dir(&d).unwrap();
        assert_eq!(entries1.len(), 2);
        assert_eq!(entries1[0].shard_file, "norm-00.jsonl");
        assert_eq!(entries1[0].rows, 2);
        assert_eq!(entries1[1].shard_file, "qty-01.jsonl");
        assert_eq!(entries1[1].rows, 1);

        // 재실행(캐시 히트 동일 조건) 시 바이트 동일
        let (root2, entries2) = build_shards_manifest_from_dir(&d).unwrap();
        assert_eq!(root1, root2);
        assert_eq!(entries1, entries2);

        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn stage0_repro_manifest_rejects_empty_duplicate_and_zero_byte_sem() {
        let d = tmp_dir("stage0_manifest");

        // 반례 1 (INV-03): 0건 엔트리 빈 매니페스트 공허 통과 금지
        let empty_res = write_sem_manifest(&d, Vec::new());
        assert!(
            empty_res.is_err(),
            "writing a 0-entry sem manifest must fail instead of vacuous pass"
        );

        // 반례 2 (INV-02): 중복 law_id 침묵 dedup 금지
        let dup_a = SemManifestEntry {
            law_id: "000100".into(),
            sem_sha256: "aaaa".into(),
            rows: 1,
            byte_len: 10,
        };
        let dup_b = SemManifestEntry {
            law_id: "000100".into(),
            sem_sha256: "bbbb".into(),
            rows: 2,
            byte_len: 20,
        };
        let dup_res = write_sem_manifest(&d, vec![dup_a, dup_b]);
        assert!(
            dup_res.is_err(),
            "duplicate law_id in sem manifest must return an error instead of silent dedup"
        );

        // 반례 3 (INV-05): 0바이트 빈 sem/<id>.jsonl 파일이 rows=0 정상 항목으로 통과하면 안 됨
        let empty_sem = d.join("EMPTY.jsonl");
        fs::write(&empty_sem, b"").unwrap();
        let empty_hash_res = hash_sem_file("EMPTY", &empty_sem);
        let _ = fs::remove_dir_all(&d);
        assert!(
            empty_hash_res.is_err(),
            "0-byte empty sem file (missing _meta header) must be rejected by hash_sem_file"
        );
    }
}
