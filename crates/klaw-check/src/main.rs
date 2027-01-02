//! klaw-check CLI. 입력·출력은 모두 JSONL(한 줄에 dict 하나, 파이썬 json.dumps(ensure_ascii=False) 형식).
//!
//! klaw-check check --laws F [--laws-wrapped] --refs F --deleg F (--junyong-idx F | --junyong F) [--annex F]
//!     [--date YYYYMMDD] [--detc DIR,DIR --snapshot YYYYMMDD] [--prec DIR,DIR] [--expc DIR,DIR] [--cache-dir DIR] --faults-out F [--refs-out F]
//!     [--ok-out F] [--stats-out F] [--jobs N]
//!
//! 경계 규칙 (#766):
//! - 출력 경로가 입력 경로와 같거나 출력끼리 같으면 실행하지 않는다(입력 절삭·서로 덮어쓰기 방지).
//! - 산출물은 같은 디렉터리의 임시 파일에 쓰고, 전부를 만든 뒤 한 번에 rename 한다. 확정 중 실패하면
//!   옛 산출물 백업을 되돌리므로 이전 실행의 산출물·통계가 새 산출물과 섞이지 않는다.
//! - 인자는 OsString 으로 읽어 비UTF-8 에서 패닉하지 않고, 중복·옵션 흡수·범위 밖 --jobs 를 명시 오류로 돌려준다.

use klaw_check::py::{dumps, Code};
use klaw_check::serde_json::{self, Map, Value};
use klaw_check::{
    compact_law, detc_bytes_tracked, detc_file, dup_key, expc_bytes_tracked, expc_file, glob_xml,
    jun_nodes, parse_basis_date, parse_date_arg, prec_bytes_tracked, prec_file, CachedLaw, Checker,
    DelegOutcome, DetcFileOut, DetcWitness, ExpcFileOut, ExpcWitness, Law, LawIn, PrecFileOut,
    PrecWitness, Wrapped, MAX_XML_INPUT_BYTES,
};
use rayon::prelude::*;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::Mutex;

type Obj = Map<String, Value>;
type R<T> = Result<T, String>;
const CHECK_SRC_HASH: &str = env!("KLAW_CHECK_SRC_HASH");
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// --jobs 상한. 이보다 크면 스레드 풀을 만들다 실패하거나 사실상 멈춘다 (#766).
const MAX_JOBS: usize = 1024;

/// 만들어 둔 임시 파일. 오류로 끝나면 지운다(이전 산출물은 손대지 않는다).
static TEMPS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn temp_register(p: &Path) {
    if let Ok(mut v) = TEMPS.lock() {
        v.push(p.to_path_buf());
    }
}
fn temp_forget(p: &Path) {
    if let Ok(mut v) = TEMPS.lock() {
        v.retain(|x| x != p);
    }
}
fn temp_cleanup() {
    if let Ok(mut v) = TEMPS.lock() {
        for p in v.drain(..) {
            let _ = std::fs::remove_file(&p);
        }
    }
}

// ------------------------------------------------------------ 인자

struct Args {
    laws: PathBuf,
    /// Some(true)=wrapped, Some(false)=plain, None=줄마다 가린다
    laws_wrapped: Option<bool>,
    refs: PathBuf,
    deleg: PathBuf,
    junyong_idx: Option<PathBuf>,
    junyong: Option<PathBuf>,
    annex: Option<PathBuf>,
    date: String,
    detc: Vec<PathBuf>,
    prec: Vec<PathBuf>,
    expc: Vec<PathBuf>,
    snapshot: String,
    faults_out: PathBuf,
    refs_out: Option<PathBuf>,
    ok_out: Option<PathBuf>,
    stats_out: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    jobs: usize,
}

const USAGE: &str = "사용법: klaw-check check --laws F --refs F --deleg F (--junyong-idx F | --junyong F) [--annex F] [--date D] [--detc DIRS --snapshot D] [--prec DIRS] [--expc DIRS] [--cache-dir DIR] --faults-out F [--refs-out F] [--ok-out F] [--stats-out F] [--jobs N]";

fn read_opt(
    it: &mut std::iter::Peekable<std::vec::IntoIter<OsString>>,
    name: &str,
    inline: Option<String>,
) -> R<String> {
    if let Some(v) = inline {
        if v.is_empty() {
            return Err(format!("{name} 값이 비었다"));
        }
        return Ok(v);
    }
    match it.peek() {
        None => Err(format!("{name} 에 값이 없다")),
        Some(n) => {
            let s = n
                .to_str()
                .ok_or_else(|| format!("{name} 값이 UTF-8 이 아니다"))?;
            if s.starts_with("--") {
                return Err(format!(
                    "{name} 에 값이 없다(다음 옵션을 값으로 먹지 않는다): {s}"
                ));
            }
            let s = s.to_string();
            it.next();
            Ok(s)
        }
    }
}

fn parse_args() -> R<Args> {
    let raw: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mut it = raw.into_iter().peekable();
    match it.next() {
        Some(w) if w.to_str() == Some("check") => {}
        Some(w) => {
            return Err(format!(
                "알 수 없는 명령: {} (check 만 받는다). {USAGE}",
                w.to_string_lossy()
            ))
        }
        None => return Err(USAGE.into()),
    }
    let mut laws: Option<PathBuf> = None;
    let mut laws_wrapped: Option<bool> = None;
    let mut refs: Option<PathBuf> = None;
    let mut deleg: Option<PathBuf> = None;
    let mut junyong_idx: Option<PathBuf> = None;
    let mut junyong: Option<PathBuf> = None;
    let mut annex: Option<PathBuf> = None;
    let mut date = String::new();
    let mut detc_raw: Option<String> = None;
    let mut prec_raw: Option<String> = None;
    let mut expc_raw: Option<String> = None;
    let mut snapshot = String::new();
    let mut snapshot_seen = false;
    let mut faults_out: Option<PathBuf> = None;
    let mut refs_out: Option<PathBuf> = None;
    let mut ok_out: Option<PathBuf> = None;
    let mut stats_out: Option<PathBuf> = None;
    let mut cache_dir: Option<PathBuf> = None;
    let mut jobs = 0usize;
    let mut jobs_seen = false;
    let mut seen: HashSet<&'static str> = HashSet::new();
    let once = |k: &'static str, seen: &mut HashSet<&'static str>| -> R<()> {
        if !seen.insert(k) {
            return Err(format!(
                "{k} 를 두 번 주었다(먼저 준 값을 조용히 버리지 않는다)"
            ));
        }
        Ok(())
    };

    while let Some(a) = it.next() {
        let a = a
            .to_str()
            .ok_or_else(|| "인자가 UTF-8 이 아니다".to_string())?
            .to_string();
        let (k, inline) = match a.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k.to_string(), Some(v.to_string())),
            _ => (a.clone(), None),
        };
        match k.as_str() {
            "--laws" => {
                once("--laws", &mut seen)?;
                laws = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--laws-wrapped" | "--laws-plain" => {
                once("--laws-wrapped·--laws-plain", &mut seen)?;
                if inline.is_some() {
                    return Err(format!("{k} 는 값을 받지 않는다"));
                }
                laws_wrapped = Some(k == "--laws-wrapped");
            }
            "--refs" => {
                once("--refs", &mut seen)?;
                refs = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--deleg" => {
                once("--deleg", &mut seen)?;
                deleg = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--junyong-idx" => {
                once("--junyong-idx·--junyong", &mut seen)?;
                junyong_idx = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--junyong" => {
                once("--junyong-idx·--junyong", &mut seen)?;
                junyong = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--annex" => {
                once("--annex", &mut seen)?;
                annex = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--date" => {
                once("--date", &mut seen)?;
                date = read_opt(&mut it, &k, inline)?;
            }
            "--detc" => {
                once("--detc", &mut seen)?;
                detc_raw = Some(read_opt(&mut it, &k, inline)?);
            }
            "--prec" => {
                once("--prec", &mut seen)?;
                prec_raw = Some(read_opt(&mut it, &k, inline)?);
            }
            "--expc" => {
                once("--expc", &mut seen)?;
                expc_raw = Some(read_opt(&mut it, &k, inline)?);
            }
            "--snapshot" => {
                once("--snapshot", &mut seen)?;
                snapshot = read_opt(&mut it, &k, inline)?;
                snapshot_seen = true;
            }
            "--faults-out" => {
                once("--faults-out", &mut seen)?;
                faults_out = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--refs-out" => {
                once("--refs-out", &mut seen)?;
                refs_out = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--ok-out" => {
                once("--ok-out", &mut seen)?;
                ok_out = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--stats-out" => {
                once("--stats-out", &mut seen)?;
                stats_out = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--cache-dir" => {
                once("--cache-dir", &mut seen)?;
                cache_dir = Some(PathBuf::from(read_opt(&mut it, &k, inline)?));
            }
            "--jobs" => {
                once("--jobs", &mut seen)?;
                let v = read_opt(&mut it, &k, inline)?;
                jobs = v
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| format!("--jobs 는 1 이상 {MAX_JOBS} 이하의 정수: '{v}'"))?;
                jobs_seen = true;
            }
            other => return Err(format!("모르는 인자: {other}. {USAGE}")),
        }
    }

    // --detc: 빈 항목을 조용히 접지 않는다(`--detc ,,` 가 --snapshot 요구를 우회하던 자리).
    let mut detc: Vec<PathBuf> = Vec::new();
    if let Some(raw) = detc_raw {
        for part in raw.split(',') {
            if part.is_empty() {
                return Err(format!("--detc 에 빈 항목이 있다: '{raw}'"));
            }
            let p = PathBuf::from(part);
            if !detc.iter().any(|q| q == &p) {
                detc.push(p);
            }
        }
    }
    let mut prec: Vec<PathBuf> = Vec::new();
    if let Some(raw) = prec_raw {
        for part in raw.split(',') {
            if part.is_empty() {
                return Err(format!("--prec 에 빈 항목이 있다: '{raw}'"));
            }
            prec.push(PathBuf::from(part));
        }
    }
    let mut expc: Vec<PathBuf> = Vec::new();
    if let Some(raw) = expc_raw {
        for part in raw.split(',') {
            if part.is_empty() {
                return Err(format!("--expc 에 빈 항목이 있다: '{raw}'"));
            }
            expc.push(PathBuf::from(part));
        }
    }

    let laws = laws.ok_or("--laws 는 꼭 있어야 한다")?;
    let refs = refs.ok_or("--refs 는 꼭 있어야 한다")?;
    let deleg = deleg.ok_or("--deleg 는 꼭 있어야 한다")?;
    let faults_out = faults_out.ok_or("--faults-out 는 꼭 있어야 한다")?;
    if junyong_idx.is_some() == junyong.is_some() {
        return Err("--junyong-idx 와 --junyong 가운데 하나만 준다".into());
    }
    if detc.is_empty() {
        if snapshot_seen && expc.is_empty() && prec.is_empty() {
            return Err("--snapshot 은 --detc(또는 --expc·--prec)와 함께 써야 한다".into());
        }
    } else if !snapshot_seen {
        return Err("--detc 에는 --snapshot YYYYMMDD 가 필요하다".into());
    }
    // 빈 --snapshot 은 날짜 없음(--date "")과 다르다: 준 이상 실제 날짜여야 한다.
    if snapshot_seen && snapshot.trim().is_empty() {
        return Err("--snapshot 에 빈 값을 줄 수 없다(YYYYMMDD 필요)".into());
    }
    if jobs_seen && (jobs == 0 || jobs > MAX_JOBS) {
        return Err(format!("--jobs 는 1 이상 {MAX_JOBS} 이하: {jobs}"));
    }
    if cache_dir.is_none() {
        cache_dir = std::env::var_os("KLAW_CHECK_CACHE_DIR")
            .filter(|s| !s.to_string_lossy().trim().is_empty())
            .map(PathBuf::from);
    }
    Ok(Args {
        laws,
        laws_wrapped,
        refs,
        deleg,
        junyong_idx,
        junyong,
        annex,
        date,
        detc,
        prec,
        expc,
        snapshot,
        faults_out,
        refs_out,
        ok_out,
        stats_out,
        cache_dir,
        jobs,
    })
}

// ------------------------------------------------------------ 입출력

fn open(p: &Path) -> R<BufReader<File>> {
    let f = File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(BufReader::with_capacity(1 << 20, f))
}

/// 같은 디렉터리의 임시 파일에 쓰고 끝에서 rename 하는 출력 (#766).
struct Sink {
    path: PathBuf,
    tmp: PathBuf,
    w: BufWriter<File>,
    lines: usize,
}

impl Sink {
    fn create(path: &Path, what: &str) -> R<Sink> {
        let parent = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let name = path
            .file_name()
            .ok_or_else(|| format!("{what} 에 파일 이름이 없다: {}", path.display()))?
            .to_string_lossy()
            .into_owned();
        let mut last = String::new();
        for attempt in 0..100u32 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let tmp = parent.join(format!(
                ".{name}.klaw-check-{}-{nanos}-{attempt}.tmp",
                std::process::id()
            ));
            match OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(f) => {
                    temp_register(&tmp);
                    return Ok(Sink {
                        path: path.to_path_buf(),
                        tmp,
                        w: BufWriter::with_capacity(1 << 20, f),
                        lines: 0,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    last = e.to_string();
                }
                Err(e) => return Err(format!("{what} 를 만들지 못했다: {}: {e}", path.display())),
            }
        }
        Err(format!(
            "{what} 임시 파일을 만들지 못했다: {}: {last}",
            path.display()
        ))
    }

    fn bytes(&mut self, b: &[u8], what: &str) -> R<()> {
        self.w
            .write_all(b)
            .map_err(|e| format!("{what} 쓰기 실패: {}: {e}", self.path.display()))
    }

    fn obj(&mut self, o: &Obj, what: &str) -> R<()> {
        let line = line_of(o);
        self.bytes(line.as_bytes(), what)?;
        self.lines += 1;
        Ok(())
    }

    /// 임시 파일을 비우고 동기화해 확정 준비를 마친다(아직 제자리로 옮기지 않는다).
    fn finish(self) -> R<Prepared> {
        let Sink {
            path, tmp, mut w, ..
        } = self;
        w.flush()
            .map_err(|e| format!("쓰기 실패: {}: {e}", path.display()))?;
        w.get_ref()
            .sync_all()
            .map_err(|e| format!("쓰기 실패: {}: {e}", path.display()))?;
        drop(w);
        Ok(Prepared { path, tmp })
    }
}

/// 확정 준비가 끝난 산출물(임시 파일 + 실제 경로).
struct Prepared {
    path: PathBuf,
    tmp: PathBuf,
}

/// 산출물 전부를 한 번에 확정한다. 모든 임시 파일을 먼저 만들고 비운 뒤,
/// 옛 산출물을 백업으로 옮기고 새 산출물을 제자리로 옮긴다. 중간에 실패하면
/// 이미 놓인 새 산출물을 지우고 백업을 되돌려, 새것·옛것이 섞인 조합을 남기지 않는다.
/// (강제 종료 시에는 백업이 남을 수 있다 — 그 경우에도 새 조합이 완성된 것으로 보지 않는다.)
fn commit_all(sinks: Vec<Sink>) -> R<()> {
    let mut prepared: Vec<Prepared> = Vec::with_capacity(sinks.len());
    for s in sinks {
        prepared.push(s.finish()?);
    }
    // 목적지가 디렉터리면 백업으로 옮겨 버리지 않도록, 무엇도 옮기기 전에 거부한다.
    for p in &prepared {
        if let Ok(m) = std::fs::symlink_metadata(&p.path) {
            if m.file_type().is_dir() {
                return Err(format!("산출물 자리가 디렉터리다: {}", p.path.display()));
            }
        }
    }
    // 옛 산출물을 백업 이름으로 옮긴다.
    let mut backups: Vec<Option<PathBuf>> = Vec::with_capacity(prepared.len());
    for p in &prepared {
        if std::fs::symlink_metadata(&p.path).is_err() {
            backups.push(None);
            continue;
        }
        let parent = match p.path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let name = p
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut moved = None;
        let mut last = String::new();
        for attempt in 0..100u32 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let bak = parent.join(format!(
                ".{name}.klaw-check-{}-{nanos}-{attempt}.bak",
                std::process::id()
            ));
            if std::fs::symlink_metadata(&bak).is_ok() {
                continue;
            }
            match std::fs::rename(&p.path, &bak) {
                Ok(()) => {
                    temp_register(&bak);
                    moved = Some(bak);
                    break;
                }
                Err(e) => {
                    last = e.to_string();
                    break;
                }
            }
        }
        match moved {
            Some(bak) => backups.push(Some(bak)),
            None => {
                restore_backups(&prepared, &backups, backups.len());
                return Err(format!(
                    "이전 산출물을 백업으로 옮기지 못했다: {}: {last}",
                    p.path.display()
                ));
            }
        }
    }
    // 새 산출물을 제자리로 옮긴다. 실패하면 놓인 새것을 지우고 백업을 되돌린다.
    for (idx, p) in prepared.iter().enumerate() {
        if let Err(e) = std::fs::rename(&p.tmp, &p.path) {
            for q in &prepared[..idx] {
                let _ = std::fs::remove_file(&q.path);
            }
            restore_backups(&prepared, &backups, prepared.len());
            return Err(format!(
                "산출물을 옮기지 못했다: {} → {}: {e} (이전 산출물로 되돌렸다)",
                p.tmp.display(),
                p.path.display()
            ));
        }
        temp_forget(&p.tmp);
    }
    for bak in backups.into_iter().flatten() {
        if std::fs::remove_file(&bak).is_ok() {
            temp_forget(&bak);
        }
        // 지우지 못한 백업은 임시 파일 정리(temp_cleanup)에 맡긴다.
    }
    Ok(())
}

/// 백업으로 옮겨 둔 옛 산출물을 제자리로 되돌린다(`upto` 개까지).
fn restore_backups(prepared: &[Prepared], backups: &[Option<PathBuf>], upto: usize) {
    for (p, bak) in prepared.iter().zip(backups.iter()).take(upto) {
        if let Some(bak) = bak {
            if std::fs::rename(bak, &p.path).is_ok() {
                temp_forget(bak);
            }
        }
    }
}

/// 빈 줄을 뺀 줄을 n개씩 묶어 읽는다 (줄 앞 BOM 은 떼어 낸다).
fn windows(p: &Path, n: usize, mut f: impl FnMut(Vec<String>) -> R<()>) -> R<()> {
    let mut buf = Vec::with_capacity(n);
    for line in open(p)?.lines() {
        let mut line = line.map_err(|e| format!("{}: {e}", p.display()))?;
        if line.starts_with('\u{feff}') {
            // 줄 앞 BOM 만 떼어 낸다 (나머지 줄은 그대로 넘긴다: 큰 입력에서 복사를 만들지 않는다).
            line = line.trim_start_matches('\u{feff}').to_string();
        }
        if line.trim().is_empty() {
            continue;
        }
        buf.push(line);
        if buf.len() == n {
            f(std::mem::take(&mut buf))?;
        }
    }
    if !buf.is_empty() {
        f(buf)?;
    }
    Ok(())
}

fn parse_obj(line: &str, what: &str) -> R<Obj> {
    match serde_json::from_str::<Value>(line) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err(format!("{what}: dict 가 아닌 줄")),
        Err(e) => Err(format!("{what}: {e}")),
    }
}

fn line_of(o: &Obj) -> String {
    let mut s = String::new();
    dumps(&mut s, &Value::Object(o.clone()));
    s.push('\n');
    s
}

fn check_dup_keys(line: &str, what: &str) -> R<()> {
    match dup_key(line) {
        Ok(Some(k)) => Err(format!("{what}: 같은 객체에 키 '{k}' 가 두 번 있다")),
        Ok(None) => Ok(()),
        // 모양이 깨진 줄은 serde 가 더 정확한 오류로 알려 준다.
        Err(_) => Ok(()),
    }
}

/// `--laws` 한 줄의 꼴. `Some(true)`=wrapped(`{file,law,err}`), `Some(false)`=plain(`{id,...}`).
fn law_shape(o: &Obj) -> Option<bool> {
    let has_law = o.contains_key("law");
    let has_err = o.contains_key("err");
    let has_id = o.contains_key("id");
    if has_id && !has_law && !has_err {
        Some(false)
    } else if (has_law || has_err) && !has_id {
        Some(true)
    } else {
        None
    }
}

// ------------------------------------------------------------ 내부 식별자

#[derive(Default)]
struct Interner(HashMap<String, u32>);
impl Interner {
    fn id(&mut self, s: String) -> R<u32> {
        if let Some(&v) = self.0.get(&s) {
            return Ok(v);
        }
        let n = u32::try_from(self.0.len()).map_err(|_| {
            format!(
                "인용에 나온 법령 이름이 너무 많다(u32 넘침): {}",
                self.0.len()
            )
        })?;
        self.0.insert(s, n);
        Ok(n)
    }
    fn get(&self, s: &str) -> Option<u32> {
        self.0.get(s).copied()
    }
}

#[derive(Serialize, Deserialize)]
struct CachedDetcEntry {
    witness: DetcWitness,
    read: bool,
    /// 읽지 못한 까닭 (#766). 옛 캐시 항목에는 없어 기본값 None.
    #[serde(default)]
    skip: Option<String>,
    faults: Vec<Obj>,
}

#[derive(Serialize, Deserialize)]
struct CachedPrecEntry {
    witness: PrecWitness,
    read: bool,
    #[serde(default)]
    skip: Option<String>,
    faults: Vec<Obj>,
}

#[derive(Serialize, Deserialize)]
struct CachedExpcEntry {
    witness: ExpcWitness,
    read: bool,
    #[serde(default)]
    skip: Option<String>,
    #[serde(default)]
    explicit_case: bool,
    faults: Vec<Obj>,
}

#[derive(Hash, PartialEq, Eq)]
struct ExpcEmittedKey {
    law: String,
    art: String,
    para: i64,
    item: String,
    org: String,
    case: String,
    decided: String,
    kind: String,
    ruling: String,
    partial: bool,
}

fn gc_check_cache_versions(cache_root: &Path, current_name: &str, keep: usize) {
    let Ok(rd) = fs::read_dir(cache_root) else {
        return;
    };
    let mut entries: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.starts_with("check_v_") {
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

/// 캐시 팩 퇴거·발행을 직렬화하는 샤드 디렉터리 배타 잠금 (`#62` nb-3, klaw-norm과 동일 규율).
fn acquire_cache_repair_lock(dir: &Path) -> Option<File> {
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(dir.join(".check_repair.lock"))
        .ok()?;
    f.lock().ok()?;
    Some(f)
}

#[cfg(unix)]
fn same_cache_file_identity(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_cache_file_identity(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    // 비-unix에는 std만으로 inode에 해당하는 안정 신원이 없다. 길이·수정·생성시각을 모두
    // 대조하고 하나라도 읽을 수 없으면 신원 불확실로 보아 퇴거하지 않는다(fail-closed).
    // 퇴거를 건너뛰어도 미스 후 재계산·원자 교체로 자가 치유된다. 잔여 한계와 최악 결과
    // (유효 팩 삭제 시 재계산뿐)는 klaw-norm bucket_cache의 동일 함수 주석 참조.
    a.len() == b.len()
        && a.modified().ok().is_some()
        && a.modified().ok() == b.modified().ok()
        && a.created().ok().is_some()
        && a.created().ok() == b.created().ok()
}

/// 열었던 손상 팩(`opened_md`)과 현재 경로의 신원이 같을 때만 잠금 아래에서 삭제한다.
/// 동시 실행이 이미 유효 팩으로 원자 교체했으면 보존하고, 잠금 획득에 실패하면 삭제 자체를
/// 건너뛴다(fail-closed, 미스 처리만). 심링크면 대상 신원을 대조해 링크 자체만 제거한다.
fn evict_corrupt_cache_file(path: &Path, opened_md: &fs::Metadata) {
    let Some(parent) = path.parent() else { return };
    let Some(_guard) = acquire_cache_repair_lock(parent) else {
        return;
    };
    let Ok(link_md) = fs::symlink_metadata(path) else {
        return;
    };
    let cur_md = if link_md.file_type().is_symlink() {
        #[cfg(windows)]
        {
            // Never follow a path-level reparse point while evicting; it may target a pipe.
            return;
        }
        #[cfg(not(windows))]
        match fs::metadata(path) {
            Ok(md) => md,
            // 끊긴 심링크: 링크 자체의 신원이 대조 대상과 같을 때만 링크를 제거한다.
            // 대상 신원을 들고 온 기존 호출자는 링크 신원과 일치할 수 없어 보존된다.
            Err(_) => link_md,
        }
    } else {
        link_md
    };
    if same_cache_file_identity(opened_md, &cur_md) {
        let _ = fs::remove_file(path);
    }
}

/// `open` 전에 정규 파일 여부를 선확인한다 (`#68` validNB-1). FIFO·소켓·장치를
/// `File::open` 하면 쓰기 쪽이 붙을 때까지 무기한 멈추므로, 비정규 항목은 열지 않고
/// 즉시 미스+신원 대조 퇴거로 닫는다. Unix/기타 지원 플랫폼에서는 심링크 대상을 판정하고,
/// 비정규 대상이면 링크만 퇴거해 대상은 보존한다. Windows는 경로상의 reparse point를
/// 따라가지 않고 캐시 미스로 처리한다.
/// 직접 놓인 디렉터리는 지우지 않고 미스만 반환한다. 선확인~`open` 사이 교체 경합은
/// `open_regular_cache_file`의 `O_NONBLOCK` open + 디스크립터 `is_file()` 재확인이 닫는다.
fn precheck_regular_cache_file_info(path: &Path) -> Option<(fs::Metadata, bool)> {
    let link_md = fs::symlink_metadata(path).ok()?;
    if link_md.file_type().is_symlink() {
        #[cfg(windows)]
        {
            // Windows cache contract: path-level symlinks/reparse points are misses, never followed.
            return None;
        }
        #[cfg(not(windows))]
        match fs::metadata(path) {
            Ok(md) if md.is_file() => Some((md, true)),
            Ok(md) => {
                evict_corrupt_cache_file(path, &md);
                None
            }
            Err(_) => {
                evict_corrupt_cache_file(path, &link_md);
                None
            }
        }
    } else if link_md.is_file() {
        Some((link_md, false))
    } else {
        if !link_md.is_dir() {
            evict_corrupt_cache_file(path, &link_md);
        }
        None
    }
}

/// `open` 자체가 실패(`ENXIO` AF_UNIX 소켓·장치, `ENOENT`/`ELOOP` 끊긴/순환 심링크,
/// `EACCES` 읽기 권한 상실 잔여 파일)했을 때 잔여 비정규/불능 항목을 신원 대조 아래 퇴거한다.
/// 일시적 디스크립터 고갈(`EMFILE`/`ENFILE`)로 열린 정상 파일은 퇴거하지 않는다.
/// PermissionDenied 재확인에서 다른 정규 파일이 발견되면 최초 선확인 파일만 기준으로 삼아 새 파일을 보존한다.
fn handle_open_cache_error(path: &Path, err: &std::io::Error, precheck_md: &fs::Metadata) {
    if let Some((current_md, _)) = precheck_regular_cache_file_info(path) {
        if err.kind() == std::io::ErrorKind::PermissionDenied
            && same_cache_file_identity(precheck_md, &current_md)
        {
            evict_corrupt_cache_file(path, precheck_md);
        }
    }
}

fn verify_opened_regular_cache_file(path: &Path, f: File) -> Option<(File, fs::Metadata)> {
    let opened_md = f.metadata().ok()?;
    if !opened_md.is_file() {
        drop(f);
        evict_corrupt_cache_file(path, &opened_md);
        return None;
    }
    Some((f, opened_md))
}

/// 플랫폼별 TOCTOU 방어 계약:
/// - Unix: `O_NONBLOCK` open + fd `is_file()` 재확인 + `open` 오류 시 `handle_open_cache_error` 퇴거.
/// - Windows: 선확인 시 정규 파일(`!was_symlink`)이었으면 `FILE_FLAG_OPEN_REPARSE_POINT`(`0x0020_0000`)로
///   열어 `regular -> NTFS reparse/심링크(\.\pipe\...)` 교체 경합을 파이프 연결 없이 차단·퇴거한다.
/// - 기타 비-Unix/비-Windows: 표준 `File::open` + `handle_open_cache_error` (동일 캐시 디렉터리 쓰기 권한자 전제).
#[cfg(unix)]
fn open_regular_cache_file_checked(
    path: &Path,
    _was_symlink: bool,
    precheck_md: &fs::Metadata,
) -> Option<(File, fs::Metadata)> {
    use std::os::unix::fs::OpenOptionsExt as _;
    match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => verify_opened_regular_cache_file(path, f),
        Err(err) => {
            handle_open_cache_error(path, &err, precheck_md);
            None
        }
    }
}

#[cfg(windows)]
fn open_regular_cache_file_checked(
    path: &Path,
    was_symlink: bool,
    precheck_md: &fs::Metadata,
) -> Option<(File, fs::Metadata)> {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // Windows cache contract: symlink/reparse candidates are misses and are never followed or opened.
    if was_symlink {
        return None;
    }
    match OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(f) => verify_opened_regular_cache_file(path, f),
        Err(err) => {
            handle_open_cache_error(path, &err, precheck_md);
            None
        }
    }
}

#[cfg(all(not(unix), not(windows)))]
fn open_regular_cache_file_checked(
    path: &Path,
    _was_symlink: bool,
    precheck_md: &fs::Metadata,
) -> Option<(File, fs::Metadata)> {
    match File::open(path) {
        Ok(f) => verify_opened_regular_cache_file(path, f),
        Err(err) => {
            handle_open_cache_error(path, &err, precheck_md);
            None
        }
    }
}

#[cfg(test)]
fn open_regular_cache_file_after_precheck(
    path: &Path,
    was_symlink: bool,
    precheck_md: &fs::Metadata,
) -> Option<(File, fs::Metadata)> {
    open_regular_cache_file_checked(path, was_symlink, precheck_md)
}

#[cfg(test)]
fn open_regular_cache_file(path: &Path) -> Option<(File, fs::Metadata)> {
    let (precheck_md, was_symlink) = precheck_regular_cache_file_info(path)?;
    open_regular_cache_file_after_precheck(path, was_symlink, &precheck_md)
}

/// 임시 팩을 잠금 아래에서 원자 발행한다. 잠금 획득에 실패하면 발행하지 않는다(fail-closed).
/// 캐시 기록 실패는 재계산으로 흡수되므로 정확성에는 영향이 없다.
fn publish_cache_file(tmp: &Path, dst: &Path) -> bool {
    let Some(parent) = dst.parent() else {
        return false;
    };
    let Some(_guard) = acquire_cache_repair_lock(parent) else {
        return false;
    };
    fs::rename(tmp, dst).is_ok()
}

const COMPACT_ENVELOPE_MAGIC: &[u8; 8] = b"KLWCC01\0";
const DETC_ENVELOPE_MAGIC: &[u8; 8] = b"KLWCD01\0";
const PREC_ENVELOPE_MAGIC: &[u8; 8] = b"KLWCP01\0";
const EXPC_ENVELOPE_MAGIC: &[u8; 8] = b"KLWCX01\0";
const EDGE_ENVELOPE_MAGIC: &[u8; 8] = b"KLWCE01\0";
const ANNEX_ENVELOPE_MAGIC: &[u8; 8] = b"KLWCA01\0";
const CHECK_ENVELOPE_HEADER_LEN: usize = 8 + 8 + 32;

/// 호출자별 봉투 파일 크기 상한 (`#68` validNB-2, resolve 리더와 같은 위협 모델).
/// 상한 초과는 해싱·역직렬화 전에 미스+퇴거로 닫아 거대 파일의 해싱 비용과
/// 위조 다이제스트 거대 JSON의 serde 할당을 함께 막는다. 값은 legit 페이로드
/// 규모 근거로 정한다(초과 시에도 미스·재계산이라 정확성은 유지된다):
/// - compact: 단일 법령 `CachedLaw` 전체 구조라 resolve 법령 봉투와 같은 64 MiB.
/// - detc: 단일 결정례의 witness(조문 probe 포함)+faults라 64 MiB.
/// - annex: 한 법령 run(최대 `MAX_SRC_RUN_LINES`=16,384줄)의 faults만이라 64 MiB
///   (줄당 약 4 KiB까지 수용).
/// - edges: 같은 run 상한에서 줄별 refs/ok/faults 출력 문자열과 recvs/juns를
///   함께 담으므로 줄당 약 16 KiB까지 수용하는 256 MiB.
const MAX_COMPACT_ENVELOPE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DETC_ENVELOPE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PREC_ENVELOPE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_EXPC_ENVELOPE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ANNEX_ENVELOPE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_EDGE_ENVELOPE_BYTES: u64 = 256 * 1024 * 1024;

/// 봉투 캐시(v1) 버전 서브디렉터리. 무봉투 구파일(`compact/<xx>/*.json`, `detc/<xx>/*.json`)과
/// 섞이지 않도록 봉투 캐시는 이 서브디렉터리 아래에만 쓰고 읽는다 (`#66` BLK-1).
const CHECK_CACHE_ENV_DIR: &str = "env1";

/// compact 캐시 키 축: `(CHECK_SRC_HASH, date, wrapped, want_amend, full law line)`.
fn compact_cache_key(date: &str, wrapped: bool, want_amend: bool, line: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-check-compact-cache-v2\0");
    h.update((CHECK_SRC_HASH.len() as u64).to_le_bytes());
    h.update(CHECK_SRC_HASH.as_bytes());
    h.update((date.len() as u64).to_le_bytes());
    h.update(date.as_bytes());
    h.update([wrapped as u8, want_amend as u8]);
    h.update((line.len() as u64).to_le_bytes());
    h.update(line.as_bytes());
    sha256_hex_finish(h)
}

fn compact_cache_path(compact_dir: &Path, key: &str) -> PathBuf {
    compact_dir
        .join(CHECK_CACHE_ENV_DIR)
        .join(&key[0..2])
        .join(format!("{key}.pack"))
}

/// detc 캐시 키 축: `(CHECK_SRC_HASH, snapshot, basename, raw XML bytes)`.
fn detc_cache_key(snapshot: &str, base_nm: &str, raw: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-check-detc-cache-v2\0");
    h.update((CHECK_SRC_HASH.len() as u64).to_le_bytes());
    h.update(CHECK_SRC_HASH.as_bytes());
    h.update((snapshot.len() as u64).to_le_bytes());
    h.update(snapshot.as_bytes());
    h.update((base_nm.len() as u64).to_le_bytes());
    h.update(base_nm.as_bytes());
    h.update((raw.len() as u64).to_le_bytes());
    h.update(raw);
    sha256_hex_finish(h)
}

fn detc_cache_path(detc_dir: &Path, key: &str) -> PathBuf {
    detc_dir
        .join(CHECK_CACHE_ENV_DIR)
        .join(&key[0..2])
        .join(format!("{key}.pack"))
}

fn prec_cache_key(base_nm: &str, raw: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-check-prec-cache-v1\0");
    h.update((CHECK_SRC_HASH.len() as u64).to_le_bytes());
    h.update(CHECK_SRC_HASH.as_bytes());
    h.update((base_nm.len() as u64).to_le_bytes());
    h.update(base_nm.as_bytes());
    h.update((raw.len() as u64).to_le_bytes());
    h.update(raw);
    sha256_hex_finish(h)
}

fn prec_cache_path(prec_dir: &Path, key: &str) -> PathBuf {
    prec_dir
        .join(CHECK_CACHE_ENV_DIR)
        .join(&key[0..2])
        .join(format!("{key}.pack"))
}

fn expc_cache_key(base_nm: &str, raw: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(b"klaw-check-expc-cache-v1\0");
    h.update((CHECK_SRC_HASH.len() as u64).to_le_bytes());
    h.update(CHECK_SRC_HASH.as_bytes());
    h.update((base_nm.len() as u64).to_le_bytes());
    h.update(base_nm.as_bytes());
    h.update((raw.len() as u64).to_le_bytes());
    h.update(raw);
    sha256_hex_finish(h)
}

fn expc_cache_path(expc_dir: &Path, key: &str) -> PathBuf {
    expc_dir
        .join(CHECK_CACHE_ENV_DIR)
        .join(&key[0..2])
        .join(format!("{key}.pack"))
}
const MAX_SRC_RUN_LINES: usize = 16_384;

const CHECK_STREAM_BUF_LEN: usize = 64 * 1024;

fn check_envelope_digest_prefix(magic: &[u8; 8], key: &str, payload_len: u64) -> Sha256 {
    let mut h = Sha256::new();
    h.update(magic);
    h.update((key.len() as u64).to_le_bytes());
    h.update(key.as_bytes());
    h.update(payload_len.to_le_bytes());
    h
}

/// 64 KiB 고정 청크 스트리밍으로 `KLWCE01\0` / `KLWCA01\0` 캐시 봉투를 원자 기록한다 (`nb-1`, `INV-07` 등급 B).
/// `serde_json::to_vec` 전체 버퍼 할당 없이 `BufWriter<File>` 로 직렬화한 뒤 길이를 확정해 헤더를 완성하며,
/// 로드 시 기대 키 전 축 바인딩 `SHA-256` 선검증·퇴거가 보장되므로 파일당 `sync_all` 없이 `create_new` + `flush` + `close` + 잠금 `rename` 만 수행한다.
fn write_cache_envelope_json_streaming<T: Serialize>(
    dst: &Path,
    magic: &[u8; 8],
    key: &str,
    val: &T,
) {
    let Some(parent) = dst.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_os);
    let ok = (|| -> std::io::Result<()> {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let mut bw = BufWriter::with_capacity(CHECK_STREAM_BUF_LEN, f);
        bw.write_all(&[0u8; CHECK_ENVELOPE_HEADER_LEN])?;
        serde_json::to_writer(&mut bw, val).map_err(std::io::Error::other)?;
        bw.flush()?;
        let mut f = bw.into_inner().map_err(|e| e.into_error())?;
        let end_pos = f.stream_position()?;
        let payload_len = end_pos
            .checked_sub(CHECK_ENVELOPE_HEADER_LEN as u64)
            .ok_or_else(|| std::io::Error::other("envelope header underflow"))?;
        f.seek(SeekFrom::Start(CHECK_ENVELOPE_HEADER_LEN as u64))?;
        let mut h = check_envelope_digest_prefix(magic, key, payload_len);
        let mut buf = [0u8; CHECK_STREAM_BUF_LEN];
        let mut rem = payload_len;
        while rem > 0 {
            let cap = (rem.min(buf.len() as u64)) as usize;
            let n = f.read(&mut buf[..cap])?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "short read finalizing check envelope",
                ));
            }
            h.update(&buf[..n]);
            rem -= n as u64;
        }
        let digest: [u8; 32] = h.finalize().into();
        f.seek(SeekFrom::Start(0))?;
        f.write_all(magic)?;
        f.write_all(&payload_len.to_le_bytes())?;
        f.write_all(&digest)?;
        f.flush()?;
        Ok(())
    })();
    if ok.is_err() || !publish_cache_file(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
    }
}

/// 등급 B(`INV-07`) 봉투 기록: `create_new` 임시 파일에 헤더+페이로드를 쓰고 `flush`·닫기 후
/// 잠금 아래 원자 `rename`만 한다. 파일당 `sync_all` 생략은 로드 경로가 매직·길이·기대 키
/// 바인딩 SHA-256을 소비 전에 선검증하고 불일치 시 신원 대조 퇴거+미스로 자가 치유하기 때문에
/// 크래시 뒤 0B·절단·내부 0x00 페이지도 0-Diff 재계산으로 흡수된다.
fn write_cache_envelope_json_tier_b<T: Serialize>(dst: &Path, magic: &[u8; 8], key: &str, val: &T) {
    let Some(parent) = dst.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let payload = match serde_json::to_vec(val) {
        Ok(p) => p,
        Err(_) => return,
    };
    let mut h = check_envelope_digest_prefix(magic, key, payload.len() as u64);
    h.update(&payload);
    let digest: [u8; 32] = h.finalize().into();
    let seq = TMP_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut tmp_os = dst.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.tmp", std::process::id(), seq));
    let tmp = PathBuf::from(tmp_os);
    let ok = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(magic)?;
        f.write_all(&(payload.len() as u64).to_le_bytes())?;
        f.write_all(&digest)?;
        f.write_all(&payload)?;
        f.flush()?;
        Ok(())
    })();
    if ok.is_err() || !publish_cache_file(&tmp, dst) {
        let _ = fs::remove_file(&tmp);
    }
}

/// 2-패스 64 KiB 스트리밍으로 `KLWCE01\0` / `KLWCA01\0` 봉투 무결성을 선검증한 뒤 JSON 역직렬화한다 (`nb-1`).
/// `fs::read` + `payload.to_vec()` 이중 적재를 제거하며, 봉투 또는 JSON 손상 시 팩을 잠금+신원 대조로 격리 삭제한다.
fn read_cache_envelope_json_streaming<T: DeserializeOwned>(
    path: &Path,
    magic: &[u8; 8],
    key: &str,
    max_envelope_bytes: u64,
) -> Option<T> {
    let (precheck_md, was_symlink) = precheck_regular_cache_file_info(path)?;
    // 선확인~open 교체 경합은 `O_NONBLOCK` open + 디스크립터 `is_file()` 재확인 및 open 실패 퇴거가 닫는다.
    let (mut f, opened_md) = open_regular_cache_file_checked(path, was_symlink, &precheck_md)?;
    // 손상 판정 시 무조건 삭제하지 않는다: 잠금+신원 대조로, 동시 실행이 이미 발행한
    // 유효 팩을 지우지 않는다 (`#62` nb-3). 잠금 실패 시 퇴거를 건너뛰고 미스만 반환한다.
    let evict = |f: File| {
        drop(f);
        evict_corrupt_cache_file(path, &opened_md);
    };
    let file_len = opened_md.len();
    // 헤더를 읽기 전에 상한을 선검증한다: 상한 초과 파일은 해싱·역직렬화에
    // 들어가기 전에 미스+퇴거로 닫는다 (`#68` validNB-2). 아래 `stored_len`
    // 대조와 `take(stored_len)` 제한 읽기가 resolve 리더와 대칭을 이룬다.
    if file_len < CHECK_ENVELOPE_HEADER_LEN as u64 || file_len > max_envelope_bytes {
        evict(f);
        return None;
    }
    let mut hdr = [0u8; CHECK_ENVELOPE_HEADER_LEN];
    if f.read_exact(&mut hdr).is_err() || &hdr[..8] != magic {
        evict(f);
        return None;
    }
    let stored_len = u64::from_le_bytes([
        hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
    ]);
    if stored_len != file_len - CHECK_ENVELOPE_HEADER_LEN as u64 {
        evict(f);
        return None;
    }
    let mut stored_hash = [0u8; 32];
    stored_hash.copy_from_slice(&hdr[16..48]);
    let mut h = check_envelope_digest_prefix(magic, key, stored_len);
    let mut buf = [0u8; CHECK_STREAM_BUF_LEN];
    let mut rem = stored_len;
    while rem > 0 {
        let cap = (rem.min(buf.len() as u64)) as usize;
        match f.read(&mut buf[..cap]) {
            Ok(0) | Err(_) => {
                evict(f);
                return None;
            }
            Ok(n) => {
                h.update(&buf[..n]);
                rem -= n as u64;
            }
        }
    }
    let computed_hash: [u8; 32] = h.finalize().into();
    if computed_hash != stored_hash
        || f.seek(SeekFrom::Start(CHECK_ENVELOPE_HEADER_LEN as u64))
            .is_err()
    {
        evict(f);
        return None;
    }
    let reader = BufReader::with_capacity(CHECK_STREAM_BUF_LEN, f).take(stored_len);
    match serde_json::from_reader::<_, T>(reader) {
        Ok(val) => Some(val),
        Err(_) => {
            evict_corrupt_cache_file(path, &opened_md);
            None
        }
    }
}

fn sha256_hex_finish(h: Sha256) -> String {
    let d = h.finalize();
    let mut out = String::with_capacity(64);
    for b in d {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

#[derive(Serialize, Deserialize)]
struct CachedEdgeRun {
    /// 이 `src` 인용 묶음이 참조한 모든 `dst` 법령 ID 별 `dst_law_structural_sha` 증인 (`#39`).
    dst_states: Vec<(String, Option<String>)>,
    /// `alts` 대안 법령명(`norm(nm)`)별 `(법령 ID, dst_law_structural_sha)` 증인 (`#39`).
    alt_states: Vec<(String, Option<(String, String)>)>,
    refs_out: String,
    ok_out: String,
    faults_out: String,
    n_ok: usize,
    n_ambig: usize,
    n_fault: usize,
    n_unver: usize,
    n_ext: usize,
    n_fault_rows: usize,
    recvs: Vec<(String, String, Code)>,
    juns: Vec<(usize, (klaw_check::Node, klaw_check::Node))>,
}

#[derive(Deserialize)]
struct CachedAnnexRun {
    faults: Vec<Obj>,
}

#[derive(Serialize)]
struct CachedAnnexRunRef<'a> {
    faults: &'a [Obj],
}

struct LineRun {
    start_idx: usize,
    /// `Some(Some(id))`: 문자열 법령 ID, `Some(None)`: `null` 출처, `None`: 비정형 줄(캐시 우회 후 본 검증 실행).
    src_key: Option<Option<String>>,
    lines: Vec<String>,
}

/// JSONL 한 줄에서 지정한 문자열/null 필드(`"src"` 또는 `"law"`)를 빠르게 추출한다.
/// 비정형 줄은 `None` 을 돌려주어 캐시 미스 경로에서 `#766` `check_dup_keys`·`parse_obj` 오류를 그대로 발생시킨다.
fn peek_str_or_null_field(line: &str, field: &str) -> Option<Option<String>> {
    let trimmed = line.trim_start();
    for pat in [format!("{{\"{field}\": \""), format!("{{\"{field}\":\"")] {
        if let Some(rest) = trimmed.strip_prefix(&pat) {
            if let Some(end_q) = rest.find('"') {
                let candidate = &rest[..end_q];
                if !candidate.contains('\\') {
                    return Some(Some(candidate.to_string()));
                }
            }
        }
    }
    let v: Value = serde_json::from_str(trimmed).ok()?;
    let Value::Object(o) = v else { return None };
    match o.get(field) {
        Some(Value::String(s)) => Some(Some(s.clone())),
        Some(Value::Null) => Some(None),
        _ => None,
    }
}

/// `p` 를 스트리밍으로 읽으며 같은 `field`(`"src"` 또는 `"law"`)를 공유하는 연속 구간을 배치 단위로 넘긴다.
fn run_batches(
    p: &Path,
    field: &str,
    batch_line_target: usize,
    mut f: impl FnMut(Vec<LineRun>) -> R<()>,
) -> R<()> {
    let mut batch: Vec<LineRun> = Vec::new();
    let mut batch_lines = 0usize;
    let mut global_idx = 0usize;
    let mut cur: Option<LineRun> = None;

    for line in open(p)?.lines() {
        let mut line = line.map_err(|e| format!("{}: {e}", p.display()))?;
        if line.starts_with('\u{feff}') {
            line = line.trim_start_matches('\u{feff}').to_string();
        }
        if line.trim().is_empty() {
            continue;
        }
        let key = peek_str_or_null_field(&line, field);
        let can_append = match (&cur, &key) {
            (Some(run), Some(k)) => {
                run.src_key.as_ref() == Some(k) && run.lines.len() < MAX_SRC_RUN_LINES
            }
            _ => false,
        };
        if can_append {
            cur.as_mut().unwrap().lines.push(line);
        } else {
            if let Some(finished) = cur.take() {
                batch_lines += finished.lines.len();
                batch.push(finished);
                if batch_lines >= batch_line_target {
                    f(std::mem::take(&mut batch))?;
                    batch_lines = 0;
                }
            }
            cur = Some(LineRun {
                start_idx: global_idx,
                src_key: key,
                lines: vec![line],
            });
        }
        global_idx += 1;
    }
    if let Some(finished) = cur.take() {
        batch.push(finished);
    }
    if !batch.is_empty() {
        f(batch)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CheckCacheStats {
    pub compact_hits: usize,
    pub compact_misses: usize,
    pub edge_law_hits: usize,
    pub edge_law_misses: usize,
    pub edge_ref_hits: usize,
    pub edge_ref_misses: usize,
    pub annex_law_hits: usize,
    pub annex_law_misses: usize,
    pub detc_hits: usize,
    pub detc_misses: usize,
    pub prec_hits: usize,
    pub prec_misses: usize,
    pub expc_hits: usize,
    pub expc_misses: usize,
    pub computed_structural_shas: usize,
}

// ------------------------------------------------------------ 경로 겹침

fn canon_input(p: &Path, what: &str) -> R<PathBuf> {
    std::fs::canonicalize(p).map_err(|e| format!("{what} 를 찾지 못했다: {}: {e}", p.display()))
}

fn canon_output(p: &Path, what: &str) -> R<PathBuf> {
    if let Ok(c) = std::fs::canonicalize(p) {
        return Ok(c);
    }
    let parent = match p.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let dir = std::fs::canonicalize(parent).map_err(|e| {
        format!(
            "{what} 의 디렉터리를 찾지 못했다: {}: {e}",
            parent.display()
        )
    })?;
    let name = p
        .file_name()
        .ok_or_else(|| format!("{what} 에 파일 이름이 없다: {}", p.display()))?;
    Ok(dir.join(name))
}

// ------------------------------------------------------------ 같은 파일 링크 접기

/// 같은 파일을 가리키는 링크를 한 번만 읽기 위한 파일 신원 (#24).
/// unix 는 `(dev, ino)` 라 심볼릭 링크·하드 링크가 모두 같은 신원으로 접힌다.
/// 그 밖의 플랫폼은 std 만으로 inode 신원을 얻을 수 없어 정규 경로로 접는다
/// (심볼릭 링크만 접히고 하드 링크는 서로 다른 파일로 남는다).
#[cfg(unix)]
type FileIdentity = (u64, u64);
#[cfg(not(unix))]
type FileIdentity = PathBuf;

fn file_identity(p: &str) -> Option<FileIdentity> {
    // 끊긴 링크·읽기 실패·비정규 파일은 신원이 없다: 접지 않고 그대로 넘겨 읽기 실패로 세게 한다.
    let md = fs::metadata(p).ok()?;
    if !md.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        Some((md.dev(), md.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = md;
        fs::canonicalize(p).ok()
    }
}

/// 경로 자신이 심볼릭 링크인지 본다(끊긴 링크도 링크다; 메타데이터를 못 읽으면 링크로 보지 않는다).
fn is_symlink_path(p: &str) -> bool {
    fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

struct PreparedXmlDir<'a> {
    dir: &'a Path,
    files: Vec<(String, Option<FileIdentity>)>,
    dup_ids: Vec<FileIdentity>,
    skipped_here: usize,
    seen_here: usize,
    unreadable_here: usize,
}

struct PreparedXmlKind<'a> {
    dirs: Vec<PreparedXmlDir<'a>>,
    skipped: usize,
    skip_samples: Vec<String>,
    dup_files: usize,
    dup_samples: Vec<String>,
}

#[allow(clippy::clone_on_copy)] // 비-unix FileIdentity(PathBuf)는 복제가 필요하다.
fn record_file_id_seen(map: &mut HashMap<FileIdentity, bool>, id: &FileIdentity, seen: bool) {
    map.insert(id.clone(), seen);
}

/// 신원별 대표 선택의 결정적 우선순위: 정규 파일이 심볼릭 링크보다 먼저, 같은 종류면
/// `basename`·경로 사전순으로 작은 쪽이 먼저다. 디렉터리 나열 순서와 무관하다 (#246 validNB1).
fn xml_rep_sort_key(path: &str, is_sym: bool) -> (bool, &str, &str) {
    let base = Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path);
    (is_sym, base, path)
}

/// 같은 종류(`--detc`·`--prec`·`--expc`)의 모든 입력 디렉터리에서 XML 후보를 먼저 모은 뒤
/// 전 디렉터리에 걸쳐 신원별 대표를 고르고 중복 링크를 접는다 (#24, validNB-1').
///
/// 심볼릭 링크 별칭 전용 디렉터리가 정규 파일 디렉터리보다 앞에 나열돼도
/// 어느 디렉터리에든 정규 파일 경로가 있으면 그 정규 파일이 대표가 되고, 같은 신원 후보가
/// 모두 정규 파일(하드 링크)이거나 모두 심볼릭 링크면 `basename`·경로 사전순으로 대표를 고른다.
/// 따라서 사건·안건 번호 태그가 없는 파일의 `basename` 폴백, 출력 순서, 증분 캐시 키는
/// 디렉터리 나열 순서에 흔들리지 않는다 (INV-06, INV-09).
#[allow(clippy::clone_on_copy)]
fn prepare_xml_kind_dirs<'a>(dirs: &'a [PathBuf], flag: &str) -> R<PreparedXmlKind<'a>> {
    let mut raw_dirs: Vec<(&'a Path, Vec<String>, usize)> = Vec::with_capacity(dirs.len());
    let mut skipped = 0usize;
    let mut skip_samples = Vec::new();
    for d in dirs {
        let ds = d
            .to_str()
            .ok_or_else(|| format!("{flag} 경로가 UTF-8 이 아니다: {}", d.display()))?;
        let g = glob_xml(ds)?;
        let skipped_here = g.skipped.len();
        skipped += skipped_here;
        for s in g.skipped {
            if skip_samples.len() < 8 {
                skip_samples.push(s);
            }
        }
        raw_dirs.push((d.as_path(), g.files, skipped_here));
    }

    let dir_meta: Vec<Vec<(Option<FileIdentity>, bool)>> = raw_dirs
        .iter()
        .map(|(_, files, _)| {
            files
                .iter()
                .map(|f| (file_identity(f), is_symlink_path(f)))
                .collect()
        })
        .collect();

    // 신원별 전역 대표 (디렉터리 색인, 파일 색인): 정규 파일을 심볼릭 링크보다 앞세우고,
    // 같은 종류끼리(하드 링크만·심볼릭 링크만)는 basename·경로 사전순으로 고른다 —
    // 어느 디렉터리를 먼저 나열해도 같은 대표가 선택된다.
    let mut rep: HashMap<FileIdentity, (usize, usize)> = HashMap::new();
    for (di, meta) in dir_meta.iter().enumerate() {
        for (fi, (id_opt, is_sym)) in meta.iter().enumerate() {
            let Some(id) = id_opt else { continue };
            let cand_key = xml_rep_sort_key(&raw_dirs[di].1[fi], *is_sym);
            match rep.get(id).copied() {
                None => {
                    rep.insert(id.clone(), (di, fi));
                }
                Some((prev_di, prev_fi)) => {
                    let prev_key = xml_rep_sort_key(
                        &raw_dirs[prev_di].1[prev_fi],
                        dir_meta[prev_di][prev_fi].1,
                    );
                    if cand_key < prev_key {
                        rep.insert(id.clone(), (di, fi));
                    }
                }
            }
        }
    }

    let mut out_dirs = Vec::with_capacity(raw_dirs.len());
    let mut dup_files = 0usize;
    let mut dup_samples = Vec::new();
    for (di, ((dir, files, skipped_here), meta)) in raw_dirs.into_iter().zip(dir_meta).enumerate() {
        let mut kept = Vec::with_capacity(files.len());
        let mut dup_ids = Vec::new();
        for (fi, (f, (id_opt, _))) in files.into_iter().zip(meta).enumerate() {
            let Some(id) = id_opt else {
                kept.push((f, None));
                continue;
            };
            if rep.get(&id).copied() != Some((di, fi)) {
                dup_files += 1;
                if dup_samples.len() < 8 {
                    dup_samples.push(f);
                }
                dup_ids.push(id);
                continue;
            }
            kept.push((f, Some(id)));
        }
        out_dirs.push(PreparedXmlDir {
            dir,
            files: kept,
            dup_ids,
            skipped_here,
            seen_here: 0,
            unreadable_here: 0,
        });
    }

    Ok(PreparedXmlKind {
        dirs: out_dirs,
        skipped,
        skip_samples,
        dup_files,
        dup_samples,
    })
}

/// 모든 대표 파일 평가가 끝난 뒤 각 디렉터리의 유효 읽음 건수(`seen_here + dup_seen_here`)를
/// 나열 순서대로 검증한다 (INV-03, INV-06, #24).
/// 뒤 디렉터리의 정규 파일이 대표로 선택돼 앞의 별칭 전용 디렉터리 항목이 접혔더라도
/// 평가 후 `file_ids` 로 정확히 판정하며, 읽기 실패·내용 없는 파일로만 접힌 디렉터리는
/// 순서와 무관하게 0건 오류로 멈춘다.
fn verify_xml_kind_zero_seen(
    prepared: &PreparedXmlKind<'_>,
    file_ids: &HashMap<FileIdentity, bool>,
    flag: &str,
    full_with_josa: &str,
    short_with_josa: &str,
) -> R<()> {
    for pd in &prepared.dirs {
        let dup_seen_here = pd
            .dup_ids
            .iter()
            .filter(|id| file_ids.get(*id) == Some(&true))
            .count();
        if pd.seen_here + dup_seen_here == 0 {
            let dup_unreadable_here = pd
                .dup_ids
                .iter()
                .filter(|id| file_ids.get(*id) == Some(&false))
                .count();
            return Err(format!(
                "{flag}: 읽은 {full_with_josa} 0건이다(읽지 못함 {}건, 건너뜀 {}건) — 대조할 {short_with_josa} 없는 것인지 입력 디렉터리가 잘못됐거나 절단된 것인지 구분되지 않는다: {}",
                pd.unreadable_here + dup_unreadable_here,
                pd.skipped_here,
                pd.dir.display()
            ));
        }
    }
    Ok(())
}

// ------------------------------------------------------------ 본체

fn run() -> R<()> {
    let a = parse_args()?;
    if a.jobs > 0 {
        rayon::ThreadPoolBuilder::new()
            .num_threads(a.jobs)
            .build_global()
            .map_err(|e| format!("--jobs {} 로 스레드 풀을 만들지 못했다: {e}", a.jobs))?;
    }
    run_check(&a).map(|_| ())
}

/// 3단계 구조·헌재결정례 검사 실행기.
/// `a.cache_dir` 지정 시 법령별 `compact_law`(문언 신호·시행일·유효기간·부칙 파싱 포함)와
/// 헌재결정례(`DetcWitness` 비국소 증인 포함)를 내용주소 캐시에서 복원하고,
/// 11개 결함 출력 섹션 순서와 `deleg_fault` 시행령 역 1-hop(`received`), `junyong_idx` 순환 검사를
/// 클린 실행과 **바이트 단위 0-Diff**로 유지한다 (`#388` Part 3 비국소 계약 3).
/// 출력·입력 겹침과 원자적 확정은 #766 경계 규칙을 그대로 따른다.
fn run_check(a: &Args) -> R<CheckCacheStats> {
    let date = parse_basis_date(&a.date)?;
    let snapshot = parse_date_arg(&a.snapshot, "--snapshot")?;
    let mut cstats = CheckCacheStats::default();

    // 0. 출력이 입력을 건드리지 않는지 먼저 본다 (#766).
    let mut inputs: Vec<(String, PathBuf)> = Vec::new();
    inputs.push(("--laws".into(), canon_input(&a.laws, "--laws")?));
    inputs.push(("--refs".into(), canon_input(&a.refs, "--refs")?));
    inputs.push(("--deleg".into(), canon_input(&a.deleg, "--deleg")?));
    if let Some(p) = &a.annex {
        inputs.push(("--annex".into(), canon_input(p, "--annex")?));
    }
    if let Some(p) = &a.junyong_idx {
        inputs.push(("--junyong-idx".into(), canon_input(p, "--junyong-idx")?));
    }
    if let Some(p) = &a.junyong {
        inputs.push(("--junyong".into(), canon_input(p, "--junyong")?));
    }
    let mut detc_dirs: Vec<PathBuf> = Vec::new();
    let mut detc_dup_dirs = 0usize;
    for d in &a.detc {
        let c = canon_input(d, "--detc")?;
        if !c.is_dir() {
            return Err(format!("--detc 가 디렉터리가 아니다: {}", d.display()));
        }
        if detc_dirs.iter().any(|q| q == &c) {
            detc_dup_dirs += 1;
            continue;
        }
        detc_dirs.push(c);
    }
    // 부모·자식 디렉터리를 함께 주면 자식 아래 파일이 두 번 세어진다: 자식은 부모에 포함되므로 접는다.
    // (입력 차례는 그대로 둔다.)
    let mut kept_dirs: Vec<PathBuf> = Vec::new();
    for (i, d) in detc_dirs.iter().enumerate() {
        if detc_dirs
            .iter()
            .enumerate()
            .any(|(j, q)| j != i && d.starts_with(q))
        {
            detc_dup_dirs += 1;
            continue;
        }
        kept_dirs.push(d.clone());
    }
    let detc_dirs = kept_dirs;
    if detc_dup_dirs > 0 {
        eprintln!(
            "klaw-check: 경고: --detc 에 같거나 다른 디렉터리에 포함된 디렉터리가 {}번 다시 나왔다 — 한 번만 본다",
            detc_dup_dirs
        );
    }
    let mut prec_dirs: Vec<PathBuf> = Vec::new();
    let mut prec_dup_dirs = 0usize;
    for d in &a.prec {
        let c = canon_input(d, "--prec")?;
        if !c.is_dir() {
            return Err(format!("--prec 가 디렉터리가 아니다: {}", d.display()));
        }
        if prec_dirs.iter().any(|q| q == &c) {
            prec_dup_dirs += 1;
            continue;
        }
        prec_dirs.push(c);
    }
    let mut kept_prec_dirs: Vec<PathBuf> = Vec::new();
    for (i, d) in prec_dirs.iter().enumerate() {
        if prec_dirs
            .iter()
            .enumerate()
            .any(|(j, q)| j != i && d.starts_with(q))
        {
            prec_dup_dirs += 1;
            continue;
        }
        kept_prec_dirs.push(d.clone());
    }
    let prec_dirs = kept_prec_dirs;
    if prec_dup_dirs > 0 {
        eprintln!(
            "klaw-check: 경고: --prec 에 같거나 다른 디렉터리에 포함된 디렉터리가 {}번 다시 나왔다 — 한 번만 본다",
            prec_dup_dirs
        );
    }
    let mut expc_dirs: Vec<PathBuf> = Vec::new();
    let mut expc_dup_dirs = 0usize;
    for d in &a.expc {
        let c = canon_input(d, "--expc")?;
        if !c.is_dir() {
            return Err(format!("--expc 가 디렉터리가 아니다: {}", d.display()));
        }
        if expc_dirs.iter().any(|q| q == &c) {
            expc_dup_dirs += 1;
            continue;
        }
        expc_dirs.push(c);
    }
    let mut kept_expc_dirs: Vec<PathBuf> = Vec::new();
    for (i, d) in expc_dirs.iter().enumerate() {
        if expc_dirs
            .iter()
            .enumerate()
            .any(|(j, q)| j != i && d.starts_with(q))
        {
            expc_dup_dirs += 1;
            continue;
        }
        kept_expc_dirs.push(d.clone());
    }
    let expc_dirs = kept_expc_dirs;
    if expc_dup_dirs > 0 {
        eprintln!(
            "klaw-check: 경고: --expc 에 같거나 다른 디렉터리에 포함된 디렉터리가 {}번 다시 나왔다 — 한 번만 본다",
            expc_dup_dirs
        );
    }
    let mut outputs: Vec<(&'static str, PathBuf)> =
        vec![("--faults-out", canon_output(&a.faults_out, "--faults-out")?)];
    if let Some(p) = &a.refs_out {
        outputs.push(("--refs-out", canon_output(p, "--refs-out")?));
    }
    if let Some(p) = &a.ok_out {
        outputs.push(("--ok-out", canon_output(p, "--ok-out")?));
    }
    if let Some(p) = &a.stats_out {
        outputs.push(("--stats-out", canon_output(p, "--stats-out")?));
    }
    for (ol, op) in &outputs {
        for (il, ip) in &inputs {
            if op == ip {
                return Err(format!(
                    "출력 {ol} 가 입력 {il} 와 같은 파일이다(입력을 절삭하지 않으려고 멈춘다): {}",
                    op.display()
                ));
            }
        }
        for d in &detc_dirs {
            if op.starts_with(d) {
                return Err(format!(
                    "출력 {ol} 가 --detc 디렉터리 안이다: {}",
                    op.display()
                ));
            }
        }
        for d in &prec_dirs {
            if op.starts_with(d) {
                return Err(format!(
                    "출력 {ol} 가 --prec 디렉터리 안이다: {}",
                    op.display()
                ));
            }
        }
        for d in &expc_dirs {
            if op.starts_with(d) {
                return Err(format!(
                    "출력 {ol} 가 --expc 디렉터리 안이다: {}",
                    op.display()
                ));
            }
        }
    }
    for i in 0..outputs.len() {
        for j in (i + 1)..outputs.len() {
            if outputs[i].1 == outputs[j].1 {
                return Err(format!(
                    "출력 {} 와 {} 가 같은 파일이다: {}",
                    outputs[i].0,
                    outputs[j].0,
                    outputs[i].1.display()
                ));
            }
        }
    }
    if let Some(cache) = &a.cache_dir {
        let cache_c = canon_output(cache, "--cache-dir")?;
        for d in &detc_dirs {
            if cache_c.starts_with(d) || d.starts_with(&cache_c) {
                return Err(format!(
                    "--cache-dir 가 --detc 디렉터리와 겹친다(캐시 정리가 입력 디렉터리를 건드리지 않게 멈춘다): {}",
                    cache_c.display()
                ));
            }
        }
        for d in &prec_dirs {
            if cache_c.starts_with(d) || d.starts_with(&cache_c) {
                return Err(format!(
                    "--cache-dir 가 --prec 디렉터리와 겹친다(캐시 정리가 입력 디렉터리를 건드리지 않게 멈춘다): {}",
                    cache_c.display()
                ));
            }
        }
        for d in &expc_dirs {
            if cache_c.starts_with(d) || d.starts_with(&cache_c) {
                return Err(format!(
                    "--cache-dir 가 --expc 디렉터리와 겹친다(캐시 정리가 입력 디렉터리를 건드리지 않게 멈춘다): {}",
                    cache_c.display()
                ));
            }
        }
        for (ol, op) in &outputs {
            if op.starts_with(&cache_c) {
                return Err(format!("출력 {ol} 가 --cache-dir 안이다: {}", op.display()));
            }
        }
    }
    let want_amend = !detc_dirs.is_empty() || !expc_dirs.is_empty() || !prec_dirs.is_empty();
    let bucket_dir = a.cache_dir.as_deref().and_then(|root| {
        let vname = format!("check_v_{CHECK_SRC_HASH}");
        let bdir = root.join(&vname);
        fs::create_dir_all(bdir.join("compact").join(CHECK_CACHE_ENV_DIR)).ok()?;
        fs::create_dir_all(bdir.join("edges")).ok()?;
        fs::create_dir_all(bdir.join("annex")).ok()?;
        fs::create_dir_all(bdir.join("detc").join(CHECK_CACHE_ENV_DIR)).ok()?;
        fs::create_dir_all(bdir.join("prec").join(CHECK_CACHE_ENV_DIR)).ok()?;
        fs::create_dir_all(bdir.join("expc").join(CHECK_CACHE_ENV_DIR)).ok()?;
        gc_check_cache_versions(root, &vname, 2);
        Some(bdir)
    });

    // 1. 법령: 검사에 쓰는 뼈대만 남긴다 (본문은 버린다)
    let mut laws = Vec::new();
    let mut detail_err: Option<String> = None;
    let compact_cache = bucket_dir.as_ref().map(|b| b.join("compact"));
    windows(&a.laws, 256, |buf| {
        let got: Vec<R<(Option<Law>, bool, Option<(PathBuf, String, CachedLaw)>)>> = buf
            .par_iter()
            .map(|line| {
                check_dup_keys(line, "laws")?;
                let v: Value =
                    serde_json::from_str(line).map_err(|e| format!("laws: {e}"))?;
                let Value::Object(o) = v else {
                    return Err("laws: dict 가 아닌 줄".to_string());
                };
                let wrapped = match a.laws_wrapped {
                    Some(w) => w,
                    None => law_shape(&o).ok_or_else(|| {
                        "laws: 줄이 wrapped({law,err}) 인지 plain(id,…) 인지 가릴 수 없다. \
                         --laws-wrapped 나 --laws-plain 로 지정해야 한다"
                            .to_string()
                    })?,
                };
                // wrapped err·빈 줄 검증은 캐시 히트보다 먼저 한다: 캐시가 #766 오류를 가리지 않는다.
                let law_obj: &Obj = if wrapped {
                    let w = Wrapped { law: None, err: o.get("err").cloned() };
                    if let Some(msg) = w.err_message() {
                        return Err(format!("wrapped law error: {msg}"));
                    }
                    match o.get("law") {
                        None | Some(Value::Null) => {
                            return Err(
                                "laws: wrapped 줄에 err 도 law 도 없다(상류가 빈 줄을 만든 것으로 본다)"
                                    .to_string(),
                            )
                        }
                        Some(Value::Object(lo)) => lo,
                        Some(v) => {
                            return Err(format!("laws: law 칸: dict 가 아니다: {v}"))
                        }
                    }
                } else {
                    &o
                };
                let parse_law = |law_obj: &Obj| -> R<LawIn> {
                    serde_json::from_value::<LawIn>(Value::Object(law_obj.clone())).map_err(|e| {
                        if wrapped {
                            format!("laws: law 칸: {e}")
                        } else {
                            format!("laws: {e}")
                        }
                    })
                };
                if let Some(cdir) = compact_cache.as_deref() {
                    let key = compact_cache_key(&date, wrapped, want_amend, line);
                    let cpath = compact_cache_path(cdir, &key);
                    if let Some(cached) = read_cache_envelope_json_streaming::<CachedLaw>(
                        &cpath,
                        COMPACT_ENVELOPE_MAGIC,
                        &key,
                        MAX_COMPACT_ENVELOPE_BYTES,
                    ) {
                        return Ok((Some(Law::from_cached(cached)), true, None));
                    }
                    let built = compact_law(parse_law(law_obj)?, &date, want_amend)?;
                    let to_store = Some((cpath, key, built.to_cached()));
                    return Ok((Some(built), false, to_store));
                }
                Ok((Some(compact_law(parse_law(law_obj)?, &date, want_amend)?), false, None))
            })
            .collect();
        for g in got {
            match g {
                Ok((opt_l, hit, store_job)) => {
                    if let Some((dst, key, cached)) = store_job {
                        write_cache_envelope_json_tier_b(
                            &dst,
                            COMPACT_ENVELOPE_MAGIC,
                            &key,
                            &cached,
                        );
                    }
                    if hit {
                        cstats.compact_hits += 1;
                    } else {
                        cstats.compact_misses += 1;
                    }
                    if let Some(l) = opt_l {
                        laws.push(l);
                    }
                }
                Err(e) => {
                    if detail_err.is_none() {
                        detail_err = Some(e);
                    }
                }
            }
        }
        Ok(())
    })?;
    if let Some(e) = detail_err {
        return Err(e);
    }
    if laws.is_empty() {
        return Err(format!(
            "laws: 법령이 0건이다 — 검사할 대상이 없는 것인지 상류가 산출물을 만들지 못한 것인지 구분되지 않는다: {}",
            a.laws.display()
        ));
    }
    let ck = Checker::new(laws, date);
    if !ck.dup_ids.is_empty() {
        let sample: Vec<&str> = ck.dup_ids.iter().take(5).map(|s| s.as_str()).collect();
        eprintln!(
            "klaw-check: 경고: 법령 ID 가 중복됐다 {}건(예: {}) — 하나로 접었다",
            ck.dup_ids.len(),
            sample.join(", ")
        );
    }
    if !ck.dup_names.is_empty() {
        let sample: Vec<&str> = ck.dup_names.iter().take(5).map(|s| s.as_str()).collect();
        eprintln!(
            "klaw-check: 경고: 법령 이름이 중복됐다 {}건(예: {}) — 이름 조회는 나중 법령이 차지한다",
            ck.dup_names.len(),
            sample.join(", ")
        );
    }
    let nlaws = ck.laws.len();
    let mut fo = Sink::create(&a.faults_out, "--faults-out")?;
    let mut nfaults = 0usize;

    // 2. 없는 별표·별지 — 같은 위치·같은 별표를 가리키는 중복 행은 한 결함으로 접는다 (#846).
    let mut annex_seen: HashSet<String> = HashSet::new();
    let annex_cache = bucket_dir.as_ref().map(|b| b.join("annex"));
    if let Some(p) = &a.annex {
        run_batches(p, "law", 4096, |runs| {
            let got: Vec<R<(Vec<Obj>, bool, Option<(PathBuf, String)>)>> =
                runs.par_iter()
                    .map(|run| {
                        let akey_opt = match (&annex_cache, &run.src_key) {
                            (Some(adir), Some(Some(law_id))) => {
                                let law_sha = ck.law_structural_sha_by_id(law_id);
                                let mut h = Sha256::new();
                                h.update(b"klaw-check-annex-run-v1\0");
                                h.update((CHECK_SRC_HASH.len() as u64).to_le_bytes());
                                h.update(CHECK_SRC_HASH.as_bytes());
                                h.update((ck.date.len() as u64).to_le_bytes());
                                h.update(ck.date.as_bytes());
                                h.update((law_id.len() as u64).to_le_bytes());
                                h.update(law_id.as_bytes());
                                match law_sha {
                                    Some(sha) => {
                                        h.update([1u8]);
                                        h.update((sha.len() as u64).to_le_bytes());
                                        h.update(sha.as_bytes());
                                    }
                                    None => h.update([0u8]),
                                }
                                h.update((run.lines.len() as u64).to_le_bytes());
                                for ln in &run.lines {
                                    h.update((ln.len() as u64).to_le_bytes());
                                    h.update(ln.as_bytes());
                                }
                                let key = sha256_hex_finish(h);
                                let apath = adir.join(&key[0..2]).join(format!("{key}.pack"));
                                if let Some(cached) =
                                    read_cache_envelope_json_streaming::<CachedAnnexRun>(
                                        &apath,
                                        ANNEX_ENVELOPE_MAGIC,
                                        &key,
                                        MAX_ANNEX_ENVELOPE_BYTES,
                                    )
                                {
                                    return Ok((cached.faults, true, None));
                                }
                                Some((apath, key))
                            }
                            _ => None,
                        };
                        let mut faults = Vec::new();
                        for ln in &run.lines {
                            check_dup_keys(ln, "annex")?;
                            if let Some(f) = ck.annex_fault(&parse_obj(ln, "annex")?)? {
                                faults.push(f);
                            }
                        }
                        Ok((faults, false, akey_opt))
                    })
                    .collect();
            for g in got {
                let (faults, hit, store_job) = g?;
                if let Some((dst, key)) = store_job {
                    write_cache_envelope_json_streaming(
                        &dst,
                        ANNEX_ENVELOPE_MAGIC,
                        &key,
                        &CachedAnnexRunRef { faults: &faults },
                    );
                }
                if hit {
                    cstats.annex_law_hits += 1;
                } else {
                    cstats.annex_law_misses += 1;
                }
                for f in faults {
                    let key = format!(
                        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
                        f.get("law"),
                        f.get("art"),
                        f.get("para"),
                        f.get("item"),
                        f.get("annex_kind"),
                        f.get("annex_code")
                    );
                    if annex_seen.insert(key) {
                        fo.obj(&f, "--faults-out")?;
                        nfaults += 1;
                    }
                }
            }
            Ok(())
        })?;
    }
    // 3. 중복 조문번호
    for f in ck.duplicate_faults()? {
        fo.obj(&f, "--faults-out")?;
        nfaults += 1;
    }
    // 3b. 문언 신호 (signal_faults, #142)
    for l in &ck.laws {
        for f in &l.signals {
            fo.obj(f, "--faults-out")?;
            nfaults += 1;
        }
    }
    // 3c. 시행일·유효기간 (period_faults, #221)
    for l in &ck.laws {
        for f in &l.periods {
            fo.obj(f, "--faults-out")?;
            nfaults += 1;
        }
    }
    // 3d. 조항별 효력 기한 (expiry_faults, #214)
    for l in &ck.laws {
        for f in &l.expiries {
            fo.obj(f, "--faults-out")?;
            nfaults += 1;
        }
    }
    // 4. 인용
    let mut jidx_dups = 0usize;
    let jidx: Option<Vec<usize>> = match &a.junyong_idx {
        None => None,
        Some(p) => {
            let mut v: Vec<usize> = vec![];
            let mut seen_idx: HashSet<usize> = HashSet::new();
            windows(p, 1 << 16, |buf| {
                for l in buf {
                    let t = l.trim();
                    let n = t
                        .parse::<usize>()
                        .map_err(|_| format!("junyong-idx: 정수가 아닌 값: {t}"))?;
                    if !seen_idx.insert(n) {
                        jidx_dups += 1;
                        continue;
                    }
                    v.push(n);
                }
                Ok(())
            })?;
            Some(v)
        }
    };
    if jidx_dups > 0 {
        eprintln!(
            "klaw-check: 경고: --junyong-idx 에 같은 번호가 {}번 다시 나왔다 — 한 번만 센다",
            jidx_dups
        );
    }
    let need: HashSet<usize> = jidx.iter().flatten().copied().collect();
    let mut jun_at: HashMap<usize, (klaw_check::Node, klaw_check::Node)> = HashMap::new();
    let mut ids = Interner::default();
    let mut received: HashSet<(u32, u32, Code)> = HashSet::new();
    let mut ro = match &a.refs_out {
        Some(p) => Some(Sink::create(p, "--refs-out")?),
        None => None,
    };
    let mut oo = match &a.ok_out {
        Some(p) => Some(Sink::create(p, "--ok-out")?),
        None => None,
    };
    let edges_cache = bucket_dir.as_ref().map(|b| b.join("edges"));
    let (mut nrefs, mut nok, mut next) = (0usize, 0usize, 0usize);
    let (mut nref_fault, mut nref_unver, mut nref_ambig) = (0usize, 0usize, 0usize);
    run_batches(&a.refs, "src", 8192, |runs| {
        let got: Vec<R<(CachedEdgeRun, usize, usize, bool, Option<(PathBuf, String)>)>> = runs
            .par_iter()
            .map(|run| {
                let run_len = run.lines.len();
                let ekey_opt = match (&edges_cache, &run.src_key) {
                    (Some(edir), Some(src_opt)) => {
                        let src_sha = src_opt
                            .as_deref()
                            .and_then(|id| ck.law_structural_sha_by_id(id));
                        let mut h = Sha256::new();
                        h.update(b"klaw-check-edge-run-v1\0");
                        h.update((CHECK_SRC_HASH.len() as u64).to_le_bytes());
                        h.update(CHECK_SRC_HASH.as_bytes());
                        h.update((ck.date.len() as u64).to_le_bytes());
                        h.update(ck.date.as_bytes());
                        match src_opt {
                            Some(id) => {
                                h.update([1u8]);
                                h.update((id.len() as u64).to_le_bytes());
                                h.update(id.as_bytes());
                                match src_sha {
                                    Some(sha) => {
                                        h.update([1u8]);
                                        h.update((sha.len() as u64).to_le_bytes());
                                        h.update(sha.as_bytes());
                                    }
                                    None => h.update([0u8]),
                                }
                            }
                            None => h.update([0u8]),
                        }
                        h.update((run_len as u64).to_le_bytes());
                        for (rel_i, ln) in run.lines.iter().enumerate() {
                            let want_jun = need.contains(&(run.start_idx + rel_i));
                            h.update([u8::from(want_jun)]);
                            h.update((ln.len() as u64).to_le_bytes());
                            h.update(ln.as_bytes());
                        }
                        let key = sha256_hex_finish(h);
                        let epath = edir.join(&key[0..2]).join(format!("{key}.pack"));
                        if let Some(entry) = read_cache_envelope_json_streaming::<CachedEdgeRun>(
                            &epath,
                            EDGE_ENVELOPE_MAGIC,
                            &key,
                            MAX_EDGE_ENVELOPE_BYTES,
                        ) {
                            let dst_ok = entry.dst_states.iter().all(|(dst_id, exp_sha)| {
                                ck.law_structural_sha_by_id(dst_id) == exp_sha.as_deref()
                            });
                            let alt_ok = entry.alt_states.iter().all(|(norm_nm, exp)| {
                                let cur = ck
                                    .law_by_norm_name_sha(norm_nm)
                                    .map(|(id, sha)| (id.to_string(), sha.to_string()));
                                cur.as_ref() == exp.as_ref()
                            });
                            if dst_ok && alt_ok {
                                return Ok((entry, run.start_idx, run_len, true, None));
                            }
                        }
                        Some((epath, key))
                    }
                    _ => None,
                };

                let line_results: Vec<
                    R<(
                        String,
                        Option<String>,
                        klaw_check::RefOut,
                        bool,
                        String,
                        Option<String>,
                        Option<String>,
                        Vec<String>,
                    )>,
                > = if run_len >= 64 {
                    run.lines
                        .par_iter()
                        .enumerate()
                        .map(|(rel_i, line)| {
                            check_dup_keys(line, "refs")?;
                            let mut r = parse_obj(line, "refs")?;
                            let ext = matches!(r.get("dst"), Some(Value::Null));
                            let dst_before =
                                r.get("dst").and_then(|v| v.as_str()).map(str::to_string);
                            let mut alt_norms = Vec::new();
                            if let Some(Value::Array(arr)) = r.get("alts") {
                                for v in arr {
                                    if let Some(nm) = v.as_str() {
                                        alt_norms.push(Checker::norm_law_name(nm));
                                    }
                                }
                            }
                            let out =
                                ck.check_ref(&mut r, need.contains(&(run.start_idx + rel_i)))?;
                            let dst_after =
                                r.get("dst").and_then(|v| v.as_str()).map(str::to_string);
                            let fl = out.fault.as_ref().map(line_of);
                            let st = r
                                .get("status")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let ambig =
                                r.get("status_note").and_then(|v| v.as_str()) == Some("ok_ambig");
                            let st = if ambig && st == "ok" {
                                format!("{st}:ambig")
                            } else {
                                st
                            };
                            Ok((
                                line_of(&r),
                                fl,
                                out,
                                ext,
                                st,
                                dst_before,
                                dst_after,
                                alt_norms,
                            ))
                        })
                        .collect()
                } else {
                    run.lines
                        .iter()
                        .enumerate()
                        .map(|(rel_i, line)| {
                            check_dup_keys(line, "refs")?;
                            let mut r = parse_obj(line, "refs")?;
                            let ext = matches!(r.get("dst"), Some(Value::Null));
                            let dst_before =
                                r.get("dst").and_then(|v| v.as_str()).map(str::to_string);
                            let mut alt_norms = Vec::new();
                            if let Some(Value::Array(arr)) = r.get("alts") {
                                for v in arr {
                                    if let Some(nm) = v.as_str() {
                                        alt_norms.push(Checker::norm_law_name(nm));
                                    }
                                }
                            }
                            let out =
                                ck.check_ref(&mut r, need.contains(&(run.start_idx + rel_i)))?;
                            let dst_after =
                                r.get("dst").and_then(|v| v.as_str()).map(str::to_string);
                            let fl = out.fault.as_ref().map(line_of);
                            let st = r
                                .get("status")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let ambig =
                                r.get("status_note").and_then(|v| v.as_str()) == Some("ok_ambig");
                            let st = if ambig && st == "ok" {
                                format!("{st}:ambig")
                            } else {
                                st
                            };
                            Ok((
                                line_of(&r),
                                fl,
                                out,
                                ext,
                                st,
                                dst_before,
                                dst_after,
                                alt_norms,
                            ))
                        })
                        .collect()
                };

                let mut dst_map: BTreeMap<String, Option<String>> = BTreeMap::new();
                let mut alt_map: BTreeMap<String, Option<(String, String)>> = BTreeMap::new();
                let mut refs_out = String::new();
                let mut ok_out = String::new();
                let mut faults_out = String::new();
                let (mut n_ok, mut n_ambig, mut n_fault, mut n_unver, mut n_ext, mut n_fault_rows) =
                    (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
                let mut recvs = Vec::new();
                let mut juns = Vec::new();

                for (rel_i, item) in line_results.into_iter().enumerate() {
                    let (rl, fl, out, ext, st, dst_before, dst_after, alt_norms) =
                        item.map_err(|e| format!("refs[{}]: {e}", run.start_idx + rel_i))?;
                    if ekey_opt.is_some() {
                        for d_opt in [dst_before, dst_after] {
                            if let Some(d_id) = d_opt {
                                dst_map.entry(d_id).or_insert_with_key(|k| {
                                    ck.law_structural_sha_by_id(k).map(str::to_string)
                                });
                            }
                        }
                        for norm_nm in alt_norms {
                            alt_map.entry(norm_nm).or_insert_with_key(|k| {
                                ck.law_by_norm_name_sha(k)
                                    .map(|(id, sha)| (id.to_string(), sha.to_string()))
                            });
                        }
                    }
                    refs_out.push_str(&rl);
                    if out.ok {
                        n_ok += 1;
                        if st == "ok:ambig" {
                            n_ambig += 1;
                        }
                        ok_out.push_str(&rl);
                    }
                    if st == "fault" {
                        n_fault += 1;
                    } else if st == "unverifiable" {
                        n_unver += 1;
                    }
                    n_ext += ext as usize;
                    if let Some(fl) = fl {
                        faults_out.push_str(&fl);
                        n_fault_rows += 1;
                    }
                    if let Some(recv) = out.recv {
                        recvs.push(recv);
                    }
                    if let Some(j) = out.jun {
                        juns.push((rel_i, j));
                    }
                }

                let built = CachedEdgeRun {
                    dst_states: dst_map.into_iter().collect(),
                    alt_states: alt_map.into_iter().collect(),
                    refs_out,
                    ok_out,
                    faults_out,
                    n_ok,
                    n_ambig,
                    n_fault,
                    n_unver,
                    n_ext,
                    n_fault_rows,
                    recvs,
                    juns,
                };
                Ok((built, run.start_idx, run_len, false, ekey_opt))
            })
            .collect();

        for g in got {
            let (entry, start_idx, run_len, hit, store_job) = g?;
            if let Some((dst, key)) = store_job {
                write_cache_envelope_json_streaming(&dst, EDGE_ENVELOPE_MAGIC, &key, &entry);
            }
            if hit {
                cstats.edge_law_hits += 1;
                cstats.edge_ref_hits += run_len;
            } else {
                cstats.edge_law_misses += 1;
                cstats.edge_ref_misses += run_len;
            }
            if let Some(w) = ro.as_mut() {
                w.bytes(entry.refs_out.as_bytes(), "--refs-out")?;
            }
            if let Some(w) = oo.as_mut() {
                if !entry.ok_out.is_empty() {
                    w.bytes(entry.ok_out.as_bytes(), "--ok-out")?;
                }
            }
            if !entry.faults_out.is_empty() {
                fo.bytes(entry.faults_out.as_bytes(), "--faults-out")?;
            }
            nok += entry.n_ok;
            nref_ambig += entry.n_ambig;
            nref_fault += entry.n_fault;
            nref_unver += entry.n_unver;
            next += entry.n_ext;
            nfaults += entry.n_fault_rows;
            for (src, dst, art) in entry.recvs {
                let k = (ids.id(src)?, ids.id(dst)?, art);
                received.insert(k);
            }
            for (rel_i, j) in entry.juns {
                jun_at.insert(start_idx + rel_i, j);
            }
            nrefs += run_len;
        }
        Ok(())
    })?;
    // 필수 입력인 --refs 가 0건이면 인용 검사 전체가 공허 통과한다. 상류 산출물이
    // 절단돼 빈 것과 원래 인용이 없는 것을 구분할 수 없으므로 법령 0건과 같은
    // 규칙으로 명시 오류로 멈춘다(INV-03, #24). 준용 인덱스는 refs 의 부분집합이라
    // 0건이 유효한 상태이므로 여기서 막지 않는다.
    if nrefs == 0 {
        return Err(format!(
            "--refs: 인용이 0건이다 — 검사할 인용이 없는 것인지 상류 산출물이 절단된 것인지 구분되지 않는다: {}",
            a.refs.display()
        ));
    }
    // 5. 위임 미이행 후보 (시행령 -> 상위법 역 1-hop received 반영)
    // 시행령 부재·문맥 전용·수신 완료·미수신을 통계로 나눠 남기고, 같은 조·항의 중복 위임은 한 결함으로 접는다 (#846).
    let (mut deleg_rows, mut deleg_decree, mut deleg_received, mut deleg_unreceived) =
        (0usize, 0usize, 0usize, 0usize);
    let (mut deleg_no_child, mut deleg_child_ctx, mut deleg_other) = (0usize, 0usize, 0usize);
    let mut deleg_seen: HashSet<String> = HashSet::new();
    windows(&a.deleg, 4096, |buf| {
        let is_recv = |s: &str, d: &str, art: &Code| match (ids.get(s), ids.get(d)) {
            (Some(x), Some(y)) => received.contains(&(x, y, art.clone())),
            _ => false,
        };
        for l in buf {
            check_dup_keys(&l, "deleg")?;
            let row = parse_obj(&l, "deleg")?;
            deleg_rows += 1;
            match ck.deleg_check(&row, is_recv)? {
                DelegOutcome::NonDecree => deleg_other += 1,
                DelegOutcome::NoChildLaw => {
                    deleg_decree += 1;
                    deleg_no_child += 1;
                }
                DelegOutcome::ChildContext => {
                    deleg_decree += 1;
                    deleg_no_child += 1;
                    deleg_child_ctx += 1;
                }
                DelegOutcome::Received => {
                    deleg_decree += 1;
                    deleg_received += 1;
                }
                DelegOutcome::Unreceived(f) => {
                    deleg_decree += 1;
                    // 통계는 행 수 기준이다: decree == received + unreceived + no_child
                    // (child_context 는 no_child 의 부분집합). 결함만 중복을 접는다 (#846 리뷰).
                    deleg_unreceived += 1;
                    let key = format!("{:?}|{:?}|{:?}", f.get("law"), f.get("art"), f.get("para"));
                    if deleg_seen.insert(key) {
                        fo.obj(&f, "--faults-out")?;
                        nfaults += 1;
                    }
                }
            }
        }
        Ok(())
    })?;
    // --deleg 도 필수 입력이라 0건이면 위임 검사 전체가 공허 통과한다(#24).
    if deleg_rows == 0 {
        return Err(format!(
            "--deleg: 위임 행이 0건이다 — 검사할 위임이 없는 것인지 상류 산출물이 절단된 것인지 구분되지 않는다: {}",
            a.deleg.display()
        ));
    }
    // 6. 부칙
    for f in ck.addendum_faults() {
        fo.obj(&f, "--faults-out")?;
        nfaults += 1;
    }
    // 7. 준용 순환
    let mut edges: Vec<(klaw_check::Node, klaw_check::Node)> = vec![];
    if let Some(ix) = &jidx {
        for i in ix {
            edges.push(
                jun_at
                    .get(i)
                    .cloned()
                    .ok_or_else(|| format!("junyong-idx {i} 가 refs 밖"))?,
            );
        }
    } else if let Some(p) = &a.junyong {
        windows(p, 4096, |buf| {
            for l in buf {
                check_dup_keys(&l, "junyong")?;
                edges.push(jun_nodes(&parse_obj(&l, "junyong")?)?);
            }
            Ok(())
        })?;
    }
    drop(jun_at);
    let njun = edges.len();
    for f in ck.junyong_faults(&edges) {
        fo.obj(&f, "--faults-out")?;
        nfaults += 1;
    }
    // 8. 헌재결정례 (stage_check 처럼 결함 목록 뒤에 붙인다)
    let mut seen = 0usize;
    let mut ndetc = 0usize;
    let mut unreadable = 0usize;
    let mut detc_prepared = prepare_xml_kind_dirs(&detc_dirs, "--detc")?;
    let skipped = detc_prepared.skipped;
    let mut skip_samples: Vec<String> = detc_prepared.skip_samples.clone();
    let detc_dup_files = detc_prepared.dup_files;
    let detc_dup_file_samples: Vec<String> = detc_prepared.dup_samples.clone();
    let mut detc_file_ids: HashMap<FileIdentity, bool> = HashMap::new();
    let detc_cache = bucket_dir.as_ref().map(|b| b.join("detc"));
    for pd in &mut detc_prepared.dirs {
        for chunk in pd.files.chunks(256) {
            let got: Vec<
                R<(
                    DetcFileOut,
                    bool,
                    Option<(PathBuf, String, CachedDetcEntry)>,
                )>,
            > = chunk
                .par_iter()
                .map(|(f, _)| {
                    if let Some(cdir) = detc_cache.as_deref() {
                        // FIFO 등을 읽으면 무기한 멈출 수 있다: detc_file 과 같은 가드를 먼저 건다 (#766).
                        let skip_out = |skip: String| {
                            Ok((
                                DetcFileOut {
                                    seen: false,
                                    skip: Some(skip),
                                    faults: vec![],
                                },
                                false,
                                None,
                            ))
                        };
                        match fs::metadata(f) {
                            Ok(m) if m.is_file() && m.len() > MAX_XML_INPUT_BYTES => {
                                return skip_out(format!(
                                    "입력 크기 상한 초과: {} bytes > {MAX_XML_INPUT_BYTES} bytes",
                                    m.len()
                                ));
                            }
                            Ok(m) if m.is_file() => {}
                            Ok(_) => return skip_out("일반 파일이 아님".into()),
                            Err(e) => return skip_out(format!("읽기 실패: {e}")),
                        }
                        let raw = match fs::read(f) {
                            Ok(r) => r,
                            Err(e) => return skip_out(format!("읽기 실패: {e}")),
                        };
                        let base_nm = Path::new(f)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(f.as_str());
                        let key = detc_cache_key(&snapshot, base_nm, &raw);
                        let cpath = detc_cache_path(cdir, &key);
                        if let Some(entry) = read_cache_envelope_json_streaming::<CachedDetcEntry>(
                            &cpath,
                            DETC_ENVELOPE_MAGIC,
                            &key,
                            MAX_DETC_ENVELOPE_BYTES,
                        ) {
                            if entry.witness.is_valid(&ck) {
                                return Ok((
                                    DetcFileOut {
                                        seen: entry.read,
                                        skip: entry.skip,
                                        faults: entry.faults,
                                    },
                                    true,
                                    None,
                                ));
                            }
                        }
                        let (out, wit_opt) = detc_bytes_tracked(&ck, f, &raw, &snapshot)?;
                        let store_job = wit_opt.map(|witness| {
                            (
                                cpath,
                                key,
                                CachedDetcEntry {
                                    witness,
                                    read: out.seen,
                                    skip: out.skip.clone(),
                                    faults: out.faults.clone(),
                                },
                            )
                        });
                        return Ok((out, false, store_job));
                    }
                    Ok((detc_file(&ck, f, &snapshot)?, false, None))
                })
                .collect();
            for (g, (f, id)) in got.into_iter().zip(chunk) {
                let (o, hit, store_job) = g.map_err(|e| format!("{f}: {e}"))?;
                if let Some(id) = id {
                    record_file_id_seen(&mut detc_file_ids, id, o.seen);
                }
                if let Some((dst, key, entry)) = store_job {
                    write_cache_envelope_json_tier_b(&dst, DETC_ENVELOPE_MAGIC, &key, &entry);
                }
                if hit {
                    cstats.detc_hits += 1;
                } else {
                    cstats.detc_misses += 1;
                }
                if o.seen {
                    seen += 1;
                    pd.seen_here += 1;
                } else {
                    unreadable += 1;
                    pd.unreadable_here += 1;
                    if skip_samples.len() < 8 {
                        skip_samples.push(format!(
                            "{} ({})",
                            f,
                            o.skip.as_deref().unwrap_or("까닭 없음")
                        ));
                    }
                }
                for x in o.faults {
                    fo.obj(&x, "--faults-out")?;
                    ndetc += 1;
                    nfaults += 1;
                }
            }
        }
    }
    verify_xml_kind_zero_seen(
        &detc_prepared,
        &detc_file_ids,
        "--detc",
        "헌재결정례가",
        "결정례가",
    )?;
    if detc_dup_files > 0 {
        eprintln!(
            "klaw-check: 경고: --detc 에 같은 파일을 가리키는 링크가 {detc_dup_files}번 다시 나왔다 — 한 번만 읽는다(예: {})",
            detc_dup_file_samples.join(" / ")
        );
    }
    if unreadable > 0 || skipped > 0 {
        eprintln!(
            "klaw-check: 경고: 헌재결정례 파일 {}개를 읽지 못했고 {}개를 건너뛰었다(예: {})",
            unreadable,
            skipped,
            skip_samples.join(" / ")
        );
    }
    // 9. 대법원 판례 위임입법 무효 대조 (M2-S3, verify#4)
    let mut prec_seen = 0usize;
    let mut nprec = 0usize;
    let mut prec_unreadable = 0usize;
    let mut prec_prepared = prepare_xml_kind_dirs(&prec_dirs, "--prec")?;
    let prec_skipped = prec_prepared.skipped;
    let mut prec_skip_samples: Vec<String> = prec_prepared.skip_samples.clone();
    let prec_dup_files = prec_prepared.dup_files;
    let prec_dup_file_samples: Vec<String> = prec_prepared.dup_samples.clone();
    let mut prec_file_ids: HashMap<FileIdentity, bool> = HashMap::new();
    let prec_cache = bucket_dir.as_ref().map(|b| b.join("prec"));
    for pd in &mut prec_prepared.dirs {
        for chunk in pd.files.chunks(256) {
            let got: Vec<
                R<(
                    PrecFileOut,
                    bool,
                    Option<(PathBuf, String, CachedPrecEntry)>,
                )>,
            > = chunk
                .par_iter()
                .map(|(f, _)| {
                    if let Some(cdir) = prec_cache.as_deref() {
                        let skip_out = |skip: String| {
                            Ok((
                                PrecFileOut {
                                    seen: false,
                                    skip: Some(skip),
                                    faults: vec![],
                                },
                                false,
                                None,
                            ))
                        };
                        match fs::metadata(f) {
                            Ok(m) if m.is_file() && m.len() > MAX_XML_INPUT_BYTES => {
                                return skip_out(format!(
                                    "입력 크기 상한 초과: {} bytes > {MAX_XML_INPUT_BYTES} bytes",
                                    m.len()
                                ));
                            }
                            Ok(m) if m.is_file() => {}
                            Ok(_) => return skip_out("일반 파일이 아님".into()),
                            Err(e) => return skip_out(format!("읽기 실패: {e}")),
                        }
                        let raw = match fs::read(f) {
                            Ok(r) => r,
                            Err(e) => return skip_out(format!("읽기 실패: {e}")),
                        };
                        let base_nm = Path::new(f)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(f.as_str());
                        let key = prec_cache_key(base_nm, &raw);
                        let cpath = prec_cache_path(cdir, &key);
                        if let Some(entry) = read_cache_envelope_json_streaming::<CachedPrecEntry>(
                            &cpath,
                            PREC_ENVELOPE_MAGIC,
                            &key,
                            MAX_PREC_ENVELOPE_BYTES,
                        ) {
                            if entry.witness.is_valid(&ck) {
                                return Ok((
                                    PrecFileOut {
                                        seen: entry.read,
                                        skip: entry.skip,
                                        faults: entry.faults,
                                    },
                                    true,
                                    None,
                                ));
                            }
                        }
                        let (out, wit_opt) = prec_bytes_tracked(&ck, f, &raw)?;
                        let store_job = wit_opt.map(|witness| {
                            (
                                cpath,
                                key,
                                CachedPrecEntry {
                                    witness,
                                    read: out.seen,
                                    skip: out.skip.clone(),
                                    faults: out.faults.clone(),
                                },
                            )
                        });
                        return Ok((out, false, store_job));
                    }
                    Ok((prec_file(&ck, f)?, false, None))
                })
                .collect();
            for (g, (f, id)) in got.into_iter().zip(chunk) {
                let (o, hit, store_job) = g.map_err(|e| format!("{f}: {e}"))?;
                if let Some(id) = id {
                    record_file_id_seen(&mut prec_file_ids, id, o.seen);
                }
                if let Some((dst, key, entry)) = store_job {
                    write_cache_envelope_json_tier_b(&dst, PREC_ENVELOPE_MAGIC, &key, &entry);
                }
                if hit {
                    cstats.prec_hits += 1;
                } else {
                    cstats.prec_misses += 1;
                }
                if o.seen {
                    prec_seen += 1;
                    pd.seen_here += 1;
                } else {
                    prec_unreadable += 1;
                    pd.unreadable_here += 1;
                    if prec_skip_samples.len() < 8 {
                        prec_skip_samples.push(format!(
                            "{} ({})",
                            f,
                            o.skip.as_deref().unwrap_or("까닭 없음")
                        ));
                    }
                }
                for x in o.faults {
                    fo.obj(&x, "--faults-out")?;
                    nprec += 1;
                    nfaults += 1;
                }
            }
        }
    }
    verify_xml_kind_zero_seen(
        &prec_prepared,
        &prec_file_ids,
        "--prec",
        "대법원판례가",
        "판례가",
    )?;
    if prec_dup_files > 0 {
        eprintln!(
            "klaw-check: 경고: --prec 에 같은 파일을 가리키는 링크가 {prec_dup_files}번 다시 나왔다 — 한 번만 읽는다(예: {})",
            prec_dup_file_samples.join(" / ")
        );
    }
    if prec_unreadable > 0 || prec_skipped > 0 {
        eprintln!(
            "klaw-check: 경고: 대법원판례 파일 {}개를 읽지 못했고 {}개를 건너뛰었다(예: {})",
            prec_unreadable,
            prec_skipped,
            prec_skip_samples.join(" / ")
        );
    }
    // 10. 법제처·중앙부처 유권해석 ↔ 현행 행정규칙 충돌 교차 검증 (M2-S4, verify#4)
    let mut expc_seen = 0usize;
    let mut nexpc = 0usize;
    let mut expc_unreadable = 0usize;
    let mut expc_prepared = prepare_xml_kind_dirs(&expc_dirs, "--expc")?;
    let expc_skipped = expc_prepared.skipped;
    let mut expc_skip_samples: Vec<String> = expc_prepared.skip_samples.clone();
    let expc_dup_files = expc_prepared.dup_files;
    let expc_dup_file_samples: Vec<String> = expc_prepared.dup_samples.clone();
    let mut expc_file_ids: HashMap<FileIdentity, bool> = HashMap::new();
    let mut expc_emitted_keys: HashSet<ExpcEmittedKey> = HashSet::new();
    let expc_cache = bucket_dir.as_ref().map(|b| b.join("expc"));
    for pd in &mut expc_prepared.dirs {
        for chunk in pd.files.chunks(256) {
            let got: Vec<
                R<(
                    ExpcFileOut,
                    bool,
                    Option<(PathBuf, String, CachedExpcEntry)>,
                )>,
            > = chunk
                .par_iter()
                .map(|(f, _)| {
                    if let Some(cdir) = expc_cache.as_deref() {
                        let skip_out = |skip: String| {
                            Ok((
                                ExpcFileOut {
                                    seen: false,
                                    skip: Some(skip),
                                    explicit_case: false,
                                    faults: vec![],
                                },
                                false,
                                None,
                            ))
                        };
                        match fs::metadata(f) {
                            Ok(m) if m.is_file() && m.len() > MAX_XML_INPUT_BYTES => {
                                return skip_out(format!(
                                    "입력 크기 상한 초과: {} bytes > {MAX_XML_INPUT_BYTES} bytes",
                                    m.len()
                                ));
                            }
                            Ok(m) if m.is_file() => {}
                            Ok(_) => return skip_out("일반 파일이 아님".into()),
                            Err(e) => return skip_out(format!("읽기 실패: {e}")),
                        }
                        let raw = match fs::read(f) {
                            Ok(r) => r,
                            Err(e) => return skip_out(format!("읽기 실패: {e}")),
                        };
                        let base_nm = Path::new(f)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(f.as_str());
                        let key = expc_cache_key(base_nm, &raw);
                        let cpath = expc_cache_path(cdir, &key);
                        if let Some(entry) = read_cache_envelope_json_streaming::<CachedExpcEntry>(
                            &cpath,
                            EXPC_ENVELOPE_MAGIC,
                            &key,
                            MAX_EXPC_ENVELOPE_BYTES,
                        ) {
                            if entry.witness.is_valid(&ck) {
                                return Ok((
                                    ExpcFileOut {
                                        seen: entry.read,
                                        skip: entry.skip,
                                        explicit_case: entry.explicit_case,
                                        faults: entry.faults,
                                    },
                                    true,
                                    None,
                                ));
                            }
                        }
                        let (out, wit_opt) = expc_bytes_tracked(&ck, f, &raw)?;
                        let store_job = wit_opt.map(|witness| {
                            (
                                cpath,
                                key,
                                CachedExpcEntry {
                                    witness,
                                    read: out.seen,
                                    skip: out.skip.clone(),
                                    explicit_case: out.explicit_case,
                                    faults: out.faults.clone(),
                                },
                            )
                        });
                        return Ok((out, false, store_job));
                    }
                    Ok((expc_file(&ck, f)?, false, None))
                })
                .collect();
            for (g, (f, id)) in got.into_iter().zip(chunk) {
                let (o, hit, store_job) = g.map_err(|e| format!("{f}: {e}"))?;
                if let Some(id) = id {
                    record_file_id_seen(&mut expc_file_ids, id, o.seen);
                }
                if let Some((dst, key, entry)) = store_job {
                    write_cache_envelope_json_tier_b(&dst, EXPC_ENVELOPE_MAGIC, &key, &entry);
                }
                if hit {
                    cstats.expc_hits += 1;
                } else {
                    cstats.expc_misses += 1;
                }
                if o.seen {
                    expc_seen += 1;
                    pd.seen_here += 1;
                } else {
                    expc_unreadable += 1;
                    pd.unreadable_here += 1;
                    if expc_skip_samples.len() < 8 {
                        expc_skip_samples.push(format!(
                            "{} ({})",
                            f,
                            o.skip.as_deref().unwrap_or("까닭 없음")
                        ));
                    }
                }
                for x in o.faults {
                    // 명시적 사건번호 태그가 있는 안건만 디렉터리 간 중복 사본을 접으며,
                    // 기관·해석일자·결함 종류·부분 여부(`partial`)까지 키에 포함해 동명 파일명(`basename`) 폴백이나
                    // 부처 간 일련번호 충돌, 부분/전부 결함 차이로 서로 다른 결함이 침묵 병합되지 않게 한다 (`INV-03`, `INV-06`).
                    if o.explicit_case {
                        let dedup_k = ExpcEmittedKey {
                            law: x
                                .get("law")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            art: x.get("art").map(|v| v.to_string()).unwrap_or_default(),
                            para: x.get("para").and_then(|v| v.as_i64()).unwrap_or(0),
                            item: x.get("item").map(|v| v.to_string()).unwrap_or_default(),
                            org: x
                                .get("org")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            case: x
                                .get("case")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            decided: x
                                .get("decided")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            kind: x
                                .get("kind")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            ruling: x
                                .get("ruling")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            // 부분/전부 결함은 서로 다른 결함이라 키에서 구분한다 (`INV-03`).
                            partial: x.get("partial").and_then(|v| v.as_bool()).unwrap_or(false),
                        };
                        if !expc_emitted_keys.insert(dedup_k) {
                            continue;
                        }
                    }
                    fo.obj(&x, "--faults-out")?;
                    nexpc += 1;
                    nfaults += 1;
                }
            }
        }
    }
    verify_xml_kind_zero_seen(
        &expc_prepared,
        &expc_file_ids,
        "--expc",
        "유권해석이",
        "유권해석이",
    )?;
    if expc_dup_files > 0 {
        eprintln!(
            "klaw-check: 경고: --expc 에 같은 파일을 가리키는 링크가 {expc_dup_files}번 다시 나왔다 — 한 번만 읽는다(예: {})",
            expc_dup_file_samples.join(" / ")
        );
    }
    if expc_unreadable > 0 || expc_skipped > 0 {
        eprintln!(
            "klaw-check: 경고: 유권해석 파일 {}개를 읽지 못했고 {}개를 건너뛰었다(예: {})",
            expc_unreadable,
            expc_skipped,
            expc_skip_samples.join(" / ")
        );
    }
    // check_faults 는 klaw-check 가 결함 파일에 쓴 모든 줄(헌재결정례·대법원판례·유권해석 결함 포함)이다 (#846, #4).
    let ncheck = nfaults;
    let deleg_stats = format!(
        "{{\"rows\": {deleg_rows}, \"decree\": {deleg_decree}, \"received\": {deleg_received}, \"unreceived\": {deleg_unreceived}, \"no_child\": {deleg_no_child}, \"child_context\": {deleg_child_ctx}, \"other\": {deleg_other}}}"
    );
    let stats = format!(
        "{{\"laws\": {nlaws}, \"refs\": {nrefs}, \"refs_external\": {next}, \"refs_ok\": {nok}, \"refs_fault\": {nref_fault}, \"refs_unverifiable\": {nref_unver}, \"refs_ambig\": {nref_ambig}, \"junyong\": {njun}, \"check_faults\": {ncheck}, \"detc_seen\": {seen}, \"detc_faults\": {ndetc}, \"detc_unreadable\": {unreadable}, \"detc_skipped\": {skipped}, \"prec_seen\": {prec_seen}, \"prec_faults\": {nprec}, \"prec_unreadable\": {prec_unreadable}, \"prec_skipped\": {prec_skipped}, \"expc_seen\": {expc_seen}, \"expc_faults\": {nexpc}, \"expc_unreadable\": {expc_unreadable}, \"expc_skipped\": {expc_skipped}, \"junyong_idx_dups\": {jidx_dups}, \"detc_dup_dirs\": {detc_dup_dirs}, \"prec_dup_dirs\": {prec_dup_dirs}, \"expc_dup_dirs\": {expc_dup_dirs}, \"detc_dup_files\": {detc_dup_files}, \"prec_dup_files\": {prec_dup_files}, \"expc_dup_files\": {expc_dup_files}, \"laws_duplicate_ids\": {}, \"laws_duplicate_names\": {}, \"deleg\": {deleg_stats}}}\n",
        ck.dup_ids.len(),
        ck.dup_names.len()
    );
    // 산출물은 모두 성공한 뒤에야 제자리로 옮긴다 (실패하면 이전 산출물이 그대로 남는다).
    // 통계 임시 파일도 확정 전에 만들어, 통계 자리를 쓸 수 없으면 아무것도 옮기지 않는다.
    let mut sinks = vec![fo];
    if let Some(w) = ro {
        sinks.push(w);
    }
    if let Some(w) = oo {
        sinks.push(w);
    }
    if let Some(p) = &a.stats_out {
        let mut s = Sink::create(p, "--stats-out")?;
        s.bytes(stats.as_bytes(), "--stats-out")?;
        sinks.push(s);
    }
    commit_all(sinks)?;
    cstats.computed_structural_shas = ck.computed_structural_sha_count();
    Ok(cstats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_pack_eviction_preserves_replaced_valid_pack_and_fails_closed_without_lock() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_check_evict_race_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let shard = dir.join("ab");
        fs::create_dir_all(&shard).unwrap();
        let pack = shard.join("deadbeef.pack");
        fs::write(&pack, b"CORRUPT").unwrap();
        let corrupt_md = fs::metadata(&pack).unwrap();
        evict_corrupt_cache_file(&pack, &corrupt_md);
        assert!(!pack.exists(), "unreplaced corrupt pack must be evicted");
        fs::write(&pack, b"CORRUPT_AGAIN").unwrap();
        let stale_md = fs::metadata(&pack).unwrap();
        let tmp = shard.join("valid.tmp");
        fs::write(&tmp, b"VALID_FROM_B").unwrap();
        assert!(publish_cache_file(&tmp, &pack));
        evict_corrupt_cache_file(&pack, &stale_md);
        assert_eq!(
            fs::read(&pack).unwrap(),
            b"VALID_FROM_B",
            "delayed eviction must not delete a concurrently published valid pack"
        );
        let lock_path = shard.join(".check_repair.lock");
        let _ = fs::remove_file(&lock_path);
        fs::create_dir(&lock_path).unwrap();
        let valid_md = fs::metadata(&pack).unwrap();
        evict_corrupt_cache_file(&pack, &valid_md);
        assert!(
            pack.exists(),
            "eviction without repair lock must be skipped"
        );
        fs::write(&tmp, b"MUST_NOT_PUBLISH").unwrap();
        assert!(
            !publish_cache_file(&tmp, &pack),
            "publishing without repair lock must fail closed"
        );
        assert_eq!(fs::read(&pack).unwrap(), b"VALID_FROM_B");
        fs::remove_dir(&lock_path).unwrap();
        #[cfg(unix)]
        {
            let target = dir.join("corrupt_target.bin");
            fs::write(&target, b"CORRUPT_TARGET").unwrap();
            let _ = fs::remove_file(&pack);
            std::os::unix::fs::symlink(&target, &pack).unwrap();
            let target_md = fs::metadata(&pack).unwrap();
            evict_corrupt_cache_file(&pack, &target_md);
            assert!(
                fs::symlink_metadata(&pack).is_err(),
                "corrupt symlink must be evicted"
            );
            assert!(target.exists(), "eviction must remove only the link");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incremental_check_cache_preserves_11_section_order_deleg_1hop_and_detc_witness_zero_diff() {
        let root = std::env::temp_dir().join(format!("klaw_check_incr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let cache_dir = root.join("cache");
        let detc_dir = root.join("detc");
        fs::create_dir_all(&detc_dir).unwrap();

        let detc_xml1 = r#"<결정례><사건번호>2024헌가1</사건번호><종국일자>20250115</종국일자><주문>기본법 제1조는 헌법에 위반된다.</주문></결정례>"#;
        let detc_xml2 = r#"<결정례><사건번호>2024헌가2</사건번호><종국일자>20250201</종국일자><주문>독립법 제1조는 헌법에 위반된다.</주문></결정례>"#;
        fs::write(detc_dir.join("d1.xml"), detc_xml1).unwrap();
        fs::write(detc_dir.join("d2.xml"), detc_xml2).unwrap();

        let laws_p = root.join("laws.jsonl");
        let refs_p = root.join("refs.jsonl");
        let deleg_p = root.join("deleg.jsonl");
        let jidx_p = root.join("jidx.txt");

        let law_base = r#"{"id":"000100","name":"기본법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 본문이다.","paras":[]},{"code":2000,"deleted":false,"text":"제2조 대통령령으로 정한다.","paras":[]}],"annexes":[],"addendum":"이 법은 공포한 날부터 시행한다. 제99조의 개정규정은 2025년 1월 1일부터 시행한다.","addendum_date":"20240101"}"#;
        let law_decree_unrecv = r#"{"id":"000200","name":"기본법 시행령","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 목적이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let law_indep = r#"{"id":"000300","name":"독립법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 독립 조문이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;

        fs::write(
            &laws_p,
            format!("{law_base}\n{law_decree_unrecv}\n{law_indep}\n"),
        )
        .unwrap();
        // refs: 0번은 없는 조 인용(fault), 시행령이 기본법 제2조를 아직 인용하지 않음 -> delegationUnreceived 발생
        fs::write(
            &refs_p,
            "{\"src\":\"000200\",\"src_name\":\"기본법 시행령\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"기본법\",\"dst_art\":9000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"기본법 제9조\",\"dst\":\"000100\"}\n",
        )
        .unwrap();
        fs::write(
            &deleg_p,
            "{\"law\":\"000100\",\"law_name\":\"기본법\",\"art\":2000,\"para\":0,\"to\":\"대통령령\",\"quote\":\"대통령령으로 정한다\"}\n",
        )
        .unwrap();
        fs::write(&jidx_p, "").unwrap();

        let mk_args = |tag: &str, cdir: Option<&Path>| -> (PathBuf, Args) {
            let d = root.join(tag);
            fs::create_dir_all(&d).unwrap();
            let a = Args {
                laws: laws_p.clone(),
                laws_wrapped: Some(false),
                refs: refs_p.clone(),
                deleg: deleg_p.clone(),
                junyong_idx: Some(jidx_p.clone()),
                junyong: None,
                annex: None,
                date: "20261214".into(),
                detc: vec![detc_dir.clone()],
                prec: Vec::new(),
                expc: Vec::new(),
                snapshot: "20261214".into(),
                faults_out: d.join("faults.jsonl"),
                refs_out: Some(d.join("refs.jsonl")),
                ok_out: Some(d.join("ok.jsonl")),
                stats_out: Some(d.join("stats.json")),
                cache_dir: cdir.map(|p| p.to_path_buf()),
                jobs: 2,
            };
            (d, a)
        };

        let (d_c1, a_c1) = mk_args("clean1", None);
        run_check(&a_c1).unwrap();
        let (_, a_w1) = mk_args("warm1", Some(&cache_dir));
        let st_w1 = run_check(&a_w1).unwrap();
        assert_eq!((st_w1.compact_hits, st_w1.compact_misses), (0, 3));
        assert_eq!((st_w1.detc_hits, st_w1.detc_misses), (0, 2));

        let (d_h1, a_h1) = mk_args("hit1", Some(&cache_dir));
        let st_h1 = run_check(&a_h1).unwrap();
        assert_eq!((st_h1.compact_hits, st_h1.compact_misses), (3, 0));
        assert_eq!((st_h1.detc_hits, st_h1.detc_misses), (2, 0));
        for f in ["faults.jsonl", "refs.jsonl", "ok.jsonl", "stats.json"] {
            assert_eq!(
                fs::read(d_c1.join(f)).unwrap(),
                fs::read(d_h1.join(f)).unwrap(),
                "mismatch on {f}"
            );
        }

        // 변이: 기본법 제1조에 개정 표지 추가(<개정 2026. 1. 1.>) + 시행령이 기본법 제2조를 인용하도록 refs 갱신
        // -> 기본법만 compact 재계산(시행령·독립법 2건 compact 히트), d1.xml 은 증인 무효화로 재계산·d2.xml 은 증인 유효로 히트,
        // -> delegationUnreceived 해소 및 unconstitutionalAmendedAfter 전환까지 클린 실행과 바이트 0-Diff!
        let law_base_v2 = r#"{"id":"000100","name":"기본법","effective":"20260101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 개정 본문이다. <개정 2026. 1. 1.>","paras":[]},{"code":2000,"deleted":false,"text":"제2조 대통령령으로 정한다.","paras":[]}],"annexes":[],"addendum":"이 법은 공포한 날부터 시행한다. 제99조의 개정규정은 2025년 1월 1일부터 시행한다.","addendum_date":"20240101"}"#;
        fs::write(
            &laws_p,
            format!("{law_base_v2}\n{law_decree_unrecv}\n{law_indep}\n"),
        )
        .unwrap();
        fs::write(
            &refs_p,
            "{\"src\":\"000200\",\"src_name\":\"기본법 시행령\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"기본법\",\"dst_art\":2000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"법 제2조\",\"dst\":\"000100\"}\n",
        )
        .unwrap();

        let (d_c2, a_c2) = mk_args("clean2", None);
        run_check(&a_c2).unwrap();
        let (d_i2, a_i2) = mk_args("inc2", Some(&cache_dir));
        let st_i2 = run_check(&a_i2).unwrap();
        assert_eq!((st_i2.compact_hits, st_i2.compact_misses), (2, 1));
        assert_eq!((st_i2.detc_hits, st_i2.detc_misses), (1, 1));
        for f in ["faults.jsonl", "refs.jsonl", "ok.jsonl", "stats.json"] {
            assert_eq!(
                fs::read(d_c2.join(f)).unwrap(),
                fs::read(d_i2.join(f)).unwrap(),
                "0-Diff violated on {f}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_positive_deleted_target_article_dirty_closure_and_negative_zero_unrelated_rechecks() {
        let root = std::env::temp_dir().join(format!(
            "klaw_check_inv10_39_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        let cache_dir = root.join("cache");
        let detc_dir = root.join("detc");
        fs::create_dir_all(&detc_dir).unwrap();

        fs::write(
            detc_dir.join("d1.xml"),
            r#"<결정례><사건번호>2024헌가10</사건번호><종국일자>20250115</종국일자><주문>독립절차법 제1조는 헌법에 위반된다.</주문></결정례>"#,
        )
        .unwrap();

        let laws_p = root.join("laws.jsonl");
        let refs_p = root.join("refs.jsonl");
        let deleg_p = root.join("deleg.jsonl");
        let annex_p = root.join("annex.jsonl");
        let jidx_p = root.join("jidx.txt");

        let l_target = r#"{"id":"000100","name":"핵심기준법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 목적이다.","paras":[]},{"code":2000,"deleted":false,"text":"제2조 핵심 기준이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let l_cite_a = r#"{"id":"000200","name":"핵심기준법 시행령","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 핵심기준법 제2조에 따른다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let l_cite_b = r#"{"id":"000201","name":"연계지원법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 핵심기준법 제2조를 준용한다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let l_unrel_1 = r#"{"id":"000301","name":"독립절차법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 절차 본문이다.","paras":[]}],"annexes":[{"kind":1,"code":1000,"title":"별표 1"}],"annex_known":true,"addendum":"","addendum_date":""}"#;
        let l_unrel_2 = r#"{"id":"000302","name":"독립회계법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 독립절차법 제1조에 따른다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let l_non_cited = r#"{"id":"000900","name":"비인용단독법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 보존 기간은 3년이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;

        fs::write(
            &laws_p,
            format!(
                "{l_target}\n{l_cite_a}\n{l_cite_b}\n{l_unrel_1}\n{l_unrel_2}\n{l_non_cited}\n"
            ),
        )
        .unwrap();
        let refs_body = concat!(
            "{\"src\":\"000200\",\"src_name\":\"핵심기준법 시행령\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"핵심기준법\",\"dst_art\":2000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"핵심기준법 제2조\",\"dst\":\"000100\"}\n",
            "{\"src\":\"000201\",\"src_name\":\"연계지원법\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"핵심기준법\",\"dst_art\":2000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"핵심기준법 제2조\",\"dst\":\"000100\"}\n",
            "{\"src\":\"000302\",\"src_name\":\"독립회계법\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"독립절차법\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"독립절차법 제1조\",\"dst\":\"000301\"}\n",
        );
        fs::write(&refs_p, refs_body).unwrap();
        fs::write(&deleg_p, "{\"law\":\"000100\",\"law_name\":\"기본법\",\"art\":1000,\"para\":0,\"to\":\"총리령\",\"quote\":\"총리령으로 정한다\"}\n").unwrap();
        fs::write(
            &annex_p,
            "{\"law\":\"000301\",\"law_name\":\"독립절차법\",\"art\":1000,\"para\":0,\"item\":0,\"kind\":1,\"annex\":2000,\"quote\":\"별표 2\"}\n",
        )
        .unwrap();
        fs::write(&jidx_p, "1\n").unwrap();

        let mk_args = |tag: &str, cdir: Option<&Path>| -> (PathBuf, Args) {
            let d = root.join(tag);
            fs::create_dir_all(&d).unwrap();
            let a = Args {
                laws: laws_p.clone(),
                laws_wrapped: Some(false),
                refs: refs_p.clone(),
                deleg: deleg_p.clone(),
                junyong_idx: Some(jidx_p.clone()),
                junyong: None,
                annex: Some(annex_p.clone()),
                date: "20261214".into(),
                detc: vec![detc_dir.clone()],
                prec: Vec::new(),
                expc: Vec::new(),
                snapshot: "20261214".into(),
                faults_out: d.join("faults.jsonl"),
                refs_out: Some(d.join("refs.jsonl")),
                ok_out: Some(d.join("ok.jsonl")),
                stats_out: Some(d.join("stats.json")),
                cache_dir: cdir.map(Path::to_path_buf),
                jobs: 2,
            };
            (d, a)
        };

        // 1) 초기 캐시 예열 + 무변경 100% 히트 확인
        let (_, a_warm) = mk_args("warm", Some(&cache_dir));
        let st_warm = run_check(&a_warm).unwrap();
        assert_eq!((st_warm.compact_hits, st_warm.compact_misses), (0, 6));
        assert_eq!((st_warm.edge_law_hits, st_warm.edge_law_misses), (0, 3));
        assert_eq!((st_warm.annex_law_hits, st_warm.annex_law_misses), (0, 1));
        assert_eq!((st_warm.detc_hits, st_warm.detc_misses), (0, 1));

        let (_, a_hit) = mk_args("hit", Some(&cache_dir));
        let st_hit = run_check(&a_hit).unwrap();
        assert_eq!((st_hit.compact_hits, st_hit.compact_misses), (6, 0));
        assert_eq!((st_hit.edge_law_hits, st_hit.edge_law_misses), (3, 0));
        assert_eq!((st_hit.annex_law_hits, st_hit.annex_law_misses), (1, 0));
        assert_eq!((st_hit.detc_hits, st_hit.detc_misses), (1, 0));

        // 2) 음성 대조 (INV-10): 비인용 법령(000900) 1건만 수정 -> 무관 법령 compact/edge/annex/detc 재검사 0회 + 0-Diff
        let l_non_cited_v2 = r#"{"id":"000900","name":"비인용단독법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 보존 기간은 5년이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        fs::write(
            &laws_p,
            format!(
                "{l_target}\n{l_cite_a}\n{l_cite_b}\n{l_unrel_1}\n{l_unrel_2}\n{l_non_cited_v2}\n"
            ),
        )
        .unwrap();

        let (d_neg_inc, a_neg_inc) = mk_args("neg_inc", Some(&cache_dir));
        let st_neg = run_check(&a_neg_inc).unwrap();
        assert_eq!((st_neg.compact_hits, st_neg.compact_misses), (5, 1));
        assert_eq!(
            (st_neg.edge_law_hits, st_neg.edge_law_misses),
            (3, 0),
            "0 unrelated edge law runs may be rechecked when non-cited law changes"
        );
        assert_eq!(st_neg.edge_ref_misses, 0);
        assert_eq!((st_neg.annex_law_hits, st_neg.annex_law_misses), (1, 0));
        assert_eq!((st_neg.detc_hits, st_neg.detc_misses), (1, 0));

        let (d_neg_cold, a_neg_cold) = mk_args("neg_cold", None);
        run_check(&a_neg_cold).unwrap();
        for f in ["faults.jsonl", "refs.jsonl", "ok.jsonl", "stats.json"] {
            assert_eq!(
                fs::read(d_neg_cold.join(f)).unwrap(),
                fs::read(d_neg_inc.join(f)).unwrap(),
                "INV-10 negative check 0-Diff mismatch on {f}"
            );
        }

        // 3) 양성 대조 (INV-10): 피인용 법령(000100)의 제2조(2000) 삭제
        // -> refs.jsonl 원문이 그대로여도 dst_law_structural_sha 변경으로 000200·000201 간선 묶음이 dirty 재검사되어 deletedArticle 결함 2건 탐지,
        // -> 무관한 000302 간선 묶음은 캐시 적중(재검사 0회) + 전 산출물 바이트 0-Diff!
        let l_target_del = r#"{"id":"000100","name":"핵심기준법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 목적이다.","paras":[]},{"code":2000,"deleted":true,"text":"제2조 삭제","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        fs::write(
            &laws_p,
            format!("{l_target_del}\n{l_cite_a}\n{l_cite_b}\n{l_unrel_1}\n{l_unrel_2}\n{l_non_cited_v2}\n"),
        )
        .unwrap();

        let (d_pos_inc, a_pos_inc) = mk_args("pos_inc", Some(&cache_dir));
        let st_pos = run_check(&a_pos_inc).unwrap();
        assert_eq!((st_pos.compact_hits, st_pos.compact_misses), (5, 1));
        assert_eq!(
            (st_pos.edge_law_hits, st_pos.edge_law_misses),
            (1, 2),
            "2 laws citing 000100 must be dirty and rechecked; 1 unrelated law must hit cache"
        );
        let faults_txt = fs::read_to_string(d_pos_inc.join("faults.jsonl")).unwrap();
        let deleted_art_count = faults_txt
            .lines()
            .filter(|l| l.contains("\"deletedArticle\""))
            .count();
        assert_eq!(
            deleted_art_count, 2,
            "both citing laws must detect deletedArticle fault: {faults_txt}"
        );

        let (d_pos_cold, a_pos_cold) = mk_args("pos_cold", None);
        run_check(&a_pos_cold).unwrap();
        for f in ["faults.jsonl", "refs.jsonl", "ok.jsonl", "stats.json"] {
            assert_eq!(
                fs::read(d_pos_cold.join(f)).unwrap(),
                fs::read(d_pos_inc.join(f)).unwrap(),
                "INV-10 positive check 0-Diff mismatch on {f}"
            );
        }

        // 4) 갱신된 증인 팩이 원자적 덮어쓰기로 저장되어 직후 재실행 시 3/3 간선 묶음 100% 히트
        let (_, a_pos_rehit) = mk_args("pos_rehit", Some(&cache_dir));
        let st_rehit = run_check(&a_pos_rehit).unwrap();
        assert_eq!((st_rehit.edge_law_hits, st_rehit.edge_law_misses), (3, 0));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_alts_transition_junyong_relative_offset_lazy_sha_and_corrupt_pack_self_heal_zero_diff()
    {
        let root = std::env::temp_dir().join(format!(
            "klaw_check_inv10_nb23_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let cache_dir = root.join("cache");
        let laws_p = root.join("laws.jsonl");
        let refs_p = root.join("refs.jsonl");
        let deleg_p = root.join("deleg.jsonl");
        let annex_p = root.join("annex.jsonl");
        let jidx_p = root.join("jidx.txt");

        let l_self = r#"{"id":"000501","name":"자가인용법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 목적이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let l_alt1_v1 = r#"{"id":"000502","name":"일차대안법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 목적이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let l_alt2_v1 = r#"{"id":"000503","name":"이차대안법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 목적이다.","paras":[]},{"code":9000,"deleted":false,"text":"제9조 대안 규정이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let l_up = r#"{"id":"000601","name":"상류일반법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 상류 규정이다.","paras":[]},{"code":2000,"deleted":false,"text":"제2조 상류 추가다.","paras":[]}],"annexes":[{"kind":1,"code":1000,"title":"별표 1"}],"annex_known":true,"addendum":"","addendum_date":""}"#;
        let l_jun = r#"{"id":"000701","name":"하류준용법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 준용 규정이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;

        // nb-2 검증: 비캐시 경로에서 Checker::new 및 check_ref/annex_fault 실행 시 구조 SHA 계산 0회
        {
            let parsed_laws: Vec<Law> = [l_self, l_alt1_v1, l_alt2_v1, l_up, l_jun]
                .iter()
                .map(|line| {
                    let li: klaw_check::LawIn = serde_json::from_str(line).unwrap();
                    klaw_check::compact_law(li, "20261214", false).unwrap()
                })
                .collect();
            let ck_nocache = Checker::new(parsed_laws, "20261214".into());
            assert_eq!(
                ck_nocache.computed_structural_sha_count(),
                0,
                "Checker::new must not eagerly compute structural SHAs when cache is inactive"
            );
            let mut r_obj: Obj = serde_json::from_str(
                r#"{"src":"000501","src_name":"자가인용법","src_art":1000,"src_para":0,"src_item":0,"dst_name":"자가인용법","dst_art":9000,"dst_para":0,"dst_item":0,"dst_mok":0,"quote":"제9조","dst":"000501","alts":["일차대안법","이차대안법"]}"#,
            )
            .unwrap();
            let out = ck_nocache.check_ref(&mut r_obj, false).unwrap();
            assert!(out.ok);
            assert_eq!(
                ck_nocache.computed_structural_sha_count(),
                0,
                "non-cached check_ref must compute 0 structural SHAs"
            );
        }

        fs::write(
            &laws_p,
            format!("{l_self}\n{l_alt1_v1}\n{l_alt2_v1}\n{l_up}\n{l_jun}\n"),
        )
        .unwrap();

        let ref_up_1 = r#"{"src":"000601","src_name":"상류일반법","src_art":1000,"src_para":0,"src_item":0,"dst_name":"상류일반법","dst_art":1000,"dst_para":0,"dst_item":0,"dst_mok":0,"quote":"제1조","dst":"000601"}"#;
        let ref_up_2 = r#"{"src":"000601","src_name":"상류일반법","src_art":2000,"src_para":0,"src_item":0,"dst_name":"상류일반법","dst_art":1000,"dst_para":0,"dst_item":0,"dst_mok":0,"quote":"제1조","dst":"000601"}"#;
        let ref_up_3 = r#"{"src":"000601","src_name":"상류일반법","src_art":2000,"src_para":0,"src_item":0,"dst_name":"상류일반법","dst_art":2000,"dst_para":0,"dst_item":0,"dst_mok":0,"quote":"제2조","dst":"000601"}"#;
        let ref_alt = r#"{"src":"000501","src_name":"자가인용법","src_art":1000,"src_para":0,"src_item":0,"dst_name":"자가인용법","dst_art":9000,"dst_para":0,"dst_item":0,"dst_mok":0,"quote":"제9조","dst":"000501","alts":["일차대안법","이차대안법"]}"#;
        let ref_jun_0 = r#"{"src":"000701","src_name":"하류준용법","src_art":1000,"src_para":0,"src_item":0,"dst_name":"상류일반법","dst_art":1000,"dst_para":0,"dst_item":0,"dst_mok":0,"quote":"상류일반법 제1조","dst":"000601"}"#;
        let ref_jun_self = r#"{"src":"000701","src_name":"하류준용법","src_art":1000,"src_para":0,"src_item":0,"dst_name":"하류준용법","dst_art":1000,"dst_para":0,"dst_item":0,"dst_mok":0,"quote":"제1조","dst":"000701"}"#;

        // 초기 refs: 줄 0(000601), 줄 1(000501 alts), 줄 2(000701 일반), 줄 3(000701 자기준용 -> jidx=3, rel_i=1)
        fs::write(
            &refs_p,
            format!("{ref_up_1}\n{ref_alt}\n{ref_jun_0}\n{ref_jun_self}\n"),
        )
        .unwrap();
        fs::write(&jidx_p, "3\n").unwrap();
        fs::write(&deleg_p, "{\"law\":\"000100\",\"law_name\":\"기본법\",\"art\":1000,\"para\":0,\"to\":\"총리령\",\"quote\":\"총리령으로 정한다\"}\n").unwrap();
        fs::write(
            &annex_p,
            "{\"law\":\"000601\",\"law_name\":\"상류일반법\",\"art\":1000,\"para\":0,\"item\":0,\"kind\":1,\"annex\":2000,\"quote\":\"별표 2\"}\n",
        )
        .unwrap();

        let mk_args = |tag: &str, cdir: Option<&Path>| -> (PathBuf, Args) {
            let d = root.join(tag);
            fs::create_dir_all(&d).unwrap();
            let a = Args {
                laws: laws_p.clone(),
                laws_wrapped: Some(false),
                refs: refs_p.clone(),
                deleg: deleg_p.clone(),
                junyong_idx: Some(jidx_p.clone()),
                junyong: None,
                annex: Some(annex_p.clone()),
                date: "20261214".into(),
                detc: Vec::new(),
                prec: Vec::new(),
                expc: Vec::new(),
                snapshot: "20261214".into(),
                faults_out: d.join("faults.jsonl"),
                refs_out: Some(d.join("refs.jsonl")),
                ok_out: Some(d.join("ok.jsonl")),
                stats_out: Some(d.join("stats.json")),
                cache_dir: cdir.map(Path::to_path_buf),
                jobs: 2,
            };
            (d, a)
        };
        let assert_zero_diff = |d_cold: &Path, d_inc: &Path, label: &str| {
            for f in ["faults.jsonl", "refs.jsonl", "ok.jsonl", "stats.json"] {
                assert_eq!(
                    fs::read(d_cold.join(f)).unwrap(),
                    fs::read(d_inc.join(f)).unwrap(),
                    "0-Diff mismatch ({label}) on {f}"
                );
            }
        };

        // A0) nb-2 전체 비캐시 실행 경로(`--cache-dir` 미지정, dst + alts + junyong + annex 포함) 구조 SHA 0회 계산 검증
        let (d_nocache_init, a_nocache_init) = mk_args("a0_nocache_full", None);
        let st_nocache_init = run_check(&a_nocache_init).unwrap();
        assert_eq!(
            st_nocache_init.computed_structural_shas, 0,
            "full run_check without --cache-dir must compute 0 structural SHAs across edges, alts, junyong, and annex"
        );

        // A) 초기 예열 및 100% 히트 확인 (대조: 캐시 활성 시에는 src/dst/alts/annex 구조 SHA가 온디맨드 계산됨)
        let (d_warm, a_warm) = mk_args("a_warm", Some(&cache_dir));
        let st_warm = run_check(&a_warm).unwrap();
        assert!(
            st_warm.computed_structural_shas > 0,
            "cached run_check must compute on-demand structural SHAs for cache keys and witnesses"
        );
        assert_zero_diff(&d_nocache_init, &d_warm, "nocache_vs_warm_init");
        assert_eq!((st_warm.edge_law_hits, st_warm.edge_law_misses), (0, 3));
        assert_eq!((st_warm.annex_law_hits, st_warm.annex_law_misses), (0, 1));

        let (_, a_hit) = mk_args("a_hit", Some(&cache_dir));
        let st_hit = run_check(&a_hit).unwrap();
        assert_eq!((st_hit.edge_law_hits, st_hit.edge_law_misses), (3, 0));
        assert_eq!((st_hit.annex_law_hits, st_hit.annex_law_misses), (1, 0));

        // B) 상류 간선 2줄 추가로 전역 줄 번호가 +2 밀려도(jidx 3 -> 5, rel_i=1 유지)
        // 하류 000501·000701 간선 캐시는 그대로 적중(2 hits)하고 junyongCycle 결함이 0-Diff 로 복원됨
        fs::write(
            &refs_p,
            format!("{ref_up_1}\n{ref_up_2}\n{ref_up_3}\n{ref_alt}\n{ref_jun_0}\n{ref_jun_self}\n"),
        )
        .unwrap();
        fs::write(&jidx_p, "5\n").unwrap();

        let (d_shift_inc, a_shift_inc) = mk_args("b_shift_inc", Some(&cache_dir));
        let st_shift = run_check(&a_shift_inc).unwrap();
        assert_eq!(
            (st_shift.edge_law_hits, st_shift.edge_law_misses),
            (2, 1),
            "downstream 000501 and 000701 must hit edge cache despite +2 global line shift"
        );
        let shift_faults = fs::read_to_string(d_shift_inc.join("faults.jsonl")).unwrap();
        assert!(
            shift_faults.contains("\"junyongCycle\""),
            "relative junyong offset must reconstruct junyongCycle after index shift: {shift_faults}"
        );
        let (d_shift_cold, a_shift_cold) = mk_args("b_shift_cold", None);
        run_check(&a_shift_cold).unwrap();
        assert_zero_diff(&d_shift_cold, &d_shift_inc, "junyong_index_shift");

        // B-2) 양성 대조: want_jun 플래그 자체가 해제(jidx 빈 파일)되면 000701 키가 회전해 재계산되고 junyongCycle 소멸 + 0-Diff
        fs::write(&jidx_p, "").unwrap();
        let (d_nojun_inc, a_nojun_inc) = mk_args("b2_nojun_inc", Some(&cache_dir));
        let st_nojun = run_check(&a_nojun_inc).unwrap();
        assert_eq!(
            (st_nojun.edge_law_hits, st_nojun.edge_law_misses),
            (2, 1),
            "flipping want_jun on 000701 must invalidate 000701 edge cache"
        );
        assert!(!fs::read_to_string(d_nojun_inc.join("faults.jsonl"))
            .unwrap()
            .contains("\"junyongCycle\""));
        let (d_nojun_cold, a_nojun_cold) = mk_args("b2_nojun_cold", None);
        run_check(&a_nojun_cold).unwrap();
        assert_zero_diff(&d_nojun_cold, &d_nojun_inc, "want_jun_flip");
        fs::write(&jidx_p, "5\n").unwrap();
        let (_, a_restore_jun) = mk_args("b2_restore", Some(&cache_dir));
        run_check(&a_restore_jun).unwrap();

        // C) alts 대안 전환 양성 대조 1: 선순위 대안("일차대안법" 000502)에 제9조 신설
        // -> refs.jsonl 과 000501 원문이 무변경이어도 alt_states 증인 불일치로 000501 만 dirty 재검사되어 dst 가 000502 로 전환 + 0-Diff
        let l_alt1_with_art9 = r#"{"id":"000502","name":"일차대안법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 목적이다.","paras":[]},{"code":9000,"deleted":false,"text":"제9조 신설 대안이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        fs::write(
            &laws_p,
            format!("{l_self}\n{l_alt1_with_art9}\n{l_alt2_v1}\n{l_up}\n{l_jun}\n"),
        )
        .unwrap();
        let (d_alt_sw_inc, a_alt_sw_inc) = mk_args("c_alt_sw_inc", Some(&cache_dir));
        let st_alt_sw = run_check(&a_alt_sw_inc).unwrap();
        assert_eq!(
            (st_alt_sw.edge_law_hits, st_alt_sw.edge_law_misses),
            (2, 1),
            "only 000501 with alts witness on 000502 must recompute"
        );
        let refs_out_sw = fs::read_to_string(d_alt_sw_inc.join("refs.jsonl")).unwrap();
        assert!(
            refs_out_sw
                .lines()
                .any(|l| l.contains("\"src\": \"000501\"") && l.contains("\"dst\": \"000502\"")),
            "000501 must switch resolved dst from 000503 to earlier alt 000502: {refs_out_sw}"
        );
        let (d_alt_sw_cold, a_alt_sw_cold) = mk_args("c_alt_sw_cold", None);
        run_check(&a_alt_sw_cold).unwrap();
        assert_zero_diff(&d_alt_sw_cold, &d_alt_sw_inc, "alts_switch_to_earlier");

        // D) alts 대안 전환 양성 대조 2: 모든 대안(000502·000503)에서 제9조 삭제
        // -> 000501 만 dirty 재검사되어 danglingArticle 결함이 신규 검출 + 0-Diff
        let l_alt1_del9 = r#"{"id":"000502","name":"일차대안법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 목적이다.","paras":[]},{"code":9000,"deleted":true,"text":"제9조 삭제","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let l_alt2_del9 = r#"{"id":"000503","name":"이차대안법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 목적이다.","paras":[]},{"code":9000,"deleted":true,"text":"제9조 삭제","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        fs::write(
            &laws_p,
            format!("{l_self}\n{l_alt1_del9}\n{l_alt2_del9}\n{l_up}\n{l_jun}\n"),
        )
        .unwrap();
        let (d_alt_del_inc, a_alt_del_inc) = mk_args("d_alt_del_inc", Some(&cache_dir));
        let st_alt_del = run_check(&a_alt_del_inc).unwrap();
        assert_eq!(
            (st_alt_del.edge_law_hits, st_alt_del.edge_law_misses),
            (2, 1),
            "deleting target article in alts laws must mark 000501 dirty"
        );
        let alt_del_faults = fs::read_to_string(d_alt_del_inc.join("faults.jsonl")).unwrap();
        assert!(
            alt_del_faults
                .lines()
                .any(|l| l.contains("\"000501\"") && l.contains("\"danglingArticle\"")),
            "000501 must report danglingArticle after all alts delete art 9: {alt_del_faults}"
        );
        let (d_alt_del_cold, a_alt_del_cold) = mk_args("d_alt_del_cold", None);
        run_check(&a_alt_del_cold).unwrap();
        assert_zero_diff(&d_alt_del_cold, &d_alt_del_inc, "alts_all_deleted");

        // E) edges/ 및 annex/ 캐시 팩 손상(비트 반전 + 헤더 절단) 자가 치유 및 0-Diff 검증
        fn collect_packs(dir: &Path, out: &mut Vec<PathBuf>) {
            if let Ok(rd) = fs::read_dir(dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        collect_packs(&p, out);
                    } else if p.extension().and_then(|e| e.to_str()) == Some("pack") {
                        let s = p.to_string_lossy();
                        // edges/annex 봉투만 대상으로 한다(compact/env1·detc/env1 봉투는 별도 테스트).
                        if s.contains("/edges/") || s.contains("/annex/") {
                            out.push(p);
                        }
                    }
                }
            }
        }
        let mut pack_files = Vec::new();
        collect_packs(&cache_dir, &mut pack_files);
        pack_files.sort();
        assert!(
            pack_files
                .iter()
                .any(|p| p.to_string_lossy().contains("/edges/")),
            "expected edges/*.pack files in cache"
        );
        assert!(
            pack_files
                .iter()
                .any(|p| p.to_string_lossy().contains("/annex/")),
            "expected annex/*.pack files in cache"
        );
        for p in &pack_files {
            let is_annex = p.to_string_lossy().contains("/annex/");
            if is_annex {
                // annex 팩: 헤더·길이·JSON 문법은 완전히 유효한 채 내부 아스키 숫자 1바이트만 치환해 봉투 SHA-256 검증을 직접 겨냥한다.
                let mut bytes = fs::read(p).unwrap();
                let payload = &mut bytes[CHECK_ENVELOPE_HEADER_LEN..];
                let pos = payload
                    .windows(4)
                    .position(|w| w == b"0006")
                    .expect("annex payload JSON must contain law id prefix 0006");
                payload[pos + 3] = b'9';
                assert!(
                    serde_json::from_slice::<CachedAnnexRun>(payload).is_ok(),
                    "tampered annex payload must remain valid JSON so only envelope SHA-256 catches it"
                );
                fs::write(p, bytes).unwrap();
            } else {
                // 모든 edges 팩 (`#62` nb-1 격리): dst/alt 증인(dst_states·alt_states)은
                // 건드리지 않고 refs_out 내부 숫자 1바이트만 치환한다. 현재 키 팩이 어느
                // 파일인지와 무관하게, 증인 대조를 통과하므로 봉투 SHA-256 검증을 제거한
                // 변이는 변조 팩을 히트시켜 변조된 refs_out을 내보내고, 아래 미스 단언과
                // 0-Diff가 그 변이를 죽인다.
                let mut bytes = fs::read(p).unwrap();
                let payload = &mut bytes[CHECK_ENVELOPE_HEADER_LEN..];
                let before: CachedEdgeRun =
                    serde_json::from_slice(payload).expect("edge payload must parse");
                assert!(
                    !before.refs_out.is_empty(),
                    "edge pack must carry refs_out for interior tampering"
                );
                let marker = payload
                    .windows(12)
                    .position(|w| w == b"\"refs_out\":\"")
                    .expect("edge payload JSON must contain refs_out field");
                let pos = payload[marker + 12..]
                    .iter()
                    .position(|b| b.is_ascii_digit())
                    .map(|off| marker + 12 + off)
                    .expect("refs_out interior must contain an ASCII digit");
                payload[pos] = if payload[pos] == b'9' { b'0' } else { b'9' };
                let after: CachedEdgeRun = serde_json::from_slice(payload)
                    .expect("tampered edge payload must remain valid JSON");
                assert_eq!(
                    after.dst_states, before.dst_states,
                    "tampering must not touch dst witnesses"
                );
                assert_eq!(
                    after.alt_states, before.alt_states,
                    "tampering must not touch alt witnesses"
                );
                assert_ne!(
                    after.refs_out, before.refs_out,
                    "tampering must change refs_out interior so only envelope SHA-256 catches it"
                );
                fs::write(p, bytes).unwrap();
            }
        }

        let (d_heal_inc, a_heal_inc) = mk_args("e_heal_inc", Some(&cache_dir));
        let st_heal = run_check(&a_heal_inc).unwrap();
        assert_eq!(
            (st_heal.edge_law_hits, st_heal.edge_law_misses),
            (0, 3),
            "all corrupted edge packs must miss and self-heal"
        );
        assert_eq!(
            (st_heal.annex_law_hits, st_heal.annex_law_misses),
            (0, 1),
            "corrupted annex pack must miss and self-heal"
        );
        assert_zero_diff(&d_alt_del_cold, &d_heal_inc, "corrupt_pack_self_heal");

        let (_, a_post_heal) = mk_args("e_post_heal", Some(&cache_dir));
        let st_post_heal = run_check(&a_post_heal).unwrap();
        assert_eq!(
            (st_post_heal.edge_law_hits, st_post_heal.edge_law_misses),
            (3, 0)
        );
        assert_eq!(
            (st_post_heal.annex_law_hits, st_post_heal.annex_law_misses),
            (1, 0)
        );

        // E-2) 절단·말단 비트 반전 손상도 같은 자가 치유 경로로 미스+0-Diff여야 한다.
        let mut pack_files2 = Vec::new();
        collect_packs(&cache_dir, &mut pack_files2);
        pack_files2.sort();
        for (idx, p) in pack_files2.iter().enumerate() {
            if idx % 2 == 0 {
                let mut bytes = fs::read(p).unwrap();
                let last = bytes.len() - 1;
                bytes[last] ^= 0xff;
                fs::write(p, bytes).unwrap();
            } else {
                fs::write(p, b"TRUNC").unwrap();
            }
        }
        let (d_heal2_inc, a_heal2_inc) = mk_args("e2_heal_inc", Some(&cache_dir));
        let st_heal2 = run_check(&a_heal2_inc).unwrap();
        assert_eq!(
            (st_heal2.edge_law_hits, st_heal2.edge_law_misses),
            (0, 3),
            "truncated/bit-flipped edge packs must miss and self-heal"
        );
        assert_eq!(
            (st_heal2.annex_law_hits, st_heal2.annex_law_misses),
            (0, 1),
            "truncated/bit-flipped annex pack must miss and self-heal"
        );
        assert_zero_diff(&d_alt_del_cold, &d_heal2_inc, "corrupt_pack_self_heal_e2");
        let (_, a_post_heal2) = mk_args("e2_post_heal", Some(&cache_dir));
        let st_post_heal2 = run_check(&a_post_heal2).unwrap();
        assert_eq!(
            (st_post_heal2.edge_law_hits, st_post_heal2.edge_law_misses),
            (3, 0)
        );
        assert_eq!(
            (st_post_heal2.annex_law_hits, st_post_heal2.annex_law_misses),
            (1, 0)
        );

        // E-3) INV-07 등급 B 4종 표준 손상 대조 (0B 빈 파일, 헤더/페이로드 절단, 유효 길이 내부 0x00 페이지 손상, 타 키 유효 봉투 치환):
        //      이전 전환 단계의 비활성 팩을 먼저 비워 활성 팩만 정확히 시드한 뒤(INV-03 공허 통과 차단),
        //      KLWCE01(활성 edges/*.pack 3개) 및 KLWCA01(활성 annex/*.pack 1개) 전 파일이 패닉 없이 100% Miss + 퇴거 후 재계산 0-Diff로 자가 치유됨을 검증한다.
        {
            let tier_b_cache = root.join("e3_tier_b_cache");
            let (_, a_seed3) = mk_args("e3_seed", Some(&tier_b_cache));
            let st_seed3 = run_check(&a_seed3).unwrap();
            assert_eq!((st_seed3.edge_law_hits, st_seed3.edge_law_misses), (0, 3));
            assert_eq!((st_seed3.annex_law_hits, st_seed3.annex_law_misses), (0, 1));

            let mut edge_packs = Vec::new();
            let mut annex_packs = Vec::new();
            let mut all_packs = Vec::new();
            collect_packs(&tier_b_cache, &mut all_packs);
            all_packs.sort();
            for p in all_packs {
                if p.to_string_lossy().contains("/annex/") {
                    annex_packs.push(p);
                } else if p.to_string_lossy().contains("/edges/") {
                    edge_packs.push(p);
                }
            }
            assert_eq!(edge_packs.len(), 3);
            assert_eq!(annex_packs.len(), 1);

            // 타 키 유효 봉투 준비: edge_packs[2] 의 유효 봉투 바이트를 복사해 edge_packs[0] 에 이식할 준비
            let wrong_key_edge_envelope = fs::read(&edge_packs[2]).unwrap();
            assert_ne!(
                edge_packs[0].file_name(),
                edge_packs[2].file_name(),
                "distinct edge packs must have distinct key filenames"
            );

            // (d) edge_packs[0]: 타 키의 완전히 유효한 KLWCE01 봉투 복사 치환 (기대 key 불일치로 Miss·퇴거되어야 함)
            fs::write(&edge_packs[0], &wrong_key_edge_envelope).unwrap();
            // (a) edge_packs[1]: 0B 빈 파일
            fs::write(&edge_packs[1], b"").unwrap();
            // (c) edge_packs[2]: 외측 헤더·파일 길이는 그대로 두고 페이로드 내부 영역을 0x00 으로 덮어쓴 비순차 페이지 플러시 손상
            {
                let mut raw = fs::read(&edge_packs[2]).unwrap();
                let plen = raw.len() - CHECK_ENVELOPE_HEADER_LEN;
                assert!(plen >= 8, "edge payload must be non-trivial");
                let mid_start = CHECK_ENVELOPE_HEADER_LEN + plen / 4;
                let mid_end = (CHECK_ENVELOPE_HEADER_LEN + (plen * 3) / 4).max(mid_start + 1);
                for b in &mut raw[mid_start..mid_end] {
                    *b = 0;
                }
                fs::write(&edge_packs[2], &raw).unwrap();
            }
            // (a/b/c/d on KLWCA01): annex_packs[0] 에 타 키(다른 key 문자열)로 서명된 유효 KLWCA01 봉투 주입 후 단위 read_cache_envelope_json_streaming 4종 직접 검증 + end-to-end 0-Diff
            {
                let annex_p = &annex_packs[0];
                let valid_annex_bytes = fs::read(annex_p).unwrap();
                let annex_key = annex_p.file_stem().unwrap().to_string_lossy().to_string();

                // KLWCA01 (a) 0B
                fs::write(annex_p, b"").unwrap();
                assert!(read_cache_envelope_json_streaming::<CachedAnnexRun>(
                    annex_p,
                    ANNEX_ENVELOPE_MAGIC,
                    &annex_key,
                    MAX_ANNEX_ENVELOPE_BYTES
                )
                .is_none());
                assert!(!annex_p.exists(), "0B annex pack must be evicted");

                // KLWCA01 (b) 유효 헤더 길이보다 짧은 절단 및 페이로드 중간 절단
                fs::write(annex_p, &valid_annex_bytes[..valid_annex_bytes.len() - 3]).unwrap();
                assert!(read_cache_envelope_json_streaming::<CachedAnnexRun>(
                    annex_p,
                    ANNEX_ENVELOPE_MAGIC,
                    &annex_key,
                    MAX_ANNEX_ENVELOPE_BYTES
                )
                .is_none());
                assert!(!annex_p.exists(), "truncated annex pack must be evicted");

                // KLWCA01 (c) 파일 길이·헤더 유지 + 내부 바이트 0x00 페이지 손상
                let mut zeroed_annex = valid_annex_bytes.clone();
                for b in &mut zeroed_annex[CHECK_ENVELOPE_HEADER_LEN..valid_annex_bytes.len()] {
                    *b = 0;
                }
                fs::write(annex_p, &zeroed_annex).unwrap();
                assert!(read_cache_envelope_json_streaming::<CachedAnnexRun>(
                    annex_p,
                    ANNEX_ENVELOPE_MAGIC,
                    &annex_key,
                    MAX_ANNEX_ENVELOPE_BYTES
                )
                .is_none());
                assert!(!annex_p.exists(), "zeroed-page annex pack must be evicted");

                // KLWCA01 (d) 타 키로 정상 서명된 유효 KLWCA01 봉투를 annex_p 에 주입 -> end-to-end run_check 에서 Miss + 0-Diff 치유
                write_cache_envelope_json_streaming(
                    annex_p,
                    ANNEX_ENVELOPE_MAGIC,
                    "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                    &CachedAnnexRunRef { faults: &[] },
                );
                assert!(annex_p.exists());
            }

            let (d_heal3_inc, a_heal3_inc) = mk_args("e3_tier_b_heal", Some(&tier_b_cache));
            let st_heal3 = run_check(&a_heal3_inc).unwrap();
            assert_eq!(
                (st_heal3.edge_law_hits, st_heal3.edge_law_misses),
                (0, 3),
                "wrong-key, 0B, and zeroed-page KLWCE01 packs must all miss and self-heal"
            );
            assert_eq!(
                (st_heal3.annex_law_hits, st_heal3.annex_law_misses),
                (0, 1),
                "wrong-key KLWCA01 pack must miss and self-heal"
            );
            assert_zero_diff(
                &d_alt_del_cold,
                &d_heal3_inc,
                "tier_b_four_corruptions_self_heal",
            );

            let (_, a_post_heal3) = mk_args("e3_post_heal", Some(&tier_b_cache));
            let st_post_heal3 = run_check(&a_post_heal3).unwrap();
            assert_eq!(
                (st_post_heal3.edge_law_hits, st_post_heal3.edge_law_misses),
                (3, 0)
            );
            assert_eq!(
                (st_post_heal3.annex_law_hits, st_post_heal3.annex_law_misses),
                (1, 0)
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv07_tier_b_compact_and_detc_envelope_version_separation_four_class_corruption_zero_diff() {
        let root = std::env::temp_dir().join(format!(
            "klaw_check_tier_b_pr1b_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let cache_dir = root.join("cache");
        let detc_dir = root.join("detc");
        fs::create_dir_all(&detc_dir).unwrap();

        // 법령 0은 조문 본문을 12,000자 넘게 키워 compact(CachedLaw)와 detc(DetcWitness art_probes)
        // 페이로드를 모두 8 KiB 넘게 만든다(내부 4 KiB 0x00 페이지 손상 클래스용).
        let big_body = "가".repeat(12_000);
        let law0 = format!(
            "{{\"id\":\"000100\",\"name\":\"기본법\",\"effective\":\"20240101\",\"base_date\":\"20240101\",\"articles\":[{{\"code\":1000,\"deleted\":false,\"text\":\"제1조 본문이다. {big_body}\",\"paras\":[]}}],\"annexes\":[],\"addendum\":\"\",\"addendum_date\":\"\"}}"
        );
        let law1 = r#"{"id":"000200","name":"시행법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 목적이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#.to_string();
        let law2 = r#"{"id":"000300","name":"독립법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 독립 조문이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#.to_string();
        let law3 = r#"{"id":"000400","name":"보칙법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 보칙이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#.to_string();
        let law_lines = [law0, law1, law2, law3];
        let laws_p = root.join("laws.jsonl");
        fs::write(&laws_p, format!("{}\n", law_lines.join("\n"))).unwrap();

        let detc_files = [
            ("d1.xml", "기본법"),
            ("d2.xml", "시행법"),
            ("d3.xml", "독립법"),
            ("d4.xml", "보칙법"),
        ];
        for (name, law_nm) in detc_files {
            let xml = format!(
                "<결정례><사건번호>2024헌가_{name}</사건번호><종국일자>20250115</종국일자><주문>{law_nm} 제1조는 헌법에 위반된다.</주문></결정례>"
            );
            fs::write(detc_dir.join(name), xml).unwrap();
        }

        let refs_p = root.join("refs.jsonl");
        let deleg_p = root.join("deleg.jsonl");
        let jidx_p = root.join("jidx.txt");
        // 필수 입력 0건 오류(#24)를 피하는 중립 행: 외부 인용이라 법령 집합 교체와 무관하다.
        fs::write(&refs_p, "{\"src\":\"000100\",\"src_name\":\"기본법\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"외부법령\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"외부법령 제1조\",\"dst\":null}\n").unwrap();
        fs::write(&deleg_p, "{\"law\":\"000100\",\"law_name\":\"기본법\",\"art\":1000,\"para\":0,\"to\":\"총리령\",\"quote\":\"총리령으로 정한다\"}\n").unwrap();
        fs::write(&jidx_p, "").unwrap();

        let mk_args = |tag: &str, cdir: Option<&Path>| -> (PathBuf, Args) {
            let d = root.join(tag);
            fs::create_dir_all(&d).unwrap();
            let a = Args {
                laws: laws_p.clone(),
                laws_wrapped: Some(false),
                refs: refs_p.clone(),
                deleg: deleg_p.clone(),
                junyong_idx: Some(jidx_p.clone()),
                junyong: None,
                annex: None,
                date: "20261214".into(),
                detc: vec![detc_dir.clone()],
                prec: Vec::new(),
                expc: Vec::new(),
                snapshot: "20261214".into(),
                faults_out: d.join("faults.jsonl"),
                refs_out: Some(d.join("refs.jsonl")),
                ok_out: Some(d.join("ok.jsonl")),
                stats_out: Some(d.join("stats.json")),
                cache_dir: cdir.map(Path::to_path_buf),
                jobs: 2,
            };
            (d, a)
        };
        let assert_zero_diff = |d_cold: &Path, d_inc: &Path, label: &str| {
            for f in ["faults.jsonl", "refs.jsonl", "ok.jsonl", "stats.json"] {
                assert_eq!(
                    fs::read(d_cold.join(f)).unwrap(),
                    fs::read(d_inc.join(f)).unwrap(),
                    "0-Diff mismatch ({label}) on {f}"
                );
            }
        };

        let (d_cold, a_cold) = mk_args("cold", None);
        run_check(&a_cold).unwrap();
        let (_, a_warm) = mk_args("warm", Some(&cache_dir));
        let st_warm = run_check(&a_warm).unwrap();
        assert_eq!((st_warm.compact_hits, st_warm.compact_misses), (0, 4));
        assert_eq!((st_warm.detc_hits, st_warm.detc_misses), (0, 4));
        let (d_hit, a_hit) = mk_args("hit", Some(&cache_dir));
        let st_hit = run_check(&a_hit).unwrap();
        assert_eq!((st_hit.compact_hits, st_hit.compact_misses), (4, 0));
        assert_eq!((st_hit.detc_hits, st_hit.detc_misses), (4, 0));
        assert_zero_diff(&d_cold, &d_hit, "warm_hit");

        fn collect_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
            if let Ok(rd) = fs::read_dir(dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        collect_ext(&p, ext, out);
                    } else if p.extension().and_then(|e| e.to_str()) == Some(ext) {
                        out.push(p);
                    }
                }
            }
        }
        let bdir = fs::read_dir(&cache_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .find(|p| {
                p.is_dir()
                    && p.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("check_v_")
            })
            .expect("check_v_<hash> cache dir");
        let compact_dir = bdir.join("compact");
        let detc_cache_dir = bdir.join("detc");
        let compact_env = compact_dir.join(CHECK_CACHE_ENV_DIR);
        let detc_env = detc_cache_dir.join(CHECK_CACHE_ENV_DIR);

        let mut compact_packs = Vec::new();
        collect_ext(&compact_env, "pack", &mut compact_packs);
        compact_packs.sort();
        let mut detc_packs = Vec::new();
        collect_ext(&detc_env, "pack", &mut detc_packs);
        detc_packs.sort();
        assert_eq!(compact_packs.len(), 4, "expected 4 compact env1 packs");
        assert_eq!(detc_packs.len(), 4, "expected 4 detc env1 packs");
        for p in &compact_packs {
            let b = fs::read(p).unwrap();
            assert_eq!(
                &b[..8],
                COMPACT_ENVELOPE_MAGIC,
                "compact envelope magic: {}",
                p.display()
            );
        }
        for p in &detc_packs {
            let b = fs::read(p).unwrap();
            assert_eq!(
                &b[..8],
                DETC_ENVELOPE_MAGIC,
                "detc envelope magic: {}",
                p.display()
            );
        }
        let mut legacy_json = Vec::new();
        collect_ext(&compact_dir, "json", &mut legacy_json);
        collect_ext(&detc_cache_dir, "json", &mut legacy_json);
        assert!(
            legacy_json.is_empty(),
            "new writes must not populate legacy unenveloped json paths: {legacy_json:?}"
        );
        let big_limit = (CHECK_ENVELOPE_HEADER_LEN + 8192) as u64;
        assert!(
            compact_packs
                .iter()
                .any(|p| fs::metadata(p).unwrap().len() > big_limit),
            "compact fixture must exceed one interior 4 KiB page + header"
        );
        assert!(
            detc_packs
                .iter()
                .any(|p| fs::metadata(p).unwrap().len() > big_limit),
            "detc fixture must exceed one interior 4 KiB page + header"
        );

        // INV-10 버전 분리 음성 대조: 봉투 페이로드를 무봉투 구 경로 `<subdir>/<xx>/<key>.json`에
        // 심어 두고 새 env1 팩을 지우면, 새 로더는 구 파일을 읽지 않고 미스·재계산해야 한다.
        // detc 입력이 있으면 want_amend = true 이므로 법령 0 키는 (false, true) 축이다.
        let ckey = compact_cache_key("20261214", false, true, &law_lines[0]);
        let cpath = compact_cache_path(&compact_dir, &ckey);
        let cpayload = fs::read(&cpath).unwrap()[CHECK_ENVELOPE_HEADER_LEN..].to_vec();
        let legacy_cpath = compact_dir.join(&ckey[0..2]).join(format!("{ckey}.json"));
        fs::create_dir_all(legacy_cpath.parent().unwrap()).unwrap();
        fs::write(&legacy_cpath, &cpayload).unwrap();
        fs::remove_file(&cpath).unwrap();

        let raw_d1 = fs::read(detc_dir.join("d1.xml")).unwrap();
        let dkey = detc_cache_key("20261214", "d1.xml", &raw_d1);
        let dpath = detc_cache_path(&detc_cache_dir, &dkey);
        let dpayload = fs::read(&dpath).unwrap()[CHECK_ENVELOPE_HEADER_LEN..].to_vec();
        let legacy_dpath = detc_cache_dir
            .join(&dkey[0..2])
            .join(format!("{dkey}.json"));
        fs::create_dir_all(legacy_dpath.parent().unwrap()).unwrap();
        fs::write(&legacy_dpath, &dpayload).unwrap();
        fs::remove_file(&dpath).unwrap();

        let (d_sep, a_sep) = mk_args("version_sep", Some(&cache_dir));
        let st_sep = run_check(&a_sep).unwrap();
        assert_eq!(
            (st_sep.compact_hits, st_sep.compact_misses),
            (3, 1),
            "legacy raw compact JSON must never be consumed as a hit"
        );
        assert_eq!(
            (st_sep.detc_hits, st_sep.detc_misses),
            (3, 1),
            "legacy raw detc JSON must never be consumed as a hit"
        );
        assert_zero_diff(&d_cold, &d_sep, "legacy_version_separation");
        assert!(legacy_cpath.is_file() && legacy_dpath.is_file());
        let (_, a_sep_rehit) = mk_args("sep_rehit", Some(&cache_dir));
        let st_sep_rehit = run_check(&a_sep_rehit).unwrap();
        assert_eq!(
            (st_sep_rehit.compact_hits, st_sep_rehit.compact_misses),
            (4, 0)
        );
        assert_eq!((st_sep_rehit.detc_hits, st_sep_rehit.detc_misses), (4, 0));

        // INV-07 4종 손상: 0B · 헤더 절단 · 내부 4 KiB 0x00 페이지 · 타 키 유효 봉투 치환.
        fn corrupt_four(packs: &[PathBuf]) {
            assert_eq!(packs.len(), 4);
            let big_idx = packs
                .iter()
                .enumerate()
                .max_by_key(|(_, p)| fs::metadata(p).unwrap().len())
                .unwrap()
                .0;
            let big_bytes = fs::read(&packs[big_idx]).unwrap();
            assert!(big_bytes.len() > CHECK_ENVELOPE_HEADER_LEN + 8192);
            let others: Vec<usize> = (0..packs.len()).filter(|i| *i != big_idx).collect();
            fs::write(&packs[others[0]], b"").unwrap();
            fs::write(
                &packs[others[1]],
                &big_bytes[..CHECK_ENVELOPE_HEADER_LEN / 2],
            )
            .unwrap();
            let mut zeroed = big_bytes.clone();
            let start = CHECK_ENVELOPE_HEADER_LEN + 4096;
            for b in &mut zeroed[start..start + 4096] {
                *b = 0;
            }
            assert_ne!(zeroed, big_bytes);
            fs::write(&packs[big_idx], &zeroed).unwrap();
            fs::write(&packs[others[2]], &big_bytes).unwrap();
        }
        let mut compact_now = Vec::new();
        collect_ext(&compact_env, "pack", &mut compact_now);
        compact_now.sort();
        let mut detc_now = Vec::new();
        collect_ext(&detc_env, "pack", &mut detc_now);
        detc_now.sort();
        corrupt_four(&compact_now);
        corrupt_four(&detc_now);

        let (d_heal, a_heal) = mk_args("corrupt_heal", Some(&cache_dir));
        let st_heal = run_check(&a_heal).unwrap();
        assert_eq!(
            (st_heal.compact_hits, st_heal.compact_misses),
            (0, 4),
            "all 4 compact corruption classes must miss and self-heal"
        );
        assert_eq!(
            (st_heal.detc_hits, st_heal.detc_misses),
            (0, 4),
            "all 4 detc corruption classes must miss and self-heal"
        );
        assert_zero_diff(&d_cold, &d_heal, "four_class_corruption_self_heal");
        let (_, a_post) = mk_args("corrupt_post", Some(&cache_dir));
        let st_post = run_check(&a_post).unwrap();
        assert_eq!((st_post.compact_hits, st_post.compact_misses), (4, 0));
        assert_eq!((st_post.detc_hits, st_post.detc_misses), (4, 0));

        // INV-10 키 축 완전성 음성·양성·비공허(INV-03) 대조 (Round 1 NB-1 + Round 2 validNB-1):
        // compact_cache_key 의 (date, wrapped, want_amend) 및 detc_cache_key 의 (snapshot, base_nm)
        // 전 비-본문 축과 길이 프리픽스 경계가 분리되고, 각 축 회전 시 동일 cache_dir 에서 전건 미스할 뿐 아니라
        // 실제 출력 바이트(faults.jsonl)가 이전 실행과 달라지며 cold 기준선과 0-Diff로 일치함을 검증한다.
        assert_ne!(
            compact_cache_key("20261214", false, true, &law_lines[0]),
            compact_cache_key("20250101", false, true, &law_lines[0]),
            "compact_cache_key must bind date"
        );
        assert_ne!(
            compact_cache_key("2026121", false, true, "4{\"id\":\"1\"}"),
            compact_cache_key("20261214", false, true, "{\"id\":\"1\"}"),
            "compact_cache_key must length-frame date/line boundary"
        );
        let flag_keys: std::collections::HashSet<String> =
            [(false, false), (false, true), (true, false), (true, true)]
                .into_iter()
                .map(|(w, a)| compact_cache_key("20261214", w, a, &law_lines[0]))
                .collect();
        assert_eq!(
            flag_keys.len(),
            4,
            "compact_cache_key must distinguish all 4 (wrapped, want_amend) combinations"
        );
        assert_ne!(
            detc_cache_key("20261214", "d1.xml", &raw_d1),
            detc_cache_key("20250101", "d1.xml", &raw_d1),
            "detc_cache_key must bind snapshot"
        );
        assert_ne!(
            detc_cache_key("20261214", "d1.xml", &raw_d1),
            detc_cache_key("20261214", "d1_alias.xml", &raw_d1),
            "detc_cache_key must bind base_nm"
        );
        assert_ne!(
            detc_cache_key("2026121", "4d1.xml", &raw_d1),
            detc_cache_key("20261214", "d1.xml", &raw_d1),
            "detc_cache_key must length-frame snapshot/base_nm boundary"
        );
        assert_ne!(
            detc_cache_key("20261214", "ab", b"c<x/>"),
            detc_cache_key("20261214", "a", b"bc<x/>"),
            "detc_cache_key must length-frame base_nm/raw boundary"
        );

        let run_custom = |tag: &str,
                          laws: &Path,
                          laws_wrapped: Option<bool>,
                          refs: &Path,
                          date: &str,
                          detc: Vec<PathBuf>,
                          snapshot: &str,
                          cdir: Option<&Path>| {
            let d = root.join(tag);
            fs::create_dir_all(&d).unwrap();
            let st = run_check(&Args {
                laws: laws.to_path_buf(),
                laws_wrapped,
                refs: refs.to_path_buf(),
                deleg: deleg_p.clone(),
                junyong_idx: Some(jidx_p.clone()),
                junyong: None,
                annex: None,
                date: date.into(),
                detc,
                prec: Vec::new(),
                expc: Vec::new(),
                snapshot: snapshot.into(),
                faults_out: d.join("faults.jsonl"),
                refs_out: Some(d.join("refs.jsonl")),
                ok_out: Some(d.join("ok.jsonl")),
                stats_out: Some(d.join("stats.json")),
                cache_dir: cdir.map(Path::to_path_buf),
                jobs: 2,
            })
            .unwrap();
            (d, st)
        };

        // 1) compact `date` 축 비공허 대조 (M5a): 미래 시행 조문(`effective: 20261220`)이 20261214(M 등급) -> 20270101(A 등급)로
        //    바뀔 때 동일 cache_dir 에서 전건 미스하고 실제 faults.jsonl 출력이 달라지며 cold와 0-Diff로 일치해야 한다.
        let laws_date_p = root.join("laws_date.jsonl");
        fs::write(
            &laws_date_p,
            concat!(
                r#"{"id":"000100","name":"미래시행법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"effective":"20261220","deleted":false,"text":"제1조 미래 조문이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#,
                "\n",
                r#"{"id":"000200","name":"인용법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 미래시행법 제1조제2항에 따른다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#,
                "\n",
            ),
        )
        .unwrap();
        let refs_date_p = root.join("refs_date.jsonl");
        fs::write(
            &refs_date_p,
            "{\"src\":\"000200\",\"src_name\":\"인용법\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"미래시행법\",\"dst_art\":1000,\"dst_para\":2,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"미래시행법 제1조제2항\",\"dst\":\"000100\"}\n",
        )
        .unwrap();
        let c_date = root.join("cache_date_axis");
        let (d_date1, st_date1) = run_custom(
            "date1_seed",
            &laws_date_p,
            Some(false),
            &refs_date_p,
            "20261214",
            vec![],
            "20261214",
            Some(&c_date),
        );
        assert_eq!((st_date1.compact_hits, st_date1.compact_misses), (0, 2));
        let (d_date2_cold, _) = run_custom(
            "date2_cold",
            &laws_date_p,
            Some(false),
            &refs_date_p,
            "20270101",
            vec![],
            "20261214",
            None,
        );
        let (d_date2_inc, st_date2) = run_custom(
            "date2_inc",
            &laws_date_p,
            Some(false),
            &refs_date_p,
            "20270101",
            vec![],
            "20261214",
            Some(&c_date),
        );
        assert_eq!(
            (st_date2.compact_hits, st_date2.compact_misses),
            (0, 2),
            "changing --date on shared compact cache must miss every law"
        );
        assert_ne!(
            fs::read(d_date1.join("faults.jsonl")).unwrap(),
            fs::read(d_date2_inc.join("faults.jsonl")).unwrap(),
            "INV-03 non-vacuity: faults.jsonl must differ across 20261214 (M) -> 20270101 (A)"
        );
        assert_zero_diff(&d_date2_cold, &d_date2_inc, "compact_date_axis");

        // 2a) compact `wrapped` 축 비공허 대조 (M5b_wrapped): **동일한 `laws.jsonl` 바이트**가 plain(`Some(false)`)과
        //     wrapped(`Some(true)`) 양쪽으로 모두 유효할 때, wrapped 플래그만 바꾸면 전건 미스·출력 변화·0-Diff여야 한다.
        let laws_wrap_p = root.join("laws_dual_wrap.jsonl");
        fs::write(
            &laws_wrap_p,
            concat!(
                r#"{"id":"000100","name":"외곽평문법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 평문이다.","paras":[]}],"law":{"id":"000900","name":"내부래핑법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 래핑이다.","paras":[]}]}}"#,
                "\n",
            ),
        )
        .unwrap();
        let detc_wrap_dir = root.join("detc_wrap_axis");
        fs::create_dir_all(&detc_wrap_dir).unwrap();
        fs::write(
            detc_wrap_dir.join("w1.xml"),
            "<결정례><사건번호>2024헌가901</사건번호><종국일자>20250115</종국일자><주문>내부래핑법 제1조는 헌법에 위반된다.</주문></결정례>",
        )
        .unwrap();
        let c_wrap = root.join("cache_wrap_axis");
        let (d_wp, st_wp) = run_custom(
            "wrap_plain_seed",
            &laws_wrap_p,
            Some(false),
            &refs_p,
            "20261214",
            vec![detc_wrap_dir.clone()],
            "20261214",
            Some(&c_wrap),
        );
        assert_eq!((st_wp.compact_hits, st_wp.compact_misses), (0, 1));
        assert!(
            fs::read_to_string(d_wp.join("faults.jsonl"))
                .unwrap()
                .is_empty(),
            "plain parse loads 외곽평문법 so 내부래핑법 detc fault must not fire"
        );
        let (d_wt_cold, _) = run_custom(
            "wrap_true_cold",
            &laws_wrap_p,
            Some(true),
            &refs_p,
            "20261214",
            vec![detc_wrap_dir.clone()],
            "20261214",
            None,
        );
        let (d_wt_inc, st_wt) = run_custom(
            "wrap_true_inc",
            &laws_wrap_p,
            Some(true),
            &refs_p,
            "20261214",
            vec![detc_wrap_dir],
            "20261214",
            Some(&c_wrap),
        );
        assert_eq!(
            (st_wt.compact_hits, st_wt.compact_misses),
            (0, 1),
            "switching laws_wrapped false -> true on identical line bytes must miss compact cache"
        );
        assert!(
            fs::read_to_string(d_wt_inc.join("faults.jsonl"))
                .unwrap()
                .contains("2024헌가901"),
            "wrapped parse loads 내부래핑법 so detc fault must fire"
        );
        assert_zero_diff(&d_wt_cold, &d_wt_inc, "compact_wrapped_axis");

        // 2b) compact `want_amend` 축 비공허 대조 (M5b_want_amend): `--detc` 미지정(`want_amend=false`, amend/note_detc 생략)으로
        //     예열된 캐시에 `--detc` 지정(`want_amend=true`)으로 재실행하면 전건 미스해 `amend`·`annotated`가 정확히 복원되어야 한다.
        let laws_amend_p = root.join("laws_amend_axis.jsonl");
        fs::write(
            &laws_amend_p,
            concat!(
                r#"{"id":"000300","name":"개정표지법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 조문이다. <개정 2025. 3. 1.>","note_detc":[["위헌",["2024헌가303"]]],"paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#,
                "\n",
            ),
        )
        .unwrap();
        let detc_amend_dir = root.join("detc_amend_axis");
        fs::create_dir_all(&detc_amend_dir).unwrap();
        fs::write(
            detc_amend_dir.join("a1.xml"),
            "<결정례><사건번호>2024헌가303</사건번호><종국일자>20250115</종국일자><주문>개정표지법 제1조는 헌법에 위반된다.</주문></결정례>",
        )
        .unwrap();
        let c_amend = root.join("cache_amend_axis");
        let (_, st_am0) = run_custom(
            "amend_off_seed",
            &laws_amend_p,
            Some(false),
            &refs_p,
            "20261214",
            vec![],
            "20261214",
            Some(&c_amend),
        );
        assert_eq!((st_am0.compact_hits, st_am0.compact_misses), (0, 1));
        let (d_am1_cold, _) = run_custom(
            "amend_on_cold",
            &laws_amend_p,
            Some(false),
            &refs_p,
            "20261214",
            vec![detc_amend_dir.clone()],
            "20261214",
            None,
        );
        let (d_am1_inc, st_am1) = run_custom(
            "amend_on_inc",
            &laws_amend_p,
            Some(false),
            &refs_p,
            "20261214",
            vec![detc_amend_dir],
            "20261214",
            Some(&c_amend),
        );
        assert_eq!(
            (st_am1.compact_hits, st_am1.compact_misses),
            (0, 1),
            "toggling want_amend false -> true must miss compact cache"
        );
        let am1_faults = fs::read_to_string(d_am1_inc.join("faults.jsonl")).unwrap();
        assert!(
            am1_faults.contains("20250301") && am1_faults.contains("\"annotated\": true"),
            "want_amend=true rebuild must populate amend date and note_detc annotation: {am1_faults}"
        );
        assert_zero_diff(&d_am1_cold, &d_am1_inc, "compact_want_amend_axis");

        // 3) detc `snapshot` 축 비공허 대조 (M5c): 헌법불합치 개선입법 시한(20251231) 전(`20250601`)과 후(`20261214`)로
        //    snapshot만 바꾸면 동일 cache_dir 에서 detc 전건 미스·결함 발생 전환·0-Diff여야 한다.
        let detc_snap_dir = root.join("detc_snap_axis");
        fs::create_dir_all(&detc_snap_dir).unwrap();
        fs::write(
            detc_snap_dir.join("s1.xml"),
            "<결정례><사건번호>2024헌바404</사건번호><종국일자>20250115</종국일자><주문>개정표지법 제1조는 헌법에 합치되지 아니한다. 위 조항은 2025. 12. 31.을 시한으로 입법자가 개정할 때까지 계속 적용한다.</주문></결정례>",
        )
        .unwrap();
        let c_snap = root.join("cache_snap_axis");
        let (d_sn1, st_sn1) = run_custom(
            "snap1_seed",
            &laws_amend_p,
            Some(false),
            &refs_p,
            "20261214",
            vec![detc_snap_dir.clone()],
            "20250601",
            Some(&c_snap),
        );
        assert_eq!((st_sn1.detc_hits, st_sn1.detc_misses), (0, 1));
        assert!(
            fs::read_to_string(d_sn1.join("faults.jsonl"))
                .unwrap()
                .is_empty(),
            "before legislative deadline (20250601 < 20251231), fault must not fire"
        );
        let (d_sn2_cold, _) = run_custom(
            "snap2_cold",
            &laws_amend_p,
            Some(false),
            &refs_p,
            "20261214",
            vec![detc_snap_dir.clone()],
            "20261214",
            None,
        );
        let (d_sn2_inc, st_sn2) = run_custom(
            "snap2_inc",
            &laws_amend_p,
            Some(false),
            &refs_p,
            "20261214",
            vec![detc_snap_dir],
            "20261214",
            Some(&c_snap),
        );
        assert_eq!(
            (st_sn2.detc_hits, st_sn2.detc_misses),
            (0, 1),
            "changing --snapshot on shared detc cache must miss"
        );
        assert!(
            fs::read_to_string(d_sn2_inc.join("faults.jsonl"))
                .unwrap()
                .contains("개선입법 시한 20251231 경과"),
            "after legislative deadline (20261214 > 20251231), fault must fire"
        );
        assert_zero_diff(&d_sn2_cold, &d_sn2_inc, "detc_snapshot_axis");

        // 4) detc `base_nm` 축 비공허 대조 (M5d): `<사건번호>`가 없는 동일 XML 바이트라도 파일명(`basename`)이
        //    바뀌면 사건번호 폴백이 달라지므로 detc 미스·사건번호 교체·0-Diff여야 한다.
        let raw_no_case =
            "<결정례><종국일자>20250115</종국일자><주문>개정표지법 제1조는 헌법에 위반된다.</주문></결정례>";
        let detc_nm_a = root.join("detc_nm_a");
        let detc_nm_b = root.join("detc_nm_b");
        fs::create_dir_all(&detc_nm_a).unwrap();
        fs::create_dir_all(&detc_nm_b).unwrap();
        fs::write(detc_nm_a.join("2024헌가101.xml"), raw_no_case).unwrap();
        fs::write(detc_nm_b.join("2024헌가202.xml"), raw_no_case).unwrap();
        let c_nm = root.join("cache_nm_axis");
        let (d_nm1, st_nm1) = run_custom(
            "nm1_seed",
            &laws_amend_p,
            Some(false),
            &refs_p,
            "20261214",
            vec![detc_nm_a],
            "20261214",
            Some(&c_nm),
        );
        assert_eq!((st_nm1.detc_hits, st_nm1.detc_misses), (0, 1));
        assert!(
            fs::read_to_string(d_nm1.join("faults.jsonl"))
                .unwrap()
                .contains("2024헌가101.xml"),
            "missing <사건번호> must fall back to basename 2024헌가101.xml"
        );
        let (d_nm2_cold, _) = run_custom(
            "nm2_cold",
            &laws_amend_p,
            Some(false),
            &refs_p,
            "20261214",
            vec![detc_nm_b.clone()],
            "20261214",
            None,
        );
        let (d_nm2_inc, st_nm2) = run_custom(
            "nm2_inc",
            &laws_amend_p,
            Some(false),
            &refs_p,
            "20261214",
            vec![detc_nm_b],
            "20261214",
            Some(&c_nm),
        );
        assert_eq!(
            (st_nm2.detc_hits, st_nm2.detc_misses),
            (0, 1),
            "identical XML bytes under a new basename must miss detc cache"
        );
        let nm2_faults = fs::read_to_string(d_nm2_inc.join("faults.jsonl")).unwrap();
        assert!(
            nm2_faults.contains("2024헌가202.xml") && !nm2_faults.contains("2024헌가101.xml"),
            "rebuilt detc fault must carry new basename 2024헌가202.xml: {nm2_faults}"
        );
        assert_zero_diff(&d_nm2_cold, &d_nm2_inc, "detc_base_nm_axis");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_detc_seen_false_cache_hit_keeps_unreadable_and_is_content_addressed() {
        // #41002 (qwen #41000 C3 후속): 읽지 못한 결정례(seen=false)의 캐시 히트 경로 미피복 보강.
        //
        // lib.rs 의 seen=false 조기 반환 3종(비 UTF-8 · XML 구문 오류 · 주문·전문 없음)은
        // DetcWitnessAcc::finish() 가 빈 증인을 그대로 반환하므로 main.rs 의 store_job 이
        // 남고, 캐시에는 read=false 로 기록된다. 따라서 웜 실행은 히트하면서도
        // seen/unreadable 을 콜드와 동일하게 복원해야 하며(양성), 한 편으로
        // seen=false 항목은 내용주소에 속아 무관 입력 변경이 detc 재검사를
        // 유발하지 않아야 한다(음성, INV-10).
        let root = std::env::temp_dir().join(format!(
            "klaw_check_seenfalse_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let cache_dir = root.join("cache");
        let detc_dir = root.join("detc");
        fs::create_dir_all(&detc_dir).unwrap();

        let law0 = r#"{"id":"000100","name":"기본법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 본문이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let law_unrelated = r#"{"id":"000900","name":"무관법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"제1조 무관 조문이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let laws_p = root.join("laws.jsonl");
        fs::write(&laws_p, format!("{law0}\n")).unwrap();

        // seen=true 1건 + seen=false 3건(조기 반환 3종 각 1건).
        let ok_xml = "<결정례><사건번호>2024헌가_1</사건번호><종국일자>20250115</종국일자><주문>기본법 제1조는 헌법에 위반된다.</주문></결정례>";
        let fieldless_xml =
            "<결정례><사건번호>2024헌바_2</사건번호><종국일자>20250115</종국일자></결정례>";
        fs::write(detc_dir.join("ok.xml"), ok_xml).unwrap();
        fs::write(detc_dir.join("bad_xml.xml"), "<NotXML").unwrap();
        fs::write(detc_dir.join("binary.xml"), [0xffu8, 0xfeu8, 0x00u8]).unwrap();
        fs::write(detc_dir.join("fieldless.xml"), fieldless_xml).unwrap();

        let refs_p = root.join("refs.jsonl");
        let deleg_p = root.join("deleg.jsonl");
        let jidx_p = root.join("jidx.txt");
        // 필수 입력 0건 오류(#24)를 피하는 중립 행: 외부 인용이라 법령 집합 교체와 무관하다.
        fs::write(&refs_p, "{\"src\":\"000100\",\"src_name\":\"기본법\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"외부법령\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"외부법령 제1조\",\"dst\":null}\n").unwrap();
        fs::write(&deleg_p, "{\"law\":\"000100\",\"law_name\":\"기본법\",\"art\":1000,\"para\":0,\"to\":\"총리령\",\"quote\":\"총리령으로 정한다\"}\n").unwrap();
        fs::write(&jidx_p, "").unwrap();

        let mk_args = |tag: &str, cdir: Option<&Path>| -> (PathBuf, Args) {
            let d = root.join(tag);
            fs::create_dir_all(&d).unwrap();
            let a = Args {
                laws: laws_p.clone(),
                laws_wrapped: Some(false),
                refs: refs_p.clone(),
                deleg: deleg_p.clone(),
                junyong_idx: Some(jidx_p.clone()),
                junyong: None,
                annex: None,
                date: "20261214".into(),
                detc: vec![detc_dir.clone()],
                prec: Vec::new(),
                expc: Vec::new(),
                snapshot: "20261214".into(),
                faults_out: d.join("faults.jsonl"),
                refs_out: Some(d.join("refs.jsonl")),
                ok_out: Some(d.join("ok.jsonl")),
                stats_out: Some(d.join("stats.json")),
                cache_dir: cdir.map(Path::to_path_buf),
                jobs: 2,
            };
            (d, a)
        };
        let detc_counts = |d: &Path| -> (u64, u64) {
            let v: Value =
                serde_json::from_str(&fs::read_to_string(d.join("stats.json")).unwrap()).unwrap();
            (
                v["detc_seen"].as_u64().unwrap(),
                v["detc_unreadable"].as_u64().unwrap(),
            )
        };
        let assert_zero_diff = |d_cold: &Path, d_inc: &Path, label: &str| {
            for f in ["faults.jsonl", "refs.jsonl", "ok.jsonl", "stats.json"] {
                assert_eq!(
                    fs::read(d_cold.join(f)).unwrap(),
                    fs::read(d_inc.join(f)).unwrap(),
                    "0-Diff mismatch ({label}) on {f}"
                );
            }
        };

        // 콜드 기준선: seen 1 · unreadable 3, 캐시 미사용이므로 전부 미스다.
        let (d_cold, a_cold) = mk_args("cold", None);
        let st_cold = run_check(&a_cold).unwrap();
        assert_eq!((st_cold.detc_hits, st_cold.detc_misses), (0, 4));
        assert_eq!(detc_counts(&d_cold), (1, 3));

        // 1차 웜: 캐시 생성. seen=false 3건도 read=false 로 저장되어야 한다.
        let (_, a_warm) = mk_args("warm", Some(&cache_dir));
        let st_warm = run_check(&a_warm).unwrap();
        assert_eq!((st_warm.detc_hits, st_warm.detc_misses), (0, 4));

        // 양성: 2차 웜은 4건 전부 히트이되, seen=false 히트가 unreadable 을
        // 삼키지 않고 콜드와 같은 seen/unreadable 로 복원하며 산출물 0-Diff 다.
        let (d_hit, a_hit) = mk_args("hit", Some(&cache_dir));
        let st_hit = run_check(&a_hit).unwrap();
        assert_eq!(
            (st_hit.detc_hits, st_hit.detc_misses),
            (4, 0),
            "seen=false detc entries must be cache hits on a warm run"
        );
        assert_eq!(detc_counts(&d_hit), (1, 3));
        assert_zero_diff(&d_cold, &d_hit, "seen_false_hit");

        // 음성 대조 (INV-10): 무관 법령 1건을 추가해도 detc 재검사는 0회다.
        fs::write(&laws_p, format!("{law0}\n{law_unrelated}\n")).unwrap();
        let (d_neg, a_neg) = mk_args("neg", Some(&cache_dir));
        let st_neg = run_check(&a_neg).unwrap();
        assert_eq!(
            (st_neg.detc_hits, st_neg.detc_misses),
            (4, 0),
            "an unrelated law change must not re-check any detc file"
        );
        assert_eq!(detc_counts(&d_neg), (1, 3));
        assert_eq!(
            fs::read(d_cold.join("faults.jsonl")).unwrap(),
            fs::read(d_neg.join("faults.jsonl")).unwrap(),
            "0-Diff mismatch (unrelated_law) on faults.jsonl"
        );

        // 양성 대조 (INV-10): seen=false 1건(fieldless)이 읽을 수 있게 바뀌면
        // 그 항목만 미스·재검사되고 나머지 seen=false 2건은 그대로 히트한다.
        fs::write(
            detc_dir.join("fieldless.xml"),
            "<결정례><사건번호>2024헌바_2</사건번호><종국일자>20250115</종국일자><주문>기본법 제1조는 헌법에 적합하다.</주문></결정례>",
        )
        .unwrap();
        let (d_pos, a_pos) = mk_args("pos", Some(&cache_dir));
        let st_pos = run_check(&a_pos).unwrap();
        assert_eq!(
            (st_pos.detc_hits, st_pos.detc_misses),
            (3, 1),
            "only the changed seen=false detc file must be re-checked"
        );
        assert_eq!(
            detc_counts(&d_pos),
            (2, 2),
            "the rebuilt entry must replace the stale read=false verdict"
        );

        let _ = fs::remove_dir_all(&root);
    }

    // #250 validNB-1 (PR #249 R2 적대검증 후속, INV-10): --prec/--expc 의 seen=false
    // 웜 캐시 히트 분기에 in-process 단언이 0건이었다 — stats.json 은 prec_hits/expc_hits
    // 를 직렬화하지 않아 M5 뮤테이션 `entry.witness.is_valid(&ck)` → `entry.read && ...`
    // 이 전체 스위트에서 SURVIVED 했다(웜 히트와 재파싱 폴스루를 stderr/faults.jsonl 로
    // 구분 못 함). detc 의 동일 뮤테이션은 위 `(st_hit.detc_hits, st_hit.detc_misses)
    // == (4, 0)` 단언으로 KILLED 된다. 이 시험은 prec/expc 에 같은 관측을 고정한다:
    // 웜 히트 (4, 0), 필드리스 1건 수정 후 (3, 1). M5 아래에서는 seen=false 6건이
    // 재파싱 폴스루로 미스되어 (1, 3) 이 된다.
    #[test]
    fn inv10_prec_expc_seen_false_warm_hit_pins_prec_expc_hits_and_misses() {
        let root = std::env::temp_dir().join(format!(
            "klaw-check-inv10-prec-expc-seen-false-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let prec_dir = root.join("prec");
        let expc_dir = root.join("expc");
        fs::create_dir_all(&prec_dir).unwrap();
        fs::create_dir_all(&expc_dir).unwrap();
        // CLI 시험 #24.248과 같은 픽스처: kind 별 seen 1건 + skip 3건
        // (XML 파손, 비UTF-8, 필드리스) — skip 3건이 모두 seen=false 캐시 항목이다.
        fs::write(
            prec_dir.join("ok.xml"),
            "<PrecService><사건번호>2024다2</사건번호><법원명>대법원</법원명><판결요지>요지를 적는다.</판결요지></PrecService>",
        )
        .unwrap();
        fs::write(prec_dir.join("bad_xml.xml"), "<NotXML").unwrap();
        fs::write(prec_dir.join("binary.xml"), [0xffu8, 0xfeu8, 0x00u8]).unwrap();
        fs::write(
            prec_dir.join("fieldless.xml"),
            "<PrecService><사건번호>2024다1</사건번호><법원명>대법원</법원명></PrecService>",
        )
        .unwrap();
        fs::write(
            expc_dir.join("ok.xml"),
            "<ExpcService><안건번호>24-0002</안건번호><회답>회답 본문이다.</회답></ExpcService>",
        )
        .unwrap();
        fs::write(expc_dir.join("bad_xml.xml"), "<NotXML").unwrap();
        fs::write(expc_dir.join("binary.xml"), [0xffu8, 0xfeu8, 0x00u8]).unwrap();
        fs::write(
            expc_dir.join("fieldless.xml"),
            "<ExpcService><안건번호>24-0001</안건번호><질의요지>질의만 있음</질의요지></ExpcService>",
        )
        .unwrap();
        let law0 = r#"{"id":"000100","name":"가시험법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"가시험법은 별지 기준에 따른다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        let law_unrelated = r#"{"id":"000900","name":"무관법","effective":"20240101","base_date":"20240101","articles":[{"code":1000,"deleted":false,"text":"무관 조문이다.","paras":[]}],"annexes":[],"addendum":"","addendum_date":""}"#;
        fs::write(root.join("laws.jsonl"), format!("{law0}\n")).unwrap();
        // 필수 입력 0건 오류(#24)를 피하는 중립 행: 외부 인용이라 법령 집합 교체와 무관하다.
        fs::write(
            root.join("refs.jsonl"),
            "{\"src\":\"000100\",\"src_name\":\"가시험법\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"외부법령\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"외부법령 제1조\",\"dst\":null}\n",
        )
        .unwrap();
        fs::write(
            root.join("deleg.jsonl"),
            "{\"law\":\"000100\",\"law_name\":\"가시험법\",\"art\":1000,\"para\":0,\"to\":\"총리령\",\"quote\":\"총리령으로 정한다\"}\n",
        )
        .unwrap();
        fs::write(root.join("jidx.txt"), "").unwrap();

        let mk_args = |cache: Option<PathBuf>| {
            (
                root.join("faults.jsonl"),
                root.join("refs.jsonl"),
                root.join("ok.jsonl"),
                Args {
                    laws: root.join("laws.jsonl"),
                    laws_wrapped: Some(false),
                    refs: root.join("refs.jsonl"),
                    deleg: root.join("deleg.jsonl"),
                    junyong_idx: Some(root.join("jidx.txt")),
                    junyong: None,
                    annex: None,
                    date: "20261214".into(),
                    detc: vec![],
                    prec: vec![prec_dir.clone()],
                    expc: vec![expc_dir.clone()],
                    snapshot: "20261214".into(),
                    faults_out: root.join("faults.jsonl"),
                    refs_out: Some(root.join("refs_out.jsonl")),
                    ok_out: Some(root.join("ok.jsonl")),
                    stats_out: Some(root.join("stats.json")),
                    cache_dir: cache,
                    jobs: 1,
                },
            )
        };

        // #251 validNB-2: ((prec_hits, prec_misses), (expc_hits, expc_misses)) 4-tuple 로
        // 한 번에 단언해 양쪽 kind 가 동시에 깨질 때도 앞선 assert 패닉이 뒤쪽 kind 진단을
        // 가리지 않게 한다.
        let stats_4 = |st: &CheckCacheStats| {
            (
                (st.prec_hits, st.prec_misses),
                (st.expc_hits, st.expc_misses),
            )
        };

        // 콜드: kind 별 4건 전부 미스(1건 읽음 + 3건 건너뜀).
        let (faults_path, _, _, a) = mk_args(None);
        let st_cold = run_check(&a).unwrap();
        assert_eq!(
            stats_4(&st_cold),
            ((0, 4), (0, 4)),
            "cold run must miss all 4 prec and 4 expc entries"
        );
        let cold_faults = fs::read(&faults_path).unwrap();

        // 웜1: 캐시 생성, 여전히 전부 미스.
        let (_, _, _, a) = mk_args(Some(root.join("cache")));
        let st_w1 = run_check(&a).unwrap();
        assert_eq!(
            stats_4(&st_w1),
            ((0, 4), (0, 4)),
            "initial cache-populating run must miss all 4 prec and 4 expc entries"
        );

        // 웜2: 8건 전부 히트 — M5 뮤테이션 아래에서는 seen=false 6건이
        // 재파싱 폴스루로 미스되어 ((1, 3), (1, 3)) 이 동시에 드러난다.
        let (faults_hit_path, _, _, a) = mk_args(Some(root.join("cache")));
        let st_hit = run_check(&a).unwrap();
        assert_eq!(
            stats_4(&st_hit),
            ((4, 0), (4, 0)),
            "warm prec/expc hits must include seen=false entries simultaneously (M5 4-tuple guard)"
        );
        assert_eq!(
            fs::read(&faults_hit_path).unwrap(),
            cold_faults,
            "warm cache hit must preserve cold faults.jsonl byte parity"
        );

        // 음성 대조 (INV-10): 무관 법령 추가는 어떤 파일도 재검사하지 않는다.
        fs::write(
            root.join("laws.jsonl"),
            format!("{law0}\n{law_unrelated}\n"),
        )
        .unwrap();
        let (_, _, _, a) = mk_args(Some(root.join("cache")));
        let st_neg = run_check(&a).unwrap();
        assert_eq!(
            stats_4(&st_neg),
            ((4, 0), (4, 0)),
            "appending an unrelated law must not invalidate prec or expc cache entries"
        );

        // 양성 대조 4a (#251 validNB-1 교차격리): prec 의 fieldless.xml 만 먼저 고치면
        // prec 만 (3, 1) 로 재검사되고, 같은 파일명을 가진 expc/fieldless.xml 을 포함한
        // expc 4건은 전부 (4, 0) 웜 히트를 유지해야 한다.
        fs::write(
            prec_dir.join("fieldless.xml"),
            "<PrecService><사건번호>2024다3</사건번호><법원명>대법원</법원명><판결요지>고친 요지를 적는다.</판결요지></PrecService>",
        )
        .unwrap();
        let (_, _, _, a) = mk_args(Some(root.join("cache")));
        let st_fix_prec = run_check(&a).unwrap();
        assert_eq!(
            stats_4(&st_fix_prec),
            ((3, 1), (4, 0)),
            "rewriting only prec/fieldless.xml must re-check prec (3, 1) while keeping expc isolated at (4, 0)"
        );

        // 양성 대조 4b (#251 validNB-1 역방향 교차격리 + 갱신 캐시 재적중): 이어서 expc 의
        // fieldless.xml 만 고치면 직전 단계에서 갱신된 prec 4건은 (4, 0) 으로 히트하고
        // expc 만 (3, 1) 로 재검사되며, 직후 재실행(4c)에서는 양쪽 모두 ((4, 0), (4, 0)) 으로 수렴한다.
        fs::write(
            expc_dir.join("fieldless.xml"),
            "<ExpcService><안건번호>24-0003</안건번호><회답>고친 회답 본문이다.</회답></ExpcService>",
        )
        .unwrap();
        let (_, _, _, a) = mk_args(Some(root.join("cache")));
        let st_fix_expc = run_check(&a).unwrap();
        assert_eq!(
            stats_4(&st_fix_expc),
            ((4, 0), (3, 1)),
            "rewriting only expc/fieldless.xml must keep refreshed prec at (4, 0) while re-checking expc (3, 1)"
        );

        let (_, _, _, a) = mk_args(Some(root.join("cache")));
        let st_post = run_check(&a).unwrap();
        assert_eq!(
            stats_4(&st_post),
            ((4, 0), (4, 0)),
            "subsequent warm run must hit all refreshed prec and expc entries"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn streaming_envelope_reader_evicts_all_five_corruption_branches_68() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_check_evict_branches68_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        let shard = dir.join("env1").join("ab");
        fs::create_dir_all(&shard).unwrap();
        let pack = shard.join("entry.pack");
        let key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let expected = serde_json::json!({"id": "000100", "ok": true});

        write_cache_envelope_json_tier_b(&pack, COMPACT_ENVELOPE_MAGIC, key, &expected);
        let valid_bytes = fs::read(&pack).unwrap();
        let loaded: Option<Value> = read_cache_envelope_json_streaming(
            &pack,
            COMPACT_ENVELOPE_MAGIC,
            key,
            MAX_COMPACT_ENVELOPE_BYTES,
        );
        assert_eq!(loaded, Some(expected));
        assert!(pack.is_file(), "valid check envelope must remain on disk");

        let mut bad_magic = valid_bytes.clone();
        bad_magic[0] ^= 0xff;
        let mut bad_len = valid_bytes.clone();
        let fake_len = ((valid_bytes.len() - CHECK_ENVELOPE_HEADER_LEN + 1) as u64).to_le_bytes();
        bad_len[8..16].copy_from_slice(&fake_len);
        let mut bad_digest = valid_bytes.clone();
        let last_idx = bad_digest.len() - 1;
        bad_digest[last_idx] ^= 0x01;

        let bad_json_payload = b"{broken_json_payload";
        let mut h = check_envelope_digest_prefix(
            COMPACT_ENVELOPE_MAGIC,
            key,
            bad_json_payload.len() as u64,
        );
        h.update(bad_json_payload);
        let bad_json_digest: [u8; 32] = h.finalize().into();
        let mut bad_json = Vec::with_capacity(CHECK_ENVELOPE_HEADER_LEN + bad_json_payload.len());
        bad_json.extend_from_slice(COMPACT_ENVELOPE_MAGIC);
        bad_json.extend_from_slice(&(bad_json_payload.len() as u64).to_le_bytes());
        bad_json.extend_from_slice(&bad_json_digest);
        bad_json.extend_from_slice(bad_json_payload);

        for (label, corrupt_bytes) in [
            ("short_header", &b"KLWCC01\0short"[..]),
            ("bad_magic", bad_magic.as_slice()),
            ("bad_stored_len", bad_len.as_slice()),
            ("bad_sha256", bad_digest.as_slice()),
            ("valid_envelope_bad_json", bad_json.as_slice()),
        ] {
            fs::write(&pack, corrupt_bytes).unwrap();
            let got: Option<Value> = read_cache_envelope_json_streaming(
                &pack,
                COMPACT_ENVELOPE_MAGIC,
                key,
                MAX_COMPACT_ENVELOPE_BYTES,
            );
            assert_eq!(got, None, "corrupt branch `{label}` must return None");
            assert!(
                !pack.exists(),
                "corrupt branch `{label}` must evict pack on disk"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }
    /// `#68` validNB-1/2: FIFO·심링크→FIFO 즉시 미스+퇴거, 심링크→정규 파일 정상
    /// 로드, 상한 `== max` 양성/`max + 1` 음성 경계 대조 (INV-10).
    #[test]
    fn streaming_envelope_reader_fifo_precheck_and_size_cap_boundary_68() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_check_fifo_cap68_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        let shard = dir.join("env1").join("ab");
        fs::create_dir_all(&shard).unwrap();
        let pack = shard.join("entry.pack");
        let key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let expected = serde_json::json!({"id": "000100", "ok": true});

        write_cache_envelope_json_tier_b(&pack, COMPACT_ENVELOPE_MAGIC, key, &expected);
        let exact_len = fs::metadata(&pack).unwrap().len();
        let loaded: Option<Value> =
            read_cache_envelope_json_streaming(&pack, COMPACT_ENVELOPE_MAGIC, key, exact_len);
        assert_eq!(
            loaded,
            Some(expected.clone()),
            "envelope exactly at cap must load"
        );
        assert!(pack.is_file(), "exact-cap envelope must remain on disk");
        // 파일 길이가 상한 + 1인 경우: 해싱 전에 미스+퇴거된다.
        let loaded: Option<Value> =
            read_cache_envelope_json_streaming(&pack, COMPACT_ENVELOPE_MAGIC, key, exact_len - 1);
        assert_eq!(loaded, None, "envelope at cap + 1 must be rejected");
        assert!(!pack.exists(), "cap + 1 envelope must be evicted");
        // 실제 compact 상한을 넘는 희소 파일도 같은 경로로 퇴거된다.
        {
            let f = File::create(&pack).unwrap();
            f.set_len(MAX_COMPACT_ENVELOPE_BYTES + 1).unwrap();
        }
        let loaded: Option<Value> = read_cache_envelope_json_streaming(
            &pack,
            COMPACT_ENVELOPE_MAGIC,
            key,
            MAX_COMPACT_ENVELOPE_BYTES,
        );
        assert_eq!(loaded, None);
        assert!(!pack.exists(), "oversize envelope must be evicted");

        #[cfg(unix)]
        {
            let mkfifo = |p: &Path| {
                let st = std::process::Command::new("mkfifo")
                    .arg(p)
                    .status()
                    .unwrap();
                assert!(st.success(), "mkfifo {p:?}");
            };
            mkfifo(&pack);
            let loaded: Option<Value> = read_cache_envelope_json_streaming(
                &pack,
                COMPACT_ENVELOPE_MAGIC,
                key,
                MAX_COMPACT_ENVELOPE_BYTES,
            );
            assert_eq!(loaded, None, "FIFO entry must miss without opening it");
            assert!(
                fs::symlink_metadata(&pack).is_err(),
                "FIFO entry must be evicted"
            );
            // 심링크→FIFO: 링크만 퇴거하고 대상은 보존한다.
            let fifo_target = dir.join("fifo_target");
            mkfifo(&fifo_target);
            std::os::unix::fs::symlink(&fifo_target, &pack).unwrap();
            let loaded: Option<Value> = read_cache_envelope_json_streaming(
                &pack,
                COMPACT_ENVELOPE_MAGIC,
                key,
                MAX_COMPACT_ENVELOPE_BYTES,
            );
            assert_eq!(loaded, None);
            assert!(
                fs::symlink_metadata(&pack).is_err(),
                "symlink to FIFO must be evicted"
            );
            assert!(
                fs::symlink_metadata(&fifo_target).is_ok(),
                "FIFO target must be preserved"
            );
            // 끊긴 심링크와 디렉터리: 링크는 퇴거, 디렉터리는 보존.
            std::os::unix::fs::symlink(dir.join("missing_target"), &pack).unwrap();
            let loaded: Option<Value> = read_cache_envelope_json_streaming(
                &pack,
                COMPACT_ENVELOPE_MAGIC,
                key,
                MAX_COMPACT_ENVELOPE_BYTES,
            );
            assert_eq!(loaded, None);
            assert!(
                fs::symlink_metadata(&pack).is_err(),
                "dangling symlink must be evicted"
            );
            fs::create_dir(&pack).unwrap();
            let loaded: Option<Value> = read_cache_envelope_json_streaming(
                &pack,
                COMPACT_ENVELOPE_MAGIC,
                key,
                MAX_COMPACT_ENVELOPE_BYTES,
            );
            assert_eq!(loaded, None);
            assert!(pack.is_dir(), "directory entry must not be unlinked");
            fs::remove_dir(&pack).unwrap();
            // 심링크→정규 파일(유효 봉투)은 정상 로드된다.
            let real = dir.join("real_entry.pack");
            write_cache_envelope_json_tier_b(&real, COMPACT_ENVELOPE_MAGIC, key, &expected);
            std::os::unix::fs::symlink(&real, &pack).unwrap();
            let loaded: Option<Value> = read_cache_envelope_json_streaming(
                &pack,
                COMPACT_ENVELOPE_MAGIC,
                key,
                MAX_COMPACT_ENVELOPE_BYTES,
            );
            assert_eq!(loaded, Some(expected));
            assert!(fs::symlink_metadata(&pack).is_ok());
            assert!(real.is_file());
        }

        let _ = fs::remove_dir_all(&dir);
    }
    /// `#68` validNB-1 TOCTOU 회귀: 선확인을 통과한 경로가 `open` 직전에 FIFO로 교체된
    /// 상황을 실제 FIFO로 재현해 `open_regular_cache_file`을 직접 통과시킨다.
    /// `O_NONBLOCK` open이므로 쓰기 쪽이 없어도 즉시 반환하고, 디스크립터 메타데이터의
    /// `is_file()` 재확인으로 미스+즉시 신원 대조 퇴거되어야 한다(INV-10). `O_NONBLOCK`을
    /// 떼면 open이 무기한 블록되어 이 시험이 시간 초과로 실패한다(뮤테이션 사살).
    #[cfg(unix)]
    #[test]
    fn open_regular_cache_file_fifo_toctou_nonblocking_eviction_68() {
        let dir = std::env::temp_dir().join(format!(
            "klaw_check_fifo_toctou68_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        let shard = dir.join("env1").join("ab");
        fs::create_dir_all(&shard).unwrap();
        let pack = shard.join("entry.pack");
        let mkfifo = |p: &Path| {
            let st = std::process::Command::new("mkfifo")
                .arg(p)
                .status()
                .unwrap();
            assert!(st.success(), "mkfifo {p:?}");
        };
        let open_with_timeout = |p: &Path, precheck_md: &fs::Metadata, was_symlink: bool| -> bool {
            let (tx, rx) = std::sync::mpsc::channel();
            let path = p.to_path_buf();
            let precheck_md = precheck_md.clone();
            let worker = std::thread::spawn(move || {
                let _ = tx.send(
                    open_regular_cache_file_after_precheck(&path, was_symlink, &precheck_md)
                        .is_some(),
                );
            });
            let opened = rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .expect("FIFO open must return immediately via O_NONBLOCK");
            worker.join().unwrap();
            opened
        };

        // 선확인 시점엔 정규 파일을 통과시키고, open 직전 FIFO로 교체한 상태.
        fs::write(&pack, b"placeholder").unwrap();
        let (precheck_md, was_symlink) = precheck_regular_cache_file_info(&pack).unwrap();
        fs::remove_file(&pack).unwrap();
        mkfifo(&pack);
        assert!(
            !open_with_timeout(&pack, &precheck_md, was_symlink),
            "FIFO replacement must be rejected as non-regular"
        );
        assert!(
            fs::symlink_metadata(&pack).is_err(),
            "FIFO replacement must be evicted immediately"
        );

        // 심링크→FIFO 교체: 링크만 퇴거하고 FIFO 대상은 보존한다.
        let fifo_target = dir.join("fifo_target");
        mkfifo(&fifo_target);
        std::os::unix::fs::symlink(&fifo_target, &pack).unwrap();
        assert!(
            open_regular_cache_file(&pack).is_none(),
            "symlink to FIFO must be rejected as non-regular"
        );
        assert!(
            fs::symlink_metadata(&pack).is_err(),
            "symlink to FIFO must be evicted"
        );
        assert!(
            fs::symlink_metadata(&fifo_target).is_ok(),
            "FIFO target must be preserved"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    /// 폴백 `/tmp`·`/var/tmp` 임시 디렉터리 심볼릭 링크를 정상 반환·조기 오류·언와인드 전 경로에서
    /// 즉시 제거하는 RAII 가드 (#262, validNB-1).
    #[cfg(unix)]
    struct TempSymlinkGuard(PathBuf);

    #[cfg(unix)]
    impl Drop for TempSymlinkGuard {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[cfg(unix)]
    static SUN_SAFE_PROC_FD_BINDS: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    #[cfg(unix)]
    static SUN_SAFE_PROC_FD_ERR_RETRIES: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    #[cfg(unix)]
    static SUN_SAFE_FALLBACK_BINDS: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);

    #[cfg(unix)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum SunSafeBindMode {
        AllowProcFd,
        ForceSymlinkFallback,
        SimulateProcFdBindError,
    }

    #[cfg(unix)]
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum SunSafeBindRoute {
        ProcSelfFd,
        ShortSymlinkFallback {
            link_path: PathBuf,
            link_ino: u64,
            proc_fd_err_retried: bool,
        },
    }

    #[cfg(unix)]
    fn collect_residual_sun_fallback_symlinks(prefix: &str) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for root in [Path::new("/tmp"), Path::new("/var/tmp")] {
            if let Ok(rd) = fs::read_dir(root) {
                for ent in rd.flatten() {
                    if ent.file_name().to_string_lossy().starts_with(prefix) {
                        out.push(ent.path());
                    }
                }
            }
        }
        out.sort();
        out
    }

    /// `TMPDIR` 경로 길이가 `sockaddr_un.sun_path` 상한(`SUN_LEN`: Linux 108B, BSD/macOS 104B)을
    /// 넘더라도 `target`이 놓인 동일 파일시스템·동일 부모 디렉터리 안에 실제 `AF_UNIX` 소켓을
    /// 원자적으로 바인드·배치한다 (#258, #262, INV-06/INV-07).
    #[cfg(unix)]
    fn bind_unix_listener_sun_safe(
        target: &Path,
    ) -> std::io::Result<std::os::unix::net::UnixListener> {
        bind_unix_listener_sun_safe_with_mode(target, true)
    }

    #[cfg(unix)]
    fn bind_unix_listener_sun_safe_with_mode(
        target: &Path,
        allow_proc_fd: bool,
    ) -> std::io::Result<std::os::unix::net::UnixListener> {
        let mode = if allow_proc_fd {
            SunSafeBindMode::AllowProcFd
        } else {
            SunSafeBindMode::ForceSymlinkFallback
        };
        bind_unix_listener_sun_safe_detailed(target, mode).map(|(listener, _)| listener)
    }

    #[cfg(unix)]
    fn bind_unix_listener_sun_safe_detailed(
        target: &Path,
        mode: SunSafeBindMode,
    ) -> std::io::Result<(std::os::unix::net::UnixListener, SunSafeBindRoute)> {
        bind_unix_listener_sun_safe_with_roots(
            target,
            mode,
            Path::new("/proc/self/fd"),
            &[Path::new("/tmp"), Path::new("/var/tmp")],
        )
    }

    #[cfg(unix)]
    fn bind_unix_listener_sun_safe_with_roots(
        target: &Path,
        mode: SunSafeBindMode,
        proc_fd_root: &Path,
        short_roots: &[&Path],
    ) -> std::io::Result<(std::os::unix::net::UnixListener, SunSafeBindRoute)> {
        use std::os::unix::fs::MetadataExt as _;
        use std::os::unix::io::AsRawFd as _;
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

        let parent = target.parent().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "AF_UNIX target must have a parent directory",
            )
        })?;
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stage_name = format!(".s{seq:x}");
        let stage_real = parent.join(&stage_name);
        let _ = fs::remove_file(&stage_real);

        let bound =
            (|| -> std::io::Result<(std::os::unix::net::UnixListener, SunSafeBindRoute)> {
                let mut proc_fd_err_retried = false;
                if matches!(
                    mode,
                    SunSafeBindMode::AllowProcFd | SunSafeBindMode::SimulateProcFdBindError
                ) {
                    match File::open(parent) {
                        Ok(dir_fd) => {
                            let proc_dir = proc_fd_root.join(dir_fd.as_raw_fd().to_string());
                            if proc_dir.exists() {
                                let proc_res =
                                    if matches!(mode, SunSafeBindMode::SimulateProcFdBindError) {
                                        let _ = fs::write(&stage_real, b"partial-stage");
                                        Err(std::io::Error::new(
                                            std::io::ErrorKind::PermissionDenied,
                                            "simulated /proc/self/fd bind rejection",
                                        ))
                                    } else {
                                        std::os::unix::net::UnixListener::bind(
                                            proc_dir.join(&stage_name),
                                        )
                                    };
                                match proc_res {
                                    Ok(listener) => {
                                        SUN_SAFE_PROC_FD_BINDS
                                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        return Ok((listener, SunSafeBindRoute::ProcSelfFd));
                                    }
                                    Err(_) => {
                                        SUN_SAFE_PROC_FD_ERR_RETRIES
                                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                        proc_fd_err_retried = true;
                                        let _ = fs::remove_file(&stage_real);
                                    }
                                }
                            } else if matches!(mode, SunSafeBindMode::SimulateProcFdBindError) {
                                return Err(std::io::Error::new(
                                    std::io::ErrorKind::Unsupported,
                                    "SimulateProcFdBindError requires mounted /proc/self/fd (<fd> absent; non-Linux unix)",
                                ));
                            }
                        }
                        Err(e) => {
                            if matches!(mode, SunSafeBindMode::SimulateProcFdBindError) {
                                return Err(e);
                            }
                        }
                    }
                }
                let short_root = short_roots
                    .iter()
                    .copied()
                    .find(|root| root.is_dir())
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::NotFound,
                            "no usable short temporary directory (/tmp or /var/tmp) found",
                        )
                    })?;
                let link_dir = short_root.join(format!(".k68c_{}_{seq:x}", std::process::id()));
                let _ = fs::remove_file(&link_dir);
                std::os::unix::fs::symlink(parent, &link_dir)?;
                let _link_guard = TempSymlinkGuard(link_dir.clone());
                let link_md = fs::symlink_metadata(&link_dir)?;
                debug_assert!(link_md.file_type().is_symlink());
                let listener = std::os::unix::net::UnixListener::bind(link_dir.join(&stage_name))?;
                SUN_SAFE_FALLBACK_BINDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok((
                    listener,
                    SunSafeBindRoute::ShortSymlinkFallback {
                        link_path: link_dir,
                        link_ino: link_md.ino(),
                        proc_fd_err_retried,
                    },
                ))
            })();

        let (listener, route) = match bound {
            Ok(pair) => pair,
            Err(e) => {
                let _ = fs::remove_file(&stage_real);
                return Err(e);
            }
        };
        if let Err(e) = fs::rename(&stage_real, target) {
            drop(listener);
            let _ = fs::remove_file(&stage_real);
            return Err(e);
        }
        Ok((listener, route))
    }

    #[cfg(unix)]
    #[test]
    fn open_error_eviction_and_concurrent_reader_race_68() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!(
            "klaw_check_open_err_race68_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        let shard = dir.join("env1").join("ab");
        fs::create_dir_all(&shard).unwrap();
        let pack = shard.join("entry.pack");
        let key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let expected = serde_json::json!({"id": "000100", "ok": true});

        // INV-10 (#68 validNB-1): open error eviction is anchored to the first precheck inode.
        let permission_denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "probe");
        fs::write(&pack, b"unreadable-entry").unwrap();
        let (same_md, _) = precheck_regular_cache_file_info(&pack).unwrap();
        handle_open_cache_error(&pack, &permission_denied, &same_md);
        assert!(
            fs::symlink_metadata(&pack).is_err(),
            "same prechecked inode must be evicted"
        );

        fs::write(&pack, b"stale-entry").unwrap();
        let (stale_md, _) = precheck_regular_cache_file_info(&pack).unwrap();
        write_cache_envelope_json_tier_b(&pack, COMPACT_ENVELOPE_MAGIC, key, &expected);
        handle_open_cache_error(&pack, &permission_denied, &stale_md);
        assert!(
            pack.is_file(),
            "delayed error for stale inode must preserve concurrent publish"
        );
        assert_eq!(
            read_cache_envelope_json_streaming::<Value>(
                &pack,
                COMPACT_ENVELOPE_MAGIC,
                key,
                MAX_COMPACT_ENVELOPE_BYTES,
            ),
            Some(expected.clone()),
            "published replacement must remain a valid cache hit"
        );

        // 1) TOCTOU AF_UNIX socket replacement (open fails with ENXIO) -> immediate eviction
        fs::write(&pack, b"placeholder").unwrap();
        let (socket_precheck_md, socket_was_symlink) =
            precheck_regular_cache_file_info(&pack).unwrap();
        fs::remove_file(&pack).unwrap();
        let sock = bind_unix_listener_sun_safe(&pack).unwrap();
        assert!(open_regular_cache_file_after_precheck(
            &pack,
            socket_was_symlink,
            &socket_precheck_md
        )
        .is_none());
        assert!(
            fs::symlink_metadata(&pack).is_err(),
            "AF_UNIX socket must be evicted on open error"
        );
        drop(sock);

        // 2) TOCTOU dangling & ELOOP symlink replacement -> immediate link eviction
        fs::write(&pack, b"placeholder").unwrap();
        let (link_precheck_md, link_was_symlink) = precheck_regular_cache_file_info(&pack).unwrap();
        fs::remove_file(&pack).unwrap();
        std::os::unix::fs::symlink(dir.join("missing"), &pack).unwrap();
        assert!(
            open_regular_cache_file_after_precheck(&pack, link_was_symlink, &link_precheck_md)
                .is_none()
        );
        assert!(
            fs::symlink_metadata(&pack).is_err(),
            "dangling symlink must be evicted on open error"
        );

        fs::write(&pack, b"placeholder").unwrap();
        let (loop_precheck_md, loop_was_symlink) = precheck_regular_cache_file_info(&pack).unwrap();
        fs::remove_file(&pack).unwrap();
        std::os::unix::fs::symlink(&pack, &pack).unwrap();
        assert!(
            open_regular_cache_file_after_precheck(&pack, loop_was_symlink, &loop_precheck_md)
                .is_none()
        );
        assert!(
            fs::symlink_metadata(&pack).is_err(),
            "ELOOP self-symlink must be evicted on open error"
        );

        // 3) 0o000 unreadable regular file through full reader -> evicted on first miss (no repeated miss)
        write_cache_envelope_json_tier_b(&pack, COMPACT_ENVELOPE_MAGIC, key, &expected);
        fs::set_permissions(&pack, fs::Permissions::from_mode(0o000)).unwrap();
        let miss: Option<Value> = read_cache_envelope_json_streaming(
            &pack,
            COMPACT_ENVELOPE_MAGIC,
            key,
            MAX_COMPACT_ENVELOPE_BYTES,
        );
        assert_eq!(miss, None);
        assert!(
            fs::symlink_metadata(&pack).is_err(),
            "0o000 unreadable entry must be evicted"
        );

        // 4) Concurrent full-reader swap race (valid envelope / FIFO / AF_UNIX socket / dangling symlink)
        let valid_tmp = dir.join("valid_ref.pack");
        write_cache_envelope_json_tier_b(&valid_tmp, COMPACT_ENVELOPE_MAGIC, key, &expected);
        let valid_bytes = fs::read(&valid_tmp).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_w = std::sync::Arc::clone(&stop);
        let shard_w = shard.clone();
        let pack_w = pack.clone();
        let writer = std::thread::spawn(move || {
            for step in 0..120u32 {
                let stage = shard_w.join(format!(".swap_{step}"));
                let _ = fs::remove_file(&stage);
                match step % 4 {
                    0 => {
                        fs::write(&stage, &valid_bytes).unwrap();
                    }
                    1 => {
                        let c = std::ffi::CString::new(stage.to_str().unwrap()).unwrap();
                        unsafe { libc::mkfifo(c.as_ptr(), 0o600) };
                    }
                    2 => {
                        let _s = bind_unix_listener_sun_safe(&stage).unwrap();
                    }
                    _ => {
                        let _ = std::os::unix::fs::symlink(shard_w.join("nonexistent"), &stage);
                    }
                }
                let _ = fs::rename(&stage, &pack_w);
            }
            stop_w.store(true, std::sync::atomic::Ordering::Release);
        });
        let (tx, rx) = std::sync::mpsc::channel();
        let pack_r = pack.clone();
        let expected_r = expected.clone();
        let reader = std::thread::spawn(move || {
            let mut reads = 0usize;
            while !stop.load(std::sync::atomic::Ordering::Acquire) || reads < 40 {
                if let Some(v) = read_cache_envelope_json_streaming::<Value>(
                    &pack_r,
                    COMPACT_ENVELOPE_MAGIC,
                    key,
                    MAX_COMPACT_ENVELOPE_BYTES,
                ) {
                    assert_eq!(v, expected_r);
                }
                reads += 1;
            }
            let _ = tx.send(reads);
        });
        let reads = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("concurrent full-reader race must not block");
        assert!(reads >= 40);
        writer.join().unwrap();
        reader.join().unwrap();

        // 5) INV-10 (#258): 기본 짧은 TMPDIR(/tmp) 실행에서도 SUN_LEN(>108B) 초과 장문 경로를
        //    직접 구성해 소켓·심링크·0o000 비정규 엔트리 즉시 퇴거(음성)와 정상 엔트리 보존(양성)을 검증한다.
        use std::os::unix::ffi::OsStrExt as _;
        use std::os::unix::fs::FileTypeExt as _;
        let long_shard = dir
            .join(format!("sun_len_guard_{}", "x".repeat(110)))
            .join("ab");
        fs::create_dir_all(&long_shard).unwrap();
        let long_pack = long_shard.join("entry.pack");
        assert!(
            long_pack.as_os_str().as_bytes().len() > 160,
            "regression path must exceed SUN_LEN"
        );
        let raw_err = std::os::unix::net::UnixListener::bind(&long_pack)
            .expect_err("raw UnixListener::bind must reject >SUN_LEN path");
        assert_eq!(raw_err.kind(), std::io::ErrorKind::InvalidInput);

        let fallback_prefix = format!(".k68c_{}_", std::process::id());
        // 비공허 감시(INV-03/INV-10, #262 validNB-1 + #265 validNB-A):
        // 잔재 스캐너가 `/tmp` 와 `/var/tmp` 두 루트를 모두 실제로 순회·정렬·탐지하고
        // 각 TempSymlinkGuard Drop 단계마다 2건 -> 1건(/var/tmp 단독) -> 0건으로 수렴하는지 고정한다.
        #[cfg(target_os = "linux")]
        {
            assert!(
                Path::new("/tmp").is_dir() && Path::new("/var/tmp").is_dir(),
                "Linux must expose both /tmp and /var/tmp for dual-root residual scanner verification (#265)"
            );
        }
        if Path::new("/tmp").is_dir() && Path::new("/var/tmp").is_dir() {
            let probe_tmp = Path::new("/tmp").join(format!("{fallback_prefix}probe_tmp"));
            let probe_vartmp = Path::new("/var/tmp").join(format!("{fallback_prefix}probe_vartmp"));
            let _ = fs::remove_file(&probe_tmp);
            let _ = fs::remove_file(&probe_vartmp);
            std::os::unix::fs::symlink(&long_shard, &probe_vartmp).unwrap();
            let probe_vartmp_guard = TempSymlinkGuard(probe_vartmp.clone());
            std::os::unix::fs::symlink(&long_shard, &probe_tmp).unwrap();
            let probe_tmp_guard = TempSymlinkGuard(probe_tmp.clone());
            assert_eq!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix),
                vec![probe_tmp.clone(), probe_vartmp.clone()],
                "residual symlink scanner must detect and sort both /tmp and /var/tmp fallback symlinks (#265 validNB-A)"
            );
            drop(probe_tmp_guard);
            assert_eq!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix),
                vec![probe_vartmp.clone()],
                "residual symlink scanner must independently detect /var/tmp symlink after /tmp guard drops (#265 validNB-A)"
            );
            drop(probe_vartmp_guard);
            assert!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
                "TempSymlinkGuard drop must remove /var/tmp fallback symlink immediately (#265 validNB-A)"
            );

            // `/tmp` 부재 시 `/var/tmp` 폴백 바인드 루트도 실제로 소켓을 생성하고 심링크를 0건으로 정리해야 한다 (#265 validNB-A).
            let vartmp_sock_path = long_shard.join("vartmp_fallback_sock");
            let absent_tmp_root = dir.join("absent_tmp_root");
            let (vartmp_sock, vartmp_route) = bind_unix_listener_sun_safe_with_roots(
                &vartmp_sock_path,
                SunSafeBindMode::ForceSymlinkFallback,
                Path::new("/proc/self/fd"),
                &[absent_tmp_root.as_path(), Path::new("/var/tmp")],
            )
            .expect("/var/tmp short-symlink fallback root must bind >SUN_LEN socket when primary /tmp is absent (#265 validNB-A)");
            let SunSafeBindRoute::ShortSymlinkFallback {
                link_path: vartmp_link_path,
                proc_fd_err_retried: vartmp_retried,
                ..
            } = vartmp_route
            else {
                panic!("ForceSymlinkFallback via /var/tmp must report ShortSymlinkFallback");
            };
            assert!(
                vartmp_link_path.starts_with("/var/tmp"),
                "fallback link must be placed under /var/tmp when primary root is absent, got {vartmp_link_path:?}"
            );
            assert!(!vartmp_retried);
            assert!(fs::symlink_metadata(&vartmp_link_path).is_err());
            assert!(fs::symlink_metadata(&vartmp_sock_path)
                .unwrap()
                .file_type()
                .is_socket());
            assert!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
                "/var/tmp fallback bind must leave zero residual symlinks (#265 validNB-A)"
            );
            drop(vartmp_sock);
            fs::remove_file(&vartmp_sock_path).unwrap();
        } else {
            let short_probe_root = if Path::new("/tmp").is_dir() {
                Path::new("/tmp")
            } else {
                Path::new("/var/tmp")
            };
            let probe_link = short_probe_root.join(format!("{fallback_prefix}probe"));
            let _ = fs::remove_file(&probe_link);
            std::os::unix::fs::symlink(&long_shard, &probe_link).unwrap();
            let probe_guard = TempSymlinkGuard(probe_link.clone());
            assert_eq!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix),
                vec![probe_link.clone()],
                "residual symlink scanner must detect live fallback symlink before guard drop"
            );
            drop(probe_guard);
            assert!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
                "TempSymlinkGuard drop must remove fallback symlink immediately"
            );
        }

        fs::write(&long_pack, b"placeholder").unwrap();
        let (long_sock_md, long_sock_sym) = precheck_regular_cache_file_info(&long_pack).unwrap();
        fs::remove_file(&long_pack).unwrap();
        let pf_before_primary = SUN_SAFE_PROC_FD_BINDS.load(std::sync::atomic::Ordering::Relaxed);
        let fb_before_primary = SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed);
        let (long_sock, primary_route) =
            bind_unix_listener_sun_safe_detailed(&long_pack, SunSafeBindMode::AllowProcFd).unwrap();
        if Path::new("/proc/self/fd").is_dir() {
            assert_eq!(
                primary_route,
                SunSafeBindRoute::ProcSelfFd,
                "AllowProcFd must bind via /proc/self/fd when available"
            );
            assert_eq!(
                SUN_SAFE_PROC_FD_BINDS.load(std::sync::atomic::Ordering::Relaxed)
                    - pf_before_primary,
                1
            );
            assert_eq!(
                SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed)
                    - fb_before_primary,
                0
            );
        }
        assert!(
            fs::symlink_metadata(&long_pack)
                .unwrap()
                .file_type()
                .is_socket(),
            "bind_unix_listener_sun_safe must materialize a real AF_UNIX socket at >SUN_LEN path"
        );
        assert!(
            open_regular_cache_file_after_precheck(&long_pack, long_sock_sym, &long_sock_md)
                .is_none()
        );
        assert!(
            fs::symlink_metadata(&long_pack).is_err(),
            "AF_UNIX socket at >SUN_LEN path must be evicted on open error"
        );
        drop(long_sock);

        let long_ext_sock = long_shard.join("ext_sock");
        let pf_before_fb = SUN_SAFE_PROC_FD_BINDS.load(std::sync::atomic::Ordering::Relaxed);
        let fb_before_fb = SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed);
        let _long_sock2 = bind_unix_listener_sun_safe_with_mode(&long_ext_sock, false).unwrap();
        assert_eq!(
            SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed) - fb_before_fb,
            1,
            "allow_proc_fd=false must execute short-symlink fallback branch (#262 validNB-2)"
        );
        assert_eq!(
            SUN_SAFE_PROC_FD_BINDS.load(std::sync::atomic::Ordering::Relaxed) - pf_before_fb,
            0,
            "allow_proc_fd=false must not take /proc/self/fd branch (#262 validNB-2)"
        );
        let fb_residuals = collect_residual_sun_fallback_symlinks(&fallback_prefix);
        assert!(
            fb_residuals.is_empty(),
            "short-symlink fallback must leave zero residual /tmp symlinks (#262 validNB-1): {fb_residuals:?}"
        );
        std::os::unix::fs::symlink(&long_ext_sock, &long_pack).unwrap();
        assert!(open_regular_cache_file(&long_pack).is_none());
        assert!(
            fs::symlink_metadata(&long_pack).is_err(),
            "symlink-to-socket at >SUN_LEN path must be evicted"
        );
        assert!(
            fs::symlink_metadata(&long_ext_sock).is_ok(),
            "external socket target at >SUN_LEN path must be preserved"
        );
        drop(_long_sock2);

        // 5b) /proc/self/fd/<fd> 가 존재하더라도 bind 실패 시 부분 스테이지를 정리하고
        //     /tmp 심볼릭 링크 폴백으로 재시도해 소켓을 생성·정리해야 한다 (#262 validNB-1,2).
        //     비-Linux unix(/proc/self/fd 부재)에서는 공허 통과 대신 Unsupported 오류로 명시 고정한다 (#265 validNB-B, INV-03).
        use std::os::unix::fs::MetadataExt as _;
        #[cfg(target_os = "linux")]
        assert!(
            Path::new("/proc/self/fd").is_dir(),
            "Linux must expose /proc/self/fd so step 5b cannot skip error-injection verification (#265 validNB-B)"
        );
        let retry_sock_path = long_shard.join("retry_after_proc_bind_err_sock");
        if Path::new("/proc/self/fd").is_dir() {
            let fb_before_retry =
                SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed);
            let er_before_retry =
                SUN_SAFE_PROC_FD_ERR_RETRIES.load(std::sync::atomic::Ordering::Relaxed);
            let (retry_sock, retry_route) = bind_unix_listener_sun_safe_detailed(
                &retry_sock_path,
                SunSafeBindMode::SimulateProcFdBindError,
            )
            .expect(
                "/proc/self/fd bind failure must retry via short-symlink fallback (#262 validNB-2)",
            );
            let SunSafeBindRoute::ShortSymlinkFallback {
                link_path: retry_link_path,
                link_ino: retry_link_ino,
                proc_fd_err_retried,
            } = retry_route
            else {
                panic!(
                    "proc-fd bind failure retry must report ShortSymlinkFallback, got {retry_route:?}"
                );
            };
            assert!(
                proc_fd_err_retried,
                "step 5b must actually enter the /proc/self/fd bind-error cleanup branch (#265 validNB-B)"
            );
            assert_eq!(
                SUN_SAFE_PROC_FD_ERR_RETRIES.load(std::sync::atomic::Ordering::Relaxed)
                    - er_before_retry,
                1,
                "SimulateProcFdBindError must record exactly one proc-fd error retry (#265 validNB-B)"
            );
            assert_ne!(retry_link_ino, 0);
            assert_ne!(
                retry_link_ino,
                fs::metadata(&long_shard).unwrap().ino(),
                "fallback symlink must allocate its own symlink inode distinct from target parent"
            );
            assert!(
                fs::symlink_metadata(&retry_link_path).is_err(),
                "fallback symlink path must be unlinked before helper returns (#262 validNB-1)"
            );
            assert_eq!(
                SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed)
                    - fb_before_retry,
                1
            );
            assert!(
                fs::symlink_metadata(&retry_sock_path)
                    .unwrap()
                    .file_type()
                    .is_socket(),
                "fallback retry after proc-fd bind error must materialize AF_UNIX socket"
            );
            assert!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
                "fallback retry must leave zero residual /tmp symlinks (#262 validNB-1)"
            );
            drop(retry_sock);
            fs::remove_file(&retry_sock_path).unwrap();
        } else {
            let unsupported_err = match bind_unix_listener_sun_safe_detailed(
                &retry_sock_path,
                SunSafeBindMode::SimulateProcFdBindError,
            ) {
                Ok(_) => panic!(
                    "SimulateProcFdBindError must not vacuously pass when /proc/self/fd is absent (#265 validNB-B)"
                ),
                Err(e) => e,
            };
            assert_eq!(unsupported_err.kind(), std::io::ErrorKind::Unsupported);
            assert!(
                unsupported_err.to_string().contains("non-Linux unix"),
                "non-Linux unix skip/rejection reason must be pinned explicitly: {unsupported_err}"
            );
            assert!(fs::symlink_metadata(&retry_sock_path).is_err());
        }

        // 5b-nonlinux) Linux 위에서도 `/proc/self/fd` 부재(비-Linux unix) 조건을 직접 주입해
        // SimulateProcFdBindError 의 공허 통과 차단(음성)과 AllowProcFd 의 정상 심링크 폴백(양성)을 쌍으로 고정한다 (#265 validNB-B, INV-03/INV-10).
        let absent_proc_root = dir.join("absent_proc_self_fd");
        let no_proc_sim_sock = long_shard.join("no_proc_sim_err_sock");
        let er_before_noproc =
            SUN_SAFE_PROC_FD_ERR_RETRIES.load(std::sync::atomic::Ordering::Relaxed);
        let fb_before_noproc = SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed);
        let no_proc_err = match bind_unix_listener_sun_safe_with_roots(
            &no_proc_sim_sock,
            SunSafeBindMode::SimulateProcFdBindError,
            &absent_proc_root,
            &[Path::new("/tmp"), Path::new("/var/tmp")],
        ) {
            Ok(_) => panic!(
                "SimulateProcFdBindError with absent proc_fd_root must fail closed instead of vacuously falling back (#265 validNB-B)"
            ),
            Err(e) => e,
        };
        assert_eq!(no_proc_err.kind(), std::io::ErrorKind::Unsupported);
        assert!(no_proc_err.to_string().contains("non-Linux unix"));
        assert_eq!(
            SUN_SAFE_PROC_FD_ERR_RETRIES.load(std::sync::atomic::Ordering::Relaxed)
                - er_before_noproc,
            0
        );
        assert_eq!(
            SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed) - fb_before_noproc,
            0
        );
        assert!(fs::symlink_metadata(&no_proc_sim_sock).is_err());

        let no_proc_allow_sock_path = long_shard.join("no_proc_allow_fallback_sock");
        let (no_proc_allow_sock, no_proc_allow_route) = bind_unix_listener_sun_safe_with_roots(
            &no_proc_allow_sock_path,
            SunSafeBindMode::AllowProcFd,
            &absent_proc_root,
            &[Path::new("/tmp"), Path::new("/var/tmp")],
        )
        .expect("AllowProcFd without /proc/self/fd must fall back cleanly to short symlink (#265 validNB-B)");
        let SunSafeBindRoute::ShortSymlinkFallback {
            proc_fd_err_retried: no_proc_retried,
            ..
        } = no_proc_allow_route
        else {
            panic!("AllowProcFd without /proc/self/fd must report ShortSymlinkFallback");
        };
        assert!(
            !no_proc_retried,
            "absent /proc/self/fd fallback must not claim proc_fd_err_retried"
        );
        assert!(
            collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
            "absent /proc/self/fd fallback must leave zero residual symlinks"
        );
        drop(no_proc_allow_sock);
        fs::remove_file(&no_proc_allow_sock_path).unwrap();

        // 5c) 폴백 bind 자체가 조기 실패(비디렉터리 부모 ENOTDIR)하더라도 RAII Drop 가드가
        //     생성된 /tmp 심볼릭 링크를 누수 없이 제거해야 한다 (#262 validNB-1).
        let not_a_dir_parent = long_shard.join("not_a_dir_parent");
        fs::write(&not_a_dir_parent, b"regular-file").unwrap();
        let err_sock_target = not_a_dir_parent.join("impossible.sock");
        assert!(
            bind_unix_listener_sun_safe_with_mode(&err_sock_target, false).is_err(),
            "binding under regular-file parent must return an error"
        );
        let err_residuals = collect_residual_sun_fallback_symlinks(&fallback_prefix);
        assert!(
            err_residuals.is_empty(),
            "RAII TempSymlinkGuard must clean up /tmp symlink even on bind error (#262 validNB-1): {err_residuals:?}"
        );
        fs::remove_file(&not_a_dir_parent).unwrap();

        // 5d) 비-root 환경에서 부모 디렉터리가 0o300(-wx------)이면 File::open(parent)가 커널 EACCES로
        //     거부되므로 기본 bind_unix_listener_sun_safe 도 자동으로 폴백 분기를 타야 한다 (#262 validNB-2).
        if unsafe { libc::geteuid() } != 0 {
            let wx_parent = long_shard.join("wx_only_parent");
            fs::create_dir_all(&wx_parent).unwrap();
            fs::set_permissions(&wx_parent, fs::Permissions::from_mode(0o300)).unwrap();
            assert!(
                File::open(&wx_parent).is_err(),
                "0o300 directory must reject File::open under non-root"
            );
            let wx_sock_path = wx_parent.join("wx_fallback.sock");
            let fb_before_wx = SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed);
            let wx_sock = bind_unix_listener_sun_safe(&wx_sock_path)
                .expect("0o300 parent must fall back cleanly to short symlink");
            assert_eq!(
                SUN_SAFE_FALLBACK_BINDS.load(std::sync::atomic::Ordering::Relaxed) - fb_before_wx,
                1
            );
            assert!(fs::symlink_metadata(&wx_sock_path)
                .unwrap()
                .file_type()
                .is_socket());
            assert!(
                collect_residual_sun_fallback_symlinks(&fallback_prefix).is_empty(),
                "0o300 kernel fallback must leave zero residual /tmp symlinks"
            );
            drop(wx_sock);
            fs::set_permissions(&wx_parent, fs::Permissions::from_mode(0o700)).unwrap();
            fs::remove_dir_all(&wx_parent).unwrap();
        }

        std::os::unix::fs::symlink(long_shard.join("missing"), &long_pack).unwrap();
        let dangling_miss: Option<Value> = read_cache_envelope_json_streaming(
            &long_pack,
            COMPACT_ENVELOPE_MAGIC,
            key,
            MAX_COMPACT_ENVELOPE_BYTES,
        );
        assert_eq!(dangling_miss, None);
        assert!(
            fs::symlink_metadata(&long_pack).is_err(),
            "dangling symlink at >SUN_LEN path must be evicted"
        );

        if unsafe { libc::geteuid() } != 0 {
            write_cache_envelope_json_tier_b(&long_pack, COMPACT_ENVELOPE_MAGIC, key, &expected);
            fs::set_permissions(&long_pack, fs::Permissions::from_mode(0o000)).unwrap();
            let perm_miss: Option<Value> = read_cache_envelope_json_streaming(
                &long_pack,
                COMPACT_ENVELOPE_MAGIC,
                key,
                MAX_COMPACT_ENVELOPE_BYTES,
            );
            assert_eq!(perm_miss, None);
            assert!(
                fs::symlink_metadata(&long_pack).is_err(),
                "0o000 unreadable entry at >SUN_LEN path must be evicted"
            );
        }

        // 양성 대조: 동일 >SUN_LEN 장문 경로의 정상 캐시 엔트리는 퇴거되지 않고 정확히 읽힌다.
        write_cache_envelope_json_tier_b(&long_pack, COMPACT_ENVELOPE_MAGIC, key, &expected);
        let pos_hit: Option<Value> = read_cache_envelope_json_streaming(
            &long_pack,
            COMPACT_ENVELOPE_MAGIC,
            key,
            MAX_COMPACT_ENVELOPE_BYTES,
        );
        assert_eq!(
            pos_hit,
            Some(expected.clone()),
            "valid cache entry at >SUN_LEN path must be read cleanly"
        );
        assert!(
            long_pack.is_file(),
            "valid cache entry at >SUN_LEN path must remain intact"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_prechecked_symlink_is_miss_without_opening_68() {
        let dir =
            std::env::temp_dir().join(format!("klaw_check_windows_link68_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let pack = dir.join("entry.pack");
        fs::write(&pack, b"regular target stays intact").unwrap();
        let precheck_md = fs::metadata(&pack).unwrap();
        assert!(open_regular_cache_file_checked(&pack, true, &precheck_md).is_none());
        assert_eq!(fs::read(&pack).unwrap(), b"regular target stays intact");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn m2s4_expc_cache_stats_hits_misses_and_corrupt_pack_self_heal_inv07() {
        let root =
            std::env::temp_dir().join(format!("klaw_check_m2s4_expc_cache_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let laws_p = root.join("laws.jsonl");
        let refs_p = root.join("refs.jsonl");
        let deleg_p = root.join("deleg.jsonl");
        let jidx_p = root.join("jidx.txt");
        let expc_dir = root.join("expc");
        let cache_dir = root.join("cache");
        fs::create_dir_all(&expc_dir).unwrap();
        fs::write(
            &laws_p,
            "{\"id\":\"A100\",\"name\":\"캐시시험 고시\",\"kind\":\"고시\",\"doc\":\"admrul\",\"effective\":\"\",\"prom_date\":\"20240101\",\"articles\":[{\"code\":5000,\"text\":\"제5조(기준) 제한 규정.\"}]}\n",
        )
        .unwrap();
        fs::write(&refs_p, "{\"src\":\"A100\",\"src_name\":\"캐시시험 고시\",\"src_art\":5000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"외부법령\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"외부법령 제1조\",\"dst\":null}\n").unwrap();
        fs::write(&deleg_p, "{\"law\":\"000100\",\"law_name\":\"기본법\",\"art\":1000,\"para\":0,\"to\":\"총리령\",\"quote\":\"총리령으로 정한다\"}\n").unwrap();
        fs::write(&jidx_p, "").unwrap();
        fs::write(
            expc_dir.join("e1.xml"),
            "<ExpcService><안건번호>25-0901</안건번호><해석일자>20250601</해석일자><해석기관명>법제처</해석기관명><회답>「캐시시험 고시」 제5조는 상위법령의 위임범위를 벗어나 효력이 없습니다.</회답></ExpcService>",
        )
        .unwrap();

        let mk = |tag: &str| -> (PathBuf, Args) {
            let d = root.join(tag);
            fs::create_dir_all(&d).unwrap();
            let a = Args {
                laws: laws_p.clone(),
                laws_wrapped: Some(false),
                refs: refs_p.clone(),
                deleg: deleg_p.clone(),
                junyong_idx: Some(jidx_p.clone()),
                junyong: None,
                annex: None,
                date: "20261218".into(),
                detc: Vec::new(),
                prec: Vec::new(),
                expc: vec![expc_dir.clone()],
                snapshot: String::new(),
                faults_out: d.join("faults.jsonl"),
                refs_out: None,
                ok_out: None,
                stats_out: Some(d.join("stats.json")),
                cache_dir: Some(cache_dir.clone()),
                jobs: 2,
            };
            (d, a)
        };

        let (d_cold, a_cold) = mk("cold");
        let st_cold = run_check(&a_cold).unwrap();
        assert_eq!(st_cold.expc_misses, 1);
        assert_eq!(st_cold.expc_hits, 0);

        let (d_warm, a_warm) = mk("warm");
        let st_warm = run_check(&a_warm).unwrap();
        assert_eq!(st_warm.expc_misses, 0);
        assert_eq!(st_warm.expc_hits, 1);
        assert_eq!(
            fs::read_to_string(d_cold.join("faults.jsonl")).unwrap(),
            fs::read_to_string(d_warm.join("faults.jsonl")).unwrap()
        );

        let vdir = root
            .join("cache")
            .join(format!("check_v_{CHECK_SRC_HASH}"))
            .join("expc")
            .join(CHECK_CACHE_ENV_DIR);
        let mut pack_path: Option<PathBuf> = None;
        for sub in fs::read_dir(&vdir).unwrap().flatten() {
            for ent in fs::read_dir(sub.path()).unwrap().flatten() {
                if ent.path().extension().and_then(|s| s.to_str()) == Some("pack") {
                    pack_path = Some(ent.path());
                }
            }
        }
        let p = pack_path.expect("KLWCX01 pack exists");
        let mut bytes = fs::read(&p).unwrap();
        assert_eq!(&bytes[..8], EXPC_ENVELOPE_MAGIC);
        let last_idx = bytes.len() - 1;
        bytes[last_idx] ^= 0xff;
        fs::write(&p, &bytes).unwrap();

        let (d_heal, a_heal) = mk("heal");
        let st_heal = run_check(&a_heal).unwrap();
        assert_eq!(st_heal.expc_misses, 1);
        assert_eq!(st_heal.expc_hits, 0);
        assert_eq!(
            fs::read_to_string(d_cold.join("faults.jsonl")).unwrap(),
            fs::read_to_string(d_heal.join("faults.jsonl")).unwrap()
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv03_empty_required_refs_deleg_and_explicit_detc_are_errors_24() {
        let root = std::env::temp_dir().join(format!(
            "klaw_check_empty24_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let laws_p = root.join("laws.jsonl");
        let refs_p = root.join("refs.jsonl");
        let deleg_p = root.join("deleg.jsonl");
        let jidx_p = root.join("jidx.txt");
        fs::write(
            &laws_p,
            "{\"id\":\"000100\",\"name\":\"기본법\",\"effective\":\"20240101\",\"base_date\":\"20240101\",\"articles\":[{\"code\":1000,\"deleted\":false,\"text\":\"제1조 본문이다.\",\"paras\":[]}],\"annexes\":[],\"addendum\":\"\",\"addendum_date\":\"\"}\n",
        )
        .unwrap();
        let refs_row = "{\"src\":\"000100\",\"src_name\":\"기본법\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"기본법\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"기본법 제1조\",\"dst\":\"000100\"}\n";
        let deleg_row = "{\"law\":\"000100\",\"law_name\":\"기본법\",\"art\":1000,\"para\":0,\"to\":\"총리령\",\"quote\":\"총리령으로 정한다\"}\n";
        // 준용은 refs 의 부분집합 인덱스라 0건이 유효한 상태다(반례로 고정한다).
        fs::write(&jidx_p, "").unwrap();

        let mk = |tag: &str, detc: Vec<PathBuf>| -> (PathBuf, Args) {
            let d = root.join(tag);
            fs::create_dir_all(&d).unwrap();
            // 실패 시 이전 산출물이 그대로 남는지 보기 위한 표지.
            fs::write(d.join("faults.jsonl"), "sentinel\n").unwrap();
            let a = Args {
                laws: laws_p.clone(),
                laws_wrapped: Some(false),
                refs: refs_p.clone(),
                deleg: deleg_p.clone(),
                junyong_idx: Some(jidx_p.clone()),
                junyong: None,
                annex: None,
                date: "20261214".into(),
                detc,
                prec: Vec::new(),
                expc: Vec::new(),
                snapshot: "20261214".into(),
                faults_out: d.join("faults.jsonl"),
                refs_out: None,
                ok_out: None,
                stats_out: Some(d.join("stats.json")),
                cache_dir: None,
                jobs: 1,
            };
            (d, a)
        };

        // 양성: refs·deleg 각 1건 + 빈 준용 인덱스는 성공하고 통계에 1건씩 남는다.
        fs::write(&refs_p, refs_row).unwrap();
        fs::write(&deleg_p, deleg_row).unwrap();
        let (d_ok, a_ok) = mk("ok", Vec::new());
        run_check(&a_ok).unwrap();
        let stats = fs::read_to_string(d_ok.join("stats.json")).unwrap();
        assert!(stats.contains("\"refs\": 1"), "{stats}");
        assert!(stats.contains("\"rows\": 1"), "{stats}");
        assert!(stats.contains("\"junyong\": 0"), "{stats}");

        // 음성 1: 빈 --refs 는 인용 검사 전체의 공허 통과라 오류다.
        fs::write(&refs_p, "").unwrap();
        let (d, a) = mk("empty_refs", Vec::new());
        let e = run_check(&a).unwrap_err();
        assert!(e.contains("--refs") && e.contains("0건"), "{e}");
        assert_eq!(
            fs::read_to_string(d.join("faults.jsonl")).unwrap(),
            "sentinel\n"
        );
        fs::write(&refs_p, refs_row).unwrap();

        // 음성 2: 빈 --deleg 도 위임 검사 전체의 공허 통과라 오류다.
        fs::write(&deleg_p, "").unwrap();
        let (d, a) = mk("empty_deleg", Vec::new());
        let e = run_check(&a).unwrap_err();
        assert!(e.contains("--deleg") && e.contains("0건"), "{e}");
        assert_eq!(
            fs::read_to_string(d.join("faults.jsonl")).unwrap(),
            "sentinel\n"
        );
        fs::write(&deleg_p, deleg_row).unwrap();

        // 음성 3: --detc 를 명시했는데 읽은 결정례가 0건이면(빈 디렉터리) 오류다.
        let detc_empty = root.join("detc_empty");
        fs::create_dir_all(&detc_empty).unwrap();
        let (d, a) = mk("empty_detc", vec![detc_empty]);
        let e = run_check(&a).unwrap_err();
        assert!(e.contains("--detc") && e.contains("0건"), "{e}");
        assert_eq!(
            fs::read_to_string(d.join("faults.jsonl")).unwrap(),
            "sentinel\n"
        );

        // 음성 4: .xml 이 아닌 파일만 있어도 seen 0건이라 오류다.
        let detc_txt = root.join("detc_txt");
        fs::create_dir_all(&detc_txt).unwrap();
        fs::write(detc_txt.join("note.txt"), "x").unwrap();
        let (_, a) = mk("txt_detc", vec![detc_txt]);
        let e = run_check(&a).unwrap_err();
        assert!(e.contains("--detc") && e.contains("0건"), "{e}");
        // .txt 파일은 건너뜀으로 세어 빈 디렉터리와 구분된다.
        assert!(e.contains("건너뜀 1건"), "{e}");

        // 음성 5: 전부 읽지 못한 경우도 성공으로 접지 않는다.
        let detc_bad = root.join("detc_bad");
        fs::create_dir_all(&detc_bad).unwrap();
        fs::write(detc_bad.join("bad.xml"), "<결정례><주문>닫히지 않음").unwrap();
        let (_, a) = mk("bad_detc", vec![detc_bad]);
        let e = run_check(&a).unwrap_err();
        assert!(e.contains("--detc") && e.contains("0건"), "{e}");

        // 양성 2: 읽을 수 있는 결정례 1건이면 성공하고 detc_seen 에 남는다.
        let detc_ok = root.join("detc_ok");
        fs::create_dir_all(&detc_ok).unwrap();
        fs::write(
            detc_ok.join("d1.xml"),
            "<결정례><사건번호>2024헌가1</사건번호><종국일자>20250115</종국일자><주문>기본법 제1조는 헌법에 위반된다.</주문></결정례>",
        )
        .unwrap();
        let (d, a) = mk("ok_detc", vec![detc_ok]);
        run_check(&a).unwrap();
        let stats = fs::read_to_string(d.join("stats.json")).unwrap();
        assert!(stats.contains("\"detc_seen\": 1"), "{stats}");

        // 음성 6: 서로소 디렉터리 2개 중 하나만 비어도 다른 쪽 seen 합산에
        // 가려지지 않고 오류다.
        let detc_ok2 = root.join("detc_ok2");
        fs::create_dir_all(&detc_ok2).unwrap();
        fs::write(
            detc_ok2.join("d1.xml"),
            "<결정례><사건번호>2024헌가2</사건번호><종국일자>20250115</종국일자><주문>기본법 제1조는 헌법에 위반된다.</주문></결정례>",
        )
        .unwrap();
        let detc_empty2 = root.join("detc_empty2");
        fs::create_dir_all(&detc_empty2).unwrap();
        let (d, a) = mk("multi_detc_second_empty", vec![detc_ok2, detc_empty2]);
        let e = run_check(&a).unwrap_err();
        assert!(e.contains("--detc") && e.contains("0건"), "{e}");
        assert_eq!(
            fs::read_to_string(d.join("faults.jsonl")).unwrap(),
            "sentinel\n"
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv03_explicit_prec_and_expc_zero_seen_per_directory_are_errors_24() {
        let root = std::env::temp_dir().join(format!(
            "klaw_check_prec_expc_zero24_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let laws_p = root.join("laws.jsonl");
        let refs_p = root.join("refs.jsonl");
        let deleg_p = root.join("deleg.jsonl");
        let jidx_p = root.join("jidx.txt");
        fs::write(
            &laws_p,
            "{\"id\":\"000100\",\"name\":\"기본법\",\"effective\":\"20240101\",\"base_date\":\"20240101\",\"articles\":[{\"code\":1000,\"deleted\":false,\"text\":\"제1조 본문이다.\",\"paras\":[]}],\"annexes\":[],\"addendum\":\"\",\"addendum_date\":\"\"}\n",
        )
        .unwrap();
        fs::write(
            &refs_p,
            "{\"src\":\"000100\",\"src_name\":\"기본법\",\"src_art\":1000,\"src_para\":0,\"src_item\":0,\"dst_name\":\"기본법\",\"dst_art\":1000,\"dst_para\":0,\"dst_item\":0,\"dst_mok\":0,\"quote\":\"기본법 제1조\",\"dst\":\"000100\"}\n",
        )
        .unwrap();
        fs::write(
            &deleg_p,
            "{\"law\":\"000100\",\"law_name\":\"기본법\",\"art\":1000,\"para\":0,\"to\":\"총리령\",\"quote\":\"총리령으로 정한다\"}\n",
        )
        .unwrap();
        fs::write(&jidx_p, "").unwrap();

        let mk = |tag: &str, prec: Vec<PathBuf>, expc: Vec<PathBuf>| -> (PathBuf, Args) {
            let d = root.join(tag);
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("faults.jsonl"), "sentinel\n").unwrap();
            let a = Args {
                laws: laws_p.clone(),
                laws_wrapped: Some(false),
                refs: refs_p.clone(),
                deleg: deleg_p.clone(),
                junyong_idx: Some(jidx_p.clone()),
                junyong: None,
                annex: None,
                date: "20261214".into(),
                detc: Vec::new(),
                prec,
                expc,
                snapshot: String::new(),
                faults_out: d.join("faults.jsonl"),
                refs_out: None,
                ok_out: None,
                stats_out: Some(d.join("stats.json")),
                cache_dir: None,
                jobs: 1,
            };
            (d, a)
        };

        // 1. --prec 음성: 빈 디렉터리·비XML 파일만·판결 내용 없는 XML 만·2개 중 한쪽 0건 모두 오류다.
        let prec_empty = root.join("prec_empty");
        fs::create_dir_all(&prec_empty).unwrap();
        let (d, a) = mk("p_empty", vec![prec_empty], Vec::new());
        let e = run_check(&a).unwrap_err();
        assert!(
            e.contains("--prec") && e.contains("읽은 대법원판례가 0건"),
            "{e}"
        );
        assert_eq!(
            fs::read_to_string(d.join("faults.jsonl")).unwrap(),
            "sentinel\n"
        );

        let prec_txt = root.join("prec_txt");
        fs::create_dir_all(&prec_txt).unwrap();
        fs::write(prec_txt.join("note.txt"), "x").unwrap();
        let (_, a) = mk("p_txt", vec![prec_txt], Vec::new());
        let e = run_check(&a).unwrap_err();
        assert!(e.contains("--prec") && e.contains("건너뜀 1건"), "{e}");

        let prec_fieldless = root.join("prec_fieldless");
        fs::create_dir_all(&prec_fieldless).unwrap();
        fs::write(
            prec_fieldless.join("case_only.xml"),
            "<PrecService><사건번호>2024다1</사건번호><법원명>대법원</법원명></PrecService>",
        )
        .unwrap();
        let (_, a) = mk("p_fieldless", vec![prec_fieldless], Vec::new());
        let e = run_check(&a).unwrap_err();
        assert!(e.contains("--prec") && e.contains("읽지 못함 1건"), "{e}");

        // --prec 대조 양성: 판결 내용 섹션이 있는 판례 1건이면 성공한다.
        let prec_ok = root.join("prec_ok");
        fs::create_dir_all(&prec_ok).unwrap();
        fs::write(
            prec_ok.join("p1.xml"),
            "<PrecService><사건번호>2024다2</사건번호><법원명>대법원</법원명><판결요지>요지를 적는다.</판결요지></PrecService>",
        )
        .unwrap();
        let (d, a) = mk("p_ok", vec![prec_ok.clone()], Vec::new());
        run_check(&a).unwrap();
        let st = fs::read_to_string(d.join("stats.json")).unwrap();
        assert!(st.contains("\"prec_seen\": 1"), "{st}");

        // 서로소 디렉터리 2개 중 한쪽만 0건이어도 다른 쪽 seen 합산에 가려지지 않는다.
        let prec_empty2 = root.join("prec_empty2");
        fs::create_dir_all(&prec_empty2).unwrap();
        let (d, a) = mk("p_multi_bad", vec![prec_ok, prec_empty2], Vec::new());
        let e = run_check(&a).unwrap_err();
        assert!(
            e.contains("--prec") && e.contains("읽은 대법원판례가 0건"),
            "{e}"
        );
        assert_eq!(
            fs::read_to_string(d.join("faults.jsonl")).unwrap(),
            "sentinel\n"
        );

        // 2. --expc 음성: 빈 디렉터리·비XML 파일만·회답·이유 없는 XML 만·2개 중 한쪽 0건 모두 오류다.
        let expc_empty = root.join("expc_empty");
        fs::create_dir_all(&expc_empty).unwrap();
        let (d, a) = mk("e_empty", Vec::new(), vec![expc_empty]);
        let e = run_check(&a).unwrap_err();
        assert!(
            e.contains("--expc") && e.contains("읽은 유권해석이 0건"),
            "{e}"
        );
        assert_eq!(
            fs::read_to_string(d.join("faults.jsonl")).unwrap(),
            "sentinel\n"
        );

        let expc_txt = root.join("expc_txt");
        fs::create_dir_all(&expc_txt).unwrap();
        fs::write(expc_txt.join("note.txt"), "x").unwrap();
        let (_, a) = mk("e_txt", Vec::new(), vec![expc_txt]);
        let e = run_check(&a).unwrap_err();
        assert!(e.contains("--expc") && e.contains("건너뜀 1건"), "{e}");

        let expc_fieldless = root.join("expc_fieldless");
        fs::create_dir_all(&expc_fieldless).unwrap();
        fs::write(
            expc_fieldless.join("jirui_only.xml"),
            "<ExpcService><안건번호>24-0001</안건번호><질의요지>질의만 있고 회답·이유가 없다.</질의요지></ExpcService>",
        )
        .unwrap();
        let (_, a) = mk("e_fieldless", Vec::new(), vec![expc_fieldless]);
        let e = run_check(&a).unwrap_err();
        assert!(e.contains("--expc") && e.contains("읽지 못함 1건"), "{e}");

        // --expc 대조 양성: 회답이 있는 유권해석 1건이면 성공한다.
        let expc_ok = root.join("expc_ok");
        fs::create_dir_all(&expc_ok).unwrap();
        fs::write(
            expc_ok.join("e1.xml"),
            "<ExpcService><안건번호>24-0002</안건번호><회답>해당 규정에 어긋나지 아니한다.</회답></ExpcService>",
        )
        .unwrap();
        let (d, a) = mk("e_ok", Vec::new(), vec![expc_ok.clone()]);
        run_check(&a).unwrap();
        let st = fs::read_to_string(d.join("stats.json")).unwrap();
        assert!(st.contains("\"expc_seen\": 1"), "{st}");

        let expc_empty2 = root.join("expc_empty2");
        fs::create_dir_all(&expc_empty2).unwrap();
        let (d, a) = mk("e_multi_bad", Vec::new(), vec![expc_ok, expc_empty2]);
        let e = run_check(&a).unwrap_err();
        assert!(
            e.contains("--expc") && e.contains("읽은 유권해석이 0건"),
            "{e}"
        );
        assert_eq!(
            fs::read_to_string(d.join("faults.jsonl")).unwrap(),
            "sentinel\n"
        );

        let _ = fs::remove_dir_all(&root);
    }
}

fn cache_sig_json() -> String {
    format!(
        "{{\"bin\":\"klaw-check\",\"schema\":1,\"code_sem_hash\":\"{}\",\"sub_hashes\":{{}},\"data_hashes\":{{}}}}",
        env!("KLAW_CHECK_CODE_SEM_HASH"),
    )
}

fn main() {
    {
        let mut raw = std::env::args_os().skip(1);
        if raw.next().as_deref() == Some(std::ffi::OsStr::new("--cache-sig")) {
            if raw.next().is_some() {
                eprintln!("klaw-check: --cache-sig 는 추가 인자를 받지 않습니다");
                std::process::exit(2);
            }
            println!("{}", cache_sig_json());
            return;
        }
    }
    let code = match run() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("klaw-check: {e}");
            2
        }
    };
    temp_cleanup();
    std::process::exit(code);
}
