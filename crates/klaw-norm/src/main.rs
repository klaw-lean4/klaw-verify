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
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

const USAGE: &str =
    "사용: klaw-norm check --shards DIR --out DIR [--jobs N] [--full] [--cache-dir DIR]";
const NORM_SRC_HASH: &str = env!("KLAW_NORM_SRC_HASH");
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn die(msg: &str) -> ! {
    eprintln!("{msg}\n{USAGE}");
    std::process::exit(2);
}

/// 샤드 파일 목록. 읽기 오류·비UTF-8 이름·빈 접미사·일반 파일이 아닌 항목·같은 파일 중복을 드러낸다 (#758).
fn shard_files(dir: &Path, prefix: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    let rd = fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
    for e in rd {
        let e = e.unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        let name = e.file_name();
        let Some(n) = name.to_str() else {
            // 접두사·확장자가 맞는 비UTF-8 이름은 침묵 제외하지 않는다
            let bytes = name.as_encoded_bytes();
            if bytes.starts_with(format!("{prefix}-").as_bytes()) && bytes.ends_with(b".jsonl") {
                panic!("샤드 파일 이름이 UTF-8 이 아니다: {}", e.path().display());
            }
            continue;
        };
        if n.starts_with('.') || !n.starts_with(&format!("{prefix}-")) || !n.ends_with(".jsonl") {
            continue;
        }
        let suffix = &n[prefix.len() + 1..n.len() - ".jsonl".len()];
        if suffix.is_empty() {
            panic!("샤드 파일 접미사가 비어 있다: {}", e.path().display());
        }
        let md =
            fs::metadata(e.path()).unwrap_or_else(|err| panic!("{}: {err}", e.path().display()));
        if !md.is_file() {
            panic!("샤드가 일반 파일이 아니다: {}", e.path().display());
        }
        v.push(e.path());
    }
    v.sort();
    v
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

#[derive(Serialize, Deserialize)]
struct CachedTaskMeta {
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
    n: u64,
    #[serde(default)]
    dl_truncated: u64,
}

fn task_exts(t: T, full: bool) -> &'static [&'static str] {
    match (t, full) {
        (T::Norm, true) => &["cs", "cf", "side", "rs", "rf", "ce", "ab"],
        (T::Norm, false) => &["cs", "side", "rs", "ab"],
        _ => &["o"],
    }
}

fn task_tag(t: T, full: bool) -> &'static str {
    match (t, full) {
        (T::Norm, true) => "norm_full",
        (T::Norm, false) => "norm_strip",
        (T::Qty, _) => "qty",
        (T::Def, _) => "def",
        (T::Dl, _) => "dl",
    }
}

fn sha256_file_hex(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher).ok()?;
    let d = hasher.finalize();
    let mut s = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    Some(s)
}

/// 내용주소 캐시 파일 원자적 기록: 같은 경로는 항상 같은 바이트이므로 이미 존재하면 덮어쓰거나 삭제하지 않는다.
fn write_atomic_file(dst: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if dst.exists() {
        return Ok(());
    }
    let seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_os);
    fs::write(&tmp, bytes)?;
    match fs::rename(&tmp, dst) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            if dst.exists() {
                Ok(())
            } else {
                Err(e)
            }
        }
    }
}

/// 대용량 샤드 산출물을 메모리 전체 적재 없이 내용주소 캐시로 원자적 복사한다.
fn copy_atomic_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    if dst.exists() {
        return Ok(());
    }
    let seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_os);
    fs::copy(src, &tmp)?;
    match fs::rename(&tmp, dst) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            if dst.exists() {
                Ok(())
            } else {
                Err(e)
            }
        }
    }
}

fn gc_norm_cache_versions(cache_root: &Path, current_name: &str, keep: usize) {
    let Ok(rd) = fs::read_dir(cache_root) else {
        return;
    };
    let mut entries: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.starts_with("norm_v_") {
            continue;
        }
        if !ent.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let mtime = ent
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        entries.push((mtime, name, ent.path()));
    }
    entries.sort_by(|a, b| {
        let a_cur = a.1 == current_name;
        let b_cur = b.1 == current_name;
        b_cur
            .cmp(&a_cur)
            .then_with(|| b.0.cmp(&a.0))
            .then_with(|| b.1.cmp(&a.1))
    });
    for (_, _, path) in entries.into_iter().skip(keep) {
        let _ = fs::remove_dir_all(path);
    }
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

fn run_task_cached(
    t: T,
    path: &Path,
    tmp: &Path,
    k: usize,
    full: bool,
    bucket_dir: Option<&Path>,
) -> (TaskOut, bool) {
    let Some(bdir) = bucket_dir else {
        return (run_task(t, path, tmp, k, full), false);
    };
    let Some(sha) = sha256_file_hex(path) else {
        return (run_task(t, path, tmp, k, full), false);
    };
    let tag = task_tag(t, full);
    let exts = task_exts(t, full);
    let meta_path = bdir.join(format!("{tag}_{sha}.meta.json"));

    if let Ok(meta_bytes) = fs::read(&meta_path) {
        if let Ok(cm) = serde_json::from_slice::<CachedTaskMeta>(&meta_bytes) {
            let mut ok_all = true;
            for &ext in exts {
                let src = bdir.join(format!("{tag}_{sha}.{ext}"));
                let dst = tmp.join(format!("{k:05}.{ext}"));
                if fs::copy(&src, &dst).is_err() {
                    ok_all = false;
                    break;
                }
            }
            if ok_all {
                return (
                    TaskOut {
                        stats: norm::Stats {
                            group_size: cm.group_size,
                            sig_pairs: cm.sig_pairs,
                            capped_pairs: cm.capped_pairs,
                            amb: cm.amb,
                            conflicts: cm.conflicts,
                            resolved: cm.resolved,
                            abstained: cm.abstained,
                            certs: cm.certs,
                            max_group: cm.max_group,
                        },
                        n: cm.n,
                        dl_truncated: cm.dl_truncated,
                    },
                    true,
                );
            }
        }
    }

    let out = run_task(t, path, tmp, k, full);
    let mut stored_all = true;
    for &ext in exts {
        let src = tmp.join(format!("{k:05}.{ext}"));
        let dst = bdir.join(format!("{tag}_{sha}.{ext}"));
        if copy_atomic_file(&src, &dst).is_err() {
            stored_all = false;
            break;
        }
    }
    if stored_all {
        let cm = CachedTaskMeta {
            group_size: out.stats.group_size.clone(),
            sig_pairs: out.stats.sig_pairs,
            capped_pairs: out.stats.capped_pairs,
            amb: out.stats.amb,
            conflicts: out.stats.conflicts,
            resolved: out.stats.resolved,
            abstained: out.stats.abstained,
            certs: out.stats.certs,
            max_group: out.stats.max_group,
            n: out.n,
            dl_truncated: out.dl_truncated,
        };
        if let Ok(mb) = serde_json::to_vec(&cm) {
            let _ = write_atomic_file(&meta_path, &mb);
        }
    }
    (out, false)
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
/// `cache_dir` 이 주어지면 내용주소(SHA-256) 버킷 캐시에서 미변경 샤드를 복원한다 (`#388` Part 3).
/// 반환값: `(캐시 적중 샤드 수, 새로 계산한 샤드 수)`.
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
        for pre in ["norm", "qty", "def", "dl"] {
            for p in shard_files(sd, pre) {
                let md = fs::metadata(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
                if !seen.insert((md.dev(), md.ino())) {
                    panic!("같은 샤드 파일이 두 이름으로 들어왔다: {}", p.display());
                }
            }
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
    // 네 종류가 모두 없는 입력도 레코드 0건인 견본(kind:id 충돌 견본)이 실제로 있어
    // 빈 산출물로 통과시킨다. 대신 부재 종류를 통계 missing_shard_kinds 에 남기고
    // 경고를 찍어, 잘못 가리킨 빈 디렉터리와 침묵으로 구분한다. 샤드 디렉터리 자체가
    // 없으면 위 canonicalize 에서 이미 실패한다.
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

    let bucket_dir = cache_dir.and_then(|root| {
        let vname = format!("norm_v_{NORM_SRC_HASH}");
        let bdir = root.join(&vname);
        fs::create_dir_all(&bdir).ok()?;
        gc_norm_cache_versions(root, &vname, 2);
        Some(bdir)
    });

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.max(1))
        .build()
        .unwrap_or_else(|e| panic!("스레드 풀: {e}"));
    // 샤드마다 임시 파일에 쓰고(메모리에 결과를 모으지 않음), 끝난 뒤 샤드 순서대로 잇는다.
    // 캐시가 있으면 내용주소 버킷에서 미변경 샤드를 복원한다.
    let pairs: Vec<(TaskOut, bool)> = pool.install(|| {
        tasks
            .par_iter()
            .enumerate()
            .map(|(k, (t, p))| run_task_cached(*t, p, &tmp, k, full, bucket_dir.as_deref()))
            .collect()
    });
    let hits = pairs.iter().filter(|(_, h)| *h).count();
    let misses = pairs.len() - hits;
    let results: Vec<TaskOut> = pairs.into_iter().map(|(o, _)| o).collect();

    let mut st = norm::Stats::default();
    let (mut nq, mut nd, mut nf, mut dl_truncated) = (0u64, 0u64, 0u64, 0u64);
    for ((t, _), r) in tasks.iter().zip(&results) {
        match t {
            T::Norm => {
                for &(b, c) in &r.stats.group_size {
                    st.bump_size(b, c);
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

    // 충돌 묶기 (group_conflicts): 옆 기록만 읽는다. 조각이 없으면 실패한다 (#758).
    // 옆 기록 파일은 스캔할 때 하나씩 열고 닫으며, 묶기 단계에서도 정해진 수만 열어 둔다 (#886).
    let mut g = group::Grouper::default();
    let mut side_paths: Vec<PathBuf> = Vec::new();
    let mut side_lines = 0usize;
    for &k in &norm_ks {
        let f =
            File::open(tf(k, "side")).unwrap_or_else(|e| panic!("옆 기록 임시 파일이 없다: {e}"));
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
        side_paths.push(tf(k, "side"));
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
    let write_conf = |ext: &str, name: &str| {
        let mut w = bw(&stage.join(name));
        let mut i = 0usize;
        for &k in &norm_ks {
            let f =
                File::open(tf(k, ext)).unwrap_or_else(|e| panic!("임시 산출물이 없다 {ext}: {e}"));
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
    write_conf("cs", "conflicts.jsonl");
    if full {
        write_conf("cf", "conflicts.full.jsonl");
    }
    let cat = |ext: &str, name: &str, ks: &[usize]| {
        let mut w = bw(&stage.join(name));
        for &k in ks {
            append(&mut w, &tf(k, ext));
        }
        flush(&mut w, name);
    };
    cat("rs", "resolved.jsonl", &norm_ks);
    cat("ab", "abstained.jsonl", &norm_ks);
    if full {
        cat("rf", "resolved.full.jsonl", &norm_ks);
        cat("ce", "certs.jsonl", &norm_ks);
    }
    for (t, name) in [
        (T::Qty, "quantity_conflicts.jsonl"),
        (T::Def, "definition_conflicts.jsonl"),
        (T::Dl, "farkas_conflicts.jsonl"),
    ] {
        let ks: Vec<usize> = tasks
            .iter()
            .enumerate()
            .filter(|(_, (tt, _))| *tt == t)
            .map(|(k, _)| k)
            .collect();
        cat("o", name, &ks);
    }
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
    (hits, misses)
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
fn probe_qty() {
    let stdin = std::io::stdin();
    let mut w = BufWriter::new(std::io::stdout().lock());
    let fr = |x: &num_rational::BigRational| format!("[{}, {}]", x.numer(), x.denom());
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

        // 1. 캐시 없는 클린 실행 vs 첫 캐시 적재 실행
        let (h0, m0) = run_checks_dir(&shards_dir, &out_clean1, 2, true, None);
        assert_eq!((h0, m0), (0, 5));
        let (h1, m1) = run_checks_dir(&shards_dir, &out_cached1, 2, true, Some(&cache_dir));
        assert_eq!((h1, m1), (0, 5));

        // 2. 무변경 재실행: 5개 샤드 전부 캐시 히트
        let (h2, m2) = run_checks_dir(&shards_dir, &out_cached2, 2, true, Some(&cache_dir));
        assert_eq!((h2, m2), (5, 0));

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

        // 3. norm-01.jsonl 1개 샤드만 변이 → 4개 샤드 캐시 히트, 1개만 재계산 + 전역 Grouper 재번호 부여 0-Diff
        let s1_mut = format!(
            "{}{}{}{}",
            s1,
            norm_row("000303", "병법", 1000, "운전자", "신고", "OBL", 4),
            norm_row("000303", "병법", 3000, "운전자", "신고", "PROH", 5),
            norm_row("000303", "병법", 4000, "운전자", "신고", "PROH", 6),
        );
        fs::write(shards_dir.join("norm-01.jsonl"), &s1_mut).unwrap();

        let (hm, mm) = run_checks_dir(&shards_dir, &out_mut_cached, 2, true, Some(&cache_dir));
        assert_eq!((hm, mm), (4, 1));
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
}
