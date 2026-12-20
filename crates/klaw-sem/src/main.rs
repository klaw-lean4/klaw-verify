//! klaw-sem: 문장층 단계 실행기.
//!
//!   klaw-sem run --laws LAWS.jsonl --out OUT (--version V | --ksem-dir DIR) [--refs REFS.jsonl | --chains CHAINS.json]
//!                [--junyong JUNYONG.jsonl [--junyong-cache DIR]] [--knp KNP.jsonl] [--json orjson|std] [--jobs N] [--window N]
//!                [--coverage FILE] [--typing FILE] [--report FILE] [--chains-out FILE] [--knp-collect FILE]
//!                [--kiwi-model DIR] [--kiwi-lib FILE] [--knp-templates FILE] [--knp-keep IDS.json]
//!                [--penalty FILE] [--penalty-stats FILE] [--ord-deleg-only] [--ord-deleg FILE]
//!                [--rec-ver JSON [--rec-todo IDS.json] [--rec-todo-out FILE]]
//!   klaw-sem ord-deleg --laws LAWS.jsonl --out OUT
//!   klaw-sem chains --laws LAWS.jsonl --refs REFS.jsonl [--out FILE]
//!   klaw-sem penalty --laws LAWS.jsonl --sem-dir DIR [--out FILE] [--stats FILE] [--jobs N]
//!   klaw-sem version --ksem-dir DIR
//!
//! 옵션은 명령마다 정해진 표만 받는다(모르는 옵션·중복 옵션·값 자리의 옵션은 오류). 법령 JSONL 의
//! `{"file","law":null,"err"}` 줄은 오류로 세고, 법령이 하나도 없으면 실패한다 (#760).

use indexmap::IndexMap;
use klaw_sem::chains::{delegation_chains_with_report, LawBrief};
use klaw_sem::pyjson::{self, Style};
use klaw_sem::sem::{self, Env};
use klaw_sem::total::{coverage, Counter, Total};
use klaw_sem::{junyong, penalty};
use rayon::prelude::*;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

const USAGE: &str =
    "usage: klaw-sem run|ord-deleg|chains|penalty|version ... (src/main.rs 머리말 참고)";
/// 스레드 수·창 크기 상한. 없는 상한은 거대한 `--jobs` 로 스레드 생성이 멈추거나
/// `threads * 4` 곱셈이 넘치고, 거대한 `--window` 는 배치를 메모리에 쌓는다(#904).
const MAX_JOBS: usize = 1024;
const MAX_WINDOW: usize = 1_048_576;

/// 레코드 색인 파일 잠금. 공유 심링크 `out/sem` 환경에서 병렬 실행이 색인을
/// 통째로 덮어써 서로의 갱신을 잃지 않도록, 저장 직전 최신 색인을 다시 읽어
/// 내 변경(삽입·삭제)만 합치는 구간을 직렬화한다.
struct IndexLock(Option<File>);
impl Drop for IndexLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(f) = &self.0 {
            use std::os::unix::io::AsRawFd;
            extern "C" {
                fn flock(fd: i32, operation: i32) -> i32;
            }
            unsafe {
                let _ = flock(f.as_raw_fd(), 8);
            }
        }
    }
}

fn lock_rec_index(sem_dir: &Path) -> IndexLock {
    let path = sem_dir.join("_rec_index.lock");
    let f = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap_or_else(|e| die(&format!("rec index lock {}: {e}", path.display())));
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        extern "C" {
            fn flock(fd: i32, operation: i32) -> i32;
        }
        loop {
            if unsafe { flock(f.as_raw_fd(), 2) } == 0 {
                break;
            }
            let e = std::io::Error::last_os_error();
            if e.kind() != std::io::ErrorKind::Interrupted {
                die(&format!("rec index lock {}: {e}", path.display()));
            }
        }
    }
    IndexLock(Some(f))
}

/// 명령별 옵션표: (이름, 값이 필요한가)
const RUN_OPTS: &[(&str, bool)] = &[
    ("laws", true),
    ("out", true),
    ("version", true),
    ("ksem-dir", true),
    ("refs", true),
    ("chains", true),
    ("junyong", true),
    ("junyong-cache", true),
    ("knp", true),
    ("json", true),
    ("jobs", true),
    ("window", true),
    ("coverage", true),
    ("typing", true),
    ("report", true),
    ("chains-out", true),
    ("knp-collect", true),
    ("kiwi-model", true),
    ("kiwi-lib", true),
    ("knp-templates", true),
    ("knp-keep", true),
    ("penalty", true),
    ("penalty-stats", true),
    ("ord-deleg", true),
    ("ord-deleg-only", false),
    ("rec-ver", true),
    ("rec-todo", true),
    ("rec-todo-out", true),
    ("code-delta", true),
];
const ORD_DELEG_OPTS: &[(&str, bool)] = &[("laws", true), ("out", true)];
const CHAINS_OPTS: &[(&str, bool)] = &[("laws", true), ("refs", true), ("out", true)];
const PENALTY_OPTS: &[(&str, bool)] = &[
    ("laws", true),
    ("sem-dir", true),
    ("out", true),
    ("stats", true),
    ("jobs", true),
];
const VERSION_OPTS: &[(&str, bool)] = &[("ksem-dir", true)];

fn run_spec() -> &'static [(&'static str, bool)] {
    RUN_OPTS
}
fn penalty_spec() -> &'static [(&'static str, bool)] {
    PENALTY_OPTS
}
fn chains_spec() -> &'static [(&'static str, bool)] {
    CHAINS_OPTS
}

fn die(msg: &str) -> ! {
    eprintln!("klaw-sem: {msg}");
    std::process::exit(2)
}

type Opts = HashMap<String, String>;

/// `--이름 값` 꼴만 받는다. 표에 없는 옵션·중복 옵션·값 자리에 온 옵션은 오류다 (#760).
fn opts(args: &[String], spec: &[(&str, bool)]) -> Result<Opts, String> {
    let mut o = Opts::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let k = match a.strip_prefix("--") {
            Some(k) if !k.is_empty() => k,
            _ => return Err(format!("옵션은 --이름 꼴이어야 합니다: {a}")),
        };
        let takes = match spec.iter().find(|(n, _)| *n == k) {
            Some((_, t)) => *t,
            None => return Err(format!("{USAGE} (알 수 없는 옵션: --{k})")),
        };
        if o.contains_key(k) {
            return Err(format!("중복된 옵션: --{k}"));
        }
        if takes {
            let v = match args.get(i + 1) {
                Some(v) if !v.starts_with("--") => v.clone(),
                Some(v) => return Err(format!("--{k} 의 값이 없습니다(값 자리에 옵션 {v})")),
                None => return Err(format!("--{k} 의 값이 없습니다")),
            };
            o.insert(k.to_string(), v);
            i += 2;
        } else {
            o.insert(k.to_string(), String::new());
            i += 1;
        }
    }
    Ok(o)
}

/// `run` 의 배타 옵션: `--version`/`--ksem-dir`, `--chains`/`--refs` (#760).
fn validate_run(o: &Opts) -> Result<(), String> {
    if o.contains_key("version") && o.contains_key("ksem-dir") {
        return Err("--version 과 --ksem-dir 은 함께 쓸 수 없습니다".into());
    }
    if o.contains_key("chains") && o.contains_key("refs") {
        return Err("--chains 와 --refs 는 함께 쓸 수 없습니다".into());
    }
    Ok(())
}

/// `--window`: 파싱 실패는 오류, 거대한 값은 배치 선할당 상한을 넘기지 않는다 (#760).
fn parse_window(o: &Opts, default: usize) -> Result<usize, String> {
    match o.get("window") {
        None => Ok(default),
        Some(x) => match x.parse::<usize>() {
            Ok(0) => Err("--window 는 1 이상이어야 합니다".into()),
            Ok(n) if n <= MAX_WINDOW => Ok(n),
            Ok(_) => Err(format!("--window 상한({MAX_WINDOW})을 넘었습니다: {x}")),
            Err(e) => Err(format!("--window N: {e}")),
        },
    }
}

/// `Vec::with_capacity` 로 미리 잡는 배치 크기 상한
fn batch_capacity(window: usize) -> usize {
    window.min(4096)
}

/// 법령 JSONL 훑기 결과: 읽은 법령 수, `law: null` 오류 줄 수, 첫 오류
#[derive(Debug, Default, Clone)]
struct LawScan {
    laws: usize,
    errs: usize,
    first_err: Option<String>,
}

impl LawScan {
    fn warn(&self, path: &str) {
        if self.errs > 0 {
            let first = self.first_err.as_deref().unwrap_or("");
            eprintln!(
                "klaw-sem: laws {path}: 법령 줄 오류 {}건(첫 오류 {first})",
                self.errs
            );
        }
    }
    fn add_err(&mut self, file: &str, err: &str) {
        self.errs += 1;
        if self.first_err.is_none() {
            self.first_err = Some(format!("{file}: {err}"));
        }
    }
    fn finish(self, path: &str) -> Result<LawScan, String> {
        if self.laws == 0 {
            return Err(format!(
                "laws {path}: 법령이 하나도 없습니다(오류 줄 {}건{})",
                self.errs,
                self.first_err
                    .as_ref()
                    .map(|e| format!(", 첫 오류 {e}"))
                    .unwrap_or_default()
            ));
        }
        Ok(self)
    }
}

/// 법령 JSONL 한 줄의 판정. `klaw-xml parse` 의 `{"file","law","err"}` 줄이면 law 를 꺼내고
/// (`articles` 가 함께 있어도 감싸기 줄로 본다, #760), `law` 가 null 이면 오류 줄로 센다.
enum LawLine {
    Law(Value),
    ErrLine { file: String, err: String },
    Blank,
}

fn parse_law_line(path: &str, n: usize, l: &str) -> Result<LawLine, String> {
    if l.trim().is_empty() {
        return Ok(LawLine::Blank);
    }
    let v: Value =
        serde_json::from_str(l).map_err(|e| format!("law json ({path}:{}): {e}", n + 1))?;
    if v.get("file").is_some() && v.get("law").is_some() {
        match v.get("law") {
            Some(Value::Null) | None => Ok(LawLine::ErrLine {
                file: v
                    .get("file")
                    .and_then(|x| x.as_str())
                    .unwrap_or("(file 없음)")
                    .to_string(),
                err: v.get("err").map(pyjson::std_string).unwrap_or_default(),
            }),
            Some(x) => Ok(LawLine::Law(x.clone())),
        }
    } else {
        Ok(LawLine::Law(v))
    }
}

/// 법령 JSONL 의 줄을 하나씩. 법령이 하나도 없으면 실패한다 (#760).
fn for_each_law(path: &str, mut f: impl FnMut(Value) -> bool) -> Result<LawScan, String> {
    let file = File::open(path).map_err(|e| format!("laws {path}: {e}"))?;
    let rd = BufReader::new(file);
    let mut scan = LawScan::default();
    for (n, l) in rd.lines().enumerate() {
        let l = l.map_err(|e| format!("laws {path}: {e}"))?;
        match parse_law_line(path, n, &l)? {
            LawLine::Blank => {}
            LawLine::ErrLine { file, err } => scan.add_err(&file, &err),
            LawLine::Law(law) => {
                scan.laws += 1;
                if !f(law) {
                    break;
                }
            }
        }
    }
    scan.finish(path)
}

/// GPU 프리웜용으로 `sem_article` 과 같은 조건(삭제·미래·`no_sem`, #760)의 정규화 문장을 모은다.
fn collect_cleaned_units_for_gpu(law: &Value, texts: &mut Vec<String>, items: &mut Vec<String>) {
    let Some(arts) = law.get("articles").and_then(|v| v.as_array()) else {
        return;
    };
    for art in arts {
        if sem::flag_on(art.get("deleted")) || sem::art_future(art) {
            continue;
        }
        if !klaw_rec::util::truthy(art.get("no_sem")) {
            if let Some(at) = art.get("text").and_then(|v| v.as_str()) {
                let ct = ksem_front::clean(at, true);
                if !ct.is_empty() {
                    texts.push(ct);
                }
            }
        }
        let Some(paras) = art.get("paras").and_then(|v| v.as_array()) else {
            continue;
        };
        for para in paras {
            if sem::flag_on(para.get("deleted")) {
                continue;
            }
            if let Some(pt) = para.get("text").and_then(|v| v.as_str()) {
                if !pt.is_empty() {
                    let ct = ksem_front::clean(pt, false);
                    if !ct.is_empty() {
                        texts.push(ct);
                    }
                }
            }
            let Some(it_arr) = para.get("items").and_then(|v| v.as_array()) else {
                continue;
            };
            for it in it_arr {
                let mut ideleted = sem::flag_on(it.get("deleted"));
                if let Some(it_text) = it.get("text").and_then(|v| v.as_str()) {
                    let t = ksem_front::clean(it_text, false);
                    if t == "삭제" {
                        ideleted = true;
                    }
                    if !ideleted && !t.is_empty() {
                        items.push(t);
                    }
                }
                if ideleted {
                    continue;
                }
                let Some(subs) = it.get("subs").and_then(|v| v.as_array()) else {
                    continue;
                };
                for sub in subs {
                    if sem::flag_on(sub.get("deleted")) {
                        continue;
                    }
                    if let Some(stext) = sub.get("text").and_then(|v| v.as_str()) {
                        let t = ksem_front::clean(stext, false);
                        if !t.is_empty() && t != "삭제" {
                            items.push(t);
                        }
                    }
                }
            }
        }
    }
}

/// 청크의 줄을 병렬로 판정한다. 첫 파싱 오류 줄 앞까지만 법령으로 돌려주고 오류를 함께 낸다:
/// 오류 줄 뒤 법령의 `map_fn` 부수효과(캐시 쓰기 등)가 순차 실행과 달리 먼저 일어나지 않게 한다 (#760).
fn parse_law_chunk(
    path: &str,
    chunk: &[(usize, String)],
    scan: &mut LawScan,
) -> (Vec<Value>, Option<String>) {
    let parsed: Vec<Result<LawLine, String>> = chunk
        .par_iter()
        .map(|(n, l)| parse_law_line(path, *n, l))
        .collect();
    let mut laws = Vec::new();
    for r in parsed {
        match r {
            Ok(LawLine::Blank) => {}
            Ok(LawLine::ErrLine { file, err }) => scan.add_err(&file, &err),
            Ok(LawLine::Law(law)) => {
                scan.laws += 1;
                laws.push(law);
            }
            Err(e) => return (laws, Some(e)),
        }
    }
    (laws, None)
}

/// 대용량 `laws.jsonl` 원문 줄을 청크 단위로 읽어 `rayon` 워커에서 병렬 JSON 역직렬화·매핑한 뒤
/// 입력 순서대로 소비한다. 오류 줄 집계·파싱 오류·법령 0건 판정은 `for_each_law` 와 같다 (#760).
fn for_each_law_par_map<T: Send>(
    path: &str,
    chunk_size: usize,
    map_fn: impl Fn(Value) -> Option<T> + Sync,
    mut consume_fn: impl FnMut(T),
) -> Result<LawScan, String> {
    let rd = BufReader::with_capacity(
        1 << 20,
        File::open(path).map_err(|e| format!("laws {path}: {e}"))?,
    );
    let cap = batch_capacity(chunk_size.max(32));
    let mut scan = LawScan::default();
    let mut chunk: Vec<(usize, String)> = Vec::with_capacity(cap);
    let mut flush = |chunk: &mut Vec<(usize, String)>, scan: &mut LawScan| -> Result<(), String> {
        let (laws, err) = parse_law_chunk(path, chunk, scan);
        chunk.clear();
        let mapped: Vec<Option<T>> = laws.into_par_iter().map(&map_fn).collect();
        for item in mapped.into_iter().flatten() {
            consume_fn(item);
        }
        match err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    };
    for (n, ln) in rd.lines().enumerate() {
        let ln = match ln {
            Ok(ln) => ln,
            Err(e) => {
                flush(&mut chunk, &mut scan)?;
                return Err(format!("laws {path}: {e}"));
            }
        };
        chunk.push((n, ln));
        if chunk.len() >= cap {
            flush(&mut chunk, &mut scan)?;
        }
    }
    flush(&mut chunk, &mut scan)?;
    scan.finish(path)
}

/// GPU 배치판: 청크 법령으로 먼저 프리웜하고 병렬 매핑·순서 소비한다. 오류 계약은 위와 같다.
fn for_each_law_gpu_batch<T: Send>(
    path: &str,
    chunk_size: usize,
    prewarm_fn: impl Fn(&[Value]) + Sync,
    map_fn: impl Fn(Value) -> Option<T> + Sync,
    mut consume_fn: impl FnMut(T),
) -> Result<LawScan, String> {
    let rd = BufReader::with_capacity(
        1 << 20,
        File::open(path).map_err(|e| format!("laws {path}: {e}"))?,
    );
    let cap = batch_capacity(chunk_size.max(256));
    let mut scan = LawScan::default();
    let mut chunk: Vec<(usize, String)> = Vec::with_capacity(cap);
    let mut flush = |chunk: &mut Vec<(usize, String)>, scan: &mut LawScan| -> Result<(), String> {
        let (laws, err) = parse_law_chunk(path, chunk, scan);
        chunk.clear();
        prewarm_fn(&laws);
        let mapped: Vec<Option<T>> = laws.into_par_iter().map(&map_fn).collect();
        for item in mapped.into_iter().flatten() {
            consume_fn(item);
        }
        match err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    };
    for (n, ln) in rd.lines().enumerate() {
        let ln = match ln {
            Ok(ln) => ln,
            Err(e) => {
                flush(&mut chunk, &mut scan)?;
                return Err(format!("laws {path}: {e}"));
            }
        };
        chunk.push((n, ln));
        if chunk.len() >= cap {
            flush(&mut chunk, &mut scan)?;
        }
    }
    flush(&mut chunk, &mut scan)?;
    scan.finish(path)
}

fn is_ctx(l: &Value) -> bool {
    klaw_rec::util::truthy(l.get("context"))
}

fn brief(l: &Value) -> LawBrief {
    let os = |k: &str| l.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
    LawBrief {
        id: klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null)),
        name: os("name"),
        kind: os("kind"),
        context: is_ctx(l),
    }
}

/// 법령 요약. id 가 경로로 쓰이므로 위험한 id 와 중복 id 는 오류다 (#760).
fn check_briefs(briefs: &[LawBrief]) -> Result<(), String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut dup: Vec<String> = vec![];
    for b in briefs {
        klaw_sem::check_law_id(&b.id)?;
        if !seen.insert(b.id.clone()) {
            dup.push(b.id.clone());
        }
    }
    if !dup.is_empty() {
        dup.sort();
        dup.dedup();
        return Err(format!(
            "법령 id 가 중복됩니다({}건): {}",
            dup.len(),
            dup.iter().take(10).cloned().collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(())
}

fn read_briefs(path: &str) -> Result<Vec<LawBrief>, String> {
    let mut v: Vec<LawBrief> = vec![];
    let scan = for_each_law(path, |l| {
        v.push(brief(&l));
        true
    })?;
    scan.warn(path);
    check_briefs(&v)?;
    Ok(v)
}

/// refs JSONL → (src, dst). 비문자 값은 오류다(침묵 `None` 변환 금지, #760).
/// `status` 가 있는 검사 뒤 인용은 `ok` 만 사슬 간선으로 읽는다 (#846).
/// 결함(`fault`)·검증 불가(`unverifiable`)·외부(`external`) 인용이 상위법 간선과 빈도 가중치에 들어가지 않게 한다.
fn ref_pairs(path: &str) -> Result<Vec<(Option<String>, Option<String>)>, String> {
    let file = File::open(path).map_err(|e| format!("refs {path}: {e}"))?;
    let mut out = vec![];
    for (n, l) in BufReader::new(file).lines().enumerate() {
        let l = l.map_err(|e| format!("refs {path}: {e}"))?;
        if l.trim().is_empty() {
            continue;
        }
        let v: Value =
            serde_json::from_str(&l).map_err(|e| format!("ref json ({}:{}): {e}", path, n + 1))?;
        let g = |k: &str| -> Result<Option<String>, String> {
            match v.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.clone())),
                Some(x) => Err(format!(
                    "refs {}:{}: {k} 가 문자열이 아닙니다: {x}",
                    path,
                    n + 1
                )),
            }
        };
        let pair = (g("src")?, g("dst")?);
        match v.get("status") {
            None | Some(Value::Null) => {}
            Some(Value::String(st)) => match st.as_str() {
                "ok" => {}
                "fault" | "unverifiable" | "external" => continue,
                other => {
                    return Err(format!(
                        "refs {}:{}: 알 수 없는 인용 status: {:?}",
                        path,
                        n + 1,
                        other
                    ))
                }
            },
            Some(x) => {
                return Err(format!(
                    "refs {}:{}: status 가 문자열이 아닙니다: {x}",
                    path,
                    n + 1
                ))
            }
        }
        out.push(pair);
    }
    Ok(out)
}

fn read_jsonl(path: &str) -> Result<Vec<Value>, String> {
    let file = File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let mut out = vec![];
    for (n, l) in BufReader::new(file).lines().enumerate() {
        let l = l.map_err(|e| format!("{path}: {e}"))?;
        if l.trim().is_empty() {
            continue;
        }
        out.push(serde_json::from_str(&l).map_err(|e| format!("{path}:{}: {e}", n + 1))?);
    }
    Ok(out)
}

fn read_json_object(path: &str, what: &str) -> Result<Map<String, Value>, String> {
    let v: Value = serde_json::from_reader(BufReader::new(
        File::open(path).map_err(|e| format!("{what} {path}: {e}"))?,
    ))
    .map_err(|e| format!("{what} json {path}: {e}"))?;
    match v {
        Value::Object(m) => Ok(m),
        _ => Err(format!("{what} 는 JSON 객체여야 합니다: {path}")),
    }
}

fn write_file(path: &str, b: &[u8]) {
    std::fs::write(path, b).unwrap_or_else(|e| die(&format!("{path}: {e}")));
}

fn threads(o: &Opts) -> Result<usize, String> {
    let jobs: usize = match o.get("jobs") {
        None => 0,
        Some(x) => x.parse().map_err(|e| format!("--jobs N: {e}"))?,
    };
    if jobs > MAX_JOBS {
        return Err(format!("--jobs 상한({MAX_JOBS})을 넘었습니다: {jobs}"));
    }
    Ok(if jobs > 0 {
        jobs
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
    })
}

/// 스레드풀 생성 실패를 무시하지 않는다 (#760).
fn init_pool(nthreads: usize) {
    if let Err(e) = rayon::ThreadPoolBuilder::new()
        .num_threads(nthreads)
        .build_global()
    {
        die(&format!("스레드풀 {nthreads} 개를 만들 수 없습니다: {e}"));
    }
}

#[cfg(test)]
fn run_penalty(
    briefs: &[LawBrief],
    sem_dir: &Path,
    window: usize,
    rows_out: Option<&str>,
    stats_out: Option<&str>,
) -> Result<(usize, Value), String> {
    run_penalty_with_cache(briefs, sem_dir, window, rows_out, stats_out, None)
}

/// 법령 순서대로 penalty_targets 를 돌려 (행, 집계) 를 쓴다.
/// `precomputed` 에 이미 워커가 계산한 법령 결과가 있으면 디스크 재열람을 생략한다 (#36).
fn run_penalty_with_cache(
    briefs: &[LawBrief],
    sem_dir: &Path,
    window: usize,
    rows_out: Option<&str>,
    stats_out: Option<&str>,
    mut precomputed: Option<HashMap<String, (Vec<Value>, Counter)>>,
) -> Result<(usize, Value), String> {
    // 검증·계산이 끝나기 전에는 산출물을 건드리지 않는다: 중간 오류 시 부분 행·낡은 stats 조합이 남던 문제 (#760 리뷰)
    let mut body: Vec<u8> = vec![];
    let mut st = Counter::default();
    let mut n = 0;
    let todo: Vec<&LawBrief> = briefs.iter().filter(|l| !l.context).collect();
    for chunk in todo.chunks(window.max(1)) {
        let staged: Vec<(&LawBrief, Option<(Vec<Value>, Counter)>)> = chunk
            .iter()
            .map(|&l| {
                let hit = precomputed.as_mut().and_then(|m| m.remove(&l.id));
                (l, hit)
            })
            .collect();
        let res: Vec<_> = staged
            .into_par_iter()
            .map(|(l, hit)| {
                if let Some(pair) = hit {
                    return Ok(pair);
                }
                let id = json!(l.id);
                let name = l.name.as_ref().map(|s| json!(s)).unwrap_or(Value::Null);
                penalty::law_targets(&sem_dir.join(format!("{}.jsonl", l.id)), &id, &name)
            })
            .collect();
        for r in res {
            let (rows, c) = r.map_err(|e| format!("penalty_targets: {e}"))?;
            for (k, v) in c.m.values() {
                st.add(k, *v);
            }
            for row in rows {
                n += 1;
                body.extend_from_slice(&pyjson::line(&row, Style::Std));
            }
        }
    }
    let stats = Value::Object(
        st.m.values()
            .map(|(k, v)| (klaw_sem::total::key_str(k), json!(v)))
            .collect(),
    );
    // 두 산출물 모두 임시 파일에 다 쓴 뒤 이름을 바꾼다
    let mut tmps: Vec<(PathBuf, &str)> = vec![];
    let write_tmp = |path: &str, bytes: &[u8]| -> Result<PathBuf, String> {
        let tmp = PathBuf::from(format!("{path}.tmp-{}", std::process::id()));
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        let mut f = BufWriter::new(f);
        f.write_all(bytes).map_err(|e| e.to_string())?;
        f.flush().map_err(|e| e.to_string())?;
        Ok(tmp)
    };
    let staged = (|| -> Result<(), String> {
        if let Some(p) = rows_out {
            tmps.push((write_tmp(p, &body)?, p));
        }
        if let Some(p) = stats_out {
            tmps.push((write_tmp(p, pyjson::std_string(&stats).as_bytes())?, p));
        }
        Ok(())
    })();
    if let Err(e) = staged {
        for (tmp, _) in &tmps {
            let _ = std::fs::remove_file(tmp);
        }
        return Err(e);
    }
    // 교체 도중 실패하면 이미 바꾼 산출물을 옛 내용으로 되돌리고 남은 임시 파일을 지운다:
    // 새 rows·옛 stats 조합과 임시 파일 잔류가 조용히 남지 않게 한다 (#760 리뷰).
    // 옛 내용을 읽지 못하면 되돌릴 수 없는 덮어쓰기가 되므로 교체 전에 중단한다 (#760 리뷰).
    let mut olds: Vec<Option<Vec<u8>>> = Vec::with_capacity(tmps.len());
    for (_, p) in &tmps {
        match std::fs::read(p) {
            Ok(bytes) => olds.push(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => olds.push(None),
            Err(e) => {
                let mut notes: Vec<String> = vec![];
                for (tmp, _) in &tmps {
                    if let Err(e2) = std::fs::remove_file(tmp) {
                        if e2.kind() != std::io::ErrorKind::NotFound {
                            notes.push(format!("임시 파일 {} 삭제 실패: {e2}", tmp.display()));
                        }
                    }
                }
                if notes.is_empty() {
                    return Err(format!("{p} 옛 내용 읽기 실패: {e}"));
                }
                return Err(format!("{p} 옛 내용 읽기 실패: {e}; {}", notes.join("; ")));
            }
        }
    }
    for (i, (tmp, p)) in tmps.iter().enumerate() {
        if let Err(e) = std::fs::rename(tmp, p) {
            let mut notes: Vec<String> = vec![];
            for (tmp2, _) in &tmps[i..] {
                if let Err(e2) = std::fs::remove_file(tmp2) {
                    if e2.kind() != std::io::ErrorKind::NotFound {
                        notes.push(format!("임시 파일 {} 삭제 실패: {e2}", tmp2.display()));
                    }
                }
            }
            for ((_, p2), old) in tmps[..i].iter().zip(&olds[..i]).rev() {
                let restored = match old {
                    Some(bytes) => std::fs::write(p2, bytes),
                    None => std::fs::remove_file(p2),
                };
                if let Err(e2) = restored {
                    notes.push(format!("{p2} 롤백 실패: {e2}"));
                }
            }
            if notes.is_empty() {
                return Err(format!("{p}: {e}"));
            }
            return Err(format!("{p}: {e}; {}", notes.join("; ")));
        }
    }
    Ok((n, stats))
}

type OrdRow = (String, i64, i64, Value);

/// 조례 위임 행을 정렬해 `ordinance_delegations.jsonl` 로 쓴다.
fn write_ord_rows(out: &Path, ord_rows: &mut Vec<OrdRow>) -> Result<PathBuf, String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    ord_rows.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let ord_out = out.join("ordinance_delegations.jsonl");
    let mut ow =
        BufWriter::new(File::create(&ord_out).map_err(|e| format!("{}: {e}", ord_out.display()))?);
    for (_, _, _, v) in ord_rows.iter() {
        ow.write_all(&pyjson::line(v, Style::Std))
            .map_err(|e| e.to_string())?;
    }
    ow.flush().map_err(|e| e.to_string())?;
    Ok(ord_out)
}

/// 조례 위임 추출. 법령별 추출 오류를 버리지 않는다 (#760).
/// 오류는 여기서 죽이지 않고 (법령 id, 메시지) 목록으로 돌려준다: `run` 본 처리가
/// 같은 법령을 오류로 세어 보고서·옛 산출물 정리·종료 코드 1 계약을 지키게 하기
/// 위해서다 (#816). 목록은 자르지 않는다(표본 절단은 찍을 때만 한다). 성공한
/// 법령의 행은 오류가 있어도 쓴다. 입출력·주사 자체의 실패만 `Err` 다.
fn write_ord_deleg(
    laws_path: &str,
    out: &Path,
) -> Result<(PathBuf, Vec<(String, String)>), String> {
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut ord_rows: Vec<OrdRow> = Vec::new();
    let mut errs: Vec<(String, String)> = vec![];
    let scan = for_each_law(laws_path, |l| {
        match klaw_rec::rec::extract_ord_deleg_law(&l) {
            Ok(mut rs) => ord_rows.append(&mut rs),
            Err(e) => {
                errs.push((
                    klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null)),
                    e,
                ));
            }
        }
        true
    })?;
    scan.warn(laws_path);
    let ord_out = write_ord_rows(out, &mut ord_rows)?;
    Ok((ord_out, errs))
}

/// 단일 병렬 스캔으로 `LawBrief` 배열과 조례 위임 행·추출 오류를 동시에 추출한다
/// (기존 단일스레드 2회 스캔 통합). 요약 검증(위험·중복 id, #760)은 행을 쓰기 전에 끝낸다.
fn read_briefs_and_extract_ord_par(
    laws_path: &str,
    chunk_size: usize,
) -> Result<(Vec<LawBrief>, Vec<OrdRow>, Vec<(String, String)>), String> {
    let mut briefs = Vec::new();
    let mut ord_rows: Vec<OrdRow> = Vec::new();
    let mut errs: Vec<(String, String)> = vec![];
    let scan = for_each_law_par_map(
        laws_path,
        chunk_size,
        |l| {
            let b = brief(&l);
            let rs = klaw_rec::rec::extract_ord_deleg_law(&l).map_err(|e| (b.id.clone(), e));
            Some((b, rs))
        },
        |(b, rs)| {
            briefs.push(b);
            match rs {
                Ok(mut rs) => ord_rows.append(&mut rs),
                Err(e) => errs.push(e),
            }
        },
    )?;
    scan.warn(laws_path);
    check_briefs(&briefs)?;
    Ok((briefs, ord_rows, errs))
}

/// 단독 추출(`ord-deleg`·`--ord-deleg-only`)의 법령별 오류 종료.
/// 법령 오류는 `run` 과 같은 종료 코드 1 로 끝내고, 사용법·입출력 오류의 2 와 가른다 (#816).
fn exit_ord_deleg_errors(errs: &[(String, String)]) -> ! {
    let sample: Vec<String> = errs
        .iter()
        .take(10)
        .map(|(lid, e)| format!("{lid}: {e}"))
        .collect();
    eprintln!(
        "klaw-sem: 조례 위임 추출 실패 {}건 (표본 {}건): {}",
        errs.len(),
        sample.len(),
        sample.join("; ")
    );
    std::process::exit(1)
}

/// 파일 하나(또는 디렉터리 전체)의 내용을 해시에 넣는다. 없는 경로는 이름만 넣되,
/// 있는 경로를 읽지 못하면 오류다: 읽기 실패를 빼면 내용 교체가 서명에 반영되지 않아
/// 낡은 레코드 캐시를 재사용한다 (#760 리뷰).
/// 레코드 캐시 옵션 서명. 계산은 `klaw-rec` 와 같은 해시를 쓴다(단독 `--rec-dir` 색인과 호환, #22).
fn rec_opt_sig(o: &Opts, version: &str) -> Result<String, String> {
    klaw_rec::recpkl::opt_sig(
        version,
        o.get("knp").map(String::as_str),
        o.get("kiwi-model").map(String::as_str),
        o.get("kiwi-lib").map(String::as_str),
        o.contains_key("knp-collect"),
        o.get("ord-deleg").map(String::as_str),
    )
}

/// 이번에 만들지 않은 산출물의 옛 파일을 지운다(소비자가 낡은 결과를 읽지 않게, #760).
fn clear_stale_outputs(o: &Opts, keys: &[&str]) -> usize {
    let mut n = 0;
    for k in keys {
        if let Some(p) = o.get(*k) {
            if std::fs::remove_file(p).is_ok() {
                n += 1;
            }
        }
    }
    n
}

/// 다음 실행에서 다시 분석할 법령 판정에 쓰는 옵션 서명 글
fn opt_sig_text(sig: &str) -> String {
    format!("|opt:{sig}")
}

/// 샤드 디렉터리에서 지난 실행의 샤드 파일을 지운다(확장자 대소문자 무시, #760).
#[allow(dead_code)]
fn cleanup_shards(dir: &Path) -> Result<usize, String> {
    let mut n = 0;
    for e in std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
    {
        let is_jsonl = e
            .path()
            .extension()
            .map(|x| x.to_string_lossy().eq_ignore_ascii_case("jsonl"))
            .unwrap_or(false);
        if is_jsonl {
            let p = e.path();
            std::fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
            n += 1;
        }
    }
    Ok(n)
}

/// 레코드 캐시 파일이 실제로 현재 입력의 ver·sha·csig 와 맞는 내용인지 읽어서 확인한다 (#911).
/// 색인과 파일 존재만 보면 다른 빌드가 덮어쓴 파일이나 버전이 다른 파일을 자기 해시의 캐시로 읽고,
/// 워커의 `read_rec` 는 `ver` 불일치로 `None` 을 돌려주어 다시 계산하면서도 `rec_todo` 에 없어
/// 새 캐시를 영영 쓰지 못하는 반복 미스가 생긴다.
fn rec_file_matches(
    path: &Path,
    ver: &klaw_rec::recpkl::P,
    sha: &klaw_rec::recpkl::P,
    csig: &klaw_rec::recpkl::P,
) -> bool {
    let Ok(data) = std::fs::read(path) else {
        return false;
    };
    let Ok(klaw_rec::recpkl::P::Tuple(t)) = klaw_rec::recpkl::loads(&data) else {
        return false;
    };
    t.len() == 5 && &t[0] == ver && &t[1] == sha && &t[2] == csig
}

/// 다시 분석해야 하는지: 색인이 맞고 레코드 파일과 sem 캐시가 모두 있어야 재사용한다 (#760).
#[allow(clippy::too_many_arguments)]
fn rec_hit(
    vol: bool,
    idx: &klaw_rec::recpkl::Index,
    rec_dir: &Path,
    sem_dir: &Path,
    lid: &str,
    ver: &klaw_rec::recpkl::P,
    sha: &klaw_rec::recpkl::P,
    cs: &klaw_rec::recpkl::P,
    sig: &klaw_rec::recpkl::P,
) -> bool {
    !vol && idx.map.get(lid)
        == Some(&klaw_rec::recpkl::P::Tuple(vec![
            sha.clone(),
            cs.clone(),
            sig.clone(),
        ]))
        && rec_file_matches(&klaw_rec::recpkl::rec_path(rec_dir, lid), ver, sha, cs)
        && !sem::has_unbound_table_marker(sem_dir, lid)
        && sem::sem_file_matches_default_table(sem_dir, lid)
        && sem_dir.join(format!("{lid}.jsonl")).exists()
}

/// 레코드 캐시 스캔에서 법령 하나의 판정 (#760·#816)
enum RecScanAction {
    /// 캐시 히트: 다시 분석하지 않는다
    Hit,
    /// 다시 분석하고 색인 메타를 남긴다
    TodoMeta(
        (
            klaw_rec::recpkl::P,
            klaw_rec::recpkl::P,
            klaw_rec::recpkl::P,
        ),
    ),
    /// 다시 분석하고 옛 색인 항목을 버린다 (volatile·조례 위임 추출 실패)
    TodoDrop,
    /// 다시 분석만 한다 (문맥 서명 실패: 실제 오류는 worker 가 남긴다)
    TodoPlain,
}

fn cmd_run(o: Opts) {
    let laws_path = o.get("laws").unwrap_or_else(|| die("--laws")).clone();
    let out = PathBuf::from(o.get("out").unwrap_or_else(|| die("--out")));
    if o.contains_key("ord-deleg-only") {
        let (_, ord_errs) = write_ord_deleg(&laws_path, &out).unwrap_or_else(|e| die(&e));
        if !ord_errs.is_empty() {
            exit_ord_deleg_errors(&ord_errs);
        }
        return;
    }
    validate_run(&o).unwrap_or_else(|e| die(&e));
    let version = match (o.get("version"), o.get("ksem-dir")) {
        (Some(v), _) => v.clone(),
        (None, Some(d)) => klaw_sem::version_from_dir(Path::new(d))
            .unwrap_or_else(|e| die(&format!("ksem-dir: {e}"))),
        _ => die("--version 이나 --ksem-dir 이 필요합니다"),
    };
    let style = match o.get("json").map(|s| s.as_str()) {
        None | Some("orjson") => Style::Orjson,
        Some("std") => Style::Std,
        _ => die("--json orjson|std"),
    };
    let nthreads = threads(&o).unwrap_or_else(|e| die(&e));
    init_pool(nthreads);
    let window: usize = parse_window(&o, nthreads * 4).unwrap_or_else(|e| die(&e));
    let t0 = std::time::Instant::now();
    sem::reset_phase_stats();

    // 1. 법령 요약 + 조례 위임 문구 단일 병렬 추출, 위임 사슬 구축 (문맥 전용 법령 포함)
    let (briefs, mut ord_rows, ord_errs) =
        read_briefs_and_extract_ord_par(&laws_path, window.saturating_mul(4))
            .unwrap_or_else(|e| die(&e));
    let chains: Map<String, Value> = if let Some(p) = o.get("chains") {
        read_json_object(p, "chains").unwrap_or_else(|e| die(&e))
    } else if let Some(p) = o.get("refs") {
        let pairs = ref_pairs(p).unwrap_or_else(|e| die(&e));
        let (ch, rep) = delegation_chains_with_report(&briefs, pairs);
        rep.warn();
        ch
    } else {
        Map::new()
    };
    if let Some(p) = o.get("chains-out") {
        write_file(
            p,
            pyjson::std_string(&Value::Object(chains.clone())).as_bytes(),
        );
    }
    // 법령별 레코드 캐시(#180, 파이썬 run_sem 과 같은 sem/_rec/<법령>.pkl 과 색인 sem/_rec_index.pkl). --rec-ver 를 주면 켠다.
    let sem_dir = out.join("sem");
    let rec_dir = sem_dir.join("_rec");
    let rec_index_path = sem_dir.join("_rec_index.pkl");
    let rec_ver = o
        .get("rec-ver")
        .map(|s| klaw_rec::recpkl::ver_of(s).unwrap_or_else(|e| die(&e)));
    let rec_sig = rec_opt_sig(&o, &version).unwrap_or_else(|e| die(&e));
    let mut rec_todo: HashSet<String> = HashSet::new();
    let mut rec_meta: IndexMap<
        String,
        (
            klaw_rec::recpkl::P,
            klaw_rec::recpkl::P,
            klaw_rec::recpkl::P,
        ),
    > = IndexMap::new();
    let mut rec_drop: Vec<String> = Vec::new();
    // 추출 오류는 여기서 죽이지 않는다: 아래 법령 오류 집계에 합쳐 보고서·정리·종료 코드 1 로 잇는다 (#816).
    let ord_out = write_ord_rows(&out, &mut ord_rows).unwrap_or_else(|e| die(&e));
    let mut ord_err_map: IndexMap<String, String> = IndexMap::new();
    for (lid, e) in ord_errs {
        ord_err_map
            .entry(lid)
            .or_insert_with(|| format!("조례 위임 추출 실패: {e}"));
    }
    let ord_csv = match o.get("ord-deleg") {
        Some(extra) if !extra.is_empty() => format!("{},{}", ord_out.display(), extra),
        _ => ord_out.display().to_string(),
    };
    let ord_deleg: Option<std::sync::Arc<klaw_rec::rec::OrdDeleg>> =
        klaw_rec::rec::load_ord_deleg(&ord_csv)
            .unwrap_or_else(|e| die(&e))
            .map(std::sync::Arc::new);

    let mut rec_index = None;
    let mut all_ids: HashSet<String> = HashSet::new();
    if let Some(ver) = &rec_ver {
        std::fs::create_dir_all(&rec_dir)
            .unwrap_or_else(|e| die(&format!("{}: {e}", rec_dir.display())));
        let old = sem_dir.join("_rec_cache.pkl"); // 옛 단일 파일은 옮기지 않고 지운다(#186)
        if old.exists() && !o.contains_key("knp-collect") {
            std::fs::remove_file(&old).unwrap_or_else(|e| die(&format!("{}: {e}", old.display())));
        }
        let idx = match klaw_rec::recpkl::Index::try_load(&rec_index_path, ver) {
            Ok(i) => i,
            Err(e) => {
                eprintln!("klaw-sem: rec index 경고: {e} — 손상된 색인을 빈 색인으로 보고 다시 분석합니다");
                klaw_rec::recpkl::Index {
                    ver: ver.clone(),
                    map: Default::default(),
                }
            }
        };
        let given: Option<HashSet<String>> = o.get("rec-todo").map(|p| {
            serde_json::from_reader(BufReader::new(
                File::open(p).unwrap_or_else(|e| die(&format!("rec-todo: {e}"))),
            ))
            .unwrap_or_else(|e| die(&format!("rec-todo json: {e}")))
        });
        let default_tbl_ok = sem::default_table_matches_version(&sem_dir, &version);
        let mut order: Vec<String> = vec![];
        let scan = for_each_law_par_map(
            &laws_path,
            window.saturating_mul(4),
            |l| {
                if is_ctx(&l) {
                    return None;
                }
                let lid = klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null));
                // 조례 위임 추출이 실패한 법령은 옛 레코드 캐시 히트로 빠지지 않게 재분석·정리 대상으로 둔다 (#816).
                if ord_err_map.contains_key(&lid) {
                    return Some((lid, RecScanAction::TodoDrop));
                }
                let vol = sem::volatile(&l);
                let sha = klaw_rec::recpkl::P::from_json(l.get("sha256").unwrap_or(&Value::Null));
                // 문맥 서명을 만들 수 없는 법령은 다시 분석 대상으로 두고, 실제 오류는 아래 worker 가
                // 법령 오류로 남기게 한다(여기서 죽으면 종료 코드 2 로 갈라진다, #760).
                let cs = match klaw_rec::recpkl::ctx_sig(&l, Some(&chains), ord_deleg.as_ref()) {
                    Ok(cs) => cs,
                    Err(_) => return Some((lid, RecScanAction::TodoPlain)),
                };
                let sig = klaw_rec::recpkl::P::Str(format!(
                    "{}{}",
                    sem::law_input_sig(&l),
                    opt_sig_text(&rec_sig)
                ));
                let hit = default_tbl_ok
                    && rec_hit(vol, &idx, &rec_dir, &sem_dir, &lid, ver, &sha, &cs, &sig);
                let is_todo = match &given {
                    Some(g) => g.contains(&lid) || !hit,
                    None => !hit,
                };
                let act = if !is_todo {
                    RecScanAction::Hit
                } else if !vol {
                    RecScanAction::TodoMeta((sha, cs, sig))
                } else {
                    RecScanAction::TodoDrop
                };
                Some((lid, act))
            },
            |(lid, act)| {
                all_ids.insert(lid.clone());
                match act {
                    RecScanAction::Hit => {}
                    RecScanAction::TodoMeta(m) => {
                        rec_meta.insert(lid.clone(), m);
                        order.push(lid.clone());
                        rec_todo.insert(lid);
                    }
                    RecScanAction::TodoDrop => {
                        if idx.map.contains_key(&lid) {
                            rec_drop.push(lid.clone());
                        }
                        order.push(lid.clone());
                        rec_todo.insert(lid);
                    }
                    RecScanAction::TodoPlain => {
                        order.push(lid.clone());
                        rec_todo.insert(lid);
                    }
                }
            },
        )
        .unwrap_or_else(|e| die(&e));
        scan.warn(&laws_path);
        if let Some(p) = o.get("rec-todo-out") {
            write_file(p, pyjson::std_string(&json!(order)).as_bytes());
        }
        rec_index = Some(idx);
    }
    let knp = o
        .get("knp")
        .map(|p| klaw_rec::read_knp(Path::new(p)).unwrap_or_else(|e| die(&format!("knp: {e}"))));
    // --kiwi-model (klaw-knp): 표 없이 명사구 층을 그 자리에서 분석. --knp-templates 는 분석한 글의 템플릿(_knp_cache.pkl 용)
    let mut knp = knp.or_else(|| klaw_rec::live_knp(&o).unwrap_or_else(|e| die(&e)));
    // 템플릿은 다시 분석하는 법령에서 부른 글만(파이썬은 레코드 캐시를 쓰는 법령에서 analyze 를 부르지 않는다)
    if rec_ver.is_some() {
        if let Some(lv) = knp.as_mut().and_then(|k| k.live.as_mut()) {
            if lv.keep.is_none() {
                lv.keep = Some(rec_todo.clone());
            }
        }
    }
    // --knp-collect (통합용): 명사구 표를 보지 않고 law_records 가 knp.analyze 를 부를 주어 글(run_sem 과 준용 치환 뒤)을 모은다.
    // 이때 레코드·coverage 의 명사구 칸은 층이 꺼진 것처럼 나오므로, 부르는 쪽은 표를 만든 뒤 --knp 로 다시 돌린다.
    if o.contains_key("knp-collect") {
        klaw_rec::rec::KNP_COLLECT.set(Default::default()).unwrap();
    }

    // 준용 전파 대상 법령 집합을 미리 계산해 run_sem 단일 패스 중에 함께 수집한다 (별도 5번째 파일 재스캔 제거).
    // 버린 간선 수는 표준 오류 경고로만 남기지 않고 coverage.json 에도 적는다 (#846).
    let mut jy_edge_stats: Option<Value> = None;
    let jy_edges_opt: Option<Vec<Value>> = o.get("junyong").map(|jp| {
        let jy = read_jsonl(jp).unwrap_or_else(|e| die(&format!("junyong: {e}")));
        let byid: HashSet<String> = briefs
            .iter()
            .filter(|l| !l.context)
            .map(|l| l.id.clone())
            .collect();
        let (edges, erep) =
            junyong::edges_reported(&jy, &byid).unwrap_or_else(|e| die(&format!("junyong: {e}")));
        erep.warn();
        jy_edge_stats = Some(json!({
            "rows": jy.len(),
            "kept": edges.len(),
            "no_subs": erep.no_subs,
            "outside": erep.outside,
            "cyclic": erep.cyclic
        }));
        edges
    });
    let need_src: HashSet<String> = jy_edges_opt
        .as_ref()
        .map(|es| {
            es.iter()
                .filter_map(|j| j.get("src").and_then(|v| v.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let need_dst: HashSet<String> = jy_edges_opt
        .as_ref()
        .map(|es| {
            es.iter()
                .filter_map(|j| j.get("dst").and_then(|v| v.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let mut src_laws: HashMap<String, Value> = HashMap::new();
    let mut dst_expired: HashMap<String, Vec<klaw_rec::rec::ExpRow>> = HashMap::new();

    // 2. run_sem: 법령마다 sem 캐시·분석·레코드, 부모는 법령 순서로 합친다
    // 샤드는 임시 디렉터리에 쓰고 끝까지 성공했을 때만 out/shards 로 원자적으로 바꿔 끼운다 (#915).
    // 곧바로 out/shards 에 배치마다 쓰면 중간 종료 시 부분 샤드가 완성처럼 남는다.
    let sd_final = out.join("shards");
    cleanup_shard_leftovers(&out, &sd_final);
    let sd = out.join(format!(".shards.tmp.{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&sd);
    std::fs::create_dir_all(&sem_dir)
        .unwrap_or_else(|e| die(&format!("{}: {e}", sem_dir.display())));
    std::fs::create_dir_all(&sd).unwrap_or_else(|e| die(&format!("{}: {e}", sd.display())));
    let code_delta_arg = o.get("code-delta").cloned().or_else(|| {
        std::env::var("KLAW_SEM_CODE_DELTA")
            .ok()
            .filter(|s| !s.trim().is_empty())
    });
    sem::prepare_sem_dir_for_run(
        &sem_dir,
        &version,
        code_delta_arg.as_deref().map(Path::new),
    )
    .unwrap_or_else(|e| die(&format!("code-delta: {e}")));
    let _unit_cas_batch = sem::begin_unit_cas_batch(&sem_dir);
    let rec_out = match &rec_ver {
        Some(ver) if !o.contains_key("knp-collect") => Some(sem::RecOut {
            dir: &rec_dir,
            ver,
            todo: &rec_todo,
        }),
        _ => None,
    };
    let writing_rec = rec_out.is_some();
    let want_penalty = o.contains_key("penalty") || o.contains_key("penalty-stats");
    let env = Env {
        sem_dir: &sem_dir,
        version: &version,
        style,
        chains: Some(&chains),
        knp: knp.as_ref(),
        ord_deleg: ord_deleg.as_ref(),
        rec: rec_out,
        compute_penalty: want_penalty,
    };
    let mut precomputed_penalty: HashMap<String, (Vec<Value>, Counter)> = HashMap::new();
    struct ShardWriter {
        file_name: String,
        inner: BufWriter<File>,
        hasher: sha2::Sha256,
        rows: u64,
        byte_len: u64,
    }
    let mut files: HashMap<(&'static str, u32), ShardWriter> = HashMap::new();
    let mut sem_manifest_entries: Vec<klaw_sem::manifest::SemManifestEntry> = Vec::new();
    let mut total = Total::default();
    let mut errors: IndexMap<String, String> = IndexMap::new();
    let (mut cached_n, mut n_laws, mut n_typing) = (0u64, 0u64, 0u64);
    let mut typing_out: Option<BufWriter<File>> = o
        .get("typing")
        .map(|p| BufWriter::new(File::create(p).unwrap_or_else(|e| die(&format!("{p}: {e}")))));

    let gpu_active = ksem_front::gpu_mode_active();
    let rec_todo_ref = &rec_todo;
    let rec_ver_active = rec_ver.is_some();
    let sem_dir_ref = &sem_dir;
    let rec_dir_ref = &rec_dir;
    let ord_err_ref = &ord_err_map;

    // (lid, worker 결과, dst 만료, src 법령, 조례 위임 추출 오류, 법령 수에 셀지)
    // 문맥 전용 법령은 추출 오류가 있을 때만 오류 순서대로 남기고 법령 수에는 세지 않는다 (#816).
    let map_law = |l: Value| {
        let lid = klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null));
        if is_ctx(&l) {
            return ord_err_ref
                .get(&lid)
                .map(|msg| (lid, None, None, None, Some(msg.clone()), false));
        }
        if let Some(msg) = ord_err_ref.get(&lid) {
            // 추출만 실패하고 문장 분석은 통과하는 법령이 `sem/<id>.jsonl`·`_rec/<id>.pkl` 캐시를 남기거나
            // 샤드·typing·통계에 섞이지 않도록 본 처리를 건너뛰고 옛 캐시를 지운다 (#816).
            if klaw_sem::check_law_id(&lid).is_ok() {
                let _ = std::fs::remove_file(sem_dir_ref.join(format!("{lid}.jsonl")));
                let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(rec_dir_ref, &lid));
            }
            return Some((lid, None, None, None, Some(msg.clone()), true));
        }
        let w = sem::worker(&l, &env);
        let exp_opt = if need_dst.contains(&lid) {
            match klaw_rec::rec::parse_expired(l.get("expired")) {
                Ok(v) if v.is_empty() => None,
                Ok(v) => Some(v),
                // 만료 표 모양 오류는 법령 오류로 드러낸다 (#821).
                Err(e) => return Some((lid, None, None, None, Some(e), true)),
            }
        } else {
            None
        };
        let src_opt = if need_src.contains(&lid) {
            Some(l)
        } else {
            None
        };
        Some((lid, Some(w), exp_opt, src_opt, None, true))
    };

    let consume_law = |(lid, w, exp_opt, src_opt, ord_err, count_law): (
        String,
        Option<sem::WorkOut>,
        Option<Vec<klaw_rec::rec::ExpRow>>,
        Option<Value>,
        Option<String>,
        bool,
    )| {
        if let Some(exp) = exp_opt {
            dst_expired.insert(lid.clone(), exp);
        }
        if let Some(sl) = src_opt {
            src_laws.insert(lid.clone(), sl);
        }
        if count_law {
            n_laws += 1;
        }
        if let Some(msg) = ord_err {
            errors.insert(lid, msg);
            return;
        }
        let w = w.expect("추출 오류가 아니면 worker 결과가 있다");
        if let Some(e) = w.err {
            errors.insert(lid, e);
            return;
        }
        cached_n += w.cached as u64;
        match w.sem_meta {
            Some(m) => sem_manifest_entries.push(m),
            None => {
                errors.insert(
                    lid,
                    "sem_meta 누락: 매니페스트 무결성 위반 (INV-02/05)".to_string(),
                );
                return;
            }
        }
        if let Some(pen_pair) = w.penalty {
            precomputed_penalty.insert(lid.clone(), pen_pair);
        }
        total
            .absorb(w.st.as_ref().unwrap())
            .unwrap_or_else(|e| die(&e));
        for (nm, nx) in w.expired {
            if nx > 0 {
                *total.expired.entry(nm.to_string()).or_insert(0) += nx;
            }
        }
        for (kind, n, b) in w.shard_lines {
            use sha2::Digest as _;
            let f = files.entry((kind, n)).or_insert_with(|| {
                let file_name = format!("{kind}-{n:02}.jsonl");
                let inner = BufWriter::new(File::create(sd.join(&file_name)).expect("shard"));
                ShardWriter {
                    file_name,
                    inner,
                    hasher: sha2::Sha256::new(),
                    rows: 0,
                    byte_len: 0,
                }
            });
            f.hasher.update(&b);
            f.byte_len += b.len() as u64;
            f.rows += b.iter().filter(|&&c| c == b'\n').count() as u64;
            f.inner.write_all(&b).unwrap();
        }
        for t in w.typing {
            n_typing += 1;
            if let Some(f) = typing_out.as_mut() {
                f.write_all(&pyjson::line(&t, Style::Std)).unwrap();
            }
        }
    };

    let scan = if gpu_active {
        for_each_law_gpu_batch(
            &laws_path,
            window,
            |laws| {
                let mut texts = Vec::new();
                let mut items = Vec::new();
                for l in laws {
                    if is_ctx(l) {
                        continue;
                    }
                    let lid = klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null));
                    if ord_err_ref.contains_key(&lid) {
                        continue;
                    }
                    let skip_cached = if rec_ver_active {
                        !sem::volatile(l) && !rec_todo_ref.contains(&lid)
                    } else {
                        sem_dir_ref.join(format!("{lid}.jsonl")).exists()
                    };
                    if !skip_cached {
                        collect_cleaned_units_for_gpu(l, &mut texts, &mut items);
                    }
                }
                if !texts.is_empty() || !items.is_empty() {
                    let _ = ksem_front::prewarm_earley_for_cleaned_units(&texts, &items);
                }
            },
            map_law,
            consume_law,
        )
    } else {
        for_each_law_par_map(&laws_path, window, map_law, consume_law)
    }
    .unwrap_or_else(|e| die(&e));
    scan.warn(&laws_path);
    ksem_front::shutdown_gpu_worker();
    for (lid, msg) in &ord_err_map {
        errors.entry(lid.clone()).or_insert_with(|| msg.clone());
    }
    let n_shard_files = files.len();
    let mut shard_manifest_entries: Vec<klaw_sem::manifest::ShardManifestEntry> =
        Vec::with_capacity(n_shard_files);
    for (_, mut f) in files {
        use sha2::Digest as _;
        f.inner.flush().unwrap();
        shard_manifest_entries.push(klaw_sem::manifest::ShardManifestEntry {
            shard_file: f.file_name,
            sha256: klaw_sem::manifest::sha256_hex_digest(&f.hasher.finalize()),
            rows: f.rows,
            byte_len: f.byte_len,
        });
    }
    if let Some(mut f) = typing_out {
        f.flush().unwrap();
    }
    // 샤드 쓰기가 끝났다. 뒤따르는 준용 전파가 out/shards 를 직접 읽고 고치므로 여기서
    // 원자적으로 바꿔 끼운다 (#915). 완료 표식은 모든 후처리와 오류 검사가 끝난 뒤에만 남긴다.
    if let Err(e) = publish_shards(&out, &sd_final, &sd) {
        let _ = std::fs::remove_dir_all(&sd);
        die(&e);
    }
    let t_sem = t0.elapsed().as_secs_f64();
    // 레코드 캐시 색인: 다시 분석해 성공한 volatile 아닌 법령만 넣고, 실패한 법령의 구버전 레코드 캐시·색인은 즉시 제거한다 (#490).
    // 입력에서 사라진 법령의 색인 항목과 레코드 파일도 함께 정리한다 (#760).
    if let (true, Some(idx0)) = (writing_rec, rec_index.take()) {
        // 내 변경을 삽입·삭제로 모아 둔다. 저장할 때 잠금 아래에서 최신 색인을
        // 다시 읽어 합치므로, 병렬 실행이 그 사이 넣은 항목을 덮어쓰지 않는다.
        let mut drops: Vec<String> = Vec::new();
        let mut inserts: Vec<(String, klaw_rec::recpkl::P)> = Vec::new();
        for lid in rec_drop.drain(..) {
            let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(&rec_dir, &lid));
            drops.push(lid);
        }
        for (lid, (sha, cs, sig)) in rec_meta.drain(..) {
            if !errors.contains_key(&lid) {
                inserts.push((lid, klaw_rec::recpkl::P::Tuple(vec![sha, cs, sig])));
            } else {
                let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(&rec_dir, &lid));
                drops.push(lid);
            }
        }
        for lid in errors.keys() {
            let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(&rec_dir, lid));
            drops.push(lid.clone());
        }
        // 영속 캐시를 out/sem 심링크로 공유하는 빌드라면 내 입력에 없는 법령의 레코드를 지우지
        // 않는다. 부분 입력 빌드가 다른 빌드가 쓰는 공용 캐시를 비워 버리기 때문이다 (#911).
        let shared_sem = std::fs::symlink_metadata(&sem_dir)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        if !drops.is_empty() || !inserts.is_empty() || !shared_sem {
            let _index_lock = lock_rec_index(&sem_dir);
            let mut idx = match klaw_rec::recpkl::Index::try_load(&rec_index_path, &idx0.ver) {
                Ok(i) => i,
                Err(e) => {
                    eprintln!("klaw-sem: rec index 경고: {e} — 색인을 새로 씁니다");
                    klaw_rec::recpkl::Index {
                        ver: idx0.ver.clone(),
                        map: Default::default(),
                    }
                }
            };
            let mut dirty = false;
            for lid in &drops {
                if idx.map.shift_remove(lid).is_some() {
                    dirty = true;
                }
            }
            for (lid, v) in inserts {
                if idx.map.get(&lid) != Some(&v) {
                    idx.map.insert(lid, v);
                    dirty = true;
                }
            }
            if !shared_sem {
                let gone: Vec<String> = idx
                    .map
                    .keys()
                    .filter(|k| !all_ids.contains(*k))
                    .cloned()
                    .collect();
                for lid in gone {
                    let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(&rec_dir, &lid));
                    idx.map.shift_remove(&lid);
                    dirty = true;
                }
            }
            if dirty {
                idx.save(&rec_index_path)
                    .unwrap_or_else(|e| die(&format!("rec index: {e}")));
            }
        }
    }
    if let (Some(p), Some(k)) = (o.get("knp-templates"), knp.as_ref()) {
        k.write_templates(Path::new(p))
            .unwrap_or_else(|e| die(&format!("knp-templates: {e}")));
    }

    // 3. propagate_junyong (법령 단위 오류가 없을 때만 수행하고, 오류가 있으면 coverage·report 기록 후 실패 종료)
    let mut n_moved = 0u64;
    if errors.is_empty() {
        if let Some(edges) = jy_edges_opt {
            let knp_sig = if let Some(kp) = o.get("knp") {
                let mut h = sha2::Sha256::new();
                use sha2::Digest as _;
                if let Ok(mut f) = File::open(kp) {
                    let _ = std::io::copy(&mut f, &mut h);
                } else {
                    h.update(kp.as_bytes());
                }
                let d = h.finalize();
                let mut hex = String::from("table:");
                for b in &d[..16] {
                    use std::fmt::Write as _;
                    let _ = write!(&mut hex, "{b:02x}");
                }
                hex
            } else if let Some(km) = o.get("kiwi-model") {
                format!("live:{km}:{}", o.get("rec-ver").map_or("", String::as_str))
            } else {
                format!("none:{}", o.get("rec-ver").map_or("", String::as_str))
            };
            let jy_cache_path: Option<PathBuf> = if o.contains_key("knp-collect") {
                None
            } else if let Some(jc) = o.get("junyong-cache") {
                Some(PathBuf::from(jc))
            } else if rec_ver.is_some() {
                Some(sem_dir.join("_junyong"))
            } else {
                None
            };
            let jenv = junyong::JunyongEnv {
                out: &out,
                style,
                chains: Some(&chains),
                ord_deleg: ord_deleg.as_ref(),
                knp: knp.as_ref(),
                cache_dir: jy_cache_path.as_deref(),
                knp_sig: &knp_sig,
            };
            let rep = junyong::propagate_reported(&edges, &src_laws, &dst_expired, &jenv)
                .unwrap_or_else(|e| die(&format!("propagate_junyong: {e}")));
            rep.warn();
            n_moved = rep.moved;
        } else {
            let stale_audit = out.join("junyong_audit.jsonl");
            if stale_audit.exists() {
                let _ = std::fs::remove_file(&stale_audit);
            }
        }
    }

    // 4. coverage
    let mut rep = coverage(&total, &errors, &version, knp.is_some()).unwrap_or_else(|e| die(&e));
    if let Some(js) = &jy_edge_stats {
        if let Some(ro) = rep.as_object_mut() {
            ro.insert("junyong_edges".into(), js.clone());
        }
    }
    if let Some(p) = o.get("coverage") {
        write_file(p, &pyjson::indent1(&rep));
    }

    // 5. penalty_targets (norm_checks 단계가 쓰는 것; 법령 단위 오류가 있으면 건너뛰어 잔존 캐시 참조 크래시를 막고 exit(1)로 진단 종료)
    // 건너뛸 때는 옛 산출물을 지워 소비자가 낡은 결과를 읽지 않게 한다 (#760).
    let mut pen = Value::Null;
    if errors.is_empty() && (o.contains_key("penalty") || o.contains_key("penalty-stats")) {
        let (n, st) = run_penalty_with_cache(
            &briefs,
            &sem_dir,
            window,
            o.get("penalty").map(|s| s.as_str()),
            o.get("penalty-stats").map(|s| s.as_str()),
            Some(precomputed_penalty),
        )
        .unwrap_or_else(|e| die(&e));
        pen = json!({"rows": n, "stats": st});
    } else if !errors.is_empty() {
        clear_stale_outputs(&o, &["penalty", "penalty-stats"]);
    }
    let ps = sem::phase_stats();
    let report = json!({
        "laws": n_laws,
        "cached": cached_n,
        "errors": errors.len(),
        "typing": n_typing,
        "junyong_moved": n_moved,
        "units": rep["units"],
        "parsed": rep["parsed"],
        "penalty": pen,
        "sem_seconds": (t_sem * 1000.0).round() / 1000.0,
        "phase_ms": ps.to_json_ms(),
        "norm_sent_cache": {"hits": ps.norm_cache_hits, "misses": ps.norm_cache_misses},
        "gpu": ksem_front::gpu_earley_stats_json(),
    });
    if let Some(p) = o.get("knp-collect") {
        let mut v: Vec<String> = klaw_rec::rec::KNP_COLLECT
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .drain()
            .collect();
        v.sort();
        let body: String = v
            .iter()
            .map(|t| pyjson::std_string(&Value::String(t.clone())) + "\n")
            .collect();
        write_file(p, body.as_bytes());
    }
    if let Some(p) = o.get("report") {
        write_file(p, pyjson::std_string(&report).as_bytes());
    }
    eprintln!("klaw-sem: {}", pyjson::std_string(&report));
    if !errors.is_empty() {
        let sample: Vec<String> = errors
            .iter()
            .take(10)
            .map(|(lid, err)| format!("{lid}: {err}"))
            .collect();
        eprintln!(
            "klaw-sem: {}개 법령 후처리 실패 (표본 {}건): {}",
            errors.len(),
            sample.len(),
            sample.join("; ")
        );
        std::process::exit(1);
    }
    // 모든 후처리와 오류 검사가 끝났다. 건수 대조(`INV-02`) 후 결정적 머클 매니페스트를 원자적으로 기록한다 (#35).
    if sem_manifest_entries.len() as u64 != n_laws {
        die(&format!(
            "sem manifest 건수 불일치: entries={} != n_laws={n_laws} (INV-02)",
            sem_manifest_entries.len()
        ));
    }
    let shared_sem_manifest = std::fs::symlink_metadata(&sem_dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    if shared_sem_manifest {
        eprintln!(
            "klaw-sem: 경고: 공용 심볼릭 링크 sem 디렉터리({}) 감지 — 부분 덮어쓰기 방지를 위해 sem/_manifest.jsonl 방출을 건너뜁니다",
            sem_dir.display()
        );
    } else {
        match klaw_sem::manifest::sem_dir_matches_entries(&sem_dir, &sem_manifest_entries) {
            Ok(true) => {
                if let Err(e) =
                    klaw_sem::manifest::write_sem_manifest(&sem_dir, sem_manifest_entries)
                {
                    die(&format!("sem manifest: {e}"));
                }
            }
            Ok(false) => {
                let stale = sem_dir.join(klaw_sem::manifest::SEM_MANIFEST_FILE);
                let _ = std::fs::remove_file(&stale);
                eprintln!(
                    "klaw-sem: 경고: 부분 입력 실행 감지(디스크 sem/*.jsonl 집합과 실행 {}건 불일치) — 낡은 sem/_manifest.jsonl 을 제거하고 건너뜁니다",
                    n_laws
                );
            }
            Err(e) => die(&format!("sem manifest 디렉터리 대조 실패: {e}")),
        }
    }
    let final_shard_files: usize = if n_moved > 0 {
        // 준용 전파가 샤드를 수정한 경우 최종 디스크 상태와 100% 일치하도록 갱신하고 실제 샤드 파일 수를 동기화한다.
        match klaw_sem::manifest::build_shards_manifest_from_dir(&sd_final) {
            Ok((_, entries)) => entries.len(),
            Err(e) => die(&format!("shards manifest: {e}")),
        }
    } else {
        let cnt = shard_manifest_entries.len();
        if let Err(e) = klaw_sem::manifest::write_shards_manifest(&sd_final, shard_manifest_entries)
        {
            die(&format!("shards manifest: {e}"));
        }
        cnt
    };
    // 완료 표식을 남긴다: klaw-build outputs_ready 가
    // 부분 샤드를 완성으로 보지 않게 한다 (#915).
    if let Err(e) = write_shards_complete(&sd_final, n_laws, final_shard_files) {
        die(&e);
    }
}

/// 지난 실행이 남긴 샤드 임시·백업 디렉터리를 정리한다 (#915 리뷰 후속).
/// 살아 있는 다른 프로세스의 잔재는 건드리지 않고, out/shards 가 없는데 백업만
/// 남아 있으면(교체·롤백 동시 실패) 지우지 말고 그 백업을 복원한다.
fn cleanup_shard_leftovers(out: &Path, final_dir: &Path) {
    let Ok(rd) = std::fs::read_dir(out) else {
        return;
    };
    let mut olds: Vec<PathBuf> = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let is_tmp = name.starts_with(".shards.tmp.");
        let is_old = name.starts_with(".shards.old.");
        if !is_tmp && !is_old {
            continue;
        }
        let pid = name.rsplit('.').next().and_then(|s| s.parse::<u32>().ok());
        if pid.is_some_and(|pid| pid != std::process::id() && pid_alive(pid)) {
            continue;
        }
        if is_old {
            olds.push(e.path());
        } else {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
    olds.sort();
    let mut restored = false;
    for old in olds {
        if !final_dir.exists() && !restored {
            match std::fs::rename(&old, final_dir) {
                Ok(()) => restored = true,
                Err(e) => eprintln!(
                    "옛 샤드 백업 복원 실패({} → {}: {e}) — 백업을 남긴다",
                    old.display(),
                    final_dir.display()
                ),
            }
        } else if final_dir.exists() {
            let _ = std::fs::remove_dir_all(&old);
        }
    }
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// 완료된 임시 샤드 디렉터리를 out/shards 로 바꿔 끼운다 (#915).
/// 호출 전에 샤드 쓰기가 모두 끝나 있어야 한다(준용 전파는 out/shards 를 직접 읽고 고친다).
fn publish_shards(out: &Path, final_dir: &Path, tmp_dir: &Path) -> Result<(), String> {
    let backup = out.join(format!(".shards.old.{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&backup);
    let had_old = final_dir.exists();
    if had_old {
        std::fs::rename(final_dir, &backup)
            .map_err(|e| format!("{} → {}: {e}", final_dir.display(), backup.display()))?;
    }
    if let Err(e) = std::fs::rename(tmp_dir, final_dir) {
        if had_old {
            if let Err(re) = std::fs::rename(&backup, final_dir) {
                return Err(format!(
                    "{} → {}: {e}; 옛 샤드 복원도 실패({} → {}: {re}) — 백업을 지우지 않고 남긴다",
                    tmp_dir.display(),
                    final_dir.display(),
                    backup.display(),
                    final_dir.display()
                ));
            }
        }
        return Err(format!(
            "{} → {}: {e}",
            tmp_dir.display(),
            final_dir.display()
        ));
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&backup);
    }
    Ok(())
}

/// 샤드 디렉터리에 완료 표식을 남긴다 (#915).
fn write_shards_complete(dir: &Path, n_laws: u64, n_shard_files: usize) -> Result<(), String> {
    use std::io::Write;
    let marker = dir.join(".complete");
    let body = format!("{{\"laws\": {n_laws}, \"files\": {n_shard_files}}}\n");
    let mut f = File::create(&marker).map_err(|e| format!("{}: {e}", marker.display()))?;
    f.write_all(body.as_bytes())
        .and_then(|_| f.sync_data())
        .map_err(|e| format!("{}: {e}", marker.display()))?;
    Ok(())
}

/// `--cache-sig` 출력 JSON (`#38` / `#54` N5).
/// `data_hashes.kb_term_rules` 는 의도적으로 `code_ver::rules_ver` 2축 버전의 우측 축과 동일한
/// 정준 16자리 `rules_ver`(`rules_ver_from_kb_bytes`)를 방출해 `klaw-build` 의 버전 조립과 1:1 정합시킨다.
fn cache_sig_json() -> String {
    let data_hashes = match ksem_front::kterm::active_rules_bytes() {
        Some(kb) => json!({ "kb_term_rules": klaw_sem::rules_ver_from_kb_bytes(&kb) }),
        None => json!({}),
    };
    serde_json::to_string(&json!({
        "bin": "klaw-sem",
        "schema": 1,
        "code_sem_hash": env!("KLAW_SEM_CODE_SEM_HASH"),
        "sub_hashes": {
            "chains": env!("KLAW_SEM_SUB_CHAINS_HASH"),
            "junyong": env!("KLAW_SEM_SUB_JUNYONG_HASH"),
            "penalty": env!("KLAW_SEM_SUB_PENALTY_HASH"),
            "rec": env!("KLAW_SEM_SUB_REC_HASH"),
            "worker": env!("KLAW_SEM_SUB_WORKER_HASH"),
        },
        "data_hashes": data_hashes,
    }))
    .expect("cache_sig_json serialize")
}

fn main() {
    // `std::env::args()` 는 비UTF-8 인자에서 패닉한다. 명시 오류(종료 코드 2)로 바꾼다 (#904).
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| match a.into_string() {
            Ok(s) => s,
            Err(os) => die(&format!(
                "인자가 UTF-8 이 아닙니다: {}",
                os.to_string_lossy()
            )),
        })
        .collect();
    let cmd = args.first().cloned().unwrap_or_else(|| die(USAGE));
    if cmd == "--cache-sig" {
        if args.len() != 1 {
            die("--cache-sig 는 추가 인자를 받지 않습니다");
        }
        println!("{}", cache_sig_json());
        return;
    }
    let opts_of = |spec: &[(&str, bool)]| opts(&args[1..], spec).unwrap_or_else(|e| die(&e));
    match cmd.as_str() {
        "run" => cmd_run(opts_of(run_spec())),
        "ord-deleg" => {
            let o = opts_of(ORD_DELEG_OPTS);
            let laws_path = o.get("laws").unwrap_or_else(|| die("--laws"));
            let out = PathBuf::from(o.get("out").unwrap_or_else(|| die("--out")));
            let (_, ord_errs) = write_ord_deleg(laws_path, &out).unwrap_or_else(|e| die(&e));
            if !ord_errs.is_empty() {
                exit_ord_deleg_errors(&ord_errs);
            }
        }
        "chains" => {
            let o = opts_of(chains_spec());
            let briefs = read_briefs(o.get("laws").unwrap_or_else(|| die("--laws")))
                .unwrap_or_else(|e| die(&e));
            let pairs = ref_pairs(o.get("refs").unwrap_or_else(|| die("--refs")))
                .unwrap_or_else(|e| die(&e));
            let (ch, rep) = delegation_chains_with_report(&briefs, pairs);
            rep.warn();
            let s = pyjson::std_string(&Value::Object(ch));
            match o.get("out") {
                Some(p) => write_file(p, s.as_bytes()),
                None => println!("{s}"),
            }
        }
        "penalty" => {
            let o = opts_of(penalty_spec());
            let nthreads = threads(&o).unwrap_or_else(|e| die(&e));
            init_pool(nthreads);
            let briefs = read_briefs(o.get("laws").unwrap_or_else(|| die("--laws")))
                .unwrap_or_else(|e| die(&e));
            let sem_dir = PathBuf::from(o.get("sem-dir").unwrap_or_else(|| die("--sem-dir")));
            let (n, st) = run_penalty_with_cache(
                &briefs,
                &sem_dir,
                nthreads * 8,
                o.get("out").map(|s| s.as_str()),
                o.get("stats").map(|s| s.as_str()),
                None,
            )
            .unwrap_or_else(|e| die(&e));
            eprintln!(
                "klaw-sem penalty: rows={n} stats={}",
                pyjson::std_string(&st)
            );
        }
        "version" => {
            let o = opts_of(VERSION_OPTS);
            let v = klaw_sem::version_from_dir(Path::new(
                o.get("ksem-dir").unwrap_or_else(|| die("--ksem-dir")),
            ))
            .unwrap_or_else(|e| die(&format!("ksem-dir: {e}")));
            println!("{v}");
        }
        _ => die(USAGE),
    }
}

#[cfg(test)]
mod tests;
