//! klaw-resolve [--jobs N] [--annex] --out DIR INPUT.jsonl...
//! klaw-resolve probe
//!
//! 입력: 한 줄에 법령 dict 하나(JSONL). 두 가지 꼴을 받는다.
//!   - 법령 dict 그대로 (`b.laws` 를 json.dumps 한 것)
//!   - klaw-xml parse 의 `{"file", "law", "err"}` 줄. 문맥 전용은 `klaw-xml parse --ctx` 의 출력을 뒤에 이어 준다
//! 꼴은 **파일마다** 첫 줄로 가린다. 한 파일 안에서 꼴이 섞이면 그 줄을 조용히 빼지 않고 파일명·줄 번호를 붙여 거부한다 (#762).
//! 래퍼 줄의 `err` 는 `law` 를 읽기 전에 본다: 오류 줄은 `law` 가 부분·손상 형태여도 건너뛴다.
//! `{"law": null, "err": null}` 은 `klaw-xml parse --doc` 이 내는 "법령이 아닌 문서"라 건너뛴다.
//!
//! 입력 파일을 두 번 읽는다. 1차는 문맥(이름 → id, 살아 있는 조, 겹치는 이름)만, 2차는 법령을 창 단위로
//! 병렬로 풀고 바로 내보낸다. 문맥은 모든 스레드가 참조로 함께 읽는다.
//! 1차 읽기도 풀 스키마(`Law`)로 검사하므로, 스키마에 어긋난 줄은 산출물을 건드리기 전에 드러난다 (#762).
//! 되감을 수 없는 입력(`/dev/stdin`·FIFO·프로세스 치환)은 한 번만 읽어 임시 파일로 옮긴 뒤 그 사본을 두 번 읽는다.
//! 두 패스의 파일별 줄 수와 내용 해시를 대조해, 읽는 사이에 바뀐 입력은 조용히 어긋나지 않고 오류로 멈춘다.
//!
//! 출력: DIR/refs.jsonl, DIR/deleg.jsonl, DIR/junyong.jsonl (--annex 면 DIR/annex.jsonl).
//! 각 파일의 줄 순서는 파이썬 resolve 가 돌려주는 목록의 순서와 같다(법령 순서대로 이어 붙임).
//! 산출물은 출력 디렉터리의 임시 파일에 다 쓴 뒤에야 제자리로 옮긴다: 중간에 죽어도 이전 산출물이 남고,
//! 입력과 겹치는 자리(입력을 절삭하게 되는 자리)는 시작 전에 거부한다 (#762).

use klaw_resolve::{
    annex_scan, load_resolve_cache_entry, load_resolve_head_cache, resolve_cache_entry_path,
    resolve_cache_version_dir, resolve_one, resolve_one_tracked, store_resolve_head_cache_atomic,
    write_annex, write_deleg, write_ref, write_resolve_cache_atomic, CachedResolveLaw, Ctx, Law,
    LawHead,
};
use rayon::prelude::*;
use serde::de::{DeserializeOwned, Deserializer, Visitor};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt::Formatter;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

const WINDOW: usize = 256;
/// `--jobs` 상한. 스레드 풀 생성이 실패하거나 뜻 없는 값을 조용히 받지 않는다 (#762).
const MAX_JOBS: usize = 1024;

const USAGE: &str = "usage: klaw-resolve [--jobs N] [--annex] [--cache-dir DIR] --out DIR INPUT.jsonl...\n       klaw-resolve probe";

/// 실행 실패. `code` 는 프로세스 종료 코드(2 = 사용법, 1 = 실행 실패).
#[derive(Debug)]
struct Failure {
    msg: String,
    code: i32,
}

fn usage_err(msg: impl Into<String>) -> Failure {
    Failure {
        msg: msg.into(),
        code: 2,
    }
}

fn fail(msg: impl Into<String>) -> Failure {
    Failure {
        msg: msg.into(),
        code: 1,
    }
}

// ------------------------------------------------------------ 인자

#[derive(Debug, Default, PartialEq)]
struct Opts {
    probe: bool,
    help: bool,
    jobs: Option<usize>,
    annex: bool,
    out: Option<PathBuf>,
    inputs: Vec<PathBuf>,
    cache_dir: Option<PathBuf>,
}

/// 옵션 값 자리에서 다음 인자를 가져온다. 값 자리에 옵션이 오면(`--out --annex`) 그 이름을 값으로 쓰지 않는다 (#762).
fn take_value(
    it: &mut std::iter::Peekable<std::vec::IntoIter<OsString>>,
    name: &str,
) -> Result<OsString, Failure> {
    match it.peek() {
        None => Err(usage_err(format!("{} 값이 없습니다", name))),
        Some(next) => {
            let s = next.to_string_lossy();
            if s.starts_with('-') && s.len() > 1 {
                return Err(usage_err(format!(
                    "{} 값 자리에 옵션이 왔습니다: {} (그 이름을 값으로 쓰지 않습니다)",
                    name,
                    s.trim_end()
                )));
            }
            Ok(it.next().expect("peek 가 Some"))
        }
    }
}

fn parse_args(args: Vec<OsString>) -> Result<Opts, Failure> {
    let mut o = Opts::default();
    let mut it = args.into_iter().peekable();
    let mut positional = false;
    while let Some(a) = it.next() {
        if positional {
            o.inputs.push(PathBuf::from(a));
            continue;
        }
        let s = a.to_string_lossy().into_owned();
        match s.as_str() {
            "--" => positional = true,
            "-h" | "--help" => o.help = true,
            "--annex" => o.annex = true,
            "--jobs" => {
                if o.jobs.is_some() {
                    return Err(usage_err("--jobs 중복"));
                }
                let v = take_value(&mut it, "--jobs")?;
                let n: i64 = v
                    .to_string_lossy()
                    .trim()
                    .parse()
                    .map_err(|_| usage_err(format!("--jobs 는 정수여야 합니다: {}", v.to_string_lossy())))?;
                if n < 1 || n > MAX_JOBS as i64 {
                    return Err(usage_err(format!("--jobs 는 1 이상 {} 이하여야 합니다: {}", MAX_JOBS, n)));
                }
                o.jobs = Some(n as usize);
            }
            "--out" => {
                if o.out.is_some() {
                    return Err(usage_err("--out 중복"));
                }
                o.out = Some(PathBuf::from(take_value(&mut it, "--out")?));
            }
            "--cache-dir" => {
                if o.cache_dir.is_some() {
                    return Err(usage_err("--cache-dir 중복"));
                }
                o.cache_dir = Some(PathBuf::from(take_value(&mut it, "--cache-dir")?));
            }
            // `probe` 는 어느 자리에 와도 모드로 읽는다. 다른 인자와 함께 오면 조용히 무시하지 않고 거부한다 (#762).
            "probe" => o.probe = true,
            _ if s.starts_with('-') => {
                return Err(usage_err(format!(
                    "알 수 없는 인자: {} (`-` 만 있는 인자는 지원하지 않습니다: /dev/stdin 을 쓰십시오)",
                    s
                )))
            }
            _ => o.inputs.push(PathBuf::from(a)),
        }
    }
    if o.help {
        return Ok(o);
    }
    if o.probe {
        if o.out.is_some()
            || o.annex
            || o.jobs.is_some()
            || o.cache_dir.is_some()
            || !o.inputs.is_empty()
        {
            return Err(usage_err("probe 는 다른 인자·입력과 함께 쓸 수 없습니다"));
        }
        return Ok(o);
    }
    if o.out.is_none() {
        return Err(usage_err("--out 이 필요합니다"));
    }
    if o.inputs.is_empty() {
        return Err(usage_err("입력 파일이 필요합니다"));
    }
    Ok(o)
}

// ------------------------------------------------------------ 한 줄 읽기

/// JSON 오브젝트의 값 자리. 없는 키(`Missing`)와 null(`Null`)을 가른다: 래퍼 꼴 판정과
/// `err` 검사에 그 차이가 필요하다 (#762).
enum Slot<'a> {
    Missing,
    Null,
    Value(&'a RawValue),
}

impl Default for Slot<'_> {
    fn default() -> Self {
        Slot::Missing
    }
}

impl<'de: 'a, 'a> Deserialize<'de> for Slot<'a> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Option<&'de RawValue>;
            fn expecting(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
                f.write_str("null 또는 값")
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
                Ok(None)
            }
            fn visit_some<D2: Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
                Deserialize::deserialize(d).map(Some)
            }
        }
        Ok(match d.deserialize_option(V)? {
            None => Slot::Null,
            Some(raw) => Slot::Value(raw),
        })
    }
}

#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow, default)]
    law: Slot<'a>,
    #[serde(borrow, default)]
    err: Slot<'a>,
    /// 원본 법령 dict 의 표지. 래퍼 줄의 바깥에는 이 칸이 없다.
    #[serde(borrow, default)]
    articles: Slot<'a>,
}

/// 한 줄에서 법령 JSON 조각을 고른다. `None` 은 "이 줄은 법령이 아니다"(오류 줄, `law: null`).
/// 래퍼 꼴인데 `law` 칸이 아예 없으면 꼴이 섞인 입력이므로 오류다.
fn law_text<'a>(line: &'a str, wrapped: bool) -> Result<Option<&'a str>, String> {
    if !wrapped {
        return Ok(Some(line));
    }
    let env: Envelope<'a> =
        serde_json::from_str(line).map_err(|e| format!("래퍼 줄이 아닙니다: {}", e))?;
    if !matches!(env.articles, Slot::Missing) {
        // 바깥에 `articles` 가 있으면 원본 법령 줄이다. 래퍼로 읽으면 바깥 칸이 버려진다.
        return Err("원본 법령 꼴 줄이 래퍼 파일에 섞였습니다(꼴이 섞인 입력)".to_string());
    }
    match env.err {
        Slot::Missing | Slot::Null => {}
        Slot::Value(raw) => {
            // `err: ""` 는 오류가 아니다. 문자열이 아닌 `err` 는 조용히 넘기지 않는다.
            let msg: String = serde_json::from_str(raw.get())
                .map_err(|e| format!("err 칸이 문자열이 아닙니다: {}", e))?;
            if !msg.trim().is_empty() {
                return Ok(None);
            }
        }
    }
    match env.law {
        Slot::Value(raw) => Ok(Some(raw.get())),
        // `klaw-xml parse --doc` 은 법령이 아닌 문서를 `{"law": null, "err": null}` 로 낸다.
        Slot::Null => Ok(None),
        Slot::Missing => Err("래퍼 줄에 law 칸이 없습니다(꼴이 섞인 입력)".to_string()),
    }
}

/// 파일 꼴: 첫 줄에 `law`/`err` 칸이 있고 바깥 `articles` 칸이 없으면 `klaw-xml parse` 출력이다.
/// `law`·`err` 칸을 함께 가진 원본 법령 줄(`articles` 포함)은 원본 꼴로 읽어 바깥 칸을 버리지 않는다.
/// 파일마다 따로 가린다 (#762).
fn line_is_wrapped(line: &str) -> Result<bool, String> {
    let env: Envelope<'_> = serde_json::from_str(line)
        .map_err(|e| format!("첫 줄이 JSON 오브젝트가 아닙니다: {}", e))?;
    Ok(matches!(env.articles, Slot::Missing)
        && (!matches!(env.err, Slot::Missing) || !matches!(env.law, Slot::Missing)))
}

fn decode<L: DeserializeOwned>(raw: &str) -> Result<L, String> {
    // 정체성 칸 오타(`contex` 등)는 모르는 칸으로 버려져 기본값으로 접히므로 먼저 거부한다 (#21).
    klaw_resolve::check_law_identity_key_typos(raw)?;
    serde_json::from_str(raw).map_err(|e| e.to_string())
}

// ------------------------------------------------------------ 입력

/// 창 하나에 담긴 줄. `file` 은 입력 번호, `no` 는 파일 안에서 실제 줄 번호(빈 줄 포함, 1부터).
struct Rec {
    file: usize,
    no: usize,
    text: String,
}

/// 입력 묶음. 되감을 수 없는 입력은 임시 파일로 옮겨 두고, 그 사본을 두 번 읽는다 (#762).
struct Inputs {
    paths: Vec<PathBuf>,
    spools: Vec<PathBuf>,
}

impl Drop for Inputs {
    fn drop(&mut self) {
        for p in &self.spools {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// 되감을 수 없는 입력 하나를 임시 사본으로 옮긴다. 이름이 겹치면 다른 이름으로 다시 시도하고,
/// 남이 미리 만든 파일은 지우지 않는다(`create_new` + `O_NOFOLLOW`).
fn spool_input(p: &Path) -> Result<PathBuf, Failure> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut src = std::fs::File::open(p).map_err(|e| fail(format!("{}: {}", p.display(), e)))?;
    let mut last = String::new();
    for attempt in 0..100u32 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = std::env::temp_dir().join(format!(
            "klaw-resolve-input.{}.{}.{}.jsonl",
            std::process::id(),
            nanos,
            attempt
        ));
        let mut dst = match OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp)
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last = e.to_string();
                continue;
            }
            Err(e) => return Err(fail(format!("{}: {}", tmp.display(), e))),
        };
        return match std::io::copy(&mut src, &mut dst).and_then(|_| dst.flush()) {
            Ok(_) => Ok(tmp),
            Err(e) => {
                // 우리가 만든 사본만 지운다.
                drop(dst);
                let _ = std::fs::remove_file(&tmp);
                Err(fail(format!("{}: {}", p.display(), e)))
            }
        };
    }
    Err(fail(format!(
        "{}: 임시 사본을 만들지 못했습니다 ({})",
        p.display(),
        last
    )))
}

fn prepare_inputs(raw: &[PathBuf]) -> Result<Inputs, Failure> {
    // 처음부터 정리 구조(`Inputs` 의 Drop)에 담는다: 중간 입력에서 실패해도 앞서 만든 사본이 남지 않는다.
    let mut inputs = Inputs {
        paths: Vec::new(),
        spools: Vec::new(),
    };
    for p in raw {
        let md = std::fs::metadata(p).map_err(|e| fail(format!("{}: {}", p.display(), e)))?;
        if md.is_dir() {
            return Err(fail(format!(
                "{}: 디렉터리입니다(입력은 파일이어야 합니다)",
                p.display()
            )));
        }
        if md.is_file() {
            inputs.paths.push(p.clone());
            continue;
        }
        // FIFO·장치 파일·`/dev/stdin`: 두 번 읽을 수 없으므로 한 번만 읽어 사본을 만든다.
        let tmp = spool_input(p)?;
        inputs.paths.push(tmp.clone());
        inputs.spools.push(tmp);
    }
    Ok(inputs)
}

/// 파일 하나의 두 패스 대조값: 읽은 줄 수와 그 줄들의 내용 해시.
/// 같은 줄 수로 내용만 바뀌어도 해시가 달라져 엇갈린 문맥·해석을 막는다.
#[derive(Debug, PartialEq)]
struct FileStat {
    lines: usize,
    hash: u64,
}

/// 입력 줄을 창 단위로 읽어 f 에 넘긴다. 빈 줄은 건너뛰고, 파일마다 줄 수·내용 해시를 돌려준다.
/// 각 파일의 첫 줄에 붙은 UTF-8 BOM 은 떼어 낸다 (입력 생산자가 붙였을 때 JSON 해석이 깨지지 않게).
fn for_windows(
    inputs: &[PathBuf],
    mut f: impl FnMut(&[Rec]) -> Result<(), Failure>,
) -> Result<Vec<FileStat>, Failure> {
    use std::hash::Hasher;
    let mut win: Vec<Rec> = Vec::with_capacity(WINDOW);
    let mut stats: Vec<FileStat> = Vec::with_capacity(inputs.len());
    for (fi, p) in inputs.iter().enumerate() {
        let fh = std::fs::File::open(p).map_err(|e| fail(format!("{}: {}", p.display(), e)))?;
        let mut no = 0usize;
        let mut lines = 0usize;
        // 고정 키 해시라 두 패스에서 같은 내용이면 같은 값이 나온다.
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        for line in BufReader::with_capacity(1 << 20, fh).lines() {
            let mut line = line.map_err(|e| fail(format!("{}:{}: {}", p.display(), no + 1, e)))?;
            no += 1;
            if no == 1 {
                if let Some(rest) = line.strip_prefix('\u{feff}') {
                    line = rest.to_string();
                }
            }
            if line.trim().is_empty() {
                continue;
            }
            lines += 1;
            hasher.write(line.as_bytes());
            hasher.write_u8(0xff);
            win.push(Rec {
                file: fi,
                no,
                text: line,
            });
            if win.len() == WINDOW {
                f(&win)?;
                win.clear();
            }
        }
        stats.push(FileStat {
            lines,
            hash: hasher.finish(),
        });
    }
    if !win.is_empty() {
        f(&win)?;
    }
    Ok(stats)
}

/// 파일마다 꼴을 첫 줄로 가린다. 줄이 없는 파일은 `None`.
fn file_shapes(paths: &[PathBuf]) -> Result<Vec<Option<bool>>, Failure> {
    let mut shapes = Vec::with_capacity(paths.len());
    for p in paths {
        let fh = std::fs::File::open(p).map_err(|e| fail(format!("{}: {}", p.display(), e)))?;
        let mut shape = None;
        for (k, line) in BufReader::new(fh).lines().enumerate() {
            let mut line = line.map_err(|e| fail(format!("{}:{}: {}", p.display(), k + 1, e)))?;
            if k == 0 {
                if let Some(rest) = line.strip_prefix('\u{feff}') {
                    line = rest.to_string();
                }
            }
            if line.trim().is_empty() {
                continue;
            }
            shape = Some(
                line_is_wrapped(&line)
                    .map_err(|e| fail(format!("{}:{}: {}", p.display(), k + 1, e)))?,
            );
            break;
        }
        shapes.push(shape);
    }
    Ok(shapes)
}

// ------------------------------------------------------------ 산출물 쓰기

/// 출력 하나. 임시 파일에 쓰고, 모두 성공한 뒤에야 제자리로 옮긴다 (#762).
/// `remove_only` 는 `--annex` 없이 재실행할 때 남는 옛 `annex.jsonl` 처럼 지워야 할 자리를 뜻한다 (#861):
/// 다른 산출물과 같은 백업·되돌리기 절차로 옮겼다가 지우므로, 도중에 실패하면 옛 파일이 되살아난다.
struct OutFile {
    target: PathBuf,
    tmp: PathBuf,
    /// 확정 중 옛 산출물을 잠시 옮겨 둔 자리. 롤백에 쓴다.
    backup: Option<PathBuf>,
    w: Option<BufWriter<std::fs::File>>,
    committed: bool,
    remove_only: bool,
}

impl OutFile {
    fn stale(target: PathBuf) -> OutFile {
        OutFile {
            target,
            tmp: PathBuf::new(),
            backup: None,
            w: None,
            committed: false,
            remove_only: true,
        }
    }

    fn create(dir: &Path, name: &str) -> Result<OutFile, Failure> {
        use std::os::unix::fs::OpenOptionsExt;
        let target = dir.join(name);
        let mut last = String::new();
        for attempt in 0..100u32 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let tmp = dir.join(format!(
                ".{}.tmp-{}-{}-{}",
                name,
                std::process::id(),
                nanos,
                attempt
            ));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&tmp)
            {
                Ok(f) => {
                    return Ok(OutFile {
                        target,
                        tmp,
                        backup: None,
                        w: Some(BufWriter::with_capacity(1 << 20, f)),
                        committed: false,
                        remove_only: false,
                    })
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    last = e.to_string();
                    continue;
                }
                Err(e) => return Err(fail(format!("{}: {}", tmp.display(), e))),
            }
        }
        Err(fail(format!(
            "{}: 임시 파일을 만들지 못했습니다 ({})",
            target.display(),
            last
        )))
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), Failure> {
        self.w
            .as_mut()
            .expect("커밋 전")
            .write_all(bytes)
            .map_err(|e| fail(format!("{}: {}", self.target.display(), e)))
    }

    /// 버퍼를 비우고 파일에 올린다. 제자리로 옮기는 일은 `commit` 이 한다.
    /// `sync_all` 은 하지 않는다: 보장하려는 것은 "깨진 산출물을 남기지 않는다"이고,
    /// 그것은 rename 의 원자성으로 족하다. 수십 MB 산출물을 shard 마다 fsync 하면 빌드가 몇 배 느려진다.
    fn finish(&mut self) -> Result<(), Failure> {
        if self.remove_only {
            return Ok(());
        }
        let mut w = self.w.take().expect("한 번만 마감");
        w.flush()
            .map_err(|e| fail(format!("{}: {}", self.target.display(), e)))
    }

    /// 옛 산출물을 비어 있는 백업 이름으로 옮길 자리를 고른다.
    fn backup_path(&self) -> Result<PathBuf, Failure> {
        let dir = self.target.parent().unwrap_or(Path::new("."));
        let name = self
            .target
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        for attempt in 0..100u32 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let p = dir.join(format!(
                ".{}.bak-{}-{}-{}",
                name,
                std::process::id(),
                nanos,
                attempt
            ));
            if std::fs::symlink_metadata(&p).is_err() {
                return Ok(p);
            }
        }
        Err(fail(format!(
            "{}: 백업 자리를 만들지 못했습니다",
            self.target.display()
        )))
    }
}

/// 산출물 전부를 한 번에 확정한다. 옛 산출물을 먼저 백업으로 옮기고, 새 파일을 제자리로 옮기며,
/// 중간에 실패하면 이미 놓인 새 파일을 지우고 백업을 되돌려 부분 반영을 남기지 않는다.
/// 강제 종료·전원 중단처럼 롤백 자체가 돌지 못하는 경우까지 막지는 못한다(그때는 `.bak-` 파일이 남는다).
fn commit_all(files: &mut [OutFile]) -> Result<(), Failure> {
    // 옮기기 전에 전부 본다: 디렉터리 자리는 백업으로 옮겨 버리면 안 된다.
    for f in files.iter() {
        if std::fs::metadata(&f.target)
            .map(|m| m.is_dir())
            .unwrap_or(false)
        {
            return Err(fail(format!(
                "{}: 출력 자리가 디렉터리입니다",
                f.target.display()
            )));
        }
    }
    let rollback = |files: &mut [OutFile], placed: usize| -> Vec<String> {
        let mut notes = Vec::new();
        for f in files.iter_mut().take(placed) {
            if f.remove_only {
                continue;
            }
            if let Err(e) = std::fs::remove_file(&f.target) {
                notes.push(format!(
                    "{}: 새 산출물 제거 실패: {}",
                    f.target.display(),
                    e
                ));
            }
        }
        for f in files.iter_mut() {
            if let Some(bak) = f.backup.take() {
                if let Err(e) = std::fs::rename(&bak, &f.target) {
                    notes.push(format!(
                        "{}: 이전 산출물 복원 실패: {}",
                        f.target.display(),
                        e
                    ));
                    f.backup = Some(bak);
                }
            }
        }
        notes
    };
    // 1) 옛 산출물을 백업으로 옮긴다.
    for i in 0..files.len() {
        if std::fs::symlink_metadata(&files[i].target).is_ok() {
            let bak = match files[i].backup_path() {
                Ok(b) => b,
                Err(e) => {
                    let notes = rollback(files, 0);
                    return Err(fail(format!("{}{}", e.msg, rollback_note(&notes))));
                }
            };
            if let Err(e) = std::fs::rename(&files[i].target, &bak) {
                let msg = format!("{}: {}", files[i].target.display(), e);
                let notes = rollback(files, 0);
                return Err(fail(format!("{}{}", msg, rollback_note(&notes))));
            }
            files[i].backup = Some(bak);
        }
    }
    // 2) 새 산출물을 제자리로 옮긴다. 지우기 전용 자리(`--annex` 없는 옛 annex.jsonl)는 옮기지 않는다.
    for i in 0..files.len() {
        if files[i].remove_only {
            continue;
        }
        if let Err(e) = std::fs::rename(&files[i].tmp, &files[i].target) {
            let msg = format!("{}: {}", files[i].target.display(), e);
            let notes = rollback(files, i);
            return Err(fail(format!("{}{}", msg, rollback_note(&notes))));
        }
    }
    for f in files.iter_mut() {
        f.committed = true;
    }
    // 3) 백업을 지운다. 지우지 못하면 산출물은 이미 새것이므로 그 사실을 붙여 알린다.
    let mut notes = Vec::new();
    for f in files.iter_mut() {
        if let Some(bak) = f.backup.take() {
            if let Err(e) = std::fs::remove_file(&bak) {
                notes.push(format!("{}: 백업 삭제 실패: {}", bak.display(), e));
            }
        }
    }
    if notes.is_empty() {
        Ok(())
    } else {
        Err(fail(format!("산출물은 교체됐으나 {}", notes.join("; "))))
    }
}

fn rollback_note(notes: &[String]) -> String {
    if notes.is_empty() {
        " (이전 산출물로 되돌렸습니다)".to_string()
    } else {
        format!(" (되돌리기 실패: {})", notes.join("; "))
    }
}

fn gc_resolve_cache_versions(cache_root: &Path, current_name: &str, keep: usize) {
    let Ok(rd) = fs::read_dir(cache_root) else {
        return;
    };
    let mut entries: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        if !name.starts_with("resolve_v_") {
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

impl Drop for OutFile {
    fn drop(&mut self) {
        if !self.committed && !self.remove_only {
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    if let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) {
        if ma.dev() == mb.dev() && ma.ino() == mb.ino() {
            return true;
        }
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// 산출물 자리를 쓰기 전에 본다: 디렉터리 자리(심볼릭 링크가 가리키는 디렉터리 포함)와,
/// 입력과 같은 파일(입력을 절삭하게 되는 자리)을 거부한다 (#762).
fn check_targets(out: &Path, names: &[&str], inputs: &[PathBuf]) -> Result<(), Failure> {
    for name in names {
        let target = out.join(name);
        let exists = std::fs::symlink_metadata(&target).is_ok();
        if !exists {
            continue;
        }
        // 링크를 따라간 결과가 디렉터리면 rename 이 실패해 앞서 옮긴 산출물만 남는다.
        if std::fs::metadata(&target)
            .map(|m| m.is_dir())
            .unwrap_or(false)
        {
            return Err(fail(format!(
                "{}: 출력 자리가 디렉터리입니다",
                target.display()
            )));
        }
        for input in inputs {
            if same_file(&target, input) {
                return Err(fail(format!(
                    "{}: 출력 자리가 입력 {} 과 같은 파일입니다(입력을 절삭하지 않도록 멈춥니다)",
                    target.display(),
                    input.display()
                )));
            }
        }
    }
    Ok(())
}

// ------------------------------------------------------------ 풀기

struct Stats {
    nlaw: usize,
    nact: usize,
    nr: usize,
    nd: usize,
    nj: usize,
    na: usize,
    annex: bool,
    t_ctx: f64,
    t_all: f64,
    /// 캐시가 켜졌을 때만 `Some(적중 법령 수)`.
    cache_hits: Option<usize>,
    cache_misses: usize,
    head_cache_hits: usize,
    head_cache_misses: usize,
}

fn register_head(
    h: Option<&LawHead>,
    line_idx: usize,
    keep: &mut Vec<bool>,
    active: &mut Vec<bool>,
    seen_ids: &mut HashMap<(String, String), (usize, bool)>,
    ctx: &mut Ctx,
) {
    let (ok, is_active) = match h {
        Some(l) if !l.id.is_empty() => {
            let key = (l.id.clone(), l.kind.trim().to_string());
            if let Some(&(prev_idx, prev_ctx)) = seen_ids.get(&key) {
                if prev_ctx && !l.context {
                    keep[prev_idx] = false;
                    active[prev_idx] = false;
                    seen_ids.insert(key, (line_idx, false));
                    (true, true)
                } else {
                    (false, false)
                }
            } else {
                seen_ids.insert(key, (line_idx, l.context));
                (true, !l.context)
            }
        }
        _ => (false, false),
    };
    keep.push(ok);
    active.push(is_active);
    if ok {
        ctx.add(h.expect("ok 면 머리가 있다"));
    }
}

/// 2차 패스에서 `active[idx]` 를 안전하게 조회한다. 두 패스 사이에 입력이 늘어나도
/// 범위 밖 인덱스 패닉 대신 명시 오류로 멈춘다 (#762).
fn active_at(active: &[bool], idx: usize, path: &Path) -> Result<bool, Failure> {
    active.get(idx).copied().ok_or_else(|| {
        fail(format!(
            "{}: 읽는 사이에 입력이 늘어났습니다(줄 수 불일치). 입력을 다시 만들고 한 번에 넘기십시오",
            path.display()
        ))
    })
}

/// 2-패스 인용 해석 실행기. `cache_dir` 지정 시 법령별 비국소 증인(`ResolveWitness`)을 검증해
/// 유효한 법령은 즉시 복원하고 무효화된 법령만 재해석한다 (`#388` Part 3: 0-FN, 바이트 0-Diff).
/// 반환값: `(캐시 적중 법령 수, 새로 해석한 법령 수)`. `jobs` 0 은 기본 병렬도다.
pub fn run_resolve(
    inputs: &[String],
    out: &Path,
    jobs: usize,
    annex: bool,
    cache_dir: Option<&Path>,
) -> (usize, usize) {
    let opts = Opts {
        probe: false,
        help: false,
        jobs: if jobs == 0 { None } else { Some(jobs) },
        annex,
        out: Some(out.to_path_buf()),
        inputs: inputs.iter().map(PathBuf::from).collect(),
        cache_dir: cache_dir.map(|p| p.to_path_buf()),
    };
    match resolve_all(opts) {
        Ok(st) => (st.cache_hits.unwrap_or(0), st.cache_misses),
        Err(f) => panic!("{}", f.msg),
    }
}

fn resolve_all(opts: Opts) -> Result<Stats, Failure> {
    let t_start = std::time::Instant::now();
    let out = opts.out.clone().expect("parse_args 가 확인");
    let names: Vec<&str> = if opts.annex {
        vec!["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"]
    } else {
        vec!["refs.jsonl", "deleg.jsonl", "junyong.jsonl"]
    };
    check_targets(&out, &names, &opts.inputs)?;
    // #861: `--annex` 없이 다시 돌면 옛 `annex.jsonl` 이 새 인용 결과 옆에 조용히 남아,
    // 읽는 쪽이 다른 세대의 결과를 섞어 볼 수 있다. 남아 있으면 다른 산출물과 같이 옮겼다가 지운다.
    let mut stale_annex: Option<PathBuf> = None;
    if !opts.annex {
        let p = out.join("annex.jsonl");
        if std::fs::symlink_metadata(&p).is_ok() {
            if std::fs::metadata(&p).map(|m| m.is_dir()).unwrap_or(false) {
                return Err(fail(format!("{}: 출력 자리가 디렉터리입니다", p.display())));
            }
            for input in &opts.inputs {
                if same_file(&p, input) {
                    return Err(fail(format!(
                        "{}: --annex 없이 실행할 때 치울 옛 산출물 자리가 입력 {} 과 같은 파일입니다(입력을 지우지 않도록 멈춥니다)",
                        p.display(),
                        input.display()
                    )));
                }
            }
            stale_annex = Some(p);
        }
    }
    let inputs = prepare_inputs(&opts.inputs)?;
    std::fs::create_dir_all(&out).map_err(|e| fail(format!("{}: {}", out.display(), e)))?;
    let shapes = file_shapes(&inputs.paths)?;
    let jobs = opts.jobs.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1)
    });
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs)
        .build()
        .map_err(|e| fail(format!("스레드 풀을 만들지 못했습니다: {}", e)))?;

    // 내용주소 캐시 버킷. 빈 경로 값은 캐시 끔으로 본다(환경 변수 기본값을 끄는 길).
    let bucket_dir = opts
        .cache_dir
        .as_deref()
        .filter(|p| !p.to_string_lossy().trim().is_empty())
        .and_then(|root| {
            let vname = resolve_cache_version_dir();
            let bdir = root.join(&vname);
            fs::create_dir_all(&bdir).ok()?;
            gc_resolve_cache_versions(root, &vname, 2);
            Some(bdir)
        });

    // 1차: 문맥. keep[k] = k번째 줄을 쓰는가, active[k] = 풀 대상인가(문맥 전용이 아님)
    let mut ctx = Ctx::default();
    let mut keep: Vec<bool> = Vec::new();
    let mut active: Vec<bool> = Vec::new();
    // (id, kind) -> (선행 줄 인덱스, 문맥 전용 여부). 문맥 사본이 먼저 와도 뒤의 비문맥 본본으로 승격한다 (#634).
    let mut seen_ids: HashMap<(String, String), (usize, bool)> = HashMap::new();
    let mut base = 0usize;
    let mut n_head_hits = 0usize;
    let mut n_head_misses = 0usize;
    let bdir_pass1 = bucket_dir.as_deref();
    // 풀 스키마 검증까지 1차에서 끝내므로, 스키마 오류는 산출물을 만들기 전에 난다 (#762).
    // 캐시가 켜져 있으면 이미 풀 스키마 검증을 통과한 줄은 경량 `LawHead` 인덱스 캐시에서 즉시 복원한다 (#39).
    let counts = for_windows(&inputs.paths, |w| {
        let heads: Vec<Result<(Option<LawHead>, bool), String>> = pool.install(|| {
            w.par_iter()
                .map(|r| {
                    let wrapped = shapes[r.file].unwrap_or(false);
                    if let Some(bdir) = bdir_pass1 {
                        if let Some(cached_head) = load_resolve_head_cache(bdir, wrapped, &r.text) {
                            return Ok((Some(cached_head), true));
                        }
                    }
                    let Some(raw) = law_text(&r.text, wrapped)? else {
                        return Ok((None, false));
                    };
                    let head: LawHead = decode(raw)?;
                    if !head.context {
                        // 2차 패스가 읽을 줄은 여기서 같은 스키마로 검사한다.
                        decode::<Law>(raw)?;
                    }
                    if let Some(bdir) = bdir_pass1 {
                        let _ = store_resolve_head_cache_atomic(bdir, wrapped, &r.text, &head);
                    }
                    Ok((Some(head), false))
                })
                .collect()
        });
        for (k, h) in heads.into_iter().enumerate() {
            let r = &w[k];
            let (h, head_hit) = h.map_err(|e| {
                fail(format!(
                    "{}:{}: {}",
                    inputs.paths[r.file].display(),
                    r.no,
                    e
                ))
            })?;
            if h.is_some() {
                if head_hit {
                    n_head_hits += 1;
                } else {
                    n_head_misses += 1;
                }
            }
            register_head(
                h.as_ref(),
                base + k,
                &mut keep,
                &mut active,
                &mut seen_ids,
                &mut ctx,
            );
        }
        base += w.len();
        Ok(())
    })?;
    drop(seen_ids);
    ctx.finish();

    let t_ctx = t_start.elapsed().as_secs_f64();

    // 2차: 법령마다 풀기. 산출물은 임시 파일에 쓴다(이름 순서는 `names`: refs, deleg, junyong, annex).
    let mut files: Vec<OutFile> = Vec::new();
    for name in &names {
        files.push(OutFile::create(&out, name)?);
    }
    if let Some(p) = stale_annex {
        files.push(OutFile::stale(p));
    }
    let (mut nr, mut nd, mut nj, mut na) = (0usize, 0usize, 0usize, 0usize);
    let (mut n_hits, mut n_misses) = (0usize, 0usize);
    let mut base = 0usize;
    let ctx = &ctx;
    let bdir_ref = bucket_dir.as_deref();
    let counts2 = for_windows(&inputs.paths, |w| {
        let res: Vec<Result<Option<(String, String, String, String, [usize; 4], bool)>, Failure>> =
            pool.install(|| {
                w.par_iter()
                    .enumerate()
                    .map(|(k, r)| {
                        if !active_at(&active, base + k, &inputs.paths[r.file])? {
                            return Ok(None);
                        }
                        let wrapped = shapes[r.file].unwrap_or(false);
                        let at = |e: String| {
                            fail(format!(
                                "{}:{}: {}",
                                inputs.paths[r.file].display(),
                                r.no,
                                e
                            ))
                        };
                        // 캐시 키는 파일별 꼴(wrapped)·별표 여부·원문 줄이다. 증인이 현재 문맥에서
                        // 유효할 때만 복원한다. 범위 증인은 `Ctx::range_labels` 를 거치므로
                        // ambiguous id 의 공통 조 규칙(#762)이 바뀌면 옛 항목은 스스로 무효화된다.
                        let cpath = bdir_ref.map(|bdir| {
                            resolve_cache_entry_path(bdir, wrapped, opts.annex, &r.text)
                        });
                        if let Some(cpath) = &cpath {
                            // 봉투(`KLWRL01\0`) 검증·손상 격리 퇴거는 `load_resolve_cache_entry` 가
                            // 잠금+신원 대조로 수행한다 (`#62` nb-3, `#66` PR-1b). 증인이 현재
                            // 문맥에서 유효할 때만 복원한다.
                            if let Some(entry) = load_resolve_cache_entry(cpath) {
                                if entry.is_valid_in(ctx) {
                                    return Ok(Some((
                                        entry.r,
                                        entry.d,
                                        entry.j,
                                        entry.a,
                                        entry.counts,
                                        true,
                                    )));
                                }
                            }
                        }
                        let raw = law_text(&r.text, wrapped)
                            .map_err(at)?
                            .ok_or_else(|| at("법령 줄이 아닙니다".into()))?;
                        let l: Law = decode(raw).map_err(at)?;
                        let (o, witness) = if cpath.is_some() {
                            let (o, w) = resolve_one_tracked(&l, ctx);
                            (o, Some(w))
                        } else {
                            (resolve_one(&l, ctx), None)
                        };
                        let (mut rr, mut dd, mut jj, mut aa) =
                            (String::new(), String::new(), String::new(), String::new());
                        for x in &o.refs {
                            write_ref(&mut rr, &l.id, &l.name, x);
                        }
                        for x in &o.deleg {
                            write_deleg(&mut dd, &l.id, &l.name, x);
                        }
                        for &x in &o.junyong {
                            write_ref(&mut jj, &l.id, &l.name, &o.refs[x]);
                        }
                        let mut nan = 0;
                        if opts.annex {
                            // 문맥 전용(`None`)은 여기 오지 않는다(풀 대상이 아님). "별표 없음"은 빈 목록이다.
                            let an = annex_scan(&l).map_err(at)?.unwrap_or_default();
                            nan = an.len();
                            for x in &an {
                                write_annex(&mut aa, &l.id, &l.name, x);
                            }
                        }
                        let counts = [o.refs.len(), o.deleg.len(), o.junyong.len(), nan];
                        if let (Some(cpath), Some(witness)) = (&cpath, witness) {
                            let cited_targets_head_hash = witness.cited_targets_head_hash(ctx);
                            let _ = write_resolve_cache_atomic(
                                cpath,
                                &CachedResolveLaw {
                                    witness,
                                    cited_targets_head_hash,
                                    r: rr.clone(),
                                    d: dd.clone(),
                                    j: jj.clone(),
                                    a: aa.clone(),
                                    counts,
                                },
                            );
                        }
                        Ok(Some((rr, dd, jj, aa, counts, false)))
                    })
                    .collect()
            });
        for one in res {
            let Some((rr, dd, jj, aa, n, hit)) = one? else {
                continue;
            };
            if hit {
                n_hits += 1;
            } else {
                n_misses += 1;
            }
            files[0].write(rr.as_bytes())?;
            files[1].write(dd.as_bytes())?;
            files[2].write(jj.as_bytes())?;
            if opts.annex {
                files[3].write(aa.as_bytes())?;
            }
            nr += n[0];
            nd += n[1];
            nj += n[2];
            na += n[3];
        }
        base += w.len();
        Ok(())
    })?;

    // 읽는 사이에 입력이 바뀌면 keep/active 인덱스가 어긋난다: 줄 수뿐 아니라 내용 해시까지 본다 (#762).
    for (fi, (a, b)) in counts.iter().zip(counts2.iter()).enumerate() {
        if a != b {
            return Err(fail(format!(
                "{}: 읽는 사이에 입력이 바뀌었습니다({}줄 → {}줄, 내용 해시 {}). 입력을 다시 만들고 한 번에 넘기십시오",
                inputs.paths[fi].display(),
                a.lines,
                b.lines,
                if a.hash == b.hash { "같음" } else { "다름" }
            )));
        }
    }

    for f in files.iter_mut() {
        f.finish()?;
    }
    commit_all(&mut files)?;

    let nlaw = keep.iter().filter(|&&x| x).count();
    let nact = active.iter().filter(|&&x| x).count();
    if !ctx.ambiguous_ids.is_empty() {
        eprintln!(
            "klaw-resolve: 경고: 같은 id 가 서로 다른 법종으로 온 법령 {}건 (범위 중간 조는 공통 조만 냅니다)",
            ctx.ambiguous_ids.len()
        );
    }
    Ok(Stats {
        nlaw,
        nact,
        nr,
        nd,
        nj,
        na,
        annex: opts.annex,
        t_ctx,
        t_all: t_start.elapsed().as_secs_f64(),
        cache_hits: bucket_dir.is_some().then_some(n_hits),
        cache_misses: n_misses,
        head_cache_hits: n_head_hits,
        head_cache_misses: n_head_misses,
    })
}

// ------------------------------------------------------------ probe

/// `klaw-resolve probe`: 한 줄에 JSON 문자열 하나를 받아 손으로 옮긴 정규식(CITE, REL_PI, ANNEX_A/B, mask_quotes)의
/// 맞춤을 낸다(위치는 글자 단위). compare.py --fuzz 가 파이썬 re 와 견준다.
fn probe() -> Result<(), Failure> {
    use serde_json::{json, Value};
    let stdin = std::io::stdin();
    let mut out = BufWriter::new(std::io::stdout().lock());
    for (k, line) in stdin.lock().lines().enumerate() {
        let line = line.map_err(|e| fail(format!("{}번째 줄: {}", k + 1, e)))?;
        if line.trim().is_empty() {
            // #861: 빈 줄을 조용히 건너뛰면 입력·출력 줄 대응이 어긋난다. JSON 문자열이 아닌 줄로 알린다.
            return Err(fail(format!(
                "{}번째 줄: 빈 줄입니다(JSON 문자열이어야 합니다)",
                k + 1
            )));
        }
        let s: String = serde_json::from_str(&line)
            .map_err(|e| fail(format!("{}번째 줄: JSON 문자열이 아닙니다: {}", k + 1, e)))?;
        let ci = |b: usize| s[..b].chars().count();
        let opt = |v: Option<&str>| -> Value { v.map_or(Value::Null, Value::from) };
        let cite: Vec<Value> = klaw_resolve::cite_iter(&s)
            .iter()
            .map(|c| {
                json!([
                    ci(c.start),
                    ci(c.end),
                    opt(c.law),
                    opt(c.rel),
                    c.a,
                    opt(c.ab),
                    opt(c.p),
                    opt(c.i),
                    opt(c.ib),
                    opt(c.m)
                ])
            })
            .collect();
        let ch: Vec<char> = s.chars().collect();
        let sp = |x: Option<klaw_resolve::relpi::Span>| -> Value {
            x.map_or(Value::Null, |x| {
                Value::from(ch[x.0..x.1].iter().collect::<String>())
            })
        };
        let pc = |x: Option<usize>| -> Value {
            x.map_or(Value::Null, |k| Value::from(ch[k].to_string()))
        };
        let relpi: Vec<Value> = klaw_resolve::relpi::find_iter(&ch)
            .iter()
            .map(|m| {
                json!([
                    m.start,
                    m.end,
                    sp(m.same),
                    sp(m.p),
                    sp(m.i),
                    sp(m.ib),
                    pc(m.m1),
                    sp(m.i2),
                    sp(m.ib2),
                    pc(m.m2)
                ])
            })
            .collect();
        let annex = |kind: u8| -> Result<Vec<Value>, Failure> {
            let rx = klaw_resolve::annex_rx(kind).map_err(fail)?;
            Ok(klaw_resolve::annex_iter(rx, &s)
                .iter()
                .map(|c| {
                    let m = c.get(0).expect("0번째 맞춤");
                    json!([
                        ci(m.start()),
                        ci(m.end()),
                        c.get(1).map(|x| x.as_str()),
                        c.get(2).map(|x| x.as_str())
                    ])
                })
                .collect())
        };
        let v = json!({"cite": cite, "relpi": relpi, "annex_a": annex(1)?, "annex_b": annex(2)?, "mask": klaw_resolve::mask_quotes(&s)});
        writeln!(out, "{}", v).map_err(|e| fail(format!("표준 출력: {}", e)))?;
    }
    out.flush().map_err(|e| fail(format!("표준 출력: {}", e)))
}

// ------------------------------------------------------------ 시작

fn run(args: Vec<OsString>) -> Result<(), Failure> {
    let mut opts = parse_args(args)?;
    if opts.cache_dir.is_none() {
        opts.cache_dir = std::env::var("KLAW_RESOLVE_CACHE_DIR")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from);
    }
    if opts.help {
        println!("{}", USAGE);
        println!();
        println!("입력은 한 줄에 법령 하나인 JSONL 입니다. 꼴(법령 dict / klaw-xml parse 출력)은 파일마다 첫 줄로 가립니다.");
        println!("산출물은 임시 파일에 쓴 뒤 한꺼번에 제자리로 옮깁니다. 입력과 겹치는 출력 자리는 거부합니다.");
        return Ok(());
    }
    if opts.probe {
        return probe();
    }
    let stats = resolve_all(opts)?;
    eprintln!(
        "[klaw-resolve] 법령 {} (풀 대상 {}{}), 인용 {}, 위임 문구 {}, 준용 {}{} (문맥 {:.2} s, 풀기 {:.2} s)",
        stats.nlaw,
        stats.nact,
        match stats.cache_hits {
            Some(h) => format!(
                ", 머리 캐시 {}/{}, 결과 캐시 {}/{}",
                stats.head_cache_hits,
                stats.head_cache_hits + stats.head_cache_misses,
                h,
                stats.nact
            ),
            None => String::new(),
        },
        stats.nr,
        stats.nd,
        stats.nj,
        if stats.annex { format!(", 별표 인용 {}", stats.na) } else { String::new() },
        stats.t_ctx,
        stats.t_all - stats.t_ctx
    );
    Ok(())
}

fn cache_sig_json() -> String {
    format!(
        "{{\"bin\":\"klaw-resolve\",\"schema\":1,\"code_sem_hash\":\"{}\",\"sub_hashes\":{{}},\"data_hashes\":{{}}}}",
        env!("KLAW_RESOLVE_CODE_SEM_HASH"),
    )
}

fn main() {
    {
        let mut raw = std::env::args_os().skip(1);
        if raw.next().as_deref() == Some(std::ffi::OsStr::new("--cache-sig")) {
            if raw.next().is_some() {
                eprintln!("klaw-resolve: --cache-sig 는 추가 인자를 받지 않습니다");
                std::process::exit(2);
            }
            println!("{}", cache_sig_json());
            return;
        }
    }
    match run(std::env::args_os().skip(1).collect()) {
        Ok(()) => {}
        Err(f) => {
            if f.code == 2 {
                eprintln!("klaw-resolve: {}", f.msg);
                eprintln!("{}", USAGE);
            } else {
                eprintln!("klaw-resolve: {}", f.msg);
            }
            std::process::exit(f.code);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn incremental_resolve_cache_preserves_zero_diff_and_re_resolves_only_impacted_laws() {
        let root = std::env::temp_dir().join(format!("klaw_resolve_incr_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let cache_dir = root.join("cache");
        let laws_v1 = root.join("laws_v1.jsonl");
        let laws_v2 = root.join("laws_v2.jsonl");

        let l_a = r#"{"id":"000100","name":"기본법","org":"","annex_known":true,"articles":[{"code":1000,"text":"제1조 목적이다.","deleted":false,"paras":[]},{"code":3000,"text":"제3조 별표 1과 같다.","deleted":false,"paras":[]}]}"#;
        let l_b = r#"{"id":"000200","name":"기본법 시행령","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 「기본법」 제1조부터 제3조까지 및 「신설예정법」 제2조를 준용한다.","deleted":false,"paras":[]}]}"#;
        let l_c = r#"{"id":"000300","name":"독립절차법","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 대통령령으로 정한다.","deleted":false,"paras":[]}]}"#;

        fs::write(&laws_v1, format!("{l_a}\n{l_b}\n{l_c}\n")).unwrap();

        let out_clean1 = root.join("out_clean1");
        let out_cache1 = root.join("out_cache1");
        let out_cache1_hit = root.join("out_cache1_hit");
        let inputs1 = vec![laws_v1.to_string_lossy().into_owned()];

        run_resolve(&inputs1, &out_clean1, 2, true, None);
        let (h1, m1) = run_resolve(&inputs1, &out_cache1, 2, true, Some(&cache_dir));
        assert_eq!((h1, m1), (0, 3));

        // 무변경 재실행: 3개 법령 전원 캐시 적중
        let (h2, m2) = run_resolve(&inputs1, &out_cache1_hit, 2, true, Some(&cache_dir));
        assert_eq!((h2, m2), (3, 0));
        for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
            assert_eq!(
                fs::read(out_clean1.join(f)).unwrap(),
                fs::read(out_cache1_hit.join(f)).unwrap(),
                "mismatch on unchanged cached run: {f}"
            );
        }

        // 변이: 신설예정법 추가(external -> ok) + 기본법 제2조(2000) 신설(범위 확장 영향)
        // -> 기본법(원문 변경)과 기본법 시행령(증인 무효화)은 재해석, 독립절차법(증인 유효)은 캐시 적중!
        let l_a_v2 = r#"{"id":"000100","name":"기본법","org":"","annex_known":true,"articles":[{"code":1000,"text":"제1조 목적이다.","deleted":false,"paras":[]},{"code":2000,"text":"제2조 정의다.","deleted":false,"paras":[]},{"code":3000,"text":"제3조 별표 1과 같다.","deleted":false,"paras":[]}]}"#;
        let l_d_new = r#"{"id":"000400","name":"신설예정법","org":"","annex_known":false,"articles":[{"code":2000,"text":"제2조 의무다.","deleted":false,"paras":[]}]}"#;
        fs::write(&laws_v2, format!("{l_a_v2}\n{l_b}\n{l_c}\n{l_d_new}\n")).unwrap();

        let out_clean2 = root.join("out_clean2");
        let out_cache2 = root.join("out_cache2");
        let inputs2 = vec![laws_v2.to_string_lossy().into_owned()];

        run_resolve(&inputs2, &out_clean2, 2, true, None);
        let (hm, mm) = run_resolve(&inputs2, &out_cache2, 2, true, Some(&cache_dir));
        assert_eq!(hm, 1, "독립절차법 1개는 캐시 적중해야 함");
        assert_eq!(
            mm, 3,
            "기본법·기본법 시행령·신설예정법 3개는 재해석되어야 함"
        );

        for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
            assert_eq!(
                fs::read(out_clean2.join(f)).unwrap(),
                fs::read(out_cache2.join(f)).unwrap(),
                "0-Diff violated after non-local mutation on {f}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn context_first_does_not_drop_subsequent_non_context_law() {
        let ctx_line = r#"{"id":"001000","kind":"법률","name":"시험법","org":"","context":true,"articles":[{"code":1000,"deleted":false},{"code":99000,"deleted":false}]}"#;
        let full_line = r#"{"id":"001000","kind":"법률","name":"시험법","org":"","context":false,"articles":[{"code":1000,"deleted":false,"text":"제1조(목적) 제2조를 준용한다.","paras":[]},{"code":2000,"deleted":false,"text":"제2조(본문) 본문","paras":[]}]}"#;
        let h_ctx: LawHead = serde_json::from_str(ctx_line).unwrap();
        let h_full: LawHead = serde_json::from_str(full_line).unwrap();

        let mut keep = Vec::new();
        let mut active = Vec::new();
        let mut seen = HashMap::new();
        let mut ctx = Ctx::default();
        register_head(Some(&h_ctx), 0, &mut keep, &mut active, &mut seen, &mut ctx);
        register_head(
            Some(&h_full),
            1,
            &mut keep,
            &mut active,
            &mut seen,
            &mut ctx,
        );
        ctx.finish();

        assert_eq!(keep, vec![false, true]);
        assert_eq!(active, vec![false, true]);
        assert_eq!(ctx.live_labels.get("001000"), Some(&vec![1000, 2000]));

        let full_law: Law = serde_json::from_str(full_line).unwrap();
        let out = resolve_one(&full_law, &ctx);
        assert_eq!(out.refs.len(), 1);
        assert_eq!(out.junyong.len(), 1);
    }

    #[test]
    fn out_value_cannot_swallow_the_next_option() {
        // `--out --annex` 는 `--annex` 라는 이름의 디렉터리를 만들지 않는다 (#762).
        let e = parse_args(args(&["--out", "--annex", "a.jsonl"])).unwrap_err();
        assert_eq!(e.code, 2, "{}", e.msg);
        assert!(e.msg.contains("--out 값 자리에 옵션"), "{}", e.msg);
    }

    #[test]
    fn duplicate_value_options_are_rejected_instead_of_last_wins() {
        for v in [
            vec!["--out", "a", "--out", "b", "in.jsonl"],
            vec!["--out", "a", "--jobs", "1", "--jobs", "2", "in.jsonl"],
            vec![
                "--out",
                "a",
                "--cache-dir",
                "c",
                "--cache-dir",
                "d",
                "in.jsonl",
            ],
        ] {
            let e = parse_args(args(&v)).unwrap_err();
            assert_eq!(e.code, 2, "{}", e.msg);
            assert!(e.msg.contains("중복"), "{}", e.msg);
        }
    }

    #[test]
    fn jobs_bounds_are_rejected() {
        for (v, why) in [
            (vec!["--out", "a", "--jobs", "0", "in.jsonl"], "1 이상"),
            (
                vec!["--out", "a", "--jobs", "99999999999", "in.jsonl"],
                "1 이상",
            ),
            (vec!["--out", "a", "--jobs", "x", "in.jsonl"], "정수"),
        ] {
            let e = parse_args(args(&v)).unwrap_err();
            assert_eq!(e.code, 2, "{}", e.msg);
            assert!(e.msg.contains(why), "{}", e.msg);
        }
    }

    #[test]
    fn single_dash_options_and_unknown_options_are_not_input_files() {
        // `-h` 가 입력 파일명으로 새어 들어가지 않고, 모르는 한 줄 표기는 사용법 오류다 (#762).
        assert!(parse_args(args(&["--out", "a", "-h"])).unwrap().help);
        let e = parse_args(args(&["--out", "a", "-x"])).unwrap_err();
        assert_eq!(e.code, 2, "{}", e.msg);
        let e = parse_args(args(&["--out", "a", "-"])).unwrap_err();
        assert!(e.msg.contains("/dev/stdin"), "{}", e.msg);
        // `--` 뒤에서는 이름이 `-` 로 시작해도 입력이다.
        let o = parse_args(args(&["--out", "a", "--", "-weird.jsonl"])).unwrap();
        assert_eq!(o.inputs, vec![PathBuf::from("-weird.jsonl")]);
    }

    #[test]
    fn probe_is_a_mode_everywhere_and_rejects_extra_args() {
        assert!(parse_args(args(&["probe"])).unwrap().probe);
        let e = parse_args(args(&["probe", "in.jsonl"])).unwrap_err();
        assert_eq!(e.code, 2, "{}", e.msg);
        let o = parse_args(args(&["--out", "a", "--", "probe"])).unwrap();
        assert_eq!(o.inputs, vec![PathBuf::from("probe")]);
    }

    #[test]
    fn wrapped_shape_is_per_file_and_err_lines_are_skipped_before_law() {
        // 꼴 가리기는 첫 파일이 아니라 파일마다 한다. 빈 파일이 앞에 있어도 뒤 파일 꼴이 쓰인다 (#762).
        assert!(!line_is_wrapped(r#"{"id":"A","name":"갑","articles":[]}"#).unwrap());
        assert!(line_is_wrapped(r#"{"file":"a.xml","law":null,"err":"망가짐"}"#).unwrap());
        assert!(line_is_wrapped(r#"{"law":{"id":"A"},"err":null}"#).unwrap());

        // err 가 있으면 law 가 부분 형태여도 건너뛴다.
        assert_eq!(
            law_text(
                r#"{"law":{"id":"A","articles":[{"code":1}]},"err":"줄 3: 끊김"}"#,
                true
            )
            .unwrap(),
            None
        );
        // `err: ""` 는 오류가 아니다.
        assert_eq!(
            law_text(r#"{"law":{"id":"A"},"err":""}"#, true).unwrap(),
            Some(r#"{"id":"A"}"#)
        );
        // `{"law": null, "err": null}` 은 법령이 아닌 문서다(klaw-xml --doc).
        assert_eq!(law_text(r#"{"law":null,"err":null}"#, true).unwrap(), None);
        // 래퍼 꼴인데 law 칸이 없으면 꼴이 섞인 입력이다.
        assert!(law_text(r#"{"err":null}"#, true).is_err());
        // err 칸이 문자열이 아니면 조용히 넘기지 않는다.
        assert!(law_text(r#"{"law":{"id":"A"},"err":{"why":"x"}}"#, true).is_err());
        // 법령 dict 꼴은 그대로 쓴다.
        assert_eq!(
            law_text(r#"{"id":"A"}"#, false).unwrap(),
            Some(r#"{"id":"A"}"#)
        );
        // `law`·`err` 칸을 함께 가진 원본 법령 줄은 래퍼로 오판하지 않는다(바깥 칸이 버려지지 않는다).
        let raw = r#"{"id":"A","name":"갑","law":null,"err":null,"articles":[]}"#;
        assert!(!line_is_wrapped(raw).unwrap());
        assert_eq!(law_text(raw, false).unwrap(), Some(raw));
        // 반대로 래퍼 파일에 원본 줄이 섞이면 명시 오류다.
        assert!(law_text(raw, true).unwrap_err().contains("꼴이 섞인"));
    }

    #[test]
    fn two_pass_stat_sees_same_line_count_content_change() {
        let dir =
            std::env::temp_dir().join(format!("klaw_resolve_762_hash_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("laws.jsonl");
        std::fs::write(&input, "{\"id\":\"A\"}\n{\"id\":\"B\"}\n").unwrap();
        let a = for_windows(std::slice::from_ref(&input), |_| Ok(())).unwrap();
        // 같은 줄 수로 내용만 바꾼다.
        std::fs::write(&input, "{\"id\":\"A\"}\n{\"id\":\"C\"}\n").unwrap();
        let b = for_windows(std::slice::from_ref(&input), |_| Ok(())).unwrap();
        assert_eq!(a[0].lines, b[0].lines);
        assert_ne!(a, b, "내용 해시가 달라야 한다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn active_at_returns_error_instead_of_panicking_when_input_grows() {
        let active = vec![true, false];
        let p = Path::new("laws.jsonl");
        assert!(active_at(&active, 0, p).unwrap());
        assert!(!active_at(&active, 1, p).unwrap());
        let e = active_at(&active, 2, p).unwrap_err();
        assert_eq!(e.code, 1, "{}", e.msg);
        assert!(e.msg.contains("늘어났습니다"), "{}", e.msg);
    }

    #[test]
    fn spool_is_cleaned_up_when_a_later_input_fails() {
        let dir =
            std::env::temp_dir().join(format!("klaw_resolve_762_spool_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("in.fifo");
        assert!(std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        let prefix = format!("klaw-resolve-input.{}.", std::process::id());
        let count_spools = || {
            std::fs::read_dir(std::env::temp_dir())
                .unwrap()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
                .count()
        };
        let before = count_spools();
        let writer = {
            let fifo = fifo.clone();
            std::thread::spawn(move || {
                let mut w = std::fs::OpenOptions::new().write(true).open(&fifo).unwrap();
                w.write_all(b"{\"id\":\"A\"}\n").unwrap();
            })
        };
        // FIFO 사본을 만든 뒤 없는 파일에서 실패한다: 사본이 남으면 안 된다.
        let e = match prepare_inputs(&[fifo, dir.join("missing.jsonl")]) {
            Ok(_) => panic!("실패해야 한다"),
            Err(e) => e,
        };
        writer.join().unwrap();
        assert!(e.msg.contains("missing.jsonl"), "{}", e.msg);
        assert_eq!(count_spools(), before, "임시 사본이 남았다");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commit_all_rolls_back_every_output_when_a_rename_fails() {
        let dir =
            std::env::temp_dir().join(format!("klaw_resolve_762_commit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("refs.jsonl"), "옛 refs\n").unwrap();
        std::fs::write(dir.join("deleg.jsonl"), "옛 deleg\n").unwrap();
        let mut files = vec![
            OutFile::create(&dir, "refs.jsonl").unwrap(),
            OutFile::create(&dir, "deleg.jsonl").unwrap(),
        ];
        files[0].write("새 refs\n".as_bytes()).unwrap();
        files[1].write("새 deleg\n".as_bytes()).unwrap();
        for f in files.iter_mut() {
            f.finish().unwrap();
        }
        // 두 번째 임시 파일을 지워 확정 중간에 rename 이 실패하게 한다.
        std::fs::remove_file(&files[1].tmp).unwrap();
        let e = commit_all(&mut files).unwrap_err();
        assert!(e.msg.contains("되돌렸습니다"), "{}", e.msg);
        assert_eq!(
            std::fs::read_to_string(dir.join("refs.jsonl")).unwrap(),
            "옛 refs\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("deleg.jsonl")).unwrap(),
            "옛 deleg\n"
        );
        drop(files);
        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-") || n.contains(".bak-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "임시·백업 파일이 남았다: {:?}",
            leftovers
        );

        // 성공하면 전부 새것으로 바뀌고 백업도 남지 않는다.
        let mut files = vec![
            OutFile::create(&dir, "refs.jsonl").unwrap(),
            OutFile::create(&dir, "deleg.jsonl").unwrap(),
        ];
        files[0].write("새 refs\n".as_bytes()).unwrap();
        files[1].write("새 deleg\n".as_bytes()).unwrap();
        for f in files.iter_mut() {
            f.finish().unwrap();
        }
        commit_all(&mut files).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("refs.jsonl")).unwrap(),
            "새 refs\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("deleg.jsonl")).unwrap(),
            "새 deleg\n"
        );
        drop(files);
        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-") || n.contains(".bak-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "임시·백업 파일이 남았다: {:?}",
            leftovers
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_annex_slot_is_removed_on_success_and_restored_when_commit_fails() {
        // #861: `--annex` 없이 다시 돌 때 옛 annex.jsonl 은 다른 산출물과 같은 백업·되돌리기로 치운다.
        let dir =
            std::env::temp_dir().join(format!("klaw_resolve_861_stale_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("refs.jsonl"), "옛 refs\n").unwrap();
        std::fs::write(dir.join("deleg.jsonl"), "옛 deleg\n").unwrap();
        std::fs::write(dir.join("annex.jsonl"), "옛 annex\n").unwrap();

        // 확정 중 실패: 새 deleg 를 놓기 전에 멈춘다. annex 는 백업에서 되살아나야 한다.
        let mut files = vec![
            OutFile::create(&dir, "refs.jsonl").unwrap(),
            OutFile::create(&dir, "deleg.jsonl").unwrap(),
            OutFile::stale(dir.join("annex.jsonl")),
        ];
        files[0].write(b"new refs\n").unwrap();
        files[1].write(b"new deleg\n").unwrap();
        for f in files.iter_mut() {
            f.finish().unwrap();
        }
        std::fs::remove_file(&files[1].tmp).unwrap();
        let e = commit_all(&mut files).unwrap_err();
        assert!(e.msg.contains("되돌렸습니다"), "{}", e.msg);
        assert_eq!(
            std::fs::read_to_string(dir.join("annex.jsonl")).unwrap(),
            "옛 annex\n",
            "실패하면 옛 annex 가 살아나야 한다"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("refs.jsonl")).unwrap(),
            "옛 refs\n"
        );
        drop(files);
        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-") || n.contains(".bak-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "임시·백업 파일이 남았다: {:?}",
            leftovers
        );

        // 성공: refs 는 새것으로 바뀌고 옛 annex 는 사라지며 백업도 남지 않는다.
        let mut files = vec![
            OutFile::create(&dir, "refs.jsonl").unwrap(),
            OutFile::stale(dir.join("annex.jsonl")),
        ];
        files[0].write(b"new refs\n").unwrap();
        for f in files.iter_mut() {
            f.finish().unwrap();
        }
        commit_all(&mut files).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("refs.jsonl")).unwrap(),
            "new refs\n"
        );
        assert!(
            !dir.join("annex.jsonl").exists(),
            "옛 annex.jsonl 이 남았다"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("deleg.jsonl")).unwrap(),
            "옛 deleg\n"
        );
        drop(files);
        let leftovers: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-") || n.contains(".bak-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "임시·백업 파일이 남았다: {:?}",
            leftovers
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn output_next_to_input_is_refused_before_writing() {
        let dir = std::env::temp_dir().join(format!("klaw_resolve_762_out_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("refs.jsonl");
        std::fs::write(&input, "{\"id\":\"A\",\"name\":\"갑\",\"articles\":[]}\n").unwrap();
        let e = check_targets(&dir, &["refs.jsonl"], &[input.clone()]).unwrap_err();
        assert_eq!(e.code, 1, "{}", e.msg);
        assert!(e.msg.contains("같은 파일"), "{}", e.msg);
        // 같은 자리를 가리키는 상대 경로·심볼릭 링크도 같은 파일로 본다.
        let link = dir.join("link.jsonl");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&input, &link).unwrap();
        assert!(check_targets(&dir, &["refs.jsonl"], &[link]).is_err());
        // 겹치지 않으면 통과한다.
        check_targets(&dir, &["deleg.jsonl"], &[input]).unwrap();
        // 출력 자리가 디렉터리면 거부한다(심볼릭 링크가 디렉터리를 가리키는 경우도).
        std::fs::create_dir_all(dir.join("junyong.jsonl")).unwrap();
        let e = check_targets(&dir, &["junyong.jsonl"], &[]).unwrap_err();
        assert!(e.msg.contains("디렉터리"), "{}", e.msg);
        let dlink = dir.join("annex.jsonl");
        std::os::unix::fs::symlink(dir.join("junyong.jsonl"), &dlink).unwrap();
        let e = check_targets(&dir, &["annex.jsonl"], &[]).unwrap_err();
        assert!(e.msg.contains("디렉터리"), "{}", e.msg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_positive_deleted_target_article_dirty_closure_and_negative_zero_unrelated_rechecks() {
        let root = std::env::temp_dir().join(format!(
            "klaw_resolve_inv10_39_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let cache_dir = root.join("cache");

        let run_stats = |law_file: &Path, out_dir: &Path, cdir: Option<&Path>| -> Stats {
            resolve_all(Opts {
                probe: false,
                help: false,
                jobs: Some(2),
                annex: true,
                out: Some(out_dir.to_path_buf()),
                inputs: vec![law_file.to_path_buf()],
                cache_dir: cdir.map(Path::to_path_buf),
            })
            .unwrap()
        };

        let l_target = r#"{"id":"000100","name":"핵심기준법","org":"","annex_known":true,"articles":[{"code":1000,"text":"제1조 목적이다.","deleted":false,"paras":[]},{"code":2000,"text":"제2조 핵심 기준이다.","deleted":false,"paras":[]},{"code":3000,"text":"제3조 보칙이다.","deleted":false,"paras":[]}]}"#;
        let l_cite_direct = r#"{"id":"000200","name":"핵심기준법 시행령","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 「핵심기준법」 제2조에 따른다.","deleted":false,"paras":[]}]}"#;
        let l_cite_range = r#"{"id":"000201","name":"연계지원법","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 「핵심기준법」 제1조부터 제3조까지를 준용한다.","deleted":false,"paras":[]}]}"#;
        let l_unrel_1 = r#"{"id":"000301","name":"독립절차법","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 세부 절차는 대통령령으로 정한다.","deleted":false,"paras":[]}]}"#;
        let l_unrel_2 = r#"{"id":"000302","name":"독립회계법","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 「독립절차법」 제1조를 따른다.","deleted":false,"paras":[]}]}"#;
        let l_non_cited = r#"{"id":"000900","name":"비인용단독법","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 보존 기간은 3년으로 한다.","deleted":false,"paras":[]}]}"#;

        let laws_v1 = root.join("laws_v1.jsonl");
        fs::write(
            &laws_v1,
            format!("{l_target}\n{l_cite_direct}\n{l_cite_range}\n{l_unrel_1}\n{l_unrel_2}\n{l_non_cited}\n"),
        )
        .unwrap();

        // 1) 초기 캐시 적재 + 100% 적중 확인 (경량 LawHead 캐시 6/6 적중 포함)
        let st_warm = run_stats(&laws_v1, &root.join("out_warm"), Some(&cache_dir));
        assert_eq!((st_warm.cache_hits, st_warm.cache_misses), (Some(0), 6));
        assert_eq!((st_warm.head_cache_hits, st_warm.head_cache_misses), (0, 6));

        let st_hit = run_stats(&laws_v1, &root.join("out_hit"), Some(&cache_dir));
        assert_eq!((st_hit.cache_hits, st_hit.cache_misses), (Some(6), 0));
        assert_eq!((st_hit.head_cache_hits, st_hit.head_cache_misses), (6, 0));

        // 2) 음성 대조 (INV-10): 비인용 법령(000900) 1건만 수정 -> 무관 법령 5건 재해석 0회 + 바이트 0-Diff
        let l_non_cited_v2 = r#"{"id":"000900","name":"비인용단독법","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 보존 기간은 5년으로 한다.","deleted":false,"paras":[]}]}"#;
        let laws_neg = root.join("laws_neg.jsonl");
        fs::write(
            &laws_neg,
            format!("{l_target}\n{l_cite_direct}\n{l_cite_range}\n{l_unrel_1}\n{l_unrel_2}\n{l_non_cited_v2}\n"),
        )
        .unwrap();

        let out_neg_inc = root.join("out_neg_inc");
        let out_neg_cold = root.join("out_neg_cold");
        let st_neg = run_stats(&laws_neg, &out_neg_inc, Some(&cache_dir));
        assert_eq!((st_neg.head_cache_hits, st_neg.head_cache_misses), (5, 1));
        assert_eq!(st_neg.cache_hits, Some(5));
        assert_eq!(
            st_neg.cache_misses, 1,
            "only modified non-cited law may re-resolve"
        );
        let unrelated_rechecks = 5 - st_neg.cache_hits.unwrap();
        assert_eq!(
            unrelated_rechecks, 0,
            "unrelated laws must have 0 resolve rechecks"
        );

        run_stats(&laws_neg, &out_neg_cold, None);
        for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
            assert_eq!(
                fs::read(out_neg_cold.join(f)).unwrap(),
                fs::read(out_neg_inc.join(f)).unwrap(),
                "INV-10 negative resolve 0-Diff mismatch on {f}"
            );
        }

        // 3) 양성 대조 (INV-10): 피인용 법령(000100)의 제2조(2000) 삭제
        // -> 000100 + 역인용 클로저(000200, 000201) 3건만 dirty 로 재해석, 무관 3건(000301, 000302, 000900)은 캐시 적중 + 0-Diff
        let l_target_del = r#"{"id":"000100","name":"핵심기준법","org":"","annex_known":true,"articles":[{"code":1000,"text":"제1조 목적이다.","deleted":false,"paras":[]},{"code":2000,"text":"제2조 삭제","deleted":true,"paras":[]},{"code":3000,"text":"제3조 보칙이다.","deleted":false,"paras":[]}]}"#;
        let laws_pos = root.join("laws_pos.jsonl");
        fs::write(
            &laws_pos,
            format!("{l_target_del}\n{l_cite_direct}\n{l_cite_range}\n{l_unrel_1}\n{l_unrel_2}\n{l_non_cited_v2}\n"),
        )
        .unwrap();

        let out_pos_inc = root.join("out_pos_inc");
        let out_pos_cold = root.join("out_pos_cold");
        let st_pos = run_stats(&laws_pos, &out_pos_inc, Some(&cache_dir));
        assert_eq!((st_pos.head_cache_hits, st_pos.head_cache_misses), (5, 1));
        assert_eq!(
            (st_pos.cache_hits, st_pos.cache_misses),
            (Some(3), 3),
            "target law + 2 citing laws must be dirty (3 misses), 3 unrelated laws must hit"
        );
        run_stats(&laws_pos, &out_pos_cold, None);
        for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
            assert_eq!(
                fs::read(out_pos_cold.join(f)).unwrap(),
                fs::read(out_pos_inc.join(f)).unwrap(),
                "INV-10 positive resolve 0-Diff mismatch on {f}"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_corrupt_head_and_law_cache_packs_self_heal_with_zero_diff() {
        let root = std::env::temp_dir().join(format!(
            "klaw_resolve_inv10_heal_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let cache_dir = root.join("cache");

        let run_stats = |law_file: &Path, out_dir: &Path, cdir: Option<&Path>| -> Stats {
            resolve_all(Opts {
                probe: false,
                help: false,
                jobs: Some(2),
                annex: true,
                out: Some(out_dir.to_path_buf()),
                inputs: vec![law_file.to_path_buf()],
                cache_dir: cdir.map(Path::to_path_buf),
            })
            .unwrap()
        };

        let l1 = r#"{"id":"000100","name":"기본절차법","org":"","annex_known":true,"articles":[{"code":1000,"text":"제1조 세부 사항은 대통령령으로 정하며 별표 1과 같다.","deleted":false,"paras":[]},{"code":2000,"text":"제2조 기준이다.","deleted":false,"paras":[]}]}"#;
        let l2 = r#"{"id":"000200","name":"기본절차법 시행령","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 「기본절차법」 제2조를 준용한다.","deleted":false,"paras":[]}]}"#;
        let l3 = r#"{"id":"000300","name":"연계절차법","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 「기본절차법」 제1조부터 제2조까지에 따른다.","deleted":false,"paras":[]}]}"#;
        let laws_p = root.join("laws.jsonl");
        fs::write(&laws_p, format!("{l1}\n{l2}\n{l3}\n")).unwrap();

        let out_cold = root.join("out_cold");
        run_stats(&laws_p, &out_cold, None);

        let st_warm = run_stats(&laws_p, &root.join("out_warm"), Some(&cache_dir));
        assert_eq!((st_warm.head_cache_hits, st_warm.head_cache_misses), (0, 3));
        assert_eq!((st_warm.cache_hits, st_warm.cache_misses), (Some(0), 3));

        let st_hit = run_stats(&laws_p, &root.join("out_hit"), Some(&cache_dir));
        assert_eq!((st_hit.head_cache_hits, st_hit.head_cache_misses), (3, 0));
        assert_eq!((st_hit.cache_hits, st_hit.cache_misses), (Some(3), 0));

        // heads/*.pack (KLWRH01 봉투: 비트 반전·헤더 절단) 및 laws/env1/*.pack (KLWRL01 봉투)
        // 캐시 손상 주입. 무봉투 구 `.json` 캐시 파일은 새 레이아웃에서 만들지 않는다.
        // 형제 PR(`#67`)의 3인자 `collect_files(&cache_dir, &mut hp2, &mut Vec::new())` 호출과
        // 충돌하지 않도록 3인자 시그니처(LawHead `.pack` + 구 `.json`)를 유지하고,
        // `laws/env1/*.pack` 은 별도 헬퍼로 모은다.
        fn collect_files(dir: &Path, packs: &mut Vec<PathBuf>, jsons: &mut Vec<PathBuf>) {
            if let Ok(rd) = fs::read_dir(dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        collect_files(&p, packs, jsons);
                    } else if p.extension().and_then(|e| e.to_str()) == Some("json") {
                        jsons.push(p);
                    } else if p.extension().and_then(|e| e.to_str()) == Some("pack") {
                        let s = p.to_string_lossy();
                        if s.contains("/heads/") {
                            packs.push(p);
                        } else if !s.contains("/laws/env1/") {
                            panic!("unexpected pack path: {}", p.display());
                        }
                    }
                }
            }
        }
        fn collect_law_packs(dir: &Path, law_packs: &mut Vec<PathBuf>) {
            if let Ok(rd) = fs::read_dir(dir) {
                for ent in rd.flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        collect_law_packs(&p, law_packs);
                    } else if p.extension().and_then(|e| e.to_str()) == Some("pack")
                        && p.to_string_lossy().contains("/laws/env1/")
                    {
                        law_packs.push(p);
                    }
                }
            }
        }
        let (mut head_packs, mut law_packs, mut law_jsons) = (Vec::new(), Vec::new(), Vec::new());
        collect_files(&cache_dir, &mut head_packs, &mut law_jsons);
        collect_law_packs(&cache_dir, &mut law_packs);
        head_packs.sort();
        law_packs.sort();
        assert_eq!(head_packs.len(), 3, "expected 3 LawHead .pack entries");
        assert_eq!(
            law_packs.len(),
            3,
            "expected 3 CachedResolveLaw .pack entries under laws/env1/"
        );
        assert!(
            law_jsons.is_empty(),
            "legacy unenveloped .json cache files must not exist: {law_jsons:?}"
        );
        for p in &law_packs {
            let bytes = fs::read(p).unwrap();
            assert_eq!(
                &bytes[..8],
                b"KLWRL01\0",
                "law cache must use KLWRL01 envelope: {}",
                p.display()
            );
        }

        for (i, p) in head_packs.iter().enumerate() {
            match i % 3 {
                0 => {
                    // 헤더·길이와 CachedLawHead JSON 문법은 완전히 유효한 채 내부 법령 ID 아스키 숫자 1바이트만 치환
                    let mut b = fs::read(p).unwrap();
                    let payload = &mut b[48..];
                    let pos = payload
                        .windows(6)
                        .position(|w| w == br#""id":""#)
                        .expect("CachedLawHead JSON must contain id field")
                        + 6;
                    payload[pos] = if payload[pos] == b'9' { b'8' } else { b'9' };
                    assert!(
                        serde_json::from_slice::<klaw_resolve::CachedLawHead>(payload).is_ok(),
                        "tampered LawHead payload must remain valid JSON so only KLWRH01 SHA-256 catches it"
                    );
                    fs::write(p, b).unwrap();
                }
                1 => {
                    let mut b = fs::read(p).unwrap();
                    let last = b.len() - 1;
                    b[last] ^= 0x80;
                    fs::write(p, b).unwrap();
                }
                _ => {
                    fs::write(p, b"KLWRH").unwrap();
                }
            }
        }
        for (i, p) in law_packs.iter().enumerate() {
            if i % 2 == 0 {
                fs::write(p, b"{\"witness\":\"corrupt_truncated").unwrap();
            } else {
                let mut b = fs::read(p).unwrap();
                let last = b.len() - 1;
                b[last] ^= 0x80;
                fs::write(p, b).unwrap();
            }
        }

        let out_heal = root.join("out_heal");
        let st_heal = run_stats(&laws_p, &out_heal, Some(&cache_dir));
        assert_eq!(
            (st_heal.head_cache_hits, st_heal.head_cache_misses),
            (0, 3),
            "corrupted LawHead packs must be evicted and recomputed"
        );
        assert_eq!(
            (st_heal.cache_hits, st_heal.cache_misses),
            (Some(0), 3),
            "corrupted/unbound law cache entries must miss and self-heal"
        );
        for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
            assert_eq!(
                fs::read(out_cold.join(f)).unwrap(),
                fs::read(out_heal.join(f)).unwrap(),
                "resolve corrupt-cache self-heal 0-Diff mismatch on {f}"
            );
        }

        let st_rehit = run_stats(&laws_p, &root.join("out_rehit"), Some(&cache_dir));
        assert_eq!(
            (st_rehit.head_cache_hits, st_rehit.head_cache_misses),
            (3, 0)
        );
        assert_eq!((st_rehit.cache_hits, st_rehit.cache_misses), (Some(3), 0));

        // INV-07 등급 B LawHead(KLWRH01) 4종 표준 손상 대조:
        // (a) 0B 빈 파일, (b) 페이로드 중간 절단, (c) 유효 길이 내부 0x00 페이지 손상(다중 4KiB 페이지 LawHead 포함), (d) 타 키 유효 봉투 치환
        {
            let mut hp2 = Vec::new();
            collect_files(&cache_dir, &mut hp2, &mut Vec::new());
            hp2.sort();
            assert_eq!(hp2.len(), 3);
            let wrong_key_head_pack = fs::read(&hp2[2]).unwrap();
            assert_ne!(hp2[0], hp2[2]);

            // (d) hp2[0]: 다른 법령 키의 유효 KLWRH01 봉투 복사 치환
            fs::write(&hp2[0], &wrong_key_head_pack).unwrap();
            // (a) hp2[1]: 0B 빈 파일
            fs::write(&hp2[1], b"").unwrap();
            // (c) hp2[2]: 파일 길이·헤더 유지 + 내부 페이로드 0x00 페이지 손상
            {
                let mut raw = fs::read(&hp2[2]).unwrap();
                for byte in &mut raw[48..] {
                    *byte = 0;
                }
                fs::write(&hp2[2], &raw).unwrap();
            }

            let out_tier_b = root.join("out_tier_b");
            let st_tier_b = run_stats(&laws_p, &out_tier_b, Some(&cache_dir));
            assert_eq!(
                (st_tier_b.head_cache_hits, st_tier_b.head_cache_misses),
                (0, 3),
                "wrong-key, 0B, and zeroed-page KLWRH01 packs must all miss and self-heal"
            );
            for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
                assert_eq!(
                    fs::read(out_cold.join(f)).unwrap(),
                    fs::read(out_tier_b.join(f)).unwrap(),
                    "resolve Tier B 4-class self-heal 0-Diff mismatch on {f}"
                );
            }

            // 다중 4KiB 페이지(>10KiB) LawHead 에서 중간 4KiB 페이지 0x00 손상 및 페이로드 중간 절단 단위 검증
            let mut big_articles = String::new();
            for a in 1..=260 {
                if a > 1 {
                    big_articles.push(',');
                }
                let code = a * 1000;
                big_articles.push_str(&format!(
                    r#"{{"code":{code},"text":"제{a}조 「기본절차법」 제1조에 따른다.","deleted":false,"paras":[]}}"#
                ));
            }
            let big_line = format!(
                r#"{{"id":"999901","name":"대형테스트법","org":"","annex_known":false,"articles":[{big_articles}]}}"#
            );
            let big_laws_p = root.join("big_laws.jsonl");
            fs::write(&big_laws_p, format!("{l1}\n{big_line}\n")).unwrap();
            let out_big_cold = root.join("out_big_cold");
            run_stats(&big_laws_p, &out_big_cold, None);
            let big_cache = root.join("big_cache");
            let st_big_seed = run_stats(&big_laws_p, &root.join("out_big_seed"), Some(&big_cache));
            assert_eq!(
                (st_big_seed.head_cache_hits, st_big_seed.head_cache_misses),
                (0, 2)
            );

            let big_vdir = big_cache.join(klaw_resolve::resolve_cache_version_dir());
            let big_pack = klaw_resolve::resolve_head_cache_entry_path(&big_vdir, false, &big_line);
            let big_raw = fs::read(&big_pack).unwrap();
            assert!(
                big_raw.len() > 48 + 8192,
                "multi-page LawHead pack must exceed 8 KiB, got {}",
                big_raw.len()
            );

            // 중간 4KiB 페이지 0x00 손상 -> load None + 퇴거
            let mut big_zero_page = big_raw.clone();
            for byte in &mut big_zero_page[48 + 2048..48 + 6144] {
                *byte = 0;
            }
            fs::write(&big_pack, &big_zero_page).unwrap();
            assert!(klaw_resolve::load_resolve_head_cache(&big_vdir, false, &big_line).is_none());
            assert!(
                !big_pack.exists(),
                "zeroed inner 4KiB page LawHead pack must be evicted"
            );

            // 페이로드 중간 절단 -> load None + 퇴거 + end-to-end 재계산 0-Diff
            fs::write(&big_pack, &big_raw[..48 + 4096]).unwrap();
            let out_big_heal = root.join("out_big_heal");
            let st_big_heal = run_stats(&big_laws_p, &out_big_heal, Some(&big_cache));
            assert_eq!(
                (st_big_heal.head_cache_hits, st_big_heal.head_cache_misses),
                (1, 1)
            );
            for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
                assert_eq!(
                    fs::read(out_big_cold.join(f)).unwrap(),
                    fs::read(out_big_heal.join(f)).unwrap(),
                    "multi-page LawHead self-heal 0-Diff mismatch on {f}"
                );
            }
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn inv07_tier_b_resolve_law_cache_envelope_version_separation_four_class_corruption_zero_diff()
    {
        let root = std::env::temp_dir().join(format!(
            "klaw_resolve_tier_b_pr1b_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let cache_dir = root.join("cache");

        let run_stats = |law_file: &Path, out_dir: &Path, cdir: Option<&Path>| -> Stats {
            resolve_all(Opts {
                probe: false,
                help: false,
                jobs: Some(2),
                annex: true,
                out: Some(out_dir.to_path_buf()),
                inputs: vec![law_file.to_path_buf()],
                cache_dir: cdir.map(Path::to_path_buf),
            })
            .unwrap()
        };

        let l0 = r#"{"id":"000100","name":"기본절차법","org":"","annex_known":true,"articles":[{"code":1000,"text":"제1조 세부 사항은 대통령령으로 정하며 별표 1과 같다.","deleted":false,"paras":[]},{"code":2000,"text":"제2조 기준이다.","deleted":false,"paras":[]}]}"#.to_string();
        // 시행령 1건이 「기본절차법」 제2조를 160개 조문에서 인용해 `CachedResolveLaw` 페이로드(r 필드)를
        // 8 KiB 넘게 키운다(내부 4 KiB 0x00 페이지 손상 클래스용).
        let mut arts = Vec::with_capacity(160);
        for i in 0..160 {
            arts.push(format!(
                "{{\"code\":{},\"text\":\"제{}조 「기본절차법」 제2조를 준용한다.\",\"deleted\":false,\"paras\":[]}}",
                1000 + i * 10,
                i + 1
            ));
        }
        let big_law = format!(
            "{{\"id\":\"000200\",\"name\":\"기본절차법 시행령\",\"org\":\"\",\"annex_known\":false,\"articles\":[{}]}}",
            arts.join(",")
        );
        let l2 = r#"{"id":"000300","name":"연계절차법","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 「기본절차법」 제1조에 따른다.","deleted":false,"paras":[]}]}"#.to_string();
        let l3 = r#"{"id":"000400","name":"독립회계법","org":"","annex_known":false,"articles":[{"code":1000,"text":"제1조 보존 기간은 3년이다.","deleted":false,"paras":[]}]}"#.to_string();
        let law_lines = [l0, big_law, l2, l3];
        let laws_p = root.join("laws.jsonl");
        fs::write(&laws_p, format!("{}\n", law_lines.join("\n"))).unwrap();

        let assert_zero_diff = |cold: &Path, inc: &Path, label: &str| {
            for f in ["refs.jsonl", "deleg.jsonl", "junyong.jsonl", "annex.jsonl"] {
                assert_eq!(
                    fs::read(cold.join(f)).unwrap(),
                    fs::read(inc.join(f)).unwrap(),
                    "0-Diff mismatch ({label}) on {f}"
                );
            }
        };

        let out_cold = root.join("out_cold");
        run_stats(&laws_p, &out_cold, None);
        let st_warm = run_stats(&laws_p, &root.join("out_warm"), Some(&cache_dir));
        assert_eq!((st_warm.head_cache_hits, st_warm.head_cache_misses), (0, 4));
        assert_eq!((st_warm.cache_hits, st_warm.cache_misses), (Some(0), 4));
        let out_hit = root.join("out_hit");
        let st_hit = run_stats(&laws_p, &out_hit, Some(&cache_dir));
        assert_eq!((st_hit.head_cache_hits, st_hit.head_cache_misses), (4, 0));
        assert_eq!((st_hit.cache_hits, st_hit.cache_misses), (Some(4), 0));
        assert_zero_diff(&out_cold, &out_hit, "warm_hit");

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
        let ver_dir = cache_dir.join(resolve_cache_version_dir());
        let law_env = ver_dir.join("laws").join("env1");
        let mut law_packs = Vec::new();
        collect_ext(&law_env, "pack", &mut law_packs);
        law_packs.sort();
        assert_eq!(law_packs.len(), 4, "expected 4 CachedResolveLaw env1 packs");
        for p in &law_packs {
            let b = fs::read(p).unwrap();
            assert_eq!(&b[..8], b"KLWRL01\0", "law envelope magic: {}", p.display());
        }
        let mut all_json = Vec::new();
        collect_ext(&cache_dir, "json", &mut all_json);
        assert!(
            all_json.is_empty(),
            "legacy unenveloped CachedResolveLaw .json files must not exist: {all_json:?}"
        );
        assert!(
            law_packs
                .iter()
                .any(|p| fs::metadata(p).unwrap().len() > (8 + 8 + 32 + 8192) as u64),
            "resolve law fixture payload must exceed one interior 4 KiB page + header"
        );

        // INV-10 버전 분리 음성 대조: 봉투 페이로드를 무봉투 구 경로 `<ver>/<xx>/<ckey>.json`에
        // 심어 두고 새 env1 팩을 지우면, 새 로더는 구 파일을 읽지 않고 미스·재계산해야 한다.
        let cpath = resolve_cache_entry_path(&ver_dir, false, true, &law_lines[0]);
        assert!(cpath.is_file());
        let ckey = cpath.file_stem().unwrap().to_str().unwrap().to_string();
        let payload = fs::read(&cpath).unwrap()[48..].to_vec();
        let legacy_path = ver_dir.join(&ckey[0..2]).join(format!("{ckey}.json"));
        fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        fs::write(&legacy_path, &payload).unwrap();
        fs::remove_file(&cpath).unwrap();

        let out_sep = root.join("out_sep");
        let st_sep = run_stats(&laws_p, &out_sep, Some(&cache_dir));
        assert_eq!(
            (st_sep.cache_hits, st_sep.cache_misses),
            (Some(3), 1),
            "legacy raw CachedResolveLaw JSON must never be consumed as a hit"
        );
        assert_zero_diff(&out_cold, &out_sep, "legacy_version_separation");
        assert!(
            legacy_path.is_file(),
            "legacy raw file is untouched, never read"
        );
        let st_sep_rehit = run_stats(&laws_p, &root.join("out_sep_rehit"), Some(&cache_dir));
        assert_eq!(
            (st_sep_rehit.cache_hits, st_sep_rehit.cache_misses),
            (Some(4), 0)
        );

        // INV-07 4종 손상: 0B · 헤더 절단 · 내부 4 KiB 0x00 페이지 · 타 키 유효 봉투 치환.
        let mut packs_now = Vec::new();
        collect_ext(&law_env, "pack", &mut packs_now);
        packs_now.sort();
        assert_eq!(packs_now.len(), 4);
        let big_idx = packs_now
            .iter()
            .enumerate()
            .max_by_key(|(_, p)| fs::metadata(p).unwrap().len())
            .unwrap()
            .0;
        let big_bytes = fs::read(&packs_now[big_idx]).unwrap();
        assert!(big_bytes.len() > 48 + 8192);
        let others: Vec<usize> = (0..4).filter(|i| *i != big_idx).collect();
        fs::write(&packs_now[others[0]], b"").unwrap();
        fs::write(&packs_now[others[1]], &big_bytes[..24]).unwrap();
        let mut zeroed = big_bytes.clone();
        let start = 48 + 4096;
        for b in &mut zeroed[start..start + 4096] {
            *b = 0;
        }
        assert_ne!(zeroed, big_bytes);
        fs::write(&packs_now[big_idx], &zeroed).unwrap();
        fs::write(&packs_now[others[2]], &big_bytes).unwrap();

        let out_heal = root.join("out_heal");
        let st_heal = run_stats(&laws_p, &out_heal, Some(&cache_dir));
        assert_eq!(
            (st_heal.cache_hits, st_heal.cache_misses),
            (Some(0), 4),
            "all 4 CachedResolveLaw corruption classes must miss and self-heal"
        );
        assert_zero_diff(&out_cold, &out_heal, "four_class_corruption_self_heal");
        let st_post = run_stats(&laws_p, &root.join("out_post"), Some(&cache_dir));
        assert_eq!((st_post.cache_hits, st_post.cache_misses), (Some(4), 0));

        // INV-10 봉투 유효·증인 불일치 대조: 봉투는 정상이지만 `cited_targets_head_hash`를 비운
        // 항목을 기록하면 로더가 봉투를 통과시킨 뒤 `is_valid_in` 음성 대조로 미스·재계산해야 한다.
        let mut entry =
            load_resolve_cache_entry(&cpath).expect("regenerated law envelope must load");
        entry.cited_targets_head_hash.clear();
        write_resolve_cache_atomic(&cpath, &entry).unwrap();
        let out_unbound = root.join("out_unbound");
        let st_unbound = run_stats(&laws_p, &out_unbound, Some(&cache_dir));
        assert_eq!(
            (st_unbound.cache_hits, st_unbound.cache_misses),
            (Some(3), 1),
            "valid envelope with unbound cited_targets_head_hash must miss and recompute"
        );
        assert_zero_diff(&out_cold, &out_unbound, "valid_envelope_unbound_witness");
        let st_unbound_rehit =
            run_stats(&laws_p, &root.join("out_unbound_rehit"), Some(&cache_dir));
        assert_eq!(
            (st_unbound_rehit.cache_hits, st_unbound_rehit.cache_misses),
            (Some(4), 0)
        );

        let _ = fs::remove_dir_all(&root);
    }
}
