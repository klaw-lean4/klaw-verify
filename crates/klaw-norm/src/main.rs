//! klaw-norm: ksemcheck.run_checks + group_conflicts 를 Rust 로. 입력은 OUT/shards/{norm,qty,def,dl}-NN.jsonl,
//! 출력은 stage_norm_checks 가 쓰는 *.jsonl 과 통계(check_stats.json).
//! 지원 범위는 Unix 다(파일 잠금 flock·read_exact_at 사용). 비Unix 에서는 아래 compile_error 로 드러낸다.
#[cfg(not(unix))]
compile_error!("klaw-norm 은 Unix 전용이다 (flock·read_exact_at 사용)");
mod bucket_cache;
mod difflib;
mod group;
mod norm;
mod other;
mod py;
mod pytables;
mod qty;
mod rec;
mod shard;

use py::Obj;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const USAGE: &str =
    "사용: klaw-norm check --shards DIR --out DIR [--jobs N] [--full] [--cache-dir DIR]";
const NORM_SRC_HASH: &str = env!("KLAW_NORM_SRC_HASH");

fn die(msg: &str) -> ! {
    eprintln!("{msg}\n{USAGE}");
    std::process::exit(2);
}

/// 정규 샤드 이름(`{prefix}-NN.jsonl`, NN=00..63)인지 본다. 생산자(`klaw-sem`)가 만드는 유일한 모양이다.
fn is_regular_shard_name(name: &str, prefix: &str) -> bool {
    let Some(suffix) = name
        .strip_prefix(&format!("{prefix}-"))
        .and_then(|r| r.strip_suffix(".jsonl"))
    else {
        return false;
    };
    suffix.len() == 2
        && suffix.bytes().all(|c| c.is_ascii_digit())
        && suffix.parse::<usize>().is_ok_and(|n| n < 64)
}

/// 샤드로 보이는 이름인지 본다. 숨김 이름·대문자 접두사/확장자도 샤드 시도로 보고 침묵 제외하지 않는다.
/// 생산자(`build_shards_manifest_from_dir`)는 확장자가 정확히 `jsonl` 인 파일만 보지만, 소비자는
/// `.jsonl` 뒤에 꼬리가 붙은 이름(`norm-00.jsonl.bak`·말미 공백)도 샤드 시도로 보아 거부한다.
/// 이 엄격도는 의도한 fail-closed 다 — 샤드 백업·변형 이름을 침묵으로 건너뛰지 않으며,
/// 파이프라인 산출물(`_manifest.jsonl.tmp-*`·`.complete`)과는 겹치지 않는다 (#856).
fn looks_like_shard_name(name: &str, prefix: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    // 선행 점이 몇 개든 숨김 샤드 시도로 본다 (..norm-00.jsonl 침묵 제외 금지).
    let base = lower.trim_start_matches('.');
    // `.jsonl` 뒤에 꼬리가 붙은 이름(`norm-00.jsonl.bak`·말미 공백)도 샤드 시도로 본다.
    base.starts_with(&format!("{prefix}-")) && base.contains(".jsonl")
}

/// 샤드 디렉터리의 계약 밖 JSONL 을 거부한다 (#856 잔여).
/// 생산자(`build_shards_manifest_from_dir`)는 `_` 메타를 뺀 모든 `*.jsonl`(대소문자 무시)이
/// 정규 샤드 이름이 아니면 매니페스트에 싣지 않고 오류로 드러내는데, 소비자가 종류 접두사가
/// 맞는 파일만 훑으면 미지 종류(`foo-00.jsonl`)·무관 이름(`keep.jsonl`)·구분자 변형
/// (`norm_00.jsonl`)이 매니페스트가 있어도 침묵으로 버려져 데이터가 소실된다.
/// 매니페스트로 보이는 변형 이름(`_manifest.JSONL`·`._manifest.jsonl`)도 검증 우회라 거부한다.
/// `_` 접두 메타 JSONL 과 비JSONL 파일(`keep.txt`)은 생산자 계약대로 허용한다.
fn reject_noncontract_jsonl(dir: &Path) {
    let rd = fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    for e in rd {
        let e = e.unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        let name = e.file_name();
        let Some(n) = name.to_str() else {
            // 생산자(`build_shards_manifest_from_dir`)는 확장자와 무관하게 비UTF-8 항목을 거부한다 (#856).
            // `.jsonl` 이름만 보던 종전 검사는 `keep\xff` 같은 비JSONL 비UTF-8 이름을 침묵으로
            // 건너뛰어 생산자 계약과 비대칭이었다.
            panic!("샤드 항목 이름이 UTF-8 이 아니다: {}", e.path().display());
        };
        if n == "_manifest.jsonl" {
            continue;
        }
        let lower = n.to_ascii_lowercase();
        if lower.trim_start_matches('.') == "_manifest.jsonl" {
            panic!(
                "매니페스트로 보이는 비정규 이름이다 (정규 이름 _manifest.jsonl 만 허용): {}",
                e.path().display()
            );
        }
        if ["norm", "qty", "def", "dl"]
            .iter()
            .any(|pre| is_regular_shard_name(n, pre))
        {
            continue;
        }
        if n.starts_with('_') && lower.ends_with(".jsonl") {
            continue;
        }
        if lower.ends_with(".jsonl") {
            panic!(
                "샤드 계약 밖 JSONL 파일이다 (정규 샤드 {{norm,qty,def,dl}}-NN.jsonl, NN=00..63, 또는 _ 메타만 허용): {}",
                e.path().display()
            );
        }
    }
}

/// 샤드 파일 목록. 정규 이름 밖의 샤드형 파일은 읽지도 버리지도 않고 오류로 드러낸다 (#856).
/// 비정규 이름(`norm-1`·`norm-001`·`norm-64`·`norm-backup`)을 함께 읽으면 같은 줄이 이중 계수되고,
/// 대문자 확장자·숨김 이름은 침묵 소실되기 때문이다. 읽기 오류·비UTF-8 이름·일반 파일이 아닌 항목도 드러낸다 (#758).
fn shard_files(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    let rd = fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    for e in rd {
        let e = e.unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        let name = e.file_name();
        let Some(n) = name.to_str() else {
            // 접두사·확장자가 맞는 비UTF-8 이름은 침묵 제외하지 않는다
            let bytes: Vec<u8> = name
                .as_encoded_bytes()
                .iter()
                .map(|b| b.to_ascii_lowercase())
                .collect();
            let mut base: &[u8] = &bytes;
            while let Some(rest) = base.strip_prefix(b".") {
                base = rest;
            }
            if base.starts_with(format!("{prefix}-").as_bytes()) && base.ends_with(b".jsonl") {
                panic!("샤드 파일 이름이 UTF-8 이 아니다: {}", e.path().display());
            }
            continue;
        };
        if !looks_like_shard_name(n, prefix) {
            continue;
        }
        if !is_regular_shard_name(n, prefix) {
            panic!(
                "비정규 샤드 파일 이름이다 (정규 이름 {prefix}-NN.jsonl, NN=00..63 만 허용): {}",
                e.path().display()
            );
        }
        // symlink_metadata(lstat)로 본다. fs::metadata(stat)는 심볼릭 링크를 따라가
        // 생산자가 거부하는 링크 샤드를 정당화하고, 끊어진 링크는 NotFound로 가린다 (INV-05).
        let md = fs::symlink_metadata(e.path())
            .unwrap_or_else(|err| panic!("{}: {err}", e.path().display()));
        if !md.file_type().is_file() {
            panic!("샤드가 일반 파일이 아니다: {}", e.path().display());
        }
        v.push(e.path());
    }
    v.sort();
    v
}

/// 생산자 매니페스트(`shards/_manifest.jsonl`)가 있으면 발견된 샤드 집합·건수·해시와 정확히 대조한다 (#856).
/// 매니페스트가 없으면 `false`를 돌려준다(수동 견본·`klaw-rec` 단독 산출물처럼 매니페스트 없는 입력).
/// 단, 샤드가 하나도 없는데 매니페스트도 없으면 호출자가 공허 통과(INV-03)로 거부한다.
/// 종류가 통째로 빠지거나 파일이 추가·절단·교체된 입력은 여기서 오류로 드러난다.
fn validate_shard_manifest(dir: &Path, discovered: &[PathBuf]) -> bool {
    let manifest = dir.join("_manifest.jsonl");
    // symlink_metadata(lstat)로 본다. fs::metadata(stat)는 끊어진 심볼릭 링크에서
    // NotFound를 돌려줘 매니페스트가 없는 것으로 침묵 통과시키고(INV-03/05),
    // 외부 파일을 가리키는 링크 매니페스트도 정당화한다. lstat의 NotFound만이
    // 디렉터리 항목 자체의 부재를 뜻한다.
    let md = match fs::symlink_metadata(&manifest) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(e) => panic!("{}: {e}", manifest.display()),
    };
    if !md.file_type().is_file() {
        panic!(
            "샤드 매니페스트가 일반 파일이 아니다: {}",
            manifest.display()
        );
    }
    let text =
        fs::read_to_string(&manifest).unwrap_or_else(|e| panic!("{}: {e}", manifest.display()));
    let mut entries: Vec<(String, String, u64, u64)> = Vec::new();
    let mut meta: Option<serde_json::Value> = None;
    for (i, line) in text.lines().enumerate() {
        if line.is_empty() {
            panic!(
                "샤드 매니페스트 {}행이 비어 있다: {}",
                i + 1,
                manifest.display()
            );
        }
        let v: serde_json::Value = serde_json::from_str(line).unwrap_or_else(|e| {
            panic!(
                "샤드 매니페스트 {}행 JSON 오류 ({e}): {}",
                i + 1,
                manifest.display()
            )
        });
        if v.get("_merkle_root").is_some() {
            if meta.is_some() {
                panic!(
                    "샤드 매니페스트 머클 메타가 중복됐다: {}",
                    manifest.display()
                );
            }
            meta = Some(v);
            continue;
        }
        if meta.is_some() {
            panic!(
                "샤드 매니페스트 머클 메타 뒤에 항목이 있다: {}",
                manifest.display()
            );
        }
        let get_str = |k: &str| {
            v.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or_else(|| {
                    panic!(
                        "샤드 매니페스트 {}행 {k} 가 문자열이 아니다: {}",
                        i + 1,
                        manifest.display()
                    )
                })
                .to_string()
        };
        let get_u64 = |k: &str| {
            v.get(k).and_then(|x| x.as_u64()).unwrap_or_else(|| {
                panic!(
                    "샤드 매니페스트 {}행 {k} 가 음이 아닌 정수가 아니다: {}",
                    i + 1,
                    manifest.display()
                )
            })
        };
        entries.push((
            get_str("shard_file"),
            get_str("sha256"),
            get_u64("rows"),
            get_u64("byte_len"),
        ));
    }
    let meta = meta
        .unwrap_or_else(|| panic!("샤드 매니페스트에 머클 메타가 없다: {}", manifest.display()));
    // 항목은 shard_file 오름차순·중복 없음·정규 이름이어야 한다 (생산자 계약).
    for w in entries.windows(2) {
        if w[0].0 >= w[1].0 {
            panic!(
                "샤드 매니페스트 항목이 오름차순이 아니거나 중복됐다: {} >= {}",
                w[0].0, w[1].0
            );
        }
    }
    for (name, sha, _, _) in &entries {
        if !["norm", "qty", "def", "dl"]
            .iter()
            .any(|pre| is_regular_shard_name(name, pre))
        {
            panic!("샤드 매니페스트에 비정규 샤드 이름이 있다: {name}");
        }
        if sha.len() != 64
            || !sha
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            panic!("샤드 매니페스트 sha256 모양이 잘못됐다: {name}");
        }
    }
    let meta_u64 = |k: &str| {
        meta.get(k).and_then(|x| x.as_u64()).unwrap_or_else(|| {
            panic!(
                "샤드 매니페스트 메타 {k} 가 음이 아닌 정수가 아니다: {}",
                manifest.display()
            )
        })
    };
    let total_rows: u64 = entries.iter().map(|e| e.2).sum();
    let total_bytes: u64 = entries.iter().map(|e| e.3).sum();
    if meta_u64("count") != entries.len() as u64
        || meta_u64("total_rows") != total_rows
        || meta_u64("total_bytes") != total_bytes
    {
        panic!(
            "샤드 매니페스트 메타 건수·합계가 항목과 어긋난다: {}",
            manifest.display()
        );
    }
    // 머클 루트 재계산 (생산자 `klaw-sem` manifest 와 같은 도메인 분리 해시).
    let root = {
        let mut h = Sha256::new();
        h.update(b"klaw-shards-manifest-v1\n");
        for (name, sha, rows, byte_len) in &entries {
            h.update(name.as_bytes());
            h.update(b"\t");
            h.update(sha.as_bytes());
            h.update(b"\t");
            h.update(rows.to_string().as_bytes());
            h.update(b"\t");
            h.update(byte_len.to_string().as_bytes());
            h.update(b"\n");
        }
        let d = h.finalize();
        let mut s = String::with_capacity(64);
        for b in d {
            use std::fmt::Write as _;
            let _ = write!(&mut s, "{b:02x}");
        }
        s
    };
    if meta.get("_merkle_root").and_then(|x| x.as_str()) != Some(root.as_str()) {
        panic!(
            "샤드 매니페스트 머클 루트가 항목과 어긋난다: {}",
            manifest.display()
        );
    }
    // 발견 집합과 정확히 같아야 한다. 빠진 종류·추가 파일이 침묵으로 통과하지 않는다.
    let mut found: Vec<String> = discovered
        .iter()
        .map(|p| {
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    found.sort();
    let listed: Vec<String> = entries.iter().map(|e| e.0.clone()).collect();
    if found != listed {
        panic!(
            "샤드 집합이 매니페스트와 어긋난다 (매니페스트 {listed:?}, 실제 {found:?}): {}",
            dir.display()
        );
    }
    // 파일별 해시·줄 수·크기 대조. 병렬로 읽고 이름순 첫 오류를 결정적으로 보고한다.
    let errors: Vec<Option<String>> = entries
        .par_iter()
        .map(|(name, sha, rows, byte_len)| {
            let path = dir.join(name);
            let mut file = match File::open(&path) {
                Ok(f) => f,
                Err(e) => return Some(format!("{}: {e}", path.display())),
            };
            let mut hasher = Sha256::new();
            let mut buf = [0u8; 64 * 1024];
            let (mut nbytes, mut nrows) = (0u64, 0u64);
            loop {
                match std::io::Read::read(&mut file, &mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        hasher.update(&buf[..n]);
                        nbytes += n as u64;
                        nrows += buf[..n].iter().filter(|&&c| c == b'\n').count() as u64;
                    }
                    Err(e) => return Some(format!("{}: {e}", path.display())),
                }
            }
            let d = hasher.finalize();
            let mut got = String::with_capacity(64);
            for b in d {
                use std::fmt::Write as _;
                let _ = write!(&mut got, "{b:02x}");
            }
            if got != *sha || nrows != *rows || nbytes != *byte_len {
                return Some(format!(
                    "샤드 내용이 매니페스트와 어긋난다 (sha256 {got} 대 {sha}, rows {nrows} 대 {rows}, byte_len {nbytes} 대 {byte_len}): {}",
                    path.display()
                ));
            }
            None
        })
        .collect();
    if let Some(Some(msg)) = errors.into_iter().find(|e| e.is_some()) {
        panic!("{msg}");
    }
    true
}

fn bw(p: &Path) -> BufWriter<File> {
    BufWriter::with_capacity(
        1 << 16,
        File::create(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())),
    )
}

fn flush(w: &mut BufWriter<File>, what: &str) {
    w.flush()
        .unwrap_or_else(|e| panic!("{what} 쓰기 실패: {e}"));
    w.get_ref()
        .sync_all()
        .unwrap_or_else(|e| panic!("{what} 동기화 실패: {e}"));
}

#[derive(Clone, Copy, PartialEq)]
enum T {
    Norm,
    Qty,
    Def,
    Dl,
}

struct TaskOut {
    stats: norm::Stats,
    n: u64,
    dl_truncated: u64,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct BucketMeta {
    group_size: Vec<(u64, u64)>,
    sig_pairs: u64,
    capped_pairs: u64,
    amb: u64,
    conflicts: u64,
    resolved: u64,
    #[serde(default)]
    abstained: u64,
    certs: u64,
    max_group: usize,
    n_qty: u64,
    n_def: u64,
    n_dl: u64,
    #[serde(default)]
    dl_truncated: u64,
}

#[derive(Default, Clone)]
struct BucketFiles {
    norm: Option<PathBuf>,
    qty: Option<PathBuf>,
    def: Option<PathBuf>,
    dl: Option<PathBuf>,
}

const BUCKET_PAYLOAD_MAGIC: &[u8; 8] = b"KWNBP01\0";
const MAX_BUCKET_META_BYTES: usize = 16 * 1024 * 1024;

fn bucket_channel_exts(full: bool) -> &'static [&'static str] {
    if full {
        &[
            "cs", "cf", "side", "rs", "rf", "ce", "ab", "qty", "def", "dl",
        ]
    } else {
        &["cs", "side", "rs", "ab", "qty", "def", "dl"]
    }
}

fn bucket_tmp_file(tmp: &Path, b: usize, ext: &str) -> PathBuf {
    tmp.join(format!("b{b:02}.{ext}"))
}

fn parse_standard_bucket_index(path: &Path, prefix: &str) -> Option<usize> {
    let name = path.file_name()?.to_str()?;
    let suffix = name
        .strip_prefix(&format!("{prefix}-"))?
        .strip_suffix(".jsonl")?;
    if suffix.len() != 2 || !suffix.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let b: usize = suffix.parse().ok()?;
    (b < bucket_cache::EXPECTED_BUCKETS).then_some(b)
}

/// 존재하는 샤드 파일의 SHA-256 16진 문자열. 부재 파일(`""`)과 읽기 실패를 혼동해 과소 무효화되지 않도록 읽기 실패 시 즉시 중단한다.
fn sha256_file_strict(path: &Path) -> String {
    let mut file = File::open(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let d = hasher.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn cleanup_bucket_tmp(tmp: &Path, b: usize, full: bool) {
    for &ext in bucket_channel_exts(full) {
        let _ = fs::remove_file(bucket_tmp_file(tmp, b, ext));
    }
}

use std::io::Read;

fn copy_exact_stream(r: &mut dyn Read, w: &mut impl Write, mut rem: u64) -> Result<(), String> {
    let mut buf = [0u8; 64 * 1024];
    while rem > 0 {
        let want = (rem as usize).min(buf.len());
        match r.read(&mut buf[..want]) {
            Ok(0) => return Err("unexpected EOF while streaming channel payload".into()),
            Ok(n) => {
                w.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                rem -= n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn store_bucket_payload_streaming(
    cdir: &Path,
    b: usize,
    sig: &str,
    meta: &BucketMeta,
    full: bool,
    tmp: &Path,
    nonempty_mask: u16,
) -> Result<(), String> {
    let meta_bytes = serde_json::to_vec(meta).map_err(|e| format!("meta encode: {e}"))?;
    if meta_bytes.len() > MAX_BUCKET_META_BYTES {
        return Err(format!("meta too large: {}", meta_bytes.len()));
    }
    let exts = bucket_channel_exts(full);
    let mut channels: Vec<Option<(PathBuf, u64)>> = Vec::with_capacity(exts.len());
    let mut payload_len: u64 = 8 + 1 + 4 + (meta_bytes.len() as u64);
    for (ci, &ext) in exts.iter().enumerate() {
        payload_len = payload_len
            .checked_add(8)
            .ok_or_else(|| "payload header overflow".to_string())?;
        if (nonempty_mask & (1u16 << ci)) != 0 {
            let p = bucket_tmp_file(tmp, b, ext);
            let len = fs::metadata(&p)
                .map_err(|e| format!("stat {}: {e}", p.display()))?
                .len();
            payload_len = payload_len
                .checked_add(len)
                .ok_or_else(|| "payload size overflow".to_string())?;
            channels.push(Some((p, len)));
        } else {
            channels.push(None);
        }
    }
    bucket_cache::store_bucket_streaming(cdir, b, sig, payload_len, |w| {
        w.write_all(BUCKET_PAYLOAD_MAGIC)
            .map_err(|e| e.to_string())?;
        w.write_all(&[u8::from(full)]).map_err(|e| e.to_string())?;
        w.write_all(&(meta_bytes.len() as u32).to_le_bytes())
            .map_err(|e| e.to_string())?;
        w.write_all(&meta_bytes).map_err(|e| e.to_string())?;
        let mut buf = [0u8; 64 * 1024];
        for ch in channels {
            match ch {
                Some((p, expected_len)) => {
                    w.write_all(&expected_len.to_le_bytes())
                        .map_err(|e| e.to_string())?;
                    let mut f = File::open(&p).map_err(|e| format!("open {}: {e}", p.display()))?;
                    let mut copied = 0u64;
                    loop {
                        match f.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => {
                                w.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                                copied += n as u64;
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(e) => return Err(format!("read {}: {e}", p.display())),
                        }
                    }
                    if copied != expected_len {
                        return Err(format!(
                            "channel {} size changed during streaming ({copied} != {expected_len})",
                            p.display()
                        ));
                    }
                }
                None => {
                    w.write_all(&0u64.to_le_bytes())
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(())
    })
}

fn decode_bucket_payload_streaming(
    r: &mut dyn Read,
    payload_len: u64,
    full: bool,
    tmp: &Path,
    b: usize,
) -> Result<(BucketMeta, u16), String> {
    let res = (|| -> Result<(BucketMeta, u16), String> {
        if payload_len < 13 {
            return Err("truncated bucket payload header".into());
        }
        let mut hdr = [0u8; 13];
        r.read_exact(&mut hdr)
            .map_err(|e| format!("payload header read: {e}"))?;
        if &hdr[..8] != BUCKET_PAYLOAD_MAGIC {
            return Err("invalid bucket payload magic".into());
        }
        if hdr[8] != u8::from(full) {
            return Err(format!(
                "full flag mismatch: {} != {}",
                hdr[8],
                u8::from(full)
            ));
        }
        let meta_len = u32::from_le_bytes([hdr[9], hdr[10], hdr[11], hdr[12]]) as usize;
        if meta_len > MAX_BUCKET_META_BYTES {
            return Err(format!("oversized bucket meta: {meta_len}"));
        }
        let mut consumed: u64 = 13u64
            .checked_add(meta_len as u64)
            .ok_or_else(|| "meta length overflow".to_string())?;
        if consumed > payload_len {
            return Err("truncated bucket meta".into());
        }
        let mut meta_buf = vec![0u8; meta_len];
        r.read_exact(&mut meta_buf)
            .map_err(|e| format!("truncated bucket meta: {e}"))?;
        let meta: BucketMeta = serde_json::from_slice(&meta_buf)
            .map_err(|e| format!("invalid bucket meta json: {e}"))?;

        let exts = bucket_channel_exts(full);
        let mut nonempty_mask = 0u16;
        for (ci, &ext) in exts.iter().enumerate() {
            consumed = consumed
                .checked_add(8)
                .ok_or_else(|| "channel len overflow".to_string())?;
            if consumed > payload_len {
                return Err(format!("truncated channel header ({ext})"));
            }
            let mut len_bytes = [0u8; 8];
            r.read_exact(&mut len_bytes)
                .map_err(|e| format!("truncated channel header ({ext}): {e}"))?;
            let raw_len = u64::from_le_bytes(len_bytes);
            let next_consumed = consumed
                .checked_add(raw_len)
                .ok_or_else(|| "channel data overflow".to_string())?;
            if next_consumed > payload_len {
                return Err(format!("truncated channel data ({ext})"));
            }
            if raw_len > 0 {
                nonempty_mask |= 1u16 << ci;
                let dst = bucket_tmp_file(tmp, b, ext);
                let mut w = bw(&dst);
                copy_exact_stream(r, &mut w, raw_len)
                    .map_err(|e| format!("stream {}: {e}", dst.display()))?;
                flush(&mut w, ext);
            }
            consumed = next_consumed;
        }
        if consumed != payload_len {
            return Err(format!(
                "trailing bytes in bucket payload: {consumed} != {payload_len}"
            ));
        }
        let mut extra = [0u8; 1];
        if r.read(&mut extra).map_err(|e| e.to_string())? != 0 {
            return Err("unexpected extra bytes past payload boundary".into());
        }
        Ok((meta, nonempty_mask))
    })();
    if res.is_err() {
        cleanup_bucket_tmp(tmp, b, full);
    }
    res
}

fn compute_bucket_into_tmp(
    b: usize,
    bf: &BucketFiles,
    tmp: &Path,
    full: bool,
) -> (BucketMeta, u16) {
    let mut meta = BucketMeta::default();
    if let Some(path) = &bf.norm {
        let p = path
            .to_str()
            .unwrap_or_else(|| panic!("샤드 경로가 UTF-8 이 아니다: {}", path.display()));
        let mut st = norm::Stats::default();
        let mut o = norm::NormOut {
            conf_strip: bw(&bucket_tmp_file(tmp, b, "cs")),
            conf_full: full.then(|| bw(&bucket_tmp_file(tmp, b, "cf"))),
            side: bw(&bucket_tmp_file(tmp, b, "side")),
            res_strip: bw(&bucket_tmp_file(tmp, b, "rs")),
            res_full: full.then(|| bw(&bucket_tmp_file(tmp, b, "rf"))),
            certs: full.then(|| bw(&bucket_tmp_file(tmp, b, "ce"))),
            abstain: bw(&bucket_tmp_file(tmp, b, "ab")),
        };
        norm::check_norm_shard(p, &mut st, &mut o);
        flush(&mut o.conf_strip, "conflicts 임시 파일");
        if let Some(w) = o.conf_full.as_mut() {
            flush(w, "conflicts.full 임시 파일");
        }
        flush(&mut o.side, "옆 기록 임시 파일");
        flush(&mut o.res_strip, "resolved 임시 파일");
        if let Some(w) = o.res_full.as_mut() {
            flush(w, "resolved.full 임시 파일");
        }
        if let Some(w) = o.certs.as_mut() {
            flush(w, "certs 임시 파일");
        }
        flush(&mut o.abstain, "abstained 임시 파일");
        meta.group_size = st.group_size;
        meta.sig_pairs = st.sig_pairs;
        meta.capped_pairs = st.capped_pairs;
        meta.amb = st.amb;
        meta.conflicts = st.conflicts;
        meta.resolved = st.resolved;
        meta.abstained = st.abstained;
        meta.certs = st.certs;
        meta.max_group = st.max_group;
    }
    if let Some(path) = &bf.qty {
        let p = path
            .to_str()
            .unwrap_or_else(|| panic!("샤드 경로가 UTF-8 이 아니다: {}", path.display()));
        let mut w = bw(&bucket_tmp_file(tmp, b, "qty"));
        meta.n_qty = other::check_qty_shard(p, &mut w);
        flush(&mut w, "quantity 임시 파일");
    }
    if let Some(path) = &bf.def {
        let p = path
            .to_str()
            .unwrap_or_else(|| panic!("샤드 경로가 UTF-8 이 아니다: {}", path.display()));
        let mut w = bw(&bucket_tmp_file(tmp, b, "def"));
        meta.n_def = other::check_def_shard(p, &mut w);
        flush(&mut w, "definition 임시 파일");
    }
    if let Some(path) = &bf.dl {
        let p = path
            .to_str()
            .unwrap_or_else(|| panic!("샤드 경로가 UTF-8 이 아니다: {}", path.display()));
        let mut w = bw(&bucket_tmp_file(tmp, b, "dl"));
        let (n, truncated) = other::check_dl_shard(p, &mut w);
        meta.n_dl = n;
        meta.dl_truncated = truncated;
        flush(&mut w, "farkas 임시 파일");
    }
    let exts = bucket_channel_exts(full);
    let mut nonempty_mask = 0u16;
    for (ci, &ext) in exts.iter().enumerate() {
        let p = bucket_tmp_file(tmp, b, ext);
        if let Ok(md) = fs::metadata(&p) {
            if md.len() > 0 {
                nonempty_mask |= 1u16 << ci;
            } else {
                let _ = fs::remove_file(&p);
            }
        }
    }
    (meta, nonempty_mask)
}

fn run_bucket_cached(
    b: usize,
    bf: &BucketFiles,
    tmp: &Path,
    full: bool,
    pack_cdir: Option<&Path>,
) -> (BucketMeta, u16, bool) {
    let Some(cdir) = pack_cdir else {
        let (meta, mask) = compute_bucket_into_tmp(b, bf, tmp, full);
        return (meta, mask, false);
    };
    let sha_opt = |opt: &Option<PathBuf>| -> String {
        opt.as_deref().map_or_else(String::new, sha256_file_strict)
    };
    let sig = bucket_cache::bucket_key(
        NORM_SRC_HASH,
        full,
        &sha_opt(&bf.norm),
        &sha_opt(&bf.qty),
        &sha_opt(&bf.def),
        &sha_opt(&bf.dl),
    );
    if let Some((meta, mask)) =
        bucket_cache::load_bucket_streaming(cdir, b, &sig, |reader, payload_len| {
            decode_bucket_payload_streaming(reader, payload_len, full, tmp, b)
        })
    {
        return (meta, mask, true);
    }
    let (meta, mask) = compute_bucket_into_tmp(b, bf, tmp, full);
    if let Err(e) = store_bucket_payload_streaming(cdir, b, &sig, &meta, full, tmp, mask) {
        eprintln!("[주의] klaw-norm: bucket_cache 저장 실패(bucket={b:02}): {e}");
    }
    (meta, mask, false)
}

fn run_task(t: T, path: &Path, tmp: &Path, k: usize, full: bool) -> TaskOut {
    let p = path
        .to_str()
        .unwrap_or_else(|| panic!("샤드 경로가 UTF-8 이 아니다: {}", path.display()));
    let f = |ext: &str| tmp.join(format!("{k:05}.{ext}"));
    let mut st = norm::Stats::default();
    let mut dl_truncated = 0u64;
    let n = match t {
        T::Norm => {
            let mut o = norm::NormOut {
                conf_strip: bw(&f("cs")),
                conf_full: full.then(|| bw(&f("cf"))),
                side: bw(&f("side")),
                res_strip: bw(&f("rs")),
                res_full: full.then(|| bw(&f("rf"))),
                certs: full.then(|| bw(&f("ce"))),
                abstain: bw(&f("ab")),
            };
            norm::check_norm_shard(p, &mut st, &mut o);
            // drop 의 flush 실패를 침묵하지 않는다 (#758)
            flush(&mut o.conf_strip, "conflicts 임시 파일");
            if let Some(w) = o.conf_full.as_mut() {
                flush(w, "conflicts.full 임시 파일");
            }
            flush(&mut o.side, "옆 기록 임시 파일");
            flush(&mut o.res_strip, "resolved 임시 파일");
            if let Some(w) = o.res_full.as_mut() {
                flush(w, "resolved.full 임시 파일");
            }
            if let Some(w) = o.certs.as_mut() {
                flush(w, "certs 임시 파일");
            }
            flush(&mut o.abstain, "abstained 임시 파일");
            0
        }
        T::Qty => {
            let mut w = bw(&f("o"));
            let n = other::check_qty_shard(p, &mut w);
            flush(&mut w, "quantity 임시 파일");
            n
        }
        T::Def => {
            let mut w = bw(&f("o"));
            let n = other::check_def_shard(p, &mut w);
            flush(&mut w, "definition 임시 파일");
            n
        }
        T::Dl => {
            let mut w = bw(&f("o"));
            let (n, truncated) = other::check_dl_shard(p, &mut w);
            dl_truncated = truncated;
            flush(&mut w, "farkas 임시 파일");
            n
        }
    };
    TaskOut {
        stats: st,
        n,
        dl_truncated,
    }
}

/// 임시 조각이 없으면 빠진 몫을 침묵 통과하지 않는다 (#758)
fn append(dst: &mut impl Write, src: &Path) {
    let mut f =
        File::open(src).unwrap_or_else(|e| panic!("임시 산출물이 없다 {}: {e}", src.display()));
    std::io::copy(&mut f, dst)
        .unwrap_or_else(|e| panic!("{} 이어 붙이기 실패: {e}", src.display()));
}

fn cache_sig_json() -> String {
    format!(
        "{{\"bin\":\"klaw-norm\",\"schema\":1,\"code_sem_hash\":\"{}\",\"sub_hashes\":{{}},\"data_hashes\":{{}}}}",
        env!("KLAW_NORM_CODE_SEM_HASH"),
    )
}

fn main() {
    // 비UTF-8 명령행 인자는 패닉이 아니라 명시적 사용법 오류(종료 코드 2)로 처리한다.
    // 실행 파일 경로(argv[0])는 검사 대상이 아니므로 비UTF-8 이름이어도 거부하지 않는다 (#886).
    let mut args_os = std::env::args_os();
    let mut args: Vec<String> = Vec::new();
    if let Some(prog) = args_os.next() {
        args.push(prog.to_string_lossy().into_owned());
    }
    for a in args_os {
        args.push(
            a.into_string()
                .unwrap_or_else(|_| die("명령행 인자가 UTF-8 이 아니다")),
        );
    }
    if args.len() >= 2 && args[1] == "--cache-sig" {
        if args.len() != 2 {
            die("--cache-sig 는 추가 인자를 받지 않는다");
        }
        println!("{}", cache_sig_json());
        return;
    }
    if args.len() == 2 && args[1] == "probe-ratio" {
        probe_ratio();
        return;
    }
    if args.len() == 2 && args[1] == "probe-qty" {
        probe_qty();
        return;
    }
    if args.len() < 2 || args[1] != "check" {
        die("check 하위 명령이 필요하다");
    }
    let (mut shards, mut out, mut jobs, mut full) =
        (None::<String>, None::<String>, None::<usize>, false);
    // 캐시 디렉터리는 환경 변수 기본값 위에 --cache-dir 가 덮는다. 빈 값은 캐시 끔이다.
    let mut cache_dir = std::env::var("KLAW_NORM_CACHE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let mut cache_dir_seen = false;
    let mut it = args[2..].iter().peekable();
    while let Some(a) = it.next() {
        let mut value = |name: &str| -> String {
            match it.next() {
                Some(v) if !v.starts_with("--") => v.clone(),
                _ => die(&format!("{name} 값이 없다")),
            }
        };
        match a.as_str() {
            "--shards" => {
                if shards.is_some() {
                    die("--shards 가 중복됐다");
                }
                shards = Some(value("--shards"));
            }
            "--out" => {
                if out.is_some() {
                    die("--out 이 중복됐다");
                }
                out = Some(value("--out"));
            }
            "--jobs" => {
                if jobs.is_some() {
                    die("--jobs 가 중복됐다");
                }
                let v = value("--jobs");
                let n: usize = v
                    .parse()
                    .unwrap_or_else(|_| die("--jobs 는 양의 정수여야 한다"));
                if n == 0 || n > 256 {
                    die("--jobs 는 1 이상 256 이하여야 한다");
                }
                jobs = Some(n);
            }
            "--full" => {
                if full {
                    die("--full 이 중복됐다");
                }
                full = true;
            }
            "--cache-dir" => {
                if cache_dir_seen {
                    die("--cache-dir 가 중복됐다");
                }
                cache_dir_seen = true;
                cache_dir = Some(value("--cache-dir")).filter(|v| !v.trim().is_empty());
            }
            _ => die(&format!("알 수 없는 인자: {a}")),
        }
    }
    let (Some(shards), Some(out)) = (shards, out) else {
        die("--shards 와 --out 이 필요하다");
    };
    let jobs = jobs.unwrap_or(1);
    let sd = PathBuf::from(shards);
    let od = PathBuf::from(out);
    let cd = cache_dir.map(PathBuf::from);
    run_checks_dir(&sd, &od, jobs, full, cd.as_deref());
}

/// 4종 샤드(`norm`, `qty`, `def`, `dl`)를 병렬 검사하고 전역 `Grouper` 를 선형 재실행해 결과를 기록한다.
/// 입력·출력 겹침 거부, 유일한 임시 디렉터리, staging 일괄 교체는 #758 경화를 따른다.
/// `cache_dir` 이 주어지고 모든 샤드가 표준 64-버킷 이름(`<kind>-00.jsonl`..`<kind>-63.jsonl`)을 따르면
/// 내용주소(SHA-256) 64-버킷 스트리밍 캐시(`<cache>/norm/bucket_<b>_<sig>.pack`)에서 미변경 버킷을 복원한다 (`#39`).
/// 비표준 접미사 샤드가 하나라도 섞이면 경고를 남기고 비캐시 샤드 순서 실행으로 폴백한다.
/// 반환값: 표준 64-버킷 경로에서는 `(캐시 적중 버킷 수, 새로 계산한 버킷 수)`(빈 버킷 포함 합계 64, 샤드 0건 빈 입력은 `(0, 0)`),
/// 비표준 샤드 폴백 경로에서는 `(0, 실행한 샤드 태스크 수)`.
pub fn run_checks_dir(
    sd: &Path,
    od: &Path,
    jobs: usize,
    full: bool,
    cache_dir: Option<&Path>,
) -> (usize, usize) {
    let sd_canon =
        fs::canonicalize(sd).unwrap_or_else(|e| panic!("샤드 디렉터리 {}: {e}", sd.display()));
    if !sd_canon.is_dir() {
        panic!("샤드 경로가 디렉터리가 아니다: {}", sd.display());
    }
    // 겹침 검사는 출력 디렉터리를 만들기 전에 한다. 거부하면서 입력 안에 빈 디렉터리를 남기지 않는다.
    // 아직 없는 중간 구성 요소가 입력 안에 놓였다가 `..` 로 빠져나가는 경로도 생성 전에 막는다 (#886).
    let od_resolved = resolve_lexical(od, Some(&sd_canon));
    if od_resolved == sd_canon
        || od_resolved.starts_with(&sd_canon)
        || sd_canon.starts_with(&od_resolved)
    {
        panic!("--shards 와 --out 이 겹친다");
    }
    // 입력 샤드 이름·하드링크 중복을 출력 디렉터리 생성 전에 검증해, 거부하면서
    // 빈 출력 폴더를 남기지 않는다. 잠금 뒤 본 열거에서 다시 확정한다 (#886).
    {
        let mut seen: HashSet<(u64, u64)> = HashSet::new();
        let mut discovered: Vec<PathBuf> = Vec::new();
        for pre in ["norm", "qty", "def", "dl"] {
            for p in shard_files(sd, pre) {
                let md = fs::metadata(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
                if !seen.insert((md.dev(), md.ino())) {
                    panic!("같은 샤드 파일이 두 이름으로 들어왔다: {}", p.display());
                }
                discovered.push(p);
            }
        }
        // 생산자 매니페스트가 있으면 샤드 집합·내용을 정확히 대조한다. 샤드가 하나도
        // 없는데 매니페스트(0건 기록)도 없으면 잘못 가리킨 빈 디렉터리를 0건 성공으로
        // 통과시키지 않는다 (INV-03, #856). 레코드 0건인 정상 견본은 생산자가
        // count=0 매니페스트를 남기므로 그대로 통과한다.
        reject_noncontract_jsonl(sd);
        let has_manifest = validate_shard_manifest(sd, &discovered);
        if discovered.is_empty() && !has_manifest {
            panic!(
                "샤드가 하나도 없고 생산자 매니페스트(_manifest.jsonl)도 없다 — 빈 디렉터리를 0건 성공으로 처리하지 않는다: {}",
                sd.display()
            );
        }
    }
    fs::create_dir_all(od).unwrap_or_else(|e| panic!("{}: {e}", od.display()));
    let od_canon = fs::canonicalize(od).unwrap_or_else(|e| panic!("{}: {e}", od.display()));
    // 입력과 출력이 겹치면 임시 디렉터리 정리가 입력을 지울 수 있다 (#758). 생성 뒤에도 다시 본다.
    if od_canon == sd_canon || od_canon.starts_with(&sd_canon) || sd_canon.starts_with(&od_canon) {
        panic!("--shards 와 --out 이 겹친다");
    }
    // 같은 출력 디렉터리로 동시에 실행해도 오래된 실행이 나중에 최신 결과를 덮지 않도록
    // 실행 전체를 출력 디렉터리 잠금으로 직렬화한다 (#886).
    let _run_lock = lock_dir(&od);
    // 작업 목록을 확정한다. 생산자는 레코드가 있는 종류만 샤드 파일을 만들므로
    // 종류 부재는 그 종류 레코드 0건인 정상 경로다(견본처럼 dl 이 없는 경우).
    // 네 종류가 모두 없는 입력은 생산자 매니페스트(count=0)가 있을 때만 레코드 0건인
    // 정상 견본으로 통과시킨다. 매니페스트 없는 빈 디렉터리는 위 사전 검사에서 이미
    // 거부했다 (#856). 부재 종류는 통계 missing_shard_kinds 에 남기고 경고를 찍는다.
    // 샤드 디렉터리 자체가 없으면 위 canonicalize 에서 이미 실패한다.
    let mut tasks: Vec<(T, PathBuf)> = Vec::new();
    let mut seen_files: HashSet<(u64, u64)> = HashSet::new();
    let mut missing_kinds: Vec<&str> = Vec::new();
    let mut input_snap: Vec<InputSnap> = Vec::new();
    for (t, pre) in [
        (T::Norm, "norm"),
        (T::Qty, "qty"),
        (T::Def, "def"),
        (T::Dl, "dl"),
    ] {
        let files = shard_files(&sd, pre);
        if files.is_empty() {
            missing_kinds.push(pre);
        }
        for p in files {
            // 정규화 경로가 아니라 파일 정체성(dev, ino)으로 중복을 잡는다. 하드링크로 같은 inode 를
            // 가리키는 두 이름도 중복이다. 같은 메타데이터로 입력 세대 스냅샷을 즉시 기록한다 (#886).
            let md = fs::metadata(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
            if !seen_files.insert((md.dev(), md.ino())) {
                panic!("같은 샤드 파일이 두 이름으로 들어왔다: {}", p.display());
            }
            input_snap.push(snap_from_md(t, p.clone(), &md));
            tasks.push((t, p));
        }
    }
    // 잠금 대기 중 입력 디렉터리가 바뀌었을 수 있다. 사전 검사는 출력 디렉터리를
    // 만들지 않고 거부하기 위한 것이고, 실제 작업 목록은 잠금 뒤에 다시 매니페스트와
    // 대조해 확정한다. 사전 검사 뒤 교체·추가·절단된 샤드가 침묵 통과하지 않는다.
    {
        let discovered: Vec<PathBuf> = tasks.iter().map(|(_, p)| p.clone()).collect();
        reject_noncontract_jsonl(sd);
        let has_manifest = validate_shard_manifest(sd, &discovered);
        if discovered.is_empty() && !has_manifest {
            panic!(
                "샤드가 하나도 없고 생산자 매니페스트(_manifest.jsonl)도 없다 — 빈 디렉터리를 0건 성공으로 처리하지 않는다: {}",
                sd.display()
            );
        }
    }
    if tasks.is_empty() {
        eprintln!(
            "경고: 샤드가 하나도 없다 (norm/qty/def/dl 모두 없음, 레코드 0건으로 처리): {}",
            sd.display()
        );
    }
    // 동시 실행이 서로의 임시 파일을 지우지 않게 유일한 임시 디렉터리를 새로 만든다 (#758)
    let tmp = {
        let mut made = None;
        for attempt in 0..100u32 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let cand = od.join(format!(
                ".klaw-norm-tmp-{}-{nanos}-{attempt}",
                std::process::id()
            ));
            match fs::create_dir(&cand) {
                Ok(()) => {
                    made = Some(cand);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("{}: {e}", cand.display()),
            }
        }
        made.expect("임시 디렉터리를 만들지 못했다")
    };
    // 패닉·실패로 끝나도 임시 디렉터리와 대용량 임시 파일이 출력 디렉터리에 남지 않게 한다 (#886).
    let mut tmp_guard = TempGuard {
        path: tmp.clone(),
        armed: true,
    };
    let stage = tmp.join("stage");
    fs::create_dir(&stage).unwrap_or_else(|e| panic!("{}: {e}", stage.display()));

    let pack_cdir = cache_dir.and_then(|root| {
        let bdir = bucket_cache::norm_cache_dir(root);
        if let Err(e) = fs::create_dir_all(&bdir) {
            eprintln!(
                "[주의] klaw-norm: bucket_cache 디렉터리 생성 실패({}) — 비캐시 경로로 실행합니다: {e}",
                bdir.display()
            );
            return None;
        }
        Some(bdir)
    });

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.max(1))
        .build()
        .unwrap_or_else(|e| panic!("스레드 풀: {e}"));

    let mut buckets: Vec<BucketFiles> =
        vec![BucketFiles::default(); bucket_cache::EXPECTED_BUCKETS];
    let mut nonstandard_reason: Option<String> = None;
    for (t, p) in &tasks {
        let pre = match t {
            T::Norm => "norm",
            T::Qty => "qty",
            T::Def => "def",
            T::Dl => "dl",
        };
        let Some(b) = parse_standard_bucket_index(p, pre) else {
            nonstandard_reason = Some(format!(
                "비표준 접미사 샤드 {}",
                p.file_name().unwrap_or_default().to_string_lossy()
            ));
            break;
        };
        let slot = match t {
            T::Norm => &mut buckets[b].norm,
            T::Qty => &mut buckets[b].qty,
            T::Def => &mut buckets[b].def,
            T::Dl => &mut buckets[b].dl,
        };
        if slot.is_some() {
            nonstandard_reason = Some(format!(
                "동일 종류·버킷({pre}-{b:02}) 중복 샤드 {}",
                p.file_name().unwrap_or_default().to_string_lossy()
            ));
            break;
        }
        *slot = Some(p.clone());
    }
    let all_standard_buckets = nonstandard_reason.is_none();

    let mut st = norm::Stats::default();
    let (mut nq, mut nd, mut nf, mut dl_truncated) = (0u64, 0u64, 0u64, 0u64);
    let mut bstats = bucket_cache::BucketStats::default();
    let (
        side_piece_paths,
        cs_piece_paths,
        cf_piece_paths,
        rs_piece_paths,
        ab_piece_paths,
        rf_piece_paths,
        ce_piece_paths,
        qty_piece_paths,
        def_piece_paths,
        dl_piece_paths,
    );

    if tasks.is_empty() {
        side_piece_paths = Vec::new();
        cs_piece_paths = Vec::new();
        cf_piece_paths = Vec::new();
        rs_piece_paths = Vec::new();
        ab_piece_paths = Vec::new();
        rf_piece_paths = Vec::new();
        ce_piece_paths = Vec::new();
        qty_piece_paths = Vec::new();
        def_piece_paths = Vec::new();
        dl_piece_paths = Vec::new();
    } else if all_standard_buckets {
        // 64개 독립 버킷(00..63)을 병렬 실행하거나 `<cache>/norm/bucket_<b>_<sig>.pack` 에서 복원한 뒤
        // 버킷 번호 오름차순(00..63)으로 결정적 합산한다 (#39: INV-02, INV-06, INV-07).
        let bucket_outs: Vec<(BucketMeta, u16, bool)> = pool.install(|| {
            (0..bucket_cache::EXPECTED_BUCKETS)
                .into_par_iter()
                .map(|b| run_bucket_cached(b, &buckets[b], &tmp, full, pack_cdir.as_deref()))
                .collect()
        });
        let exts = bucket_channel_exts(full);
        let idx_of = |target: &str| -> Option<usize> { exts.iter().position(|&x| x == target) };
        let i_cs = idx_of("cs").unwrap();
        let i_cf = idx_of("cf");
        let i_side = idx_of("side").unwrap();
        let i_rs = idx_of("rs").unwrap();
        let i_rf = idx_of("rf");
        let i_ce = idx_of("ce");
        let i_ab = idx_of("ab").unwrap();
        let i_qty = idx_of("qty").unwrap();
        let i_def = idx_of("def").unwrap();
        let i_dl = idx_of("dl").unwrap();

        let mut v_side = Vec::new();
        let mut v_cs = Vec::new();
        let mut v_cf = Vec::new();
        let mut v_rs = Vec::new();
        let mut v_ab = Vec::new();
        let mut v_rf = Vec::new();
        let mut v_ce = Vec::new();
        let mut v_qty = Vec::new();
        let mut v_def = Vec::new();
        let mut v_dl = Vec::new();

        for (b, (meta, mask, hit)) in bucket_outs.into_iter().enumerate() {
            if hit {
                bstats.hits += 1;
            } else {
                bstats.misses += 1;
            }
            for &(gb, gc) in &meta.group_size {
                st.bump_size(gb, gc);
            }
            st.sig_pairs += meta.sig_pairs;
            st.capped_pairs += meta.capped_pairs;
            st.amb += meta.amb;
            st.conflicts += meta.conflicts;
            st.resolved += meta.resolved;
            st.abstained += meta.abstained;
            st.certs += meta.certs;
            st.max_group = st.max_group.max(meta.max_group);
            nq += meta.n_qty;
            nd += meta.n_def;
            nf += meta.n_dl;
            dl_truncated += meta.dl_truncated;

            let push_if = |vec: &mut Vec<PathBuf>, ci: usize, ext: &str| {
                if (mask & (1u16 << ci)) != 0 {
                    vec.push(bucket_tmp_file(&tmp, b, ext));
                }
            };
            push_if(&mut v_side, i_side, "side");
            push_if(&mut v_cs, i_cs, "cs");
            if let Some(ci) = i_cf {
                push_if(&mut v_cf, ci, "cf");
            }
            push_if(&mut v_rs, i_rs, "rs");
            push_if(&mut v_ab, i_ab, "ab");
            if let Some(ci) = i_rf {
                push_if(&mut v_rf, ci, "rf");
            }
            if let Some(ci) = i_ce {
                push_if(&mut v_ce, ci, "ce");
            }
            push_if(&mut v_qty, i_qty, "qty");
            push_if(&mut v_def, i_def, "def");
            push_if(&mut v_dl, i_dl, "dl");
        }
        side_piece_paths = v_side;
        cs_piece_paths = v_cs;
        cf_piece_paths = v_cf;
        rs_piece_paths = v_rs;
        ab_piece_paths = v_ab;
        rf_piece_paths = v_rf;
        ce_piece_paths = v_ce;
        qty_piece_paths = v_qty;
        def_piece_paths = v_def;
        dl_piece_paths = v_dl;
    } else {
        // 비표준 접미사 샤드가 섞인 입력은 경고를 남기고 누락 없이 비캐시 샤드 순서 실행으로 폴백한다 (`nb-4`).
        if cache_dir.is_some() {
            if let Some(reason) = &nonstandard_reason {
                eprintln!(
                    "[주의] klaw-norm: {reason} 감지 — 64-버킷 캐시를 비활성화하고 비캐시 샤드 순서 실행으로 폴백합니다"
                );
            }
        }
        let results: Vec<TaskOut> = pool.install(|| {
            tasks
                .par_iter()
                .enumerate()
                .map(|(k, (t, p))| run_task(*t, p, &tmp, k, full))
                .collect()
        });
        bstats.misses = results.len();
        for ((t, _), r) in tasks.iter().zip(&results) {
            match t {
                T::Norm => {
                    for &(gb, gc) in &r.stats.group_size {
                        st.bump_size(gb, gc);
                    }
                    st.sig_pairs += r.stats.sig_pairs;
                    st.capped_pairs += r.stats.capped_pairs;
                    st.amb += r.stats.amb;
                    st.conflicts += r.stats.conflicts;
                    st.resolved += r.stats.resolved;
                    st.abstained += r.stats.abstained;
                    st.certs += r.stats.certs;
                    st.max_group = st.max_group.max(r.stats.max_group);
                }
                T::Qty => nq += r.n,
                T::Def => nd += r.n,
                T::Dl => {
                    nf += r.n;
                    dl_truncated += r.dl_truncated;
                }
            }
        }
        let tf = |k: usize, ext: &str| tmp.join(format!("{k:05}.{ext}"));
        let norm_ks: Vec<usize> = tasks
            .iter()
            .enumerate()
            .filter(|(_, (t, _))| *t == T::Norm)
            .map(|(k, _)| k)
            .collect();
        side_piece_paths = norm_ks.iter().map(|&k| tf(k, "side")).collect();
        cs_piece_paths = norm_ks.iter().map(|&k| tf(k, "cs")).collect();
        cf_piece_paths = if full {
            norm_ks.iter().map(|&k| tf(k, "cf")).collect()
        } else {
            Vec::new()
        };
        rs_piece_paths = norm_ks.iter().map(|&k| tf(k, "rs")).collect();
        ab_piece_paths = norm_ks.iter().map(|&k| tf(k, "ab")).collect();
        rf_piece_paths = if full {
            norm_ks.iter().map(|&k| tf(k, "rf")).collect()
        } else {
            Vec::new()
        };
        ce_piece_paths = if full {
            norm_ks.iter().map(|&k| tf(k, "ce")).collect()
        } else {
            Vec::new()
        };
        let kind_paths = |target: T| -> Vec<PathBuf> {
            tasks
                .iter()
                .enumerate()
                .filter(|(_, (tt, _))| *tt == target)
                .map(|(k, _)| tf(k, "o"))
                .collect()
        };
        qty_piece_paths = kind_paths(T::Qty);
        def_piece_paths = kind_paths(T::Def);
        dl_piece_paths = kind_paths(T::Dl);
    }

    // 충돌 묶기 (group_conflicts): 옆 기록만 읽는다. 조각이 없으면 실패한다 (#758).
    // 옆 기록 파일은 스캔할 때 하나씩 열고 닫으며, 묶기 단계에서도 정해진 수만 열어 둔다 (#886).
    let mut g = group::Grouper::default();
    let mut side_paths: Vec<PathBuf> = Vec::new();
    let mut side_lines = 0usize;
    for sp in &side_piece_paths {
        let f = File::open(sp).unwrap_or_else(|e| panic!("옆 기록 임시 파일이 없다: {e}"));
        let fi = u32::try_from(side_paths.len()).expect("샤드가 너무 많다");
        let mut rd = BufReader::with_capacity(1 << 20, f);
        let (mut buf, mut off) = (Vec::new(), 0u64);
        loop {
            buf.clear();
            let n = rd.read_until(b'\n', &mut buf).unwrap();
            if n == 0 {
                break;
            }
            let line = buf.strip_suffix(b"\n").unwrap_or(&buf);
            let line_len = u32::try_from(line.len()).expect("옆 기록 한 줄이 너무 길다");
            g.add(line, (fi, off, line_len));
            side_lines += 1;
            off += n as u64;
        }
        side_paths.push(sp.clone());
    }
    if side_lines as u64 != st.conflicts {
        panic!(
            "옆 기록 줄 수({side_lines})와 충돌 건수({})가 다르다",
            st.conflicts
        );
    }
    let side_reader = SideReader {
        paths: side_paths,
        cache: RefCell::new(VecDeque::new()),
    };
    let read = |loc: group::Loc| side_reader.read(loc);
    // 산출물은 staging 에 다 쓰고 나서 한 번에 교체한다. 중간 실패 시 부분 파일이 남지 않는다 (#758).
    let (n_groups, pg) = {
        let mut w = bw(&stage.join("conflict_groups.jsonl"));
        let r = g.finish(&mut w, &read);
        flush(&mut w, "conflict_groups.jsonl");
        r
    };
    if pg.len() != side_lines {
        panic!(
            "pair_group 개수({})와 충돌 줄 수({side_lines})가 다르다",
            pg.len()
        );
    }
    let write_conf = |pieces: &[PathBuf], label: &str, name: &str| {
        let mut w = bw(&stage.join(name));
        let mut i = 0usize;
        for p in pieces {
            let f = File::open(p).unwrap_or_else(|e| panic!("임시 산출물이 없다 {label}: {e}"));
            for line in BufReader::new(f).lines() {
                let line = line.unwrap();
                let body = line
                    .strip_suffix('}')
                    .expect("충돌 줄이 '}' 로 끝나지 않는다");
                let group = pg
                    .get(i)
                    .unwrap_or_else(|| panic!("pair_group 이 모자란다: {i}"));
                writeln!(w, "{body}, \"pair_group\": {group}}}").unwrap();
                i += 1;
            }
        }
        if i != pg.len() {
            panic!("{name} 줄 수({i})와 pair_group 개수({})가 다르다", pg.len());
        }
        flush(&mut w, name);
    };
    write_conf(&cs_piece_paths, "cs", "conflicts.jsonl");
    if full {
        write_conf(&cf_piece_paths, "cf", "conflicts.full.jsonl");
    }
    let cat = |name: &str, pieces: &[PathBuf]| {
        let mut w = bw(&stage.join(name));
        for p in pieces {
            append(&mut w, p);
        }
        flush(&mut w, name);
    };
    cat("resolved.jsonl", &rs_piece_paths);
    cat("abstained.jsonl", &ab_piece_paths);
    if full {
        cat("resolved.full.jsonl", &rf_piece_paths);
        cat("certs.jsonl", &ce_piece_paths);
    }
    cat("quantity_conflicts.jsonl", &qty_piece_paths);
    cat("definition_conflicts.jsonl", &def_piece_paths);
    cat("farkas_conflicts.jsonl", &dl_piece_paths);
    let gs = format!(
        "{{{}}}",
        st.group_size
            .iter()
            .map(|(b, c)| format!("{}: {}", py::js(&b.to_string()), c))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let stats = Obj::new()
        .n("conflicts", st.conflicts)
        .n("resolved", st.resolved)
        .n("abstained", st.abstained)
        .n("certs", st.certs)
        .n("quantity_conflicts", nq)
        .n("definition_conflicts", nd)
        .n("farkas_conflicts", nf)
        .n("conflict_groups", n_groups)
        .raw("conflict_counts", &g.counts_json())
        .raw("group_size", &gs)
        .n("sig_pairs", st.sig_pairs)
        .n("capped_pairs", st.capped_pairs)
        .n("qual_order_ambiguous", st.amb)
        .n("max_group", st.max_group)
        .raw(
            "missing_shard_kinds",
            &py::arr(missing_kinds.iter().map(|k| py::js(k))),
        )
        .n("dl_cycle_truncated_groups", dl_truncated)
        .end();
    {
        let mut w = bw(&stage.join("check_stats.json"));
        writeln!(w, "{stats}").unwrap();
        flush(&mut w, "check_stats.json");
    }
    let mut names: Vec<String> = fs::read_dir(&stage)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    // 통계는 마지막에 교체한다
    names.retain(|n| n != "check_stats.json");
    names.push("check_stats.json".into());
    // 교체 구간은 출력 디렉터리 자체를 잠가 동시 실행과 섞이지 않게 하고,
    // 옛 산출물을 백업한 뒤 일괄 교체해 중간 실패 시 되돌린다.
    // --full 이 아니면 옛 full 산출물도 같은 확정 구간에서 치워 최신 결과로 오인되지 않게 한다 (#758).
    let stale: Vec<&str> = if full {
        Vec::new()
    } else {
        vec!["conflicts.full.jsonl", "resolved.full.jsonl", "certs.jsonl"]
    };
    // 교체 직전에 입력 샤드 세대가 그대로인지 확인한다. 실행 중 입력이 바뀌었으면 낡은 결과를 쓰지 않는다 (#886).
    if snapshot_inputs(&sd) != input_snap {
        panic!("샤드 입력 세대가 실행 중에 바뀌었다: {}", sd.display());
    }
    commit_all(&od, &stage, &tmp, &names, &stale, &mut tmp_guard);
    if dl_truncated > 0 {
        eprintln!("경고: 기한 순환 탐색 상한에 닿아 절단된 그룹 {dl_truncated}건 (check_stats.json 의 dl_cycle_truncated_groups)");
    }
    fs::remove_dir_all(&tmp).unwrap_or_else(|e| panic!("임시 디렉터리 정리 실패: {e}"));
    tmp_guard.armed = false;
    (bstats.hits, bstats.misses)
}

/// 임시 디렉터리 정리 장치: 패닉·조기 종료에도 남은 임시 파일을 지운다 (#886).
struct TempGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct InputSnap {
    kind: u8,
    path: PathBuf,
    dev: u64,
    ino: u64,
    len: u64,
    mtime: Option<std::time::SystemTime>,
    ctime: (i64, i64),
}

fn snap_from_md(t: T, p: PathBuf, md: &fs::Metadata) -> InputSnap {
    InputSnap {
        kind: t as u8,
        path: p,
        dev: md.dev(),
        ino: md.ino(),
        len: md.len(),
        mtime: md.modified().ok(),
        ctime: (md.ctime(), md.ctime_nsec()),
    }
}

fn snap_one(t: T, p: PathBuf) -> InputSnap {
    let md = fs::metadata(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    snap_from_md(t, p, &md)
}

/// 교체 직전에 입력 디렉터리를 다시 훑어 시작 때와 같은 세대인지 비교한다.
fn snapshot_inputs(sd: &Path) -> Vec<InputSnap> {
    // 실행 중 계약 밖 JSONL 이 끼어들어도 교체 직전에 드러낸다 (#856).
    reject_noncontract_jsonl(sd);
    let mut v = Vec::new();
    for (t, pre) in [
        (T::Norm, "norm"),
        (T::Qty, "qty"),
        (T::Def, "def"),
        (T::Dl, "dl"),
    ] {
        for p in shard_files(sd, pre) {
            v.push(snap_one(t, p));
        }
    }
    v
}

/// 옆 기록을 읽기 위해 여는 파일 수를 제한한 캐시 (#886).
struct SideReader {
    paths: Vec<PathBuf>,
    cache: RefCell<VecDeque<(usize, File)>>,
}

impl SideReader {
    fn read(&self, loc: group::Loc) -> Vec<u8> {
        const MAX_OPEN: usize = 16;
        let (fi, off, len) = loc;
        let fi = fi as usize;
        let mut cache = self.cache.borrow_mut();
        if let Some(pos) = cache.iter().position(|(i, _)| *i == fi) {
            let e = cache.remove(pos).unwrap();
            cache.push_back(e);
        } else {
            if cache.len() >= MAX_OPEN {
                cache.pop_front();
            }
            let f = File::open(&self.paths[fi])
                .unwrap_or_else(|e| panic!("옆 기록 파일을 열지 못했다: {e}"));
            cache.push_back((fi, f));
        }
        let mut b = vec![0u8; len as usize];
        shard::read_exact_at_file(&cache.back().unwrap().1, &mut b, off)
            .unwrap_or_else(|e| panic!("옆 기록을 읽지 못했다: {e}"));
        b
    }
}

/// 아직 없는 출력 경로를 판정용으로 정규화한다: 구성 요소를 하나씩 붙이며 존재하는
/// 심볼릭 링크는 대상이 아직 없어도(깨진 링크) 따라 풀고, `..` 는 그렇게 풀린 실제
/// 경로에서 한 단계 올라간다. 깨진 링크를 어휘 경로로만 두면 입력 안을 가리키는
/// 출력 경로가 사전 겹침 검사를 통과해 입력 안에 빈 디렉터리를 만든 뒤에야 거부된다 (#886).
fn resolve_lexical(p: &Path, forbid_missing_under: Option<&Path>) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|e| panic!("현재 디렉터리: {e}"))
            .join(p)
    };
    let mut out = PathBuf::new();
    let mut links = 0usize;
    resolve_components(&mut out, &abs, &mut links, forbid_missing_under);
    if out.as_os_str().is_empty() {
        out.push("/");
    }
    out
}

fn resolve_components(
    out: &mut PathBuf,
    p: &Path,
    links: &mut usize,
    forbid_missing_under: Option<&Path>,
) {
    use std::path::Component::*;
    for c in p.components() {
        match c {
            RootDir => *out = PathBuf::from("/"),
            CurDir => {}
            ParentDir => {
                out.pop();
            }
            Normal(name) => {
                out.push(name);
                let meta = fs::symlink_metadata(&*out);
                let is_link = meta
                    .as_ref()
                    .map(|md| md.file_type().is_symlink())
                    .unwrap_or(false);
                if is_link {
                    *links += 1;
                    if *links > 40 {
                        panic!("심볼릭 링크가 너무 깊다: {}", out.display());
                    }
                    let target =
                        fs::read_link(&*out).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
                    out.pop();
                    resolve_components(out, &target, links, forbid_missing_under);
                } else if meta.is_ok() {
                    if let Ok(canon) = fs::canonicalize(&*out) {
                        *out = canon;
                    }
                } else if let Some(sd) = forbid_missing_under {
                    if *out == sd || out.starts_with(sd) {
                        panic!("--shards 와 --out 이 겹친다");
                    }
                }
            }
            Prefix(_) => {}
        }
    }
}

/// 출력 디렉터리 fd 에 배타 잠금을 건다(교체 구간 직렬화). 잠금 파일은 남기지 않는다.
fn lock_dir(dir: &Path) -> File {
    use std::os::unix::io::AsRawFd;
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    let f = File::open(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    loop {
        // LOCK_EX = 2
        if unsafe { flock(f.as_raw_fd(), 2) } == 0 {
            return f;
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            panic!("출력 디렉터리 잠금 실패 {}: {e}", dir.display());
        }
    }
}

/// staging 산출물을 옛 산출물 백업 후 일괄 교체한다. 중간 실패 시 놓인 새 파일을 지우고 백업을 되돌린다.
/// stale 은 새 산출물 없이 치울 옛 파일 이름이다(백업 경유라 실패 시 함께 복원된다).
fn commit_all(
    od: &Path,
    stage: &Path,
    tmp: &Path,
    names: &[String],
    stale: &[&str],
    tmp_guard: &mut TempGuard,
) {
    // 호출자가 실행 시작부터 출력 디렉터리 잠금을 쥐고 있다 (#886).
    // 목적지가 디렉터리면 옮기기 전에 거부한다
    for name in names
        .iter()
        .map(|n| n.as_str())
        .chain(stale.iter().copied())
    {
        match fs::metadata(od.join(name)) {
            Ok(md) if md.is_dir() => {
                panic!("산출물 자리가 디렉터리다: {}", od.join(name).display())
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("{}: {e}", od.join(name).display()),
        }
    }
    let backup = tmp.join("backup");
    fs::create_dir(&backup).unwrap_or_else(|e| panic!("{}: {e}", backup.display()));
    let mut backed: Vec<String> = Vec::new();
    let mut placed: Vec<String> = Vec::new();
    let rollback =
        |backed: &[String], placed: &[String], guard: &mut TempGuard| -> Option<String> {
            let mut restore_err = None;
            for name in placed {
                // 신규 파일 삭제 실패도 복원 실패와 같게 드러낸다. 옛·새 산출물이 섞인
                // 상태가 경고 없이 남지 않게 백업 보존 조건에도 포함한다 (#886).
                if let Err(e) = fs::remove_file(od.join(name)) {
                    if e.kind() != std::io::ErrorKind::NotFound && restore_err.is_none() {
                        restore_err = Some(format!("{name} 신규 파일 삭제 실패({e})"));
                    }
                }
            }
            for name in backed {
                if let Err(e) = fs::rename(backup.join(name), od.join(name)) {
                    if restore_err.is_none() {
                        restore_err = Some(format!("{name} 복원 실패({e})"));
                    }
                }
            }
            if restore_err.is_some() {
                // 되돌리기에 실패했으면 백업이 든 임시 디렉터리를 지우지 않고 보존한다 (#886).
                guard.armed = false;
            }
            restore_err
        };
    for name in names
        .iter()
        .map(|n| n.clone())
        .chain(stale.iter().map(|n| n.to_string()))
    {
        match fs::rename(od.join(&name), backup.join(&name)) {
            Ok(()) => backed.push(name),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                if let Some(re) = rollback(&backed, &placed, tmp_guard) {
                    panic!(
                        "옛 {name} 백업 실패: {e} ({re}; 백업 보존: {})",
                        backup.display()
                    );
                }
                panic!("옛 {name} 백업 실패: {e}");
            }
        }
    }
    for name in names {
        if let Err(e) = fs::rename(stage.join(name), od.join(name)) {
            if let Some(re) = rollback(&backed, &placed, tmp_guard) {
                panic!(
                    "{name} 교체 실패: {e} ({re}; 백업 보존: {})",
                    backup.display()
                );
            }
            panic!("{name} 교체 실패: {e}");
        }
        placed.push(name.clone());
    }
}

fn probe_write(w: &mut impl Write, line: &str) {
    match writeln!(w, "{line}") {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => std::process::exit(0),
        Err(e) => panic!("표준 출력 쓰기 실패: {e}"),
    }
}

/// 탐침 출력의 마지막 flush 실패를 삼키지 않는다 (#886). 닫힌 파이프는 정상 종료로 본다.
fn probe_finish<W: Write>(w: &mut BufWriter<W>) {
    match w.flush() {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => std::process::exit(0),
        Err(e) => panic!("표준 출력 쓰기 실패: {e}"),
    }
}

/// 입력 오류로 끝내기 전에 버퍼에 든 앞부분 정상 출력을 비운다 (#886).
fn probe_die<W: Write>(w: &mut BufWriter<W>, msg: &str) -> ! {
    if let Err(e) = w.flush() {
        if e.kind() != std::io::ErrorKind::BrokenPipe {
            die(&format!("{msg} (표준 출력 쓰기 실패: {e})"));
        }
    }
    die(msg);
}

/// 대조용: 표준 입력의 JSON 문자열 한 줄마다 [qual_template, quantities_ex, qual_window] 를 낸다
fn fmt_ratio_parts(x: &num_rational::Ratio<num_bigint::BigInt>) -> String {
    format!("[{}, {}]", x.numer(), x.denom())
}

fn probe_qty() {
    let stdin = std::io::stdin();
    let mut w = BufWriter::new(std::io::stdout().lock());
    let fr = |x: &num_rational::Ratio<num_bigint::BigInt>| fmt_ratio_parts(x);
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => probe_die(&mut w, &format!("표준 입력 읽기 실패: {e}")),
        };
        let t: String = match serde_json::from_str(&line) {
            Ok(t) => t,
            Err(e) => probe_die(
                &mut w,
                &format!("probe-qty 입력이 JSON 문자열이 아니다: {e}"),
            ),
        };
        let q = py::arr(
            qty::quantities_ex(&t)
                .iter()
                .map(|(k, (lo, hi, lo_o, hi_o))| {
                    format!(
                        "[{}, {}, {}, {}, {}]",
                        py::js(k),
                        fr(lo),
                        hi.as_ref().map_or("null".into(), fr),
                        lo_o,
                        hi_o
                    )
                }),
        );
        let win = py::arr(qty::qual_window(&t).iter().map(|(k, (lo, hi))| {
            format!(
                "[{}, {}, {}]",
                py::js(k),
                lo,
                hi.as_ref().map_or("null".into(), |h| h.to_string())
            )
        }));
        probe_write(
            &mut w,
            &format!("[{}, {}, {}]", py::js(&qty::qual_template(&t)), q, win),
        );
    }
    probe_finish(&mut w);
}

/// 대조용: 표준 입력의 [a, b] 한 줄마다 SequenceMatcher(None, a, b) 의 [real_quick_ratio, quick_ratio, ratio]
fn probe_ratio() {
    let stdin = std::io::stdin();
    let mut w = BufWriter::new(std::io::stdout().lock());
    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => probe_die(&mut w, &format!("표준 입력 읽기 실패: {e}")),
        };
        let (a, b): (String, String) = match serde_json::from_str(&line) {
            Ok(x) => x,
            Err(e) => probe_die(
                &mut w,
                &format!("probe-ratio 입력이 [문자열, 문자열] 이 아니다: {e}"),
            ),
        };
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        let mut sm = difflib::Sm::new(&a, &b);
        probe_write(
            &mut w,
            &format!(
                "[{}, {}, {}]",
                py::py_float(sm.real_quick_ratio()),
                py::py_float(sm.quick_ratio()),
                py::py_float(sm.ratio())
            ),
        );
    }
    probe_finish(&mut w);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn norm_row(
        law: &str,
        law_name: &str,
        art: i64,
        subj: &str,
        act: &str,
        modal: &str,
        idx: i64,
    ) -> String {
        format!(
            "{{\"law\":\"{law}\",\"law_name\":\"{law_name}\",\"level\":1,\"fam\":\"{law_name}\",\"art\":{art},\"para\":1,\"item\":0,\"sent\":0,\"role\":\"main\",\"subj\":\"{subj}\",\"act\":\"{act}\",\"obj_raw\":\"서류\",\"qual\":[],\"text\":\"{subj}는 서류를 {act}.\",\"reading\":0,\"readings\":1,\"truncated\":false,\"anaph_res\":false,\"folded\":false,\"idx\":{idx},\"mod\":\"{modal}\",\"conds\":[],\"deleg\":[],\"overrides\":[],\"excs\":[],\"refs\":[],\"art_refs\":[],\"para_refs\":[]}}\n"
        )
    }

    #[test]
    fn shard_bucket_cache_reuses_unchanged_shards_and_produces_zero_diff_on_mutation() {
        let root = std::env::temp_dir().join(format!("klaw_norm_incr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let shards_dir = root.join("shards");
        let cache_dir = root.join("cache");
        let out_clean1 = root.join("out_clean1");
        let out_cached1 = root.join("out_cached1");
        let out_cached2 = root.join("out_cached2");
        let out_clean2 = root.join("out_clean2");
        let out_mut_cached = root.join("out_mut_cached");
        fs::create_dir_all(&shards_dir).unwrap();

        let s0 = format!(
            "{}{}",
            norm_row("000101", "갑법", 1000, "관리자", "보존", "OBL", 0),
            norm_row("000101", "갑법", 2000, "관리자", "보존", "PROH", 1),
        );
        let s1 = format!(
            "{}{}",
            norm_row("000202", "을법", 1000, "신청인", "제출", "OBL", 2),
            norm_row("000202", "을법", 2000, "신청인", "제출", "PROH", 3),
        );
        fs::write(shards_dir.join("norm-00.jsonl"), &s0).unwrap();
        fs::write(shards_dir.join("norm-01.jsonl"), &s1).unwrap();
        fs::write(shards_dir.join("qty-00.jsonl"), b"").unwrap();
        fs::write(shards_dir.join("def-00.jsonl"), b"").unwrap();
        fs::write(shards_dir.join("dl-00.jsonl"), b"").unwrap();

        // 1. 캐시 없는 클린 실행 vs 첫 64-버킷(`<cache>/norm/bucket_<b>_<sig>.pack`) 캐시 적재 실행
        let (h0, m0) = run_checks_dir(&shards_dir, &out_clean1, 2, true, None);
        assert_eq!((h0, m0), (0, 64));
        let (h1, m1) = run_checks_dir(&shards_dir, &out_cached1, 2, true, Some(&cache_dir));
        assert_eq!((h1, m1), (0, 64));
        assert!(
            cache_dir.join("norm").is_dir(),
            "expected <cache>/norm bucket pack dir"
        );

        // 2. 무변경 재실행: 64개 버킷 전부 캐시 히트 (재계산 0회)
        let (h2, m2) = run_checks_dir(&shards_dir, &out_cached2, 2, true, Some(&cache_dir));
        assert_eq!((h2, m2), (64, 0));

        let check_files = [
            "conflicts.jsonl",
            "conflicts.full.jsonl",
            "conflict_groups.jsonl",
            "resolved.jsonl",
            "resolved.full.jsonl",
            "certs.jsonl",
            "abstained.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "farkas_conflicts.jsonl",
            "check_stats.json",
        ];
        for fname in check_files {
            assert_eq!(
                fs::read(out_clean1.join(fname)).unwrap(),
                fs::read(out_cached2.join(fname)).unwrap(),
                "mismatch on unchanged cached run: {fname}"
            );
        }

        // 3. norm-01.jsonl 1개 버킷만 변이 → 63개 미변경 버킷 캐시 히트(재계산 0회), 버킷 01만 재계산 + 전역 Grouper 재번호 부여 0-Diff
        let s1_mut = format!(
            "{}{}{}{}",
            s1,
            norm_row("000303", "병법", 1000, "운전자", "신고", "OBL", 4),
            norm_row("000303", "병법", 3000, "운전자", "신고", "PROH", 5),
            norm_row("000303", "병법", 4000, "운전자", "신고", "PROH", 6),
        );
        fs::write(shards_dir.join("norm-01.jsonl"), &s1_mut).unwrap();

        let (hm, mm) = run_checks_dir(&shards_dir, &out_mut_cached, 2, true, Some(&cache_dir));
        assert_eq!((hm, mm), (63, 1));
        run_checks_dir(&shards_dir, &out_clean2, 2, true, None);

        for fname in check_files {
            assert_eq!(
                fs::read(out_clean2.join(fname)).unwrap(),
                fs::read(out_mut_cached.join(fname)).unwrap(),
                "0-Diff violated after single-shard mutation on {fname}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_positive_and_negative_64_buckets_selective_recompute_and_zero_diff() {
        let root = std::env::temp_dir().join(format!(
            "klaw_norm_inv10_64b_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let shards_dir = root.join("shards");
        let cache_dir = root.join("cache");
        fs::create_dir_all(&shards_dir).unwrap();

        for b in 0..64usize {
            let fam = format!("버킷법{b:02}");
            let lid = format!("{:06}", 1000 + b);
            let s = format!(
                "{}{}",
                norm_row(&lid, &fam, 1000, "사업자", "보관", "OBL", (b * 2) as i64),
                norm_row(
                    &lid,
                    &fam,
                    2000,
                    "사업자",
                    "보관",
                    "PROH",
                    (b * 2 + 1) as i64
                ),
            );
            fs::write(shards_dir.join(format!("norm-{b:02}.jsonl")), s).unwrap();
            fs::write(shards_dir.join(format!("qty-{b:02}.jsonl")), b"").unwrap();
            fs::write(shards_dir.join(format!("def-{b:02}.jsonl")), b"").unwrap();
            fs::write(shards_dir.join(format!("dl-{b:02}.jsonl")), b"").unwrap();
        }

        let check_files = [
            "conflicts.jsonl",
            "conflicts.full.jsonl",
            "conflict_groups.jsonl",
            "resolved.jsonl",
            "resolved.full.jsonl",
            "certs.jsonl",
            "abstained.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "farkas_conflicts.jsonl",
            "check_stats.json",
        ];

        // 1) 예열 (64개 버킷 모두 미스 및 <cache>/norm/bucket_<b>_<sig>.pack 생성)
        let (h_warm, m_warm) = run_checks_dir(
            &shards_dir,
            &root.join("out_warm"),
            4,
            true,
            Some(&cache_dir),
        );
        assert_eq!((h_warm, m_warm), (0, 64));
        let pack_count = fs::read_dir(cache_dir.join("norm"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".pack"))
            .count();
        assert_eq!(pack_count, 64);

        // 2) 음성 대조 (INV-10): 비인용 법령 1건 수정(버킷 19 단독 변경) 시 63개 미변경 버킷(>=60) 재검사 0회
        let mut_b19 = format!(
            "{}{}{}{}",
            norm_row("001019", "버킷법19", 1000, "사업자", "보관", "OBL", 38),
            norm_row("001019", "버킷법19", 2000, "사업자", "보관", "PROH", 39),
            norm_row("009019", "단독수정법", 1000, "운송인", "신고", "OBL", 900),
            norm_row("009019", "단독수정법", 2000, "운송인", "신고", "PROH", 901),
        );
        fs::write(shards_dir.join("norm-19.jsonl"), mut_b19).unwrap();

        let out_neg_inc = root.join("out_neg_inc");
        let out_neg_cold = root.join("out_neg_cold");
        let (h_neg, m_neg) = run_checks_dir(&shards_dir, &out_neg_inc, 4, true, Some(&cache_dir));
        assert_eq!(h_neg, 63, "63 unchanged buckets (>=60) must hit cache");
        assert_eq!(m_neg, 1, "only mutated bucket 19 must recompute");
        let unchanged_rechecks = (64 - 1) - h_neg;
        assert_eq!(
            unchanged_rechecks, 0,
            "unchanged norm buckets must have 0 rechecks"
        );

        run_checks_dir(&shards_dir, &out_neg_cold, 4, true, None);
        for fname in check_files {
            assert_eq!(
                fs::read(out_neg_cold.join(fname)).unwrap(),
                fs::read(out_neg_inc.join(fname)).unwrap(),
                "INV-10 negative 0-Diff mismatch on {fname}"
            );
        }

        // 3) 양성 대조 (INV-10): 버킷 07(norm) + 버킷 42(dl 순환) 2개 버킷 변경 -> 62 히트 2 미스 + 전 출력 바이트 0-Diff
        let mut_b07 = format!(
            "{}{}",
            norm_row("001007", "버킷법07", 1000, "책임자", "점검", "OBL", 910),
            norm_row("001007", "버킷법07", 3000, "책임자", "점검", "PROH", 911),
        );
        fs::write(shards_dir.join("norm-07.jsonl"), mut_b07).unwrap();
        let dl_cycle = concat!(
            "{\"fam\":\"기한법42\",\"law\":\"001042\",\"law_name\":\"기한법42\",\"art\":1000,\"para\":1,\"item\":0,\"ext\":false,\"e_from\":\"접수\",\"e_to\":\"통지\",\"w\":-10,\"text\":\"접수 10일 전 통지\"}\n",
            "{\"fam\":\"기한법42\",\"law\":\"001042\",\"law_name\":\"기한법42\",\"art\":2000,\"para\":1,\"item\":0,\"ext\":false,\"e_from\":\"통지\",\"e_to\":\"접수\",\"w\":5,\"text\":\"통지 5일 내 접수\"}\n"
        );
        fs::write(shards_dir.join("dl-42.jsonl"), dl_cycle).unwrap();

        let out_pos_inc = root.join("out_pos_inc");
        let out_pos_cold = root.join("out_pos_cold");
        let (h_pos, m_pos) = run_checks_dir(&shards_dir, &out_pos_inc, 4, true, Some(&cache_dir));
        assert_eq!((h_pos, m_pos), (62, 2));
        run_checks_dir(&shards_dir, &out_pos_cold, 4, true, None);
        assert_eq!(
            fs::read_to_string(out_pos_inc.join("farkas_conflicts.jsonl"))
                .unwrap()
                .lines()
                .count(),
            1
        );
        for fname in check_files {
            assert_eq!(
                fs::read(out_pos_cold.join(fname)).unwrap(),
                fs::read(out_pos_inc.join(fname)).unwrap(),
                "INV-10 positive 0-Diff mismatch on {fname}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    /// #856: 비정규 접미사 샤드는 경고 후 폴백으로 읽지 않고 거부한다.
    /// 정규 샤드와 함께 읽으면 같은 줄이 이중 계수되기 때문이다 (INV-02/03).
    #[test]
    #[should_panic(expected = "비정규 샤드 파일 이름")]
    fn nonstandard_shard_suffix_is_rejected() {
        let root = std::env::temp_dir().join(format!(
            "klaw_norm_nonstd_856_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let shards_dir = root.join("shards");
        fs::create_dir_all(&shards_dir).unwrap();
        let row = norm_row("000101", "비표준법", 1000, "장관", "승인", "OBL", 1);
        fs::write(shards_dir.join("norm-custom.jsonl"), row).unwrap();
        run_checks_dir(&shards_dir, &root.join("out"), 2, true, None);
    }

    #[test]
    fn inv10_corrupt_norm_bucket_packs_outer_and_inner_self_heal_with_zero_diff() {
        let root = std::env::temp_dir().join(format!(
            "klaw_norm_heal_nb3_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let shards_dir = root.join("shards");
        let cache_dir = root.join("cache");
        fs::create_dir_all(&shards_dir).unwrap();

        for b in 0..4usize {
            let fam = format!("치유법{b:02}");
            let lid = format!("{:06}", 2000 + b);
            let s = format!(
                "{}{}",
                norm_row(&lid, &fam, 1000, "기관장", "보고", "OBL", (b * 2) as i64),
                norm_row(
                    &lid,
                    &fam,
                    2000,
                    "기관장",
                    "보고",
                    "PROH",
                    (b * 2 + 1) as i64
                ),
            );
            fs::write(shards_dir.join(format!("norm-{b:02}.jsonl")), s).unwrap();
        }

        let out_cold = root.join("out_cold");
        let out_warm = root.join("out_warm");
        run_checks_dir(&shards_dir, &out_cold, 2, true, None);
        assert_eq!(
            run_checks_dir(&shards_dir, &out_warm, 2, true, Some(&cache_dir)),
            (0, 64)
        );

        let norm_cache = bucket_cache::norm_cache_dir(&cache_dir);
        let mut packs_by_bucket: Vec<(u8, PathBuf)> = fs::read_dir(&norm_cache)
            .unwrap()
            .filter_map(Result::ok)
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                let b_str = name.strip_prefix("bucket_")?.split('_').next()?;
                let b = b_str.parse::<u8>().ok()?;
                name.ends_with(".pack").then_some((b, e.path()))
            })
            .collect();
        packs_by_bucket.sort_by_key(|(b, _)| *b);
        assert_eq!(packs_by_bucket.len(), 64);

        // 1) 버킷 00: 외측 봉투(`KLWNB01\0`) 페이로드 비트 반전
        {
            let p0 = &packs_by_bucket[0].1;
            let mut raw = fs::read(p0).unwrap();
            let last = raw.len() - 1;
            raw[last] ^= 0x5a;
            fs::write(p0, raw).unwrap();
        }
        // 2) 버킷 01: 팩 파일 절단
        {
            let p1 = &packs_by_bucket[1].1;
            fs::write(p1, b"KLWNB01\0TRUNC").unwrap();
        }
        // 3) 버킷 02: 외측 SHA-256 봉투는 유효하나 내측 `KWNBP01\0` 매직이 손상된 페이로드 주입 (`run_bucket_cached` 디코드 실패 분기 검증)
        {
            let p2 = &packs_by_bucket[2].1;
            let fname = p2.file_name().unwrap().to_string_lossy().to_string();
            let sig = fname
                .strip_prefix("bucket_02_")
                .unwrap()
                .strip_suffix(".pack")
                .unwrap();
            bucket_cache::store_bucket(&norm_cache, 2, sig, b"BADINNER_PAYLOAD_BYTES").unwrap();
        }
        // 4) 버킷 03: 외측·내측 헤더와 채널 길이는 모두 유효한 채 채널 JSONL 데이터 내부 아스키 1바이트만 치환
        //    (봉투 SHA-256 비교를 제거한 변이는 내측 디코딩을 그대로 통과해 히트/0-Diff 단언이 반드시 실패함)
        {
            let p3 = &packs_by_bucket[3].1;
            let mut raw = fs::read(p3).unwrap();
            let needle = b"002003";
            let pos = raw[52..]
                .windows(needle.len())
                .rposition(|w| w == needle)
                .expect("bucket 03 channel data must contain law id 002003")
                + 52;
            raw[pos + 5] = b'9';
            fs::write(p3, raw).unwrap();
        }

        let out_heal = root.join("out_heal");
        let (h_heal, m_heal) = run_checks_dir(&shards_dir, &out_heal, 2, true, Some(&cache_dir));
        assert_eq!(
            (h_heal, m_heal),
            (60, 4),
            "only the 4 corrupted buckets (tail bitflip, truncated, bad inner magic, interior channel byte tamper) must miss and self-heal"
        );

        let check_files = [
            "conflicts.jsonl",
            "conflicts.full.jsonl",
            "conflict_groups.jsonl",
            "resolved.jsonl",
            "resolved.full.jsonl",
            "certs.jsonl",
            "abstained.jsonl",
            "quantity_conflicts.jsonl",
            "definition_conflicts.jsonl",
            "farkas_conflicts.jsonl",
            "check_stats.json",
        ];
        for fname in check_files {
            assert_eq!(
                fs::read(out_cold.join(fname)).unwrap(),
                fs::read(out_heal.join(fname)).unwrap(),
                "norm self-heal 0-Diff mismatch on {fname}"
            );
        }

        let out_after = root.join("out_after");
        assert_eq!(
            run_checks_dir(&shards_dir, &out_after, 2, true, Some(&cache_dir)),
            (64, 0),
            "self-healed bucket packs must hit 64/64 on subsequent run"
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// INV-10: `sha256_file_strict`의 hex 인코딩(`{b:02x}`)과 64 KiB 스트리밍 루프를 고정한다.
    /// "abc"·65535/65537B 다이제스트에는 `0x00`(65537B는 선행 바이트) 등 한 자리 hex 바이트가 있어
    /// `{b:02x}` → `{b:x}` 뮤턴트면 길이 62·값 불일치로 실패한다.
    #[test]
    fn inv10_sha256_file_strict_pins_zero_padded_lowercase_hex_and_64k_boundaries() {
        let root = std::env::temp_dir().join(format!("klaw_norm_sha_hex76_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let abc = root.join("abc.bin");
        fs::write(&abc, b"abc").unwrap();
        let got_abc = sha256_file_strict(&abc);
        assert_eq!(got_abc.len(), 64, "SHA-256 hex는 64자여야 함: {got_abc}");
        assert!(
            got_abc
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "소문자 hex 64자여야 함: {got_abc}"
        );
        assert_eq!(
            got_abc, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "알려진 SHA-256('abc') 벡터와 zero-padded 소문자 hex가 바이트 동일해야 함"
        );

        let empty = root.join("empty.bin");
        fs::write(&empty, b"").unwrap();
        assert_eq!(
            sha256_file_strict(&empty),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        // 64 KiB 고정 버퍼 스트리밍 경계(65535/65536/65537B) — Python hashlib 고정값
        for (n, want) in [
            (
                65535usize,
                "6e1bebca6a8229364a162a72ef064826c4cd7457bf54f190ef782bd9deff3e42",
            ),
            (
                65536usize,
                "bf718b6f653bebc184e1479f1935b8da974d701b893afcf49e701f3e2f9f9c5a",
            ),
            (
                65537usize,
                "008ffc88d3c96a9f307524eb361e47c5222a887fc45fa0c1fb8d429c5c23b430",
            ),
        ] {
            let p = root.join(format!("a-{n}.bin"));
            fs::write(&p, vec![b'a'; n]).unwrap();
            let got = sha256_file_strict(&p);
            assert_eq!(got.len(), 64, "{n}B 경계: SHA-256 hex 길이 64 위반: {got}");
            assert_eq!(got, want, "{n}B 경계 SHA-256 고정값과 불일치");
        }

        let _ = fs::remove_dir_all(&root);
    }
    #[test]
    fn probe_qty_ratio_field_order_is_numerator_then_denominator() {
        let r = num_rational::Ratio::new(num_bigint::BigInt::from(2), num_bigint::BigInt::from(3));
        assert_eq!(fmt_ratio_parts(&r), "[2, 3]");
    }
}
