//! `sem/_manifest.jsonl` 및 `shards/_manifest.jsonl` 결정적 머클 매니페스트 방출 (#35).
//!
//! 하위 소비자(`klaw-store ingest`)가 수만 개의 `sem/*.jsonl`·`shards/*.jsonl` 을
//! 다시 열어 해싱하지 않고 검증된 머클 루트로 내용 변경을 감지할 수 있도록,
//! 정렬된 `(id/file, sha256, rows, byte_len)` 레코드와 최종 `_merkle_root` 레코드를
//! 원자적 임시 파일 교체(`.tmp-<pid>-<seq>` + `sync_all` + `rename` + 부모 디렉터리 sync)로 기록한다.
//!
//! 참고: 단독 `klaw-rec` 실행(`crates/klaw-rec/src/main.rs`)이 `shards/` 디렉터리를 새로 덮어쓸 때는
//! 기존 `shards/_manifest.jsonl` 도 구 산출물과 함께 교체·정리되어야 낡은 매니페스트 잔류를 막을 수 있으므로,
//! `klaw-rec` 의 `stale_shards`/`commit_shards` 가 이를 함께 치우는 동작은 의도된 안전 방향이다.

use crate::pyjson::{self, Style};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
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

/// 파일을 스트리밍으로 읽어 `(sha256_hex, total_lines, byte_len, ends_with_newline, first_line_is_meta)` 를 반환한다.
fn hash_file_stream_detailed(
    path: &Path,
    count_sem_open: bool,
) -> Result<(String, u64, u64, bool, bool), String> {
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if count_sem_open {
        crate::sem::record_sem_file_open();
    }
    let mut reader = BufReader::with_capacity(64 * 1024, f);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut lines: u64 = 0;
    let mut byte_len: u64 = 0;
    let mut last_byte: Option<u8> = None;
    let mut first_line: Vec<u8> = Vec::new();
    let mut first_line_done = false;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        if !first_line_done {
            if let Some(pos) = chunk.iter().position(|&b| b == b'\n') {
                let take = pos.min(4096usize.saturating_sub(first_line.len()));
                first_line.extend_from_slice(&chunk[..take]);
                first_line_done = true;
            } else if first_line.len() < 4096 {
                let take = chunk.len().min(4096 - first_line.len());
                first_line.extend_from_slice(&chunk[..take]);
            }
        }
        hasher.update(chunk);
        byte_len += n as u64;
        lines += chunk.iter().filter(|&&b| b == b'\n').count() as u64;
        last_byte = chunk.last().copied();
    }
    let ends_nl = byte_len == 0 || last_byte == Some(b'\n');
    let first_is_meta = first_line_done
        && serde_json::from_slice::<Value>(&first_line)
            .ok()
            .and_then(|v| v.get("_meta").and_then(|m| m.as_bool()))
            == Some(true);
    Ok((
        sha256_hex_digest(&hasher.finalize()),
        lines,
        byte_len,
        ends_nl,
        first_is_meta,
    ))
}

/// `shards/*.jsonl` 등 일반 JSONL 파일을 스트리밍 해싱해 `(sha256_hex, total_lines, byte_len)` 을 반환한다.
pub fn hash_file_stream(path: &Path) -> Result<(String, u64, u64), String> {
    let (sha, lines, byte_len, ends_nl, _) = hash_file_stream_detailed(path, false)?;
    if byte_len > 0 && !ends_nl {
        return Err(format!(
            "{}: JSONL 파일 끝 개행이 없습니다(절단 의심)",
            path.display()
        ));
    }
    Ok((sha, lines, byte_len))
}

/// `sem/<id>.jsonl` 파일의 `(sha256_hex, data_rows, byte_len)` 을 반환한다 (`_meta` 1행 필수 검증).
pub fn hash_sem_file(law_id: &str, path: &Path) -> Result<SemManifestEntry, String> {
    let (sha, total_lines, byte_len, ends_nl, first_is_meta) =
        hash_file_stream_detailed(path, true)?;
    if byte_len == 0 || total_lines == 0 {
        return Err(format!(
            "{}: 빈 sem 캐시 파일은 매니페스트에 수록할 수 없습니다 (INV-03/05)",
            path.display()
        ));
    }
    if !ends_nl {
        return Err(format!(
            "{}: sem 캐시 파일 끝 개행이 없습니다(절단 의심)",
            path.display()
        ));
    }
    if !first_is_meta {
        return Err(format!(
            "{}: 첫 줄 `_meta: true` 헤더가 없습니다",
            path.display()
        ));
    }
    Ok(SemManifestEntry {
        law_id: law_id.to_string(),
        sem_sha256: sha,
        rows: total_lines - 1,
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

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut tmp = target.as_os_str().to_os_string();
    tmp.push(format!(".tmp-{}-{}", std::process::id(), next_tmp_seq()));
    let tmp_path = Path::new(&tmp);
    let res = (|| -> Result<(), String> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(tmp_path)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        f.sync_all()
            .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        drop(f);
        fs::rename(tmp_path, target)
            .map_err(|e| format!("{} -> {}: {e}", tmp_path.display(), target.display()))?;
        #[cfg(unix)]
        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
            if let Ok(dir_f) = File::open(parent) {
                let _ = dir_f.sync_all();
            }
        }
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(tmp_path);
    }
    res
}

/// 디스크의 `sem/*.jsonl` 파일 집합이 이번 실행의 `entries` 집합과 100% 일치하는지 확인한다.
/// 부분 입력 실행으로 디스크에 다른 법령의 `sem/*.jsonl` 이 더 남아 있는 경우 `Ok(false)` 를 반환한다.
pub fn sem_dir_matches_entries(
    sem_dir: &Path,
    entries: &[SemManifestEntry],
) -> Result<bool, String> {
    let expected: BTreeSet<String> = entries
        .iter()
        .map(|e| format!("{}.jsonl", e.law_id))
        .collect();
    let mut actual: BTreeSet<String> = BTreeSet::new();
    let rd = fs::read_dir(sem_dir).map_err(|e| format!("{}: {e}", sem_dir.display()))?;
    for ent in rd {
        let ent = ent.map_err(|e| format!("{}: {e}", sem_dir.display()))?;
        let os_name = ent.file_name();
        let name = os_name
            .to_str()
            .ok_or_else(|| format!("비UTF-8 sem 항목 거부: {}", ent.path().display()))?;
        if is_meta_jsonl(name) || !name.ends_with(".jsonl") {
            continue;
        }
        if ent.path().is_file() {
            actual.insert(name.to_string());
        }
    }
    Ok(actual == expected)
}

/// `sem/_manifest.jsonl` 을 `law_id` 오름차순으로 정렬해 원자적으로 기록하고 머클 루트를 반환한다.
/// 0건 입력(`INV-03`)과 중복 `law_id`(`INV-02`)는 명시적 오류로 거부한다.
pub fn write_sem_manifest(
    sem_dir: &Path,
    mut entries: Vec<SemManifestEntry>,
) -> Result<String, String> {
    if entries.is_empty() {
        return Err("빈 sem 매니페스트(0건)는 기록할 수 없습니다 (INV-03)".to_string());
    }
    entries.sort_by(|a, b| a.law_id.cmp(&b.law_id));
    for pair in entries.windows(2) {
        if pair[0].law_id == pair[1].law_id {
            return Err(format!(
                "중복 law_id 가 sem 매니페스트에 존재합니다 (INV-02): {}",
                pair[0].law_id
            ));
        }
    }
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
/// 중복 `shard_file`(`INV-02`)은 명시적 오류로 거부한다.
pub fn write_shards_manifest(
    shards_dir: &Path,
    mut entries: Vec<ShardManifestEntry>,
) -> Result<String, String> {
    entries.sort_by(|a, b| a.shard_file.cmp(&b.shard_file));
    for pair in entries.windows(2) {
        if pair[0].shard_file == pair[1].shard_file {
            return Err(format!(
                "중복 shard_file 이 shards 매니페스트에 존재합니다 (INV-02): {}",
                pair[0].shard_file
            ));
        }
    }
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

/// 준용 전파 등으로 디스크의 `shards/*.jsonl` 이 직접 갱신된 뒤 최종 디스크 상태를 스캔해
/// `shards/_manifest.jsonl` 을 기록한다. `file_type` 실패·비UTF-8 이름·심볼릭 링크 샤드는 침묵 제외 대신 오류로 전파한다.
pub fn build_shards_manifest_from_dir(
    shards_dir: &Path,
) -> Result<(String, Vec<ShardManifestEntry>), String> {
    let rd = fs::read_dir(shards_dir).map_err(|e| format!("{}: {e}", shards_dir.display()))?;
    let mut entries = Vec::new();
    for e in rd {
        let e = e.map_err(|e| format!("{}: {e}", shards_dir.display()))?;
        let os_name = e.file_name();
        let name = os_name
            .to_str()
            .ok_or_else(|| format!("비UTF-8 샤드 항목 거부: {}", e.path().display()))?
            .to_string();
        if is_meta_jsonl(&name) {
            continue;
        }
        let is_jsonl = Path::new(&name)
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| x.eq_ignore_ascii_case("jsonl"));
        if !is_jsonl {
            continue;
        }
        // 정규 샤드 이름(`{norm,qty,def,dl}-NN.jsonl`, NN=00..63) 밖의 jsonl 은
        // 매니페스트에 실어 정당화하지 않는다. 숨김 이름·대문자 확장자·비정규 접미사는
        // 소비자(`klaw-norm`)와 같은 계약으로 오류로 드러낸다 (#856).
        let regular = ["norm", "qty", "def", "dl"].iter().any(|pre| {
            name.strip_prefix(&format!("{pre}-"))
                .and_then(|r| r.strip_suffix(".jsonl"))
                .is_some_and(|sfx| {
                    sfx.len() == 2
                        && sfx.bytes().all(|c| c.is_ascii_digit())
                        && sfx.parse::<usize>().is_ok_and(|n| n < 64)
                })
        });
        if !regular {
            return Err(format!(
                "비정규 샤드 파일 이름은 매니페스트에 실을 수 없습니다 (INV-02/03): {}",
                e.path().display()
            ));
        }
        let ft = e
            .file_type()
            .map_err(|err| format!("{}: {err}", e.path().display()))?;
        if !ft.is_file() {
            return Err(format!(
                "정규 파일이 아닌 샤드 항목은 허용되지 않습니다 (INV-05): {}",
                e.path().display()
            ));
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
            sem_sha256: "a".repeat(64),
            rows: 3,
            byte_len: 120,
        };
        let e_b = SemManifestEntry {
            law_id: "000200".into(),
            sem_sha256: "b".repeat(64),
            rows: 5,
            byte_len: 250,
        };
        let e_c = SemManifestEntry {
            law_id: "000300".into(),
            sem_sha256: "c".repeat(64),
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
        assert!(sem_dir_matches_entries(&d, &[m1_a.clone(), m1_b.clone()]).unwrap());
        let root_orig = write_sem_manifest(&d, vec![m1_a.clone(), m1_b.clone()]).unwrap();

        // 동일 바이트 길이 3글자 치환: "abc" -> "def"
        fs::write(&f1, "{\"_meta\":true}\n{\"txt\":\"def\"}\n").unwrap();
        let m2_a = hash_sem_file("L001", &f1).unwrap();
        assert_eq!(m1_a.byte_len, m2_a.byte_len);
        assert_ne!(m1_a.sem_sha256, m2_a.sem_sha256);
        let root_edited = write_sem_manifest(&d, vec![m2_a, m1_b.clone()]).unwrap();
        assert_ne!(root_orig, root_edited);

        // 디스크에 L001.jsonl 이 남아 있는 상태에서 L002 1건만으로 대조하면 부분 실행 불일치(`false`) 감지
        assert!(!sem_dir_matches_entries(&d, std::slice::from_ref(&m1_b)).unwrap());

        // 법령 1건 삭제 시 머클 루트 변경 및 잔재 미포함
        fs::remove_file(&f1).unwrap();
        assert!(sem_dir_matches_entries(&d, std::slice::from_ref(&m1_b)).unwrap());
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
        fs::write(d.join(SHARDS_MANIFEST_FILE), "{\"stale\":true}\n").unwrap();

        let (root1, entries1) = build_shards_manifest_from_dir(&d).unwrap();
        assert_eq!(entries1.len(), 2);
        assert_eq!(entries1[0].shard_file, "norm-00.jsonl");
        assert_eq!(entries1[0].rows, 2);
        assert_eq!(entries1[1].shard_file, "qty-01.jsonl");
        assert_eq!(entries1[1].rows, 1);

        let (root2, entries2) = build_shards_manifest_from_dir(&d).unwrap();
        assert_eq!(root1, root2);
        assert_eq!(entries1, entries2);

        let _ = fs::remove_dir_all(&d);
    }

    /// INV-10 음성 대조: 비정규 jsonl 이름은 매니페스트에 실어 정당화하지 않는다.
    /// `!regular` 검사를 끄면(뮤턴트 M5) 이 시험이 실패해야 한다.
    #[test]
    fn shards_manifest_rejects_nonregular_jsonl_names() {
        for bad in [
            "norm-backup.jsonl",
            "norm-1.jsonl",
            "norm-64.jsonl",
            ".norm-00.jsonl",
            "..norm-00.jsonl",
            "NORM-00.JSONL",
            "keep.jsonl",
        ] {
            let d = tmp_dir("nonregular");
            fs::write(d.join("norm-00.jsonl"), "{\"a\":1}\n").unwrap();
            fs::write(d.join(bad), "{\"a\":1}\n").unwrap();
            let err = build_shards_manifest_from_dir(&d)
                .expect_err(&format!("{bad} 가 매니페스트에 실렸다"));
            assert!(err.contains("비정규 샤드"), "{bad}: {err}");
            let _ = fs::remove_dir_all(&d);
        }
        // 양성 대조: 정규 이름만 있으면 매니페스트를 만든다.
        let d = tmp_dir("regular_only");
        fs::write(d.join("norm-00.jsonl"), "{\"a\":1}\n").unwrap();
        let (_, entries) = build_shards_manifest_from_dir(&d).unwrap();
        assert_eq!(entries.len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn stage0_repro_manifest_rejects_empty_duplicate_and_zero_byte_sem() {
        let d = tmp_dir("stage0_manifest");

        let empty_res = write_sem_manifest(&d, Vec::new());
        assert!(
            empty_res.is_err(),
            "writing a 0-entry sem manifest must fail instead of vacuous pass"
        );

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

        let empty_sem = d.join("EMPTY.jsonl");
        fs::write(&empty_sem, b"").unwrap();
        let empty_hash_res = hash_sem_file("EMPTY", &empty_sem);
        assert!(
            empty_hash_res.is_err(),
            "0-byte empty sem file (missing _meta header) must be rejected by hash_sem_file"
        );

        let no_nl = d.join("TRUNC.jsonl");
        fs::write(&no_nl, b"{\"_meta\":true}\n{\"x\":1}").unwrap();
        assert!(
            hash_sem_file("TRUNC", &no_nl).is_err(),
            "truncated sem file without trailing newline must be rejected"
        );
        let _ = fs::remove_dir_all(&d);
    }
}
