//! klaw-sem: 문장층 단계 실행기.
//!
//!   klaw-sem run --laws LAWS.jsonl --out OUT (--version V | --ksem-dir DIR) [--refs REFS.jsonl | --chains CHAINS.json]
//!                [--junyong JUNYONG.jsonl [--junyong-cache DIR]] [--knp KNP.jsonl] [--json orjson|std] [--jobs N] [--window N]
//!                [--coverage FILE] [--typing FILE] [--report FILE] [--chains-out FILE] [--knp-collect FILE]
//!                [--kiwi-model DIR] [--kiwi-lib FILE] [--knp-templates FILE] [--knp-keep IDS.json]
//!                [--penalty FILE] [--penalty-stats FILE] [--ord-deleg FILE]
//!                [--rec-ver JSON [--rec-todo IDS.json] [--rec-todo-out FILE]]
//!   klaw-sem run --laws LAWS.jsonl --out OUT --ord-deleg-only (다른 run 옵션과 함께 쓸 수 없음)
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

/// `run` 의 배타 옵션: `--ord-deleg-only` 단독 추출, `--version`/`--ksem-dir`,
/// `--chains`/`--refs` (#760·#19). 단독 추출은 `--laws`·`--out` 만 받는다. 함께 준
/// 다른 run 옵션을 침묵으로 무시하면 전체 실행인 줄 아는 호출자가 낡은 sem 산출물을
/// 그대로 소비하므로, 무시될 옵션을 옵션표 순서로 밝혀 거부한다(INV-05·INV-06).
fn validate_run(o: &Opts) -> Result<(), String> {
    if o.contains_key("ord-deleg-only") {
        let extra: Vec<String> = RUN_OPTS
            .iter()
            .filter(|(name, _)| {
                !matches!(*name, "laws" | "out" | "ord-deleg-only") && o.contains_key(*name)
            })
            .map(|(name, _)| format!("--{name}"))
            .collect();
        if !extra.is_empty() {
            return Err(format!(
                "--ord-deleg-only 와 함께 쓸 수 없는 옵션: {}",
                extra.join(", ")
            ));
        }
    }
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

/// 법령을 병렬 분석하는 기본 배치 크기. 배치마다 가장 큰 법령이 끝날 때까지 나머지 스레드가 놀고
/// 디스크 확정도 배치마다 기다리므로 크게 잡는다 (#66).
const RUN_BATCH: usize = 1024;
/// 한 배치에 함께 올리는 법령 줄 바이트 상한. 큰 법령이 몰려도 메모리가 배치 개수에 비례해 늘지 않게 한다.
const RUN_BATCH_BYTES: usize = 64 * 1024 * 1024;

/// `items` 를 순서대로 `max_len` 건, `max_bytes` 바이트 이하의 배치로 자른다.
/// 하나가 상한보다 크면 그 하나만 담은 배치가 된다.
fn batches_by_bytes<T>(
    items: &[T],
    max_len: usize,
    max_bytes: usize,
    bytes_of: impl Fn(&T) -> usize,
) -> Vec<&[T]> {
    let (mut out, mut start, mut sum) = (Vec::new(), 0, 0usize);
    for (i, it) in items.iter().enumerate() {
        let b = bytes_of(it);
        if i > start && (i - start >= max_len || sum.saturating_add(b) > max_bytes) {
            out.push(&items[start..i]);
            (start, sum) = (i, 0);
        }
        sum = sum.saturating_add(b);
    }
    if start < items.len() {
        out.push(&items[start..]);
    }
    out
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

/// 감싸기 줄의 `err` 가 실제 오류를 뜻하는지 판정한다 (#19).
/// 생산자는 성공 줄에 `err: null` 을 쓰므로 null·빈 문자열·`false`·`0`·빈 배열/객체는
/// 오류 없음으로 본다. 그 밖의 값(비어 있지 않은 문자열, `true`, 0 아닌 수, 비어 있지
/// 않은 배열/객체)은 오류 사유로 돌려준다. 법령이 함께 있어도 이 사유를 버리면
/// 부분 실패한 법령이 정상으로 채택되므로, 호출부는 오류 줄로 세야 한다.
fn wrapper_err(v: &Value) -> Option<String> {
    match v.get("err") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => None,
        // `klaw_rec::util::truthy` 와 일치하도록 빈 문자열(`""`)만 거짓으로 두고 공백 문자열(`"   "`)은 오류로 본다 (#143 NB-1).
        Some(Value::String(s)) if s.is_empty() => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => None,
        Some(Value::Array(a)) if a.is_empty() => None,
        Some(Value::Object(o)) if o.is_empty() => None,
        Some(x) => Some(pyjson::std_string(x)),
    }
}

fn ensure_law_object(path: &str, n: usize, law: Value) -> Result<LawLine, String> {
    if !law.is_object() {
        return Err(format!(
            "laws {}:{}: 법령 줄이 JSON 객체가 아닙니다: {law}",
            path,
            n + 1
        ));
    }
    Ok(LawLine::Law(law))
}

fn parse_law_line(path: &str, n: usize, l: &str) -> Result<LawLine, String> {
    if l.trim().is_empty() {
        return Ok(LawLine::Blank);
    }
    let v: Value =
        serde_json::from_str(l).map_err(|e| format!("law json ({path}:{}): {e}", n + 1))?;
    if !v.is_object() {
        return ensure_law_object(path, n, v);
    }
    if v.get("file").is_some() && (v.get("law").is_some() || v.get("err").is_some()) {
        let file = v
            .get("file")
            .and_then(|x| x.as_str())
            .unwrap_or("(file 없음)")
            .to_string();
        // `err` 가 있는 감싸기 줄(`law` 누락 포함)은 오류를 버리고 법령으로 채택하지 않는다 (#19, #143 NB-1).
        if let Some(err) = wrapper_err(&v) {
            return Ok(LawLine::ErrLine { file, err });
        }
        match v.get("law") {
            Some(Value::Null) | None => Ok(LawLine::ErrLine {
                file,
                err: String::new(),
            }),
            Some(x) => ensure_law_object(path, n, x.clone()),
        }
    } else {
        ensure_law_object(path, n, v)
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
        if !sem::flag_on(art.get("no_sem")) {
            if let Some(at) = art.get("text").and_then(|v| v.as_str()) {
                let ct = ksem_front::clean(at, true);
                if !ct.is_empty() {
                    texts.push(ct);
                }
            }
        }
        if sem::art_no_sem_paras(art) {
            // #103: 이유·전문 항은 분석 대상이 아니므로 프리웜에서도 모으지 않는다.
            continue;
        }
        let Some(paras) = art.get("paras").and_then(|v| v.as_array()) else {
            continue;
        };
        for para in paras {
            if sem::flag_on(para.get("deleted")) || klaw_rec::util::unit_future(para) {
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
                let mut ideleted =
                    sem::flag_on(it.get("deleted")) || klaw_rec::util::unit_future(it);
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
                    if sem::flag_on(sub.get("deleted")) || klaw_rec::util::unit_future(sub) {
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
#[allow(dead_code)]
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
#[allow(dead_code)]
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
    sem::flag_on(l.get("context"))
}

fn brief(l: &Value) -> LawBrief {
    LawBrief::from_value(l, is_ctx(l))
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
        // 비객체 줄(`123`·`"x"`·`[1]`·`true`)은 `get` 이 전부 None 이라
        // `(None, None)` 간선으로 침묵 변환됐다. 모양이 깨진 줄은 오류다 (#19).
        if !v.is_object() {
            return Err(format!(
                "refs {}:{}: 줄이 JSON 객체가 아닙니다: {v}",
                path,
                n + 1
            ));
        }
        // `src` 없는 객체도 같은 `(None, _)` 침묵 변환이다. `dst: null` 은
        // 빈 인용으로 허용하지만 인용 주체(`src`) 없는 줄은 허용하지 않는다 (#19).
        match v.get("src") {
            None | Some(Value::Null) => {
                return Err(format!("refs {}:{}: src 가 없습니다", path, n + 1));
            }
            Some(Value::String(src)) if src.trim().is_empty() => {
                return Err(format!("refs {}:{}: src 가 비어 있습니다", path, n + 1));
            }
            _ => {}
        }
        let g = |k: &str| -> Result<Option<String>, String> {
            match v.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) if s.trim().is_empty() => Err(format!(
                    "refs {}:{}: {k} 가 비어 있습니다 (빈 인용은 null)",
                    path,
                    n + 1
                )),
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
#[allow(dead_code)]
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
        o.get("knp-keep").map(String::as_str),
    )
}

/// 낡은 산출물 파일 하나를 지운다. 없는 파일은 정상(`Ok(false)`)이지만, 그 밖의
/// 삭제 실패는 낡은 결과가 소비자 손에 남는 침묵 오류라 오류로 드러낸다 (#19).
/// `exists()` 로 먼저 거르지 않는다: 끊어진 심볼릭 링크는 `exists()` 가 거짓이라
/// 옛 잔류물이 그대로 남기 때문이다.
fn remove_stale_file(path: &Path) -> Result<bool, String> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!(
            "낡은 산출물 {} 을 지우지 못했습니다: {e}",
            path.display()
        )),
    }
}

/// 이번에 만들지 않은 산출물의 옛 파일을 지운다(소비자가 낡은 결과를 읽지 않게, #760).
/// 삭제 실패를 삼키면 옛 penalty 산출물이 새 실행 결과처럼 읽히므로 오류를 전파한다 (#19).
fn clear_stale_outputs(o: &Opts, keys: &[&str]) -> Result<usize, String> {
    let mut n = 0;
    for k in keys {
        if let Some(p) = o.get(*k) {
            if remove_stale_file(Path::new(p))? {
                n += 1;
            }
        }
    }
    Ok(n)
}

/// 준용을 건너뛴 실행(간선 없음·법령 오류) 뒤 옛 감사 기록을 지운다 (#19).
/// 지우지 못하면 소비자가 낡은 `junyong_audit.jsonl` 을 이번 실행 결과로 읽는다.
fn clear_stale_audit(out: &Path) -> Result<bool, String> {
    remove_stale_file(&out.join("junyong_audit.jsonl"))
}

/// 다음 실행에서 다시 분석할 법령 판정에 쓰는 옵션 서명 글
#[allow(dead_code)]
fn opt_sig_text(sig: &str) -> String {
    format!("|opt:{sig}")
}

/// 샤드 디렉터리에서 지난 실행의 샤드 파일을 지운다(확장자 대소문자 무시, #760).
/// 샤드 종류 접두사(`norm-`·`qty-`·`def-`·`dl-`)를 가진 파일만 지우고, 무관한
/// `*.jsonl` 은 건드리지 않는다 (#856). 항목 읽기 오류는 건너뛰지 않고 전파한다.
/// 지우지 못한 낡은 샤드가 남으면 소비자(`klaw-norm`)가 정규 이름·매니페스트 대조로 드러낸다.
#[allow(dead_code)]
fn cleanup_shards(dir: &Path) -> Result<usize, String> {
    let mut n = 0;
    for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let e = e.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        // 숨김 샤드(.norm-00.jsonl, ..norm-00.jsonl)도 소비자가 거부하는 잔류물이라
        // 선행 점을 모두 떼고 판정한다. 무관한 *.jsonl(keep.jsonl)은 건드리지 않는다.
        let base = name.trim_start_matches('.');
        let is_shard = ["norm-", "qty-", "def-", "dl-"]
            .iter()
            .any(|pre| base.starts_with(pre))
            && base.ends_with(".jsonl");
        if is_shard {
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
#[allow(dead_code)]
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
#[allow(dead_code, clippy::too_many_arguments)]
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
        && !sem::has_unsynced_dir_marker(sem_dir, lid)
        && sem::sem_file_matches_default_table(sem_dir, lid)
        && sem_dir.join(format!("{lid}.jsonl")).exists()
}

struct ScannedLawItem {
    line_scan: klaw_rec::segpack::CachedLawLineScan,
    byte_offset: u64,
    byte_len: usize,
    parsed_law: Option<Value>,
}

enum SinglePassLineOut {
    Blank,
    ErrLine { file: String, err: String },
    Law(ScannedLawItem),
}

const MAX_INMEM_PARSED_LAWS_BYTES: usize = 256 * 1024 * 1024;
const VOLATILE_NEVER_HIT_SIG: &str = "\0volatile_never_hit";

/// 이미 열려 있는 단일 `laws.jsonl` 파일 핸들에서 `(byte_offset, byte_len)` 슬라이스만 읽어 `Value` 로 복원한다 (`File::open` 추가 0회).
fn read_law_slice_from_open_file(
    file: &File,
    laws_path: &str,
    byte_offset: u64,
    byte_len: usize,
) -> Result<Value, String> {
    let mut buf = vec![0u8; byte_len];
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_exact_at(&mut buf, byte_offset)
            .map_err(|e| format!("laws {laws_path} pread @{byte_offset}: {e}"))?;
    }
    #[cfg(not(unix))]
    {
        use std::io::{Read, Seek, SeekFrom};
        let mut cloned = file
            .try_clone()
            .map_err(|e| format!("laws {laws_path}: {e}"))?;
        cloned
            .seek(SeekFrom::Start(byte_offset))
            .map_err(|e| format!("laws {laws_path}: {e}"))?;
        cloned
            .read_exact(&mut buf)
            .map_err(|e| format!("laws {laws_path}: {e}"))?;
    }
    let s = std::str::from_utf8(&buf).map_err(|e| format!("laws {laws_path}: {e}"))?;
    let trimmed = s.trim_end_matches(['\r', '\n']);
    match parse_law_line(laws_path, 0, trimmed)? {
        LawLine::Law(v) => Ok(v),
        _ => Err(format!(
            "laws {laws_path}: 오프셋 {byte_offset} 줄이 법령 객체가 아닙니다"
        )),
    }
}

/// `laws.jsonl` 을 단 1회만 열어 스트리밍 스캔하면서 `prev_line_cache`(`line_sha256`) 적중 줄은
/// 전체 JSON 파싱과 조례 위임 추출을 생략하고, 미스 줄만 병렬 역직렬화해 모든 사전 메타를 한 번에 수집한다 (#36).
fn scan_laws_single_pass(
    laws_path: &str,
    chunk_size: usize,
    prev_line_cache: &HashMap<[u8; 32], klaw_rec::segpack::CachedLawLineScan>,
) -> Result<
    (
        std::sync::Arc<File>,
        Vec<ScannedLawItem>,
        Vec<LawBrief>,
        Vec<OrdRow>,
        Vec<(String, String)>,
    ),
    String,
> {
    use sha2::Digest as _;
    let raw_file = File::open(laws_path).map_err(|e| format!("laws {laws_path}: {e}"))?;
    sem::record_laws_file_open();
    let laws_file = std::sync::Arc::new(raw_file);
    let mut rd = BufReader::with_capacity(1 << 20, &*laws_file);
    let cap = batch_capacity(chunk_size.max(32));

    let mut scan = LawScan::default();
    let mut items: Vec<ScannedLawItem> = Vec::new();
    let mut briefs: Vec<LawBrief> = Vec::new();
    let mut ord_rows: Vec<OrdRow> = Vec::new();
    let mut ord_errs: Vec<(String, String)> = Vec::new();
    let mut inmem_bytes: usize = 0;

    let mut chunk: Vec<(usize, u64, Vec<u8>)> = Vec::with_capacity(cap);
    let mut offset: u64 = 0;
    let mut line_no: usize = 0;

    let process_chunk = |chunk: &mut Vec<(usize, u64, Vec<u8>)>,
                         scan: &mut LawScan,
                         items: &mut Vec<ScannedLawItem>,
                         briefs: &mut Vec<LawBrief>,
                         ord_rows: &mut Vec<OrdRow>,
                         ord_errs: &mut Vec<(String, String)>,
                         inmem_bytes: &mut usize|
     -> Result<(), String> {
        if chunk.is_empty() {
            return Ok(());
        }
        let batch = std::mem::take(chunk);
        let mapped: Vec<Result<SinglePassLineOut, String>> = batch
            .into_par_iter()
            .map(|(n, off, raw)| {
                let raw_len = raw.len();
                let s = std::str::from_utf8(&raw).map_err(|e| format!("laws {laws_path}: {e}"))?;
                let trimmed = s.trim_end_matches(['\r', '\n']);
                if trimmed.trim().is_empty() {
                    return Ok(SinglePassLineOut::Blank);
                }
                let line_sha: [u8; 32] = sha2::Sha256::digest(trimmed.as_bytes()).into();
                if let Some(cached) = prev_line_cache.get(&line_sha) {
                    return Ok(SinglePassLineOut::Law(ScannedLawItem {
                        line_scan: cached.clone(),
                        byte_offset: off,
                        byte_len: raw_len,
                        parsed_law: None,
                    }));
                }
                match parse_law_line(laws_path, n, trimmed)? {
                    LawLine::Blank => Ok(SinglePassLineOut::Blank),
                    LawLine::ErrLine { file, err } => Ok(SinglePassLineOut::ErrLine { file, err }),
                    LawLine::Law(law) => {
                        let b = brief(&law);
                        let ord_result = match klaw_rec::rec::extract_ord_deleg_law(&law) {
                            Ok(rs) => Ok(rs
                                .into_iter()
                                .map(|(id, a, p, v)| {
                                    (id, a, p, serde_json::to_vec(&v).expect("ord row json"))
                                })
                                .collect()),
                            Err(e) => Err(e),
                        };
                        let (vol, sha_sig, input_sig, pre_ctx) = if b.context {
                            (
                                false,
                                Vec::new(),
                                String::new(),
                                Err("context law".to_string()),
                            )
                        } else {
                            let vol = sem::volatile(&law);
                            let sha_p = klaw_rec::recpkl::P::from_json(
                                law.get("sha256").unwrap_or(&Value::Null),
                            );
                            let sha_bytes = sha_p.to_canonical_sig_bytes();
                            let sig = sem::law_input_sig(&law);
                            let pctx = klaw_rec::rec::PrecomputedLawCtx::from_law(&law);
                            (vol, sha_bytes, sig, pctx)
                        };
                        Ok(SinglePassLineOut::Law(ScannedLawItem {
                            line_scan: klaw_rec::segpack::CachedLawLineScan {
                                line_sha256: line_sha,
                                record_id: b.record_id.0,
                                law_id: b.id,
                                name: b.name,
                                kind: b.kind,
                                context: b.context,
                                volatile: vol,
                                law_sha256_sig: sha_sig,
                                law_input_sig: input_sig,
                                ord_result,
                                pre_ctx,
                            },
                            byte_offset: off,
                            byte_len: raw_len,
                            parsed_law: Some(law),
                        }))
                    }
                }
            })
            .collect();

        for r in mapped {
            match r {
                Ok(SinglePassLineOut::Blank) => {}
                Ok(SinglePassLineOut::ErrLine { file, err }) => scan.add_err(&file, &err),
                Ok(SinglePassLineOut::Law(mut item)) => {
                    scan.laws += 1;
                    briefs.push(LawBrief {
                        record_id: klaw_spec::RecordId(item.line_scan.record_id.clone()),
                        id: item.line_scan.law_id.clone(),
                        name: item.line_scan.name.clone(),
                        kind: item.line_scan.kind.clone(),
                        context: item.line_scan.context,
                    });
                    match &item.line_scan.ord_result {
                        Ok(rs) => {
                            for (id, a, p, vb) in rs {
                                let v: Value =
                                    serde_json::from_slice(vb).expect("cached ord row json");
                                ord_rows.push((id.clone(), *a, *p, v));
                            }
                        }
                        Err(e) => {
                            ord_errs.push((item.line_scan.law_id.clone(), e.clone()));
                        }
                    }
                    if item.parsed_law.is_some() {
                        if *inmem_bytes + item.byte_len <= MAX_INMEM_PARSED_LAWS_BYTES {
                            *inmem_bytes += item.byte_len;
                        } else {
                            item.parsed_law = None;
                        }
                    }
                    items.push(item);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    };

    loop {
        let mut raw = Vec::new();
        let n = match rd.read_until(b'\n', &mut raw) {
            Ok(n) => n,
            Err(e) => {
                process_chunk(
                    &mut chunk,
                    &mut scan,
                    &mut items,
                    &mut briefs,
                    &mut ord_rows,
                    &mut ord_errs,
                    &mut inmem_bytes,
                )?;
                return Err(format!("laws {laws_path}: {e}"));
            }
        };
        if n == 0 {
            break;
        }
        let cur_off = offset;
        offset += n as u64;
        let cur_ln = line_no;
        line_no += 1;
        chunk.push((cur_ln, cur_off, raw));
        if chunk.len() >= cap {
            process_chunk(
                &mut chunk,
                &mut scan,
                &mut items,
                &mut briefs,
                &mut ord_rows,
                &mut ord_errs,
                &mut inmem_bytes,
            )?;
        }
    }
    process_chunk(
        &mut chunk,
        &mut scan,
        &mut items,
        &mut briefs,
        &mut ord_rows,
        &mut ord_errs,
        &mut inmem_bytes,
    )?;
    let scan = scan.finish(laws_path)?;
    scan.warn(laws_path);
    check_briefs(&briefs)?;
    Ok((laws_file, items, briefs, ord_rows, ord_errs))
}

/// `sem_dir` 을 `fs::read_dir` 1회로 훑어(개별 `sem/<id>.jsonl` 파일 open 0회!)
/// 정규 `.jsonl` 파일의 4축 `SemFileStamp` 맵과 `_unbound_tbl_<id>.marker` 집합(깨진 심링크 포함)을 수집한다.
fn scan_sem_dir_metadata(
    sem_dir: &Path,
) -> Result<
    (
        HashMap<String, klaw_rec::segpack::SemFileStamp>,
        HashSet<String>,
    ),
    String,
> {
    let mut stamps = HashMap::new();
    let mut unbound = HashSet::new();
    let rd = match std::fs::read_dir(sem_dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((stamps, unbound)),
        Err(e) => return Err(format!("{}: {e}", sem_dir.display())),
    };
    for ent in rd {
        let ent = ent.map_err(|e| format!("{}: {e}", sem_dir.display()))?;
        let os_name = ent.file_name();
        let Some(name) = os_name.to_str() else {
            continue;
        };
        if let Some(rest) = name
            .strip_prefix("_unbound_tbl_")
            .or_else(|| name.strip_prefix("_unsynced_dir_"))
        {
            if let Some(lid) = rest.strip_suffix(".marker") {
                unbound.insert(lid.to_string());
            }
            continue;
        }
        if klaw_sem::manifest::is_meta_jsonl(name) || !name.ends_with(".jsonl") {
            continue;
        }
        let lid = &name[..name.len() - ".jsonl".len()];
        if let Some(st) = klaw_rec::segpack::SemFileStamp::from_path(&ent.path()) {
            stamps.insert(lid.to_string(), st);
        }
    }
    Ok((stamps, unbound))
}

/// 명사구(KNP) 결과에만 의존하는 순수 KNP 환경 서명과 `--ord-deleg` 추가 파일 서명을 분리 계산한다 (#36).
/// 먼저 `rec_opt_sig` 를 실행해 깨진 경로·FIFO 입력에 대한 `#760` 즉시 오류 계약을 보존한다.
fn compute_knp_and_ord_env_sigs(o: &Opts, version: &str) -> Result<(String, String), String> {
    let _full_opt_sig = rec_opt_sig(o, version)?;
    let extra_ord_sig = match o.get("ord-deleg") {
        Some(p) if !p.is_empty() => {
            klaw_rec::recpkl::opt_sig("", None, None, None, false, Some(p), None)?
        }
        _ => String::new(),
    };
    let knp_env_sig = if let Some(kp) = o.get("knp") {
        let t_sig = klaw_rec::recpkl::opt_sig("", Some(kp), None, None, false, None, None)?;
        format!("knp-table:{t_sig}")
    } else if let Some(km) = o.get("kiwi-model") {
        let k_lib = o.get("kiwi-lib").map(String::as_str);
        // --knp-keep 목록이 바뀌면 명사구 분석 범위가 달라지므로 환경 서명에도 넣는다 (#19).
        let k_sig = klaw_rec::recpkl::opt_sig(
            "",
            None,
            Some(km),
            k_lib,
            false,
            None,
            o.get("knp-keep").map(String::as_str),
        )?;
        let (rm_ns, rg_ns) = klaw_knp::store::namespaces_with_lib(km, k_lib.map(Path::new));
        format!("kiwi-live:{k_sig}:rm={rm_ns}:rg={rg_ns}")
    } else {
        "knp-off".to_string()
    };
    Ok((knp_env_sig, extra_ord_sig))
}

/// 준용 전파 스냅샷 무효화 키(`INV-01`): 코드 해시, JSON 스타일, `knp_env_sig`, `ord_deleg` 서명,
/// 간선 배열 정준 바이트, 모든 `src` 법령의 `(sha256, ctx_sig, law_input_sig)`,
/// 모든 `dst` 법령의 `(sem_sha256_hex, expired_rows)` 를 전부 바인딩한다.
#[allow(clippy::too_many_arguments)]
fn compute_junyong_snapshot_sig(
    edges: &[Value],
    style_u8: u8,
    knp_env_sig: &str,
    ord_sig: &str,
    law_entries_by_id: &HashMap<String, &klaw_rec::segpack::ManifestLawEntry>,
    expired_by_id: &HashMap<String, &[klaw_rec::rec::ExpRow]>,
) -> Option<[u8; 32]> {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    h.update(b"klaw.junyong.pack_snap.v1\0");
    h.update(junyong::JUNYONG_CODE_HASH.as_bytes());
    h.update([0xff, style_u8]);
    h.update((knp_env_sig.len() as u32).to_le_bytes());
    h.update(knp_env_sig.as_bytes());
    h.update((ord_sig.len() as u32).to_le_bytes());
    h.update(ord_sig.as_bytes());
    h.update((edges.len() as u32).to_le_bytes());

    let mut srcs = std::collections::BTreeSet::new();
    let mut dsts = std::collections::BTreeSet::new();
    for j in edges {
        let eb = pyjson::sorted_std_bytes(j);
        h.update((eb.len() as u32).to_le_bytes());
        h.update(&eb);
        let s = j.get("src")?.as_str()?;
        let d = j.get("dst")?.as_str()?;
        srcs.insert(s.to_string());
        dsts.insert(d.to_string());
    }
    h.update([0xfe]);
    h.update((srcs.len() as u32).to_le_bytes());
    for s in srcs {
        let ent = law_entries_by_id.get(&s)?;
        if ent.law_input_sig == VOLATILE_NEVER_HIT_SIG {
            return None;
        }
        h.update((s.len() as u32).to_le_bytes());
        h.update(s.as_bytes());
        h.update((ent.law_sha256_sig.len() as u32).to_le_bytes());
        h.update(&ent.law_sha256_sig);
        h.update((ent.ctx_sig_bytes.len() as u32).to_le_bytes());
        h.update(&ent.ctx_sig_bytes);
        h.update((ent.law_input_sig.len() as u32).to_le_bytes());
        h.update(ent.law_input_sig.as_bytes());
    }
    h.update([0xfd]);
    h.update((dsts.len() as u32).to_le_bytes());
    for d in dsts {
        let ent = law_entries_by_id.get(&d)?;
        if ent.law_input_sig == VOLATILE_NEVER_HIT_SIG {
            return None;
        }
        h.update((d.len() as u32).to_le_bytes());
        h.update(d.as_bytes());
        h.update((ent.sem_sha256_hex.len() as u32).to_le_bytes());
        h.update(ent.sem_sha256_hex.as_bytes());
        let exps = expired_by_id.get(&d).copied().unwrap_or(&[]);
        h.update((exps.len() as u32).to_le_bytes());
        for &(a, p, it, dt, passed) in exps {
            h.update(a.to_le_bytes());
            h.update(p.to_le_bytes());
            h.update(it.to_le_bytes());
            h.update(dt[0].to_le_bytes());
            h.update(dt[1].to_le_bytes());
            h.update(dt[2].to_le_bytes());
            h.update([passed as u8]);
        }
    }
    Some(h.finalize().into())
}

/// 구버전 `sem/_rec/<id>.pkl` 및 `sem/_rec_index.pkl` 이 디스크에 남아 있던 워크트리에서
/// 실패·volatile 법령의 오염 캐시가 잔류하지 않도록 정리한다 (`#490`·`#816` 하위 호환).
fn cleanup_legacy_rec_entries(sem_dir: &Path, rec_ver: &klaw_rec::recpkl::P, drop_ids: &[String]) {
    if drop_ids.is_empty() {
        return;
    }
    let rec_dir = sem_dir.join("_rec");
    for lid in drop_ids {
        if klaw_sem::check_law_id(lid).is_ok() {
            let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(&rec_dir, lid));
        }
    }
    let rec_index_path = sem_dir.join("_rec_index.pkl");
    if rec_index_path.exists() {
        let _lk = lock_rec_index(sem_dir);
        if let Ok(mut idx) = klaw_rec::recpkl::Index::try_load(&rec_index_path, rec_ver) {
            let mut dirty = false;
            for lid in drop_ids {
                if idx.map.shift_remove(lid).is_some() {
                    dirty = true;
                }
            }
            if dirty {
                let _ = idx.save(&rec_index_path);
            }
        }
    }
}

fn absorb_stats_blob_into_totals(
    blob: &klaw_rec::segpack::LawStatsBlob,
    total: &mut Total,
    penalty_counter: &mut Counter,
) -> Result<(), String> {
    let st_val: Value =
        serde_json::from_slice(&blob.st_json_bytes).map_err(|e| format!("segpack st json: {e}"))?;
    // st.expired 와 blob 의 expired_counts 는 같은 수의 두 사본이다. 어긋나면
    // 손상·혼합 캐시이므로 침묵으로 한쪽만 세지 않는다 (#19).
    klaw_sem::total::check_st_expired(&st_val, &blob.expired_counts)?;
    total.absorb(&st_val)?;
    for (nm, &nx) in klaw_sem::total::EXP_KEYS
        .iter()
        .zip(blob.expired_counts.iter())
    {
        if nx > 0 {
            *total.expired.entry((*nm).to_string()).or_insert(0) += nx;
        }
    }
    for (kb, cnt) in &blob.penalty_counter_pairs {
        let kv: Value =
            serde_json::from_slice(kb).map_err(|e| format!("segpack pen key json: {e}"))?;
        penalty_counter.add(&kv, *cnt);
    }
    Ok(())
}

fn cmd_run(o: Opts) {
    let laws_path = o.get("laws").unwrap_or_else(|| die("--laws")).clone();
    let out = PathBuf::from(o.get("out").unwrap_or_else(|| die("--out")));
    // 단독 추출 선행 반환보다 먼저 검증한다. 순서가 바뀌면 함께 준 run 옵션이
    // 침묵으로 무시된 채 조례 위임만 쓰고 성공 종료한다 (#19).
    validate_run(&o).unwrap_or_else(|e| die(&e));
    if o.contains_key("ord-deleg-only") {
        let (_, ord_errs) = write_ord_deleg(&laws_path, &out).unwrap_or_else(|e| die(&e));
        if !ord_errs.is_empty() {
            exit_ord_deleg_errors(&ord_errs);
        }
        return;
    }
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
    let style_u8: u8 = match style {
        Style::Orjson => 0,
        Style::Std => 1,
    };
    let nthreads = threads(&o).unwrap_or_else(|e| die(&e));
    init_pool(nthreads);
    let window: usize = parse_window(&o, nthreads * 4).unwrap_or_else(|e| die(&e));
    let run_batch: usize =
        parse_window(&o, RUN_BATCH.max(nthreads * 4)).unwrap_or_else(|e| die(&e));
    let t0 = std::time::Instant::now();
    sem::reset_phase_stats();

    let sem_dir = out.join("sem");
    let rec_dir = sem_dir.join("_rec");
    let rec_ver = o
        .get("rec-ver")
        .map(|s| klaw_rec::recpkl::ver_of(s).unwrap_or_else(|e| die(&e)));
    let (knp_env_sig, extra_ord_deleg_sig) =
        compute_knp_and_ord_env_sigs(&o, &version).unwrap_or_else(|e| die(&e));
    let given_todo: Option<HashSet<String>> = if rec_ver.is_some() {
        o.get("rec-todo").map(|p| {
            serde_json::from_reader(BufReader::new(
                File::open(p).unwrap_or_else(|e| die(&format!("rec-todo: {e}"))),
            ))
            .unwrap_or_else(|e| die(&format!("rec-todo json: {e}")))
        })
    } else {
        None
    };

    if rec_ver.is_some() {
        let old = sem_dir.join("_rec_cache.pkl");
        if old.exists() && !o.contains_key("knp-collect") {
            std::fs::remove_file(&old).unwrap_or_else(|e| die(&format!("{}: {e}", old.display())));
        }
    }

    let code_delta_arg = o.get("code-delta").cloned().or_else(|| {
        std::env::var("KLAW_SEM_CODE_DELTA")
            .ok()
            .filter(|s| !s.trim().is_empty())
    });
    let shared_sem = std::fs::symlink_metadata(&sem_dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    // 기존 `out/sem` 디렉터리가 이미 존재하면 `pre_line_cache` 선조회보다 먼저 `prepare_sem_dir_for_run` 을 실행해
    // 심볼릭 `rules_ver` 재바인딩·스냅샷 손상 시 디스크의 구버전 매니페스트/Pack 을 선축출한다 (`#54`·`#36` B1).
    let mut sem_dir_prepared = false;
    if sem_dir.is_dir() {
        sem::prepare_sem_dir_for_run(&sem_dir, &version, code_delta_arg.as_deref().map(Path::new))
            .unwrap_or_else(|e| die(&format!("code-delta: {e}")));
        sem_dir_prepared = true;
    }

    // 0. 기존 `_sem_rec_manifest.bin` 의 줄 단위 스캔 캐시(`line_sha256`)를 읽어
    //    `laws.jsonl` 단일 패스 중 미변경 줄의 전체 JSON 파싱과 조례 위임 추출을 생략하되,
    //    `code_build_sig`, `sem_version`, `rec_ver`, `json_style` 및 기본 규칙표 바인딩이 모두 일치할 때만 허용한다 (#36 B1).
    let pre_rec_ver_sig: Option<Vec<u8>> = rec_ver
        .as_ref()
        .map(klaw_rec::recpkl::P::to_canonical_sig_bytes);
    let pre_line_cache: HashMap<[u8; 32], klaw_rec::segpack::CachedLawLineScan> = if let Some(
        want_rv_sig,
    ) =
        pre_rec_ver_sig.as_ref()
    {
        if sem_dir.is_dir() && sem::default_table_matches_version(&sem_dir, &version) {
            match klaw_rec::segpack::SemRecManifest::try_load_pair(&sem_dir) {
                Ok(Some((m, _)))
                    if m.code_build_sig == junyong::JUNYONG_CODE_HASH
                        && m.sem_version == version
                        && m.rec_ver_sig == *want_rv_sig
                        && m.json_style == style_u8 =>
                {
                    m.line_scan_cache
                        .into_iter()
                        .map(|c| (c.line_sha256, c))
                        .collect()
                }
                Ok(_) => HashMap::new(),
                Err(e) => {
                    eprintln!(
                            "klaw-sem: 경고: 세그먼트 매니페스트/Pack 선조회 검증 실패 — 손상된 Pack 을 폐기하고 안전하게 재분석합니다: {e}"
                        );
                    if !shared_sem {
                        klaw_rec::segpack::purge_corrupt_pack_pair(&sem_dir);
                    }
                    HashMap::new()
                }
            }
        } else {
            HashMap::new()
        }
    } else {
        HashMap::new()
    };

    // 1. `laws.jsonl` 단 1회 오픈 + 단일 병렬 패스: 요약(LawBrief), 조례 위임 행·추출 오류, 문맥 서명 재료를 동시 수집 (#36).
    let (laws_file, mut scanned_items, briefs, mut ord_rows, ord_errs) =
        scan_laws_single_pass(&laws_path, window.saturating_mul(4), &pre_line_cache)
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

    let ord_out = write_ord_rows(&out, &mut ord_rows).unwrap_or_else(|e| die(&e));
    let mut ord_err_map: IndexMap<String, String> = IndexMap::new();
    for (lid, e) in ord_errs {
        ord_err_map
            .entry(lid)
            .or_insert_with(|| format!("조례 위임 추출 실패: {e}"));
    }
    let ord_csv = match o.get("ord-deleg") {
        Some(extra) if !extra.is_empty() => format!("{},{extra}", ord_out.display()),
        _ => ord_out.display().to_string(),
    };
    let ord_deleg: Option<std::sync::Arc<klaw_rec::rec::OrdDeleg>> =
        klaw_rec::rec::load_ord_deleg(&ord_csv)
            .unwrap_or_else(|e| die(&e))
            .map(std::sync::Arc::new);

    let knp = o
        .get("knp")
        .map(|p| klaw_rec::read_knp(Path::new(p)).unwrap_or_else(|e| die(&format!("knp: {e}"))));
    let mut knp = knp.or_else(|| klaw_rec::live_knp(&o).unwrap_or_else(|e| die(&e)));
    if o.contains_key("knp-collect") {
        klaw_rec::rec::KNP_COLLECT.set(Default::default()).unwrap();
    }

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

    // 2. 출력 임시 샤드 디렉터리 및 `sem_dir` 세대 상태 준비 (`prepare_sem_dir_for_run` 이 스냅샷 축출을 먼저 끝낸 뒤 Pack 을 로드한다, #54).
    let sd_final = out.join("shards");
    cleanup_shard_leftovers(&out, &sd_final);
    let sd = out.join(format!(".shards.tmp.{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&sd);
    std::fs::create_dir_all(&sem_dir)
        .unwrap_or_else(|e| die(&format!("{}: {e}", sem_dir.display())));
    std::fs::create_dir_all(&sd).unwrap_or_else(|e| die(&format!("{}: {e}", sd.display())));
    if !sem_dir_prepared {
        sem::prepare_sem_dir_for_run(&sem_dir, &version, code_delta_arg.as_deref().map(Path::new))
            .unwrap_or_else(|e| die(&format!("code-delta: {e}")));
    }

    // Pack·비-Pack 모든 `run` 경로가 공통으로 강제 종료 잔여 임시 파일을 정리한다 (`#81` validNB).
    let sweep = sem::sweep_stale_tmp(&sem_dir, std::time::Duration::from_secs(24 * 3600));
    if sweep.removed > 0 {
        eprintln!(
            "klaw-sem: 오래된 임시 파일 {}건을 정리했습니다({})",
            sweep.removed,
            sem_dir.display()
        );
    }
    if sweep.flock_fail_closed > 0 {
        eprintln!(
            "klaw-sem: 경고: flock 미지원/오류로 오래된 임시 파일 {}건을 지우지 못했습니다(fail-closed, 누적 가능): {}",
            sweep.flock_fail_closed,
            sem_dir.display()
        );
    }

    let use_segpack = rec_ver.is_some() && !o.contains_key("knp-collect");
    let want_penalty = o.contains_key("penalty") || o.contains_key("penalty-stats");

    if use_segpack {
        'segpack_retry: for segpack_attempt in 0..2usize {
            let mut pack_hits_count: u64 = 0;
            let mut pack_misses_count: u64 = 0;
            let _ = std::fs::remove_dir_all(&sd);
            std::fs::create_dir_all(&sd).unwrap_or_else(|e| die(&format!("{}: {e}", sd.display())));

            let ver_p = rec_ver.as_ref().unwrap();
            let rec_ver_sig = ver_p.to_canonical_sig_bytes();
            let prev_pair = if segpack_attempt == 0 {
                match klaw_rec::segpack::SemRecManifest::try_load_pair(&sem_dir) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!(
                        "klaw-sem: 경고: _sem_rec_manifest.bin / _rec_blobs.pack 무결성 검증 실패 — 손상된 Pack 을 폐기하고 전체 Miss 로 재구축합니다: {e}"
                    );
                        if !shared_sem {
                            klaw_rec::segpack::purge_corrupt_pack_pair(&sem_dir);
                        }
                        None
                    }
                }
            } else {
                None
            };
            let (sem_stamps, unbound_markers) =
                scan_sem_dir_metadata(&sem_dir).unwrap_or_else(|e| die(&e));
            let default_tbl_ok = sem::default_table_matches_version(&sem_dir, &version);

            let global_compat = prev_pair.as_ref().is_some_and(|(m, _)| {
                default_tbl_ok
                    && m.code_build_sig == junyong::JUNYONG_CODE_HASH
                    && m.sem_version == version
                    && m.rec_ver_sig == rec_ver_sig
                    && m.json_style == style_u8
                    && m.np_enabled == knp.is_some()
            });

            let mut prev_law_by_id: HashMap<&str, (u32, &klaw_rec::segpack::ManifestLawEntry)> =
                HashMap::new();
            if global_compat {
                if let Some((m, _)) = &prev_pair {
                    for (oi, ent) in m.laws.iter().enumerate() {
                        prev_law_by_id.insert(ent.law_id.as_str(), (oi as u32, ent));
                    }
                }
            }
            let knp_env_same = prev_pair
                .as_ref()
                .is_some_and(|(m, _)| m.knp_env_sig == knp_env_sig);
            let mut knp_eval_memo: HashMap<String, Result<klaw_rec::rec::Knp, String>> =
                HashMap::new();

            // 각 `scanned_items` 원소의 실행 계획 분류
            enum ItemPlan {
                ContextOk,
                ContextOrdErr(String),
                NonCtxOrdErr(String),
                PackHit {
                    old_order_idx: u32,
                    updated_entry: klaw_rec::segpack::ManifestLawEntry,
                },
                Todo {
                    ctx_sig_bytes: Option<Vec<u8>>,
                },
            }

            let mut item_plans: Vec<ItemPlan> = Vec::with_capacity(scanned_items.len());
            let mut todo_order_ids: Vec<String> = Vec::new();
            let mut todo_set: HashSet<String> = HashSet::new();
            let mut todo_item_indices: Vec<usize> = Vec::new();
            let mut all_non_ctx_ids: HashSet<String> = HashSet::new();
            let mut legacy_drops: Vec<String> = Vec::new();
            let mut non_ctx_total: usize = 0;

            for (item_idx, item) in scanned_items.iter().enumerate() {
                let lid = &item.line_scan.law_id;
                if item.line_scan.context {
                    if let Some(msg) = ord_err_map.get(lid) {
                        item_plans.push(ItemPlan::ContextOrdErr(msg.clone()));
                    } else {
                        item_plans.push(ItemPlan::ContextOk);
                    }
                    continue;
                }
                non_ctx_total += 1;
                all_non_ctx_ids.insert(lid.clone());

                if let Some(msg) = ord_err_map.get(lid) {
                    if klaw_sem::check_law_id(lid).is_ok() {
                        let _ = std::fs::remove_file(sem_dir.join(format!("{lid}.jsonl")));
                    }
                    legacy_drops.push(lid.clone());
                    todo_order_ids.push(lid.clone());
                    todo_set.insert(lid.clone());
                    item_plans.push(ItemPlan::NonCtxOrdErr(msg.clone()));
                    continue;
                }

                let ctx_sig_opt = item.line_scan.pre_ctx.as_ref().ok().map(|pctx| {
                    pctx.eval_ctx_sig(Some(&chains), ord_deleg.as_ref())
                        .to_canonical_sig_bytes()
                });

                let mut matched_hit: Option<(u32, klaw_rec::segpack::ManifestLawEntry)> = None;
                if global_compat
                    && !item.line_scan.volatile
                    && !unbound_markers.contains(lid)
                    && !given_todo.as_ref().is_some_and(|g| g.contains(lid))
                {
                    if let (Some(cs_sig), Some(&(old_idx, old_ent)), Some(cur_stamp)) = (
                        ctx_sig_opt.as_ref(),
                        prev_law_by_id.get(lid.as_str()),
                        sem_stamps.get(lid),
                    ) {
                        if old_ent.law_input_sig != VOLATILE_NEVER_HIT_SIG
                            && old_ent.law_sha256_sig == item.line_scan.law_sha256_sig
                            && &old_ent.ctx_sig_bytes == cs_sig
                            && old_ent.law_input_sig == item.line_scan.law_input_sig
                            && &old_ent.sem_stamp == cur_stamp
                        {
                            let knp_ok = if knp_env_same {
                                true
                            } else {
                                match knp.as_ref() {
                                    None => old_ent.knp_sig.np_queries.is_empty(),
                                    Some(kt) => {
                                        kt.eval_knp_res_hash_cached(
                                            &old_ent.knp_sig.np_queries,
                                            &mut knp_eval_memo,
                                        ) == Ok(old_ent.knp_sig.knp_res_hash)
                                    }
                                }
                            };
                            if knp_ok {
                                matched_hit = Some((old_idx, old_ent.clone()));
                            }
                        }
                    }
                }

                if let Some((old_idx, updated_entry)) = matched_hit {
                    pack_hits_count += 1;
                    item_plans.push(ItemPlan::PackHit {
                        old_order_idx: old_idx,
                        updated_entry,
                    });
                } else {
                    pack_misses_count += 1;
                    if item.line_scan.volatile {
                        legacy_drops.push(lid.clone());
                    }
                    todo_order_ids.push(lid.clone());
                    todo_set.insert(lid.clone());
                    todo_item_indices.push(item_idx);
                    item_plans.push(ItemPlan::Todo {
                        ctx_sig_bytes: ctx_sig_opt,
                    });
                }
            }

            if let Some(p) = o.get("rec-todo-out") {
                write_file(p, pyjson::std_string(&json!(todo_order_ids)).as_bytes());
            }
            if let Some(lv) = knp.as_mut().and_then(|k| k.live.as_mut()) {
                if lv.keep.is_none() {
                    lv.keep = Some(todo_set.clone());
                }
            }

            let new_line_scan_cache: Vec<klaw_rec::segpack::CachedLawLineScan> = scanned_items
                .iter()
                .map(|it| it.line_scan.clone())
                .collect();

            // 100% Pack 적중 고속 경로:
            // 미스 0건, 추출 오류 0건, 이전 매니페스트와 법령 순서·개수가 1:1 일치하면 워커 및 통계 재계산을 완전히 생략하고
            // `_rec_blobs.pack` 에서 샤드·typing·penalty 를 곧바로 스트리밍 해제한다 (`sem/<id>.jsonl` 재열람 0회!).
            let prev_exact_order = prev_pair.as_ref().is_some_and(|(m, _)| {
                todo_item_indices.is_empty()
                    && ord_err_map.is_empty()
                    && m.laws.len() == non_ctx_total
                    && item_plans
                        .iter()
                        .filter_map(|p| match p {
                            ItemPlan::PackHit { old_order_idx, .. } => Some(*old_order_idx),
                            _ => None,
                        })
                        .enumerate()
                        .all(|(i, oi)| oi == i as u32)
            });

            if prev_exact_order {
                let (mut prev_manifest, pack_path) = prev_pair.unwrap();
                // `publish_shards` 로 기존 `out/shards` 를 교체하기 전에 모든 Pack 채널(샤드·typing·penalty·stats)을
                // 임시 경로에 먼저 스트리밍 검증해, 청크 중간 비트롯 발견 시 부작용 0 으로 즉시 콜드 재구축 폴백한다 (`INV-07`).
                let typing_tmp_opt = o.get("typing").map(|tp| {
                    (
                        PathBuf::from(format!("{tp}.tmp-{}", std::process::id())),
                        tp.clone(),
                    )
                });
                let pen_fast_tmp_opt = if want_penalty {
                    o.get("penalty").map(|pp| {
                        (
                            PathBuf::from(format!("{pp}.tmp-{}", std::process::id())),
                            pp.clone(),
                        )
                    })
                } else {
                    None
                };

                let fast_restore_res = (|| -> Result<
                (Vec<(String, String, u64, u64)>, Value, Value, bool),
                String,
            > {
                let ws = klaw_rec::segpack::stream_all_shards_from_pack(
                    &pack_path,
                    &prev_manifest.shard_channels,
                    &sd,
                )?;
                if let Some((ttmp, _)) = &typing_tmp_opt {
                    let f = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(ttmp)
                        .map_err(|e| format!("{}: {e}", ttmp.display()))?;
                    let mut tf = BufWriter::new(f);
                    klaw_rec::segpack::stream_channel_to_writer(
                        &pack_path,
                        &prev_manifest.typing_channel,
                        &mut tf,
                    )?;
                    tf.flush().map_err(|e| e.to_string())?;
                }
                if let Some((ptmp, _)) = &pen_fast_tmp_opt {
                    let f = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(ptmp)
                        .map_err(|e| format!("{}: {e}", ptmp.display()))?;
                    let mut pf = BufWriter::new(f);
                    klaw_rec::segpack::stream_channel_to_writer(
                        &pack_path,
                        &prev_manifest.penalty_channel,
                        &mut pf,
                    )?;
                    pf.flush().map_err(|e| e.to_string())?;
                }
                let mut stats_populated = false;
                let (c_v, p_v) = if let (Some(cov_b), Some(ps_b)) = (
                    prev_manifest.cached_coverage_base_json.as_ref(),
                    prev_manifest.cached_penalty_stats_json.as_ref(),
                ) {
                    let cv: Value = serde_json::from_slice(cov_b)
                        .map_err(|e| format!("cov cache: {e}"))?;
                    let pv: Value = serde_json::from_slice(ps_b)
                        .map_err(|e| format!("pen cache: {e}"))?;
                    (cv, pv)
                } else {
                    let all_old: HashSet<u32> = (0..prev_manifest.laws.len() as u32).collect();
                    let blobs = klaw_rec::segpack::load_hit_stats_blobs(
                        &pack_path,
                        &prev_manifest.stats_channel,
                        &all_old,
                    )?;
                    let mut total = Total::default();
                    let mut pen_c = Counter::default();
                    for oi in 0..prev_manifest.laws.len() as u32 {
                        let b = blobs
                            .get(&oi)
                            .ok_or_else(|| format!("missing stats blob for idx {oi}"))?;
                        absorb_stats_blob_into_totals(b, &mut total, &mut pen_c)?;
                    }
                    let empty_errs: IndexMap<String, String> = IndexMap::new();
                    let cv = coverage(&total, &empty_errs, &version, knp.is_some())?;
                    let pv = Value::Object(
                        pen_c
                            .m
                            .values()
                            .map(|(k, v)| (klaw_sem::total::key_str(k), json!(v)))
                            .collect(),
                    );
                    stats_populated = true;
                    (cv, pv)
                };
                Ok((ws, c_v, p_v, stats_populated))
            })();

                let (written_shards, mut rep, pen_stats_val, stats_populated) =
                    match fast_restore_res {
                        Ok(v) => v,
                        Err(e) => {
                            if let Some((ttmp, _)) = &typing_tmp_opt {
                                let _ = std::fs::remove_file(ttmp);
                            }
                            if let Some((ptmp, _)) = &pen_fast_tmp_opt {
                                let _ = std::fs::remove_file(ptmp);
                            }
                            if segpack_attempt == 0 {
                                eprintln!(
                            "klaw-sem: 경고: 100% 히트 복원 중 Pack 청크 손상 감지 — 손상된 Pack 을 폐기하고 클린 재구축합니다: {e}"
                        );
                                if !shared_sem {
                                    klaw_rec::segpack::purge_corrupt_pack_pair(&sem_dir);
                                }
                                continue;
                            }
                            die(&format!("segpack fast restore: {e}"));
                        }
                    };

                let n_typing = prev_manifest.typing_channel.total_rows;
                if let Some((ttmp, tp)) = &typing_tmp_opt {
                    std::fs::rename(ttmp, tp).unwrap_or_else(|e| {
                        let _ = std::fs::remove_file(ttmp);
                        die(&format!("{tp}: {e}"))
                    });
                }

                if let Err(e) = publish_shards(&out, &sd_final, &sd) {
                    let _ = std::fs::remove_dir_all(&sd);
                    if let Some((ptmp, _)) = &pen_fast_tmp_opt {
                        let _ = std::fs::remove_file(ptmp);
                    }
                    die(&e);
                }
                let t_sem = t0.elapsed().as_secs_f64();

                if let (Some(p), Some(k)) = (o.get("knp-templates"), knp.as_ref()) {
                    k.write_templates(Path::new(p))
                        .unwrap_or_else(|e| die(&format!("knp-templates: {e}")));
                }

                let mut manifest_dirty = stats_populated
                    || prev_manifest.knp_env_sig != knp_env_sig
                    || prev_manifest.extra_ord_deleg_sig != extra_ord_deleg_sig
                    || prev_manifest.line_scan_cache != new_line_scan_cache;
                if stats_populated {
                    prev_manifest.cached_coverage_base_json =
                        Some(serde_json::to_vec(&rep).expect("cov json"));
                    prev_manifest.cached_penalty_stats_json =
                        Some(serde_json::to_vec(&pen_stats_val).expect("pen json"));
                }
                prev_manifest.knp_env_sig = knp_env_sig.clone();
                prev_manifest.extra_ord_deleg_sig = extra_ord_deleg_sig.clone();
                prev_manifest.line_scan_cache = new_line_scan_cache;

                // 준용 전파 (스냅샷 서명 일치 시 `sem/<dst>.jsonl` 열람 0회로 즉시 복원!)
                let mut n_moved = 0u64;
                if let Some(edges) = &jy_edges_opt {
                    let ord_sig_str = ord_deleg.as_ref().map(|d| d.sig.as_str()).unwrap_or("");
                    let law_map: HashMap<String, &klaw_rec::segpack::ManifestLawEntry> =
                        prev_manifest
                            .laws
                            .iter()
                            .map(|e| (e.law_id.clone(), e))
                            .collect();
                    let exp_map: HashMap<String, &[klaw_rec::rec::ExpRow]> = scanned_items
                        .iter()
                        .filter(|it| !it.line_scan.context)
                        .filter_map(|it| {
                            it.line_scan
                                .pre_ctx
                                .as_ref()
                                .ok()
                                .map(|p| (it.line_scan.law_id.clone(), p.expired_rows()))
                        })
                        .collect();
                    let want_jy_sig = compute_junyong_snapshot_sig(
                        edges,
                        style_u8,
                        &knp_env_sig,
                        ord_sig_str,
                        &law_map,
                        &exp_map,
                    );
                    let cached_hit = match (&want_jy_sig, &prev_manifest.cached_junyong) {
                        (Some(ws), Some(cj)) if &cj.edges_sig == ws => Some(cj.clone()),
                        _ => None,
                    };
                    if let Some(cj) = cached_hit {
                        junyong::apply_cached_junyong_snapshot(
                            &out,
                            &cj.norm_appends,
                            cj.audit_bytes.as_deref().unwrap_or(&[]),
                        )
                        .unwrap_or_else(|e| die(&format!("propagate_junyong cached: {e}")));
                        n_moved = cj.moved;
                    } else {
                        let mut src_laws: HashMap<String, Value> = HashMap::new();
                        let mut dst_expired: HashMap<String, Vec<klaw_rec::rec::ExpRow>> =
                            HashMap::new();
                        for it in &mut scanned_items {
                            if it.line_scan.context {
                                continue;
                            }
                            let lid = &it.line_scan.law_id;
                            if need_dst.contains(lid) {
                                if let Ok(pctx) = &it.line_scan.pre_ctx {
                                    if !pctx.expired_rows().is_empty() {
                                        dst_expired
                                            .insert(lid.clone(), pctx.expired_rows().to_vec());
                                    }
                                }
                            }
                            if need_src.contains(lid) {
                                let v = match it.parsed_law.take() {
                                    Some(v) => v,
                                    None => read_law_slice_from_open_file(
                                        &laws_file,
                                        &laws_path,
                                        it.byte_offset,
                                        it.byte_len,
                                    )
                                    .unwrap_or_else(|e| die(&e)),
                                };
                                src_laws.insert(lid.clone(), v);
                            }
                        }
                        let jy_cache_path: Option<PathBuf> = o
                            .get("junyong-cache")
                            .map(PathBuf::from)
                            .or_else(|| Some(sem_dir.join("_junyong")));
                        let jenv = junyong::JunyongEnv {
                            out: &out,
                            style,
                            chains: Some(&chains),
                            ord_deleg: ord_deleg.as_ref(),
                            knp: knp.as_ref(),
                            cache_dir: jy_cache_path.as_deref(),
                            knp_sig: &knp_env_sig,
                        };
                        let snap = junyong::propagate_reported_with_snapshot(
                            edges,
                            &src_laws,
                            &dst_expired,
                            &jenv,
                        )
                        .unwrap_or_else(|e| die(&format!("propagate_junyong: {e}")));
                        snap.stats.warn();
                        n_moved = snap.stats.moved;
                        if let Some(ws) = want_jy_sig {
                            prev_manifest.cached_junyong =
                                Some(klaw_rec::segpack::CachedJunyongSnapshot {
                                    edges_sig: ws,
                                    moved: n_moved,
                                    norm_appends: snap.shard_appends,
                                    audit_bytes: if snap.audit_bytes.is_empty() {
                                        None
                                    } else {
                                        Some(snap.audit_bytes)
                                    },
                                });
                            manifest_dirty = true;
                        }
                    }
                } else {
                    if let Err(e) = clear_stale_audit(&out) {
                        die(&e);
                    }
                }

                if let Some(js) = &jy_edge_stats {
                    if let Some(ro) = rep.as_object_mut() {
                        ro.insert("junyong_edges".into(), js.clone());
                    }
                }
                if let Some(p) = o.get("coverage") {
                    write_file(p, &pyjson::indent1(&rep));
                }

                let mut pen = Value::Null;
                if want_penalty {
                    let n_pen = prev_manifest.penalty_channel.total_rows as usize;
                    if let Some((ptmp, pp)) = &pen_fast_tmp_opt {
                        std::fs::rename(ptmp, pp).unwrap_or_else(|e| {
                            let _ = std::fs::remove_file(ptmp);
                            die(&format!("{pp}: {e}"))
                        });
                    }
                    if let Some(sp) = o.get("penalty-stats") {
                        write_file(sp, pyjson::std_string(&pen_stats_val).as_bytes());
                    }
                    pen = json!({"rows": n_pen, "stats": pen_stats_val});
                }

                if manifest_dirty && !shared_sem {
                    if let Err(e) = prev_manifest.save_manifest_only(&sem_dir, 3) {
                        eprintln!("klaw-sem: 경고: _sem_rec_manifest.bin 메타 갱신 실패: {e}");
                    }
                }

                let n_laws = non_ctx_total as u64;
                let ps = sem::phase_stats();
                let report = json!({
                    "laws": n_laws,
                    "cached": n_laws,
                    "errors": 0,
                    "typing": n_typing,
                    "junyong_moved": n_moved,
                    "units": rep["units"],
                    "parsed": rep["parsed"],
                    "penalty": pen,
                    "sem_seconds": (t_sem * 1000.0).round() / 1000.0,
                    "phase_ms": ps.to_json_ms(),
                    "norm_sent_cache": {"hits": ps.norm_cache_hits, "misses": ps.norm_cache_misses},
                    "gpu": ksem_front::gpu_earley_stats_json(),
                    "io": {
                        "laws_file_opens": sem::laws_file_open_count(),
                        "sem_file_opens": sem::sem_file_open_count(),
                        "pack_hits": pack_hits_count,
                        "pack_misses": pack_misses_count,
                        "cow_reused_chunks": 0,
                        "rebuilt_chunks": 0,
                    }
                });
                if let Some(p) = o.get("report") {
                    write_file(p, pyjson::std_string(&report).as_bytes());
                }
                eprintln!("klaw-sem: {}", pyjson::std_string(&report));

                let sem_manifest_entries: Vec<klaw_sem::manifest::SemManifestEntry> = prev_manifest
                    .laws
                    .iter()
                    .map(|e| klaw_sem::manifest::SemManifestEntry {
                        law_id: e.law_id.clone(),
                        sem_sha256: e.sem_sha256_hex.clone(),
                        rows: e.sem_rows,
                        byte_len: e.sem_byte_len,
                    })
                    .collect();
                if shared_sem {
                    eprintln!(
                    "klaw-sem: 경고: 공용 심볼릭 링크 sem 디렉터리({}) 감지 — 부분 덮어쓰기 방지를 위해 sem/_manifest.jsonl 방출을 건너뜁니다",
                    sem_dir.display()
                );
                } else {
                    match klaw_sem::manifest::sem_dir_matches_entries(
                        &sem_dir,
                        &sem_manifest_entries,
                    ) {
                        Ok(true) => {
                            if let Err(e) = klaw_sem::manifest::write_sem_manifest(
                                &sem_dir,
                                sem_manifest_entries,
                            ) {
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

                let shard_manifest_entries: Vec<klaw_sem::manifest::ShardManifestEntry> =
                    written_shards
                        .into_iter()
                        .map(|(shard_file, sha256, rows, byte_len)| {
                            klaw_sem::manifest::ShardManifestEntry {
                                shard_file,
                                sha256,
                                rows,
                                byte_len,
                            }
                        })
                        .collect();
                let final_shard_files: usize = if n_moved > 0 {
                    match klaw_sem::manifest::build_shards_manifest_from_dir(&sd_final) {
                        Ok((_, entries)) => entries.len(),
                        Err(e) => die(&format!("shards manifest: {e}")),
                    }
                } else {
                    let cnt = shard_manifest_entries.len();
                    if let Err(e) =
                        klaw_sem::manifest::write_shards_manifest(&sd_final, shard_manifest_entries)
                    {
                        die(&format!("shards manifest: {e}"));
                    }
                    cnt
                };
                if let Err(e) = write_shards_complete(&sd_final, n_laws, final_shard_files) {
                    die(&e);
                }
                return;
            }

            // 부분 적중(CoW / 재구축) 또는 콜드 빌드 경로:
            // 미스(`todo_item_indices`) 법령만 열린 `laws_file` 핸들에서 읽어 `sem::worker` 로 병렬 분석한다.
            let _unit_cas_batch = sem::begin_unit_cas_batch(&sem_dir);
            let env = Env {
                sem_dir: &sem_dir,
                version: &version,
                style,
                chains: Some(&chains),
                knp: knp.as_ref(),
                ord_deleg: ord_deleg.as_ref(),
                rec: None,
                // 세그먼트 Pack 은 항상 `penalty` 슬라이스를 함께 보관해 차후 `--penalty` 추가 실행에서도
                // `sem/*.jsonl` 사후 재열람이 0회가 되도록 워커 시점에 선계산한다 (#36).
                compute_penalty: true,
            };
            let gpu_active = ksem_front::gpu_mode_active();
            let mut todo_results: HashMap<
                usize,
                (
                    sem::WorkOut,
                    Result<Vec<klaw_rec::rec::ExpRow>, String>,
                    Option<Value>,
                ),
            > = HashMap::with_capacity(todo_item_indices.len());

            let batches = batches_by_bytes(&todo_item_indices, run_batch, RUN_BATCH_BYTES, |&ii| {
                scanned_items[ii].byte_len
            });
            for batch_indices in batches {
                let mut batch_laws: Vec<(usize, Value)> = Vec::with_capacity(batch_indices.len());
                for &ii in batch_indices {
                    let it = &mut scanned_items[ii];
                    let v = match it.parsed_law.take() {
                        Some(v) => v,
                        None => read_law_slice_from_open_file(
                            &laws_file,
                            &laws_path,
                            it.byte_offset,
                            it.byte_len,
                        )
                        .unwrap_or_else(|e| die(&e)),
                    };
                    batch_laws.push((ii, v));
                }
                if gpu_active {
                    let mut texts = Vec::new();
                    let mut items_u = Vec::new();
                    for (_, l) in &batch_laws {
                        let lid = klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null));
                        if !sem_dir.join(format!("{lid}.jsonl")).exists() {
                            collect_cleaned_units_for_gpu(l, &mut texts, &mut items_u);
                        }
                    }
                    if !texts.is_empty() || !items_u.is_empty() {
                        let _ = ksem_front::prewarm_earley_for_cleaned_units(&texts, &items_u);
                    }
                }
                let mut outs: Vec<(
                    usize,
                    (sem::WorkOut, Option<sem::StagedSem>),
                    Result<Vec<klaw_rec::rec::ExpRow>, String>,
                    Option<Value>,
                )> = batch_laws
                    .into_par_iter()
                    .map(|(ii, l)| {
                        let lid = klaw_rec::text::py_str(l.get("id").unwrap_or(&Value::Null));
                        let w = sem::worker_staged(&l, &env);
                        let exp_res = if need_dst.contains(&lid) {
                            klaw_rec::rec::parse_expired(l.get("expired"))
                        } else {
                            Ok(Vec::new())
                        };
                        let src_opt = if need_src.contains(&lid) {
                            Some(l)
                        } else {
                            None
                        };
                        (ii, w, exp_res, src_opt)
                    })
                    .collect();
                // 배치의 새 `sem/*.jsonl` 을 한 번에 디스크에 확정한 뒤 최종 이름으로 바꾼다.
                let staged = outs
                    .iter_mut()
                    .filter_map(|(_, (w, st), _, _)| st.take().map(|s| (w, s)))
                    .collect();
                sem::commit_staged(staged);
                for (ii, (w, _), exp_res, src_opt) in outs {
                    todo_results.insert(ii, (w, exp_res, src_opt));
                }
            }
            ksem_front::shutdown_gpu_worker();

            // 히트 법령들의 통계 블롭(`stats_channel`)만 한 번에 로드한다.
            let wanted_hit_old: HashSet<u32> = item_plans
                .iter()
                .filter_map(|p| match p {
                    ItemPlan::PackHit { old_order_idx, .. } => Some(*old_order_idx),
                    _ => None,
                })
                .collect();
            let hit_stats_blobs = match &prev_pair {
                Some((m, pack_p)) if !wanted_hit_old.is_empty() => {
                    match klaw_rec::segpack::load_hit_stats_blobs(
                        pack_p,
                        &m.stats_channel,
                        &wanted_hit_old,
                    ) {
                        Ok(b) => b,
                        Err(e) if segpack_attempt == 0 => {
                            eprintln!(
                            "klaw-sem: 경고: 부분 히트 stats_channel 손상 감지 — 손상된 Pack 을 폐기하고 클린 재구축합니다: {e}"
                        );
                            if !shared_sem {
                                klaw_rec::segpack::purge_corrupt_pack_pair(&sem_dir);
                            }
                            continue;
                        }
                        Err(e) => die(&format!("segpack hit stats load: {e}")),
                    }
                }
                _ => HashMap::new(),
            };

            // 입력 법령 순서(`scanned_items` 순서) 그대로 통계(`Total`, `penalty_stats`), 오류, 준용 입력, 병합 계획(`merge_plan`)을 조립한다.
            let mut total = Total::default();
            let mut pen_counter = Counter::default();
            let mut errors: IndexMap<String, String> = IndexMap::new();
            let mut src_laws: HashMap<String, Value> = HashMap::new();
            let mut dst_expired: HashMap<String, Vec<klaw_rec::rec::ExpRow>> = HashMap::new();
            let mut merge_plan: Vec<klaw_rec::segpack::LawMergeSource> =
                Vec::with_capacity(non_ctx_total);
            let mut sem_manifest_entries: Vec<klaw_sem::manifest::SemManifestEntry> =
                Vec::with_capacity(non_ctx_total);
            let mut n_laws: u64 = 0;
            let mut cached_n: u64 = 0;
            let mut dirty_in_plan: usize = 0;

            for (ii, plan_item) in item_plans.into_iter().enumerate() {
                let lid = scanned_items[ii].line_scan.law_id.clone();
                match plan_item {
                    ItemPlan::ContextOk => {}
                    ItemPlan::ContextOrdErr(msg) => {
                        errors.insert(lid, msg);
                    }
                    ItemPlan::NonCtxOrdErr(msg) => {
                        n_laws += 1;
                        errors.insert(lid, msg);
                    }
                    ItemPlan::PackHit {
                        old_order_idx,
                        updated_entry,
                    } => {
                        n_laws += 1;
                        cached_n += 1;
                        if need_dst.contains(&lid) {
                            if let Ok(pctx) = &scanned_items[ii].line_scan.pre_ctx {
                                if !pctx.expired_rows().is_empty() {
                                    dst_expired.insert(lid.clone(), pctx.expired_rows().to_vec());
                                }
                            }
                        }
                        if need_src.contains(&lid) {
                            let it = &mut scanned_items[ii];
                            let v = match it.parsed_law.take() {
                                Some(v) => v,
                                None => read_law_slice_from_open_file(
                                    &laws_file,
                                    &laws_path,
                                    it.byte_offset,
                                    it.byte_len,
                                )
                                .unwrap_or_else(|e| die(&e)),
                            };
                            src_laws.insert(lid.clone(), v);
                        }
                        let Some(blob) = hit_stats_blobs.get(&old_order_idx) else {
                            if segpack_attempt == 0 {
                                eprintln!(
                                "klaw-sem: 경고: 히트 법령({lid}, old_idx={old_order_idx}) 통계 슬라이스 누락 감지 — 손상된 Pack 을 폐기하고 재구축합니다"
                            );
                                if !shared_sem {
                                    klaw_rec::segpack::purge_corrupt_pack_pair(&sem_dir);
                                }
                                continue 'segpack_retry;
                            }
                            die(&format!(
                            "segpack hit stats blob missing for {lid} (old_idx={old_order_idx})"
                        ));
                        };
                        if let Err(e) =
                            absorb_stats_blob_into_totals(blob, &mut total, &mut pen_counter)
                        {
                            if segpack_attempt == 0 {
                                eprintln!(
                                "klaw-sem: 경고: 히트 법령({lid}) 통계 블롭 역직렬화 손상 감지 — 손상된 Pack 을 폐기하고 재구축합니다: {e}"
                            );
                                if !shared_sem {
                                    klaw_rec::segpack::purge_corrupt_pack_pair(&sem_dir);
                                }
                                continue 'segpack_retry;
                            }
                            die(&e);
                        }
                        sem_manifest_entries.push(klaw_sem::manifest::SemManifestEntry {
                            law_id: updated_entry.law_id.clone(),
                            sem_sha256: updated_entry.sem_sha256_hex.clone(),
                            rows: updated_entry.sem_rows,
                            byte_len: updated_entry.sem_byte_len,
                        });
                        merge_plan.push(klaw_rec::segpack::LawMergeSource::Hit {
                            old_order_idx,
                            updated_entry,
                        });
                    }
                    ItemPlan::Todo { ctx_sig_bytes } => {
                        n_laws += 1;
                        let (w, exp_res, src_opt) = todo_results.remove(&ii).expect("todo result");
                        match exp_res {
                            Ok(v) => {
                                if !v.is_empty() {
                                    dst_expired.insert(lid.clone(), v);
                                }
                            }
                            Err(e) => {
                                legacy_drops.push(lid.clone());
                                errors.insert(lid, e);
                                continue;
                            }
                        }
                        if let Some(sl) = src_opt {
                            src_laws.insert(lid.clone(), sl);
                        }
                        if let Some(e) = w.err {
                            legacy_drops.push(lid.clone());
                            errors.insert(lid, e);
                            continue;
                        }
                        cached_n += w.cached as u64;
                        let Some(sm) = w.sem_meta else {
                            legacy_drops.push(lid.clone());
                            errors.insert(
                                lid,
                                "sem_meta 누락: 매니페스트 무결성 위반 (INV-02/05)".to_string(),
                            );
                            continue;
                        };
                        let Some(sem_stamp) = w.sem_stamp else {
                            legacy_drops.push(lid.clone());
                            errors.insert(
                                lid,
                                "sem 파일 스탬프 누락: 매니페스트 무결성 위반 (INV-05)".to_string(),
                            );
                            continue;
                        };
                        let st_val = w.st.expect("successful WorkOut has st");
                        let st_json_bytes = serde_json::to_vec(&st_val).expect("st json");
                        let mut exp_arr = [0i64; 5];
                        for (idx_e, (_, cnt)) in w.expired.iter().enumerate() {
                            exp_arr[idx_e] = *cnt;
                        }

                        let (pen_rows, pen_c) = w
                            .penalty
                            .unwrap_or_else(|| (Vec::new(), Counter::default()));
                        let mut penalty_bytes = Vec::new();
                        let penalty_rows = pen_rows.len() as u32;
                        for pr in &pen_rows {
                            penalty_bytes.extend_from_slice(&pyjson::line(pr, Style::Std));
                        }
                        let penalty_counter_pairs: Vec<(Vec<u8>, i64)> = pen_c
                            .m
                            .values()
                            .map(|(k, v)| (serde_json::to_vec(k).expect("pen counter key"), *v))
                            .collect();

                        let stats_blob = klaw_rec::segpack::LawStatsBlob {
                            st_json_bytes,
                            expired_counts: exp_arr,
                            penalty_counter_pairs,
                        };
                        absorb_stats_blob_into_totals(&stats_blob, &mut total, &mut pen_counter)
                            .unwrap_or_else(|e| die(&e));

                        // 법령별 샤드 줄을 256개 버킷으로 묶되 각 버킷 내부 행 순서(norms -> qtys -> defs -> dls)는 100% 보존한다.
                        let mut by_bucket: std::collections::BTreeMap<usize, (Vec<u8>, u32)> =
                            std::collections::BTreeMap::new();
                        for (kind, n, b) in w.shard_lines {
                            let b_idx = klaw_rec::segpack::shard_bucket_index(kind, n)
                                .expect("valid shard bucket");
                            let rows_in_b = b.iter().filter(|&&c| c == b'\n').count() as u32;
                            let slot = by_bucket.entry(b_idx).or_insert_with(|| (Vec::new(), 0));
                            slot.0.extend_from_slice(&b);
                            slot.1 += rows_in_b;
                        }
                        let shard_slices: Vec<(usize, Vec<u8>, u32)> = by_bucket
                            .into_iter()
                            .filter(|(_, (bytes, _))| !bytes.is_empty())
                            .map(|(b_idx, (bytes, rows))| (b_idx, bytes, rows))
                            .collect();

                        let mut typing_bytes = Vec::new();
                        let typing_rows = w.typing.len() as u32;
                        for t in &w.typing {
                            typing_bytes.extend_from_slice(&pyjson::line(t, Style::Std));
                        }

                        let is_vol = scanned_items[ii].line_scan.volatile;
                        let mut entry = klaw_rec::segpack::ManifestLawEntry {
                            law_id: lid.clone(),
                            law_sha256_sig: scanned_items[ii].line_scan.law_sha256_sig.clone(),
                            ctx_sig_bytes: ctx_sig_bytes.unwrap_or_default(),
                            law_input_sig: if is_vol {
                                VOLATILE_NEVER_HIT_SIG.to_string()
                            } else {
                                scanned_items[ii].line_scan.law_input_sig.clone()
                            },
                            knp_sig: w.knp_sig,
                            sem_sha256_hex: sm.sem_sha256.clone(),
                            sem_rows: sm.rows,
                            sem_byte_len: sm.byte_len,
                            sem_stamp,
                            shard_presence_bitmap: [0u64; 4],
                            has_typing_slice: !typing_bytes.is_empty(),
                            has_penalty_slice: !penalty_bytes.is_empty(),
                        };
                        for &(b_idx, ref bytes, _) in &shard_slices {
                            if !bytes.is_empty() {
                                entry.set_shard_present(b_idx);
                            }
                        }
                        sem_manifest_entries.push(sm);
                        dirty_in_plan += 1;
                        merge_plan.push(klaw_rec::segpack::LawMergeSource::Fresh(Box::new(
                            klaw_rec::segpack::FreshLawPackData {
                                entry,
                                shard_slices,
                                typing_bytes,
                                typing_rows,
                                penalty_bytes,
                                penalty_rows,
                                stats_blob,
                            },
                        )));
                    }
                }
            }
            for (lid, msg) in &ord_err_map {
                errors.entry(lid.clone()).or_insert_with(|| msg.clone());
            }
            cleanup_legacy_rec_entries(&sem_dir, ver_p, &legacy_drops);

            let mut rep_base =
                coverage(&total, &errors, &version, knp.is_some()).unwrap_or_else(|e| die(&e));
            let pen_stats_val = Value::Object(
                pen_counter
                    .m
                    .values()
                    .map(|(k, v)| (klaw_sem::total::key_str(k), json!(v)))
                    .collect(),
            );
            let cached_cov_bytes = if errors.is_empty() {
                Some(serde_json::to_vec(&rep_base).expect("cov base json"))
            } else {
                None
            };
            let cached_pen_bytes = if errors.is_empty() {
                Some(serde_json::to_vec(&pen_stats_val).expect("pen stats json"))
            } else {
                None
            };

            let typing_tmp_opt: Option<(PathBuf, String)> = o.get("typing").map(|p| {
                (
                    PathBuf::from(format!("{p}.tmp-{}", std::process::id())),
                    p.clone(),
                )
            });
            let mut typing_file_opt: Option<BufWriter<File>> =
                typing_tmp_opt.as_ref().map(|(tmp, _)| {
                    let f = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(tmp)
                        .unwrap_or_else(|e| die(&format!("{}: {e}", tmp.display())));
                    BufWriter::new(f)
                });
            let pen_tmp_opt: Option<(PathBuf, String)> = if errors.is_empty() {
                o.get("penalty").map(|pp| {
                    (
                        PathBuf::from(format!("{pp}.tmp-{}", std::process::id())),
                        pp.clone(),
                    )
                })
            } else {
                None
            };
            let mut pen_tmp_writer: Option<BufWriter<File>> =
                pen_tmp_opt.as_ref().map(|(tmp, _)| {
                    let f = std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(tmp)
                        .unwrap_or_else(|e| die(&format!("{}: {e}", tmp.display())));
                    BufWriter::new(f)
                });

            // 변경 법령 비율이 10% 미만(`0 < dirty * 10 < total`)일 때 스트리밍 CoW 청크 병합 활성화 (#36 AC 2).
            // `global_compat == false` 또는 히트 법령이 0건일 때는 워커가 `#54` 규칙 재바인딩으로 기존 Pack 을
            // 축출했을 수 있으므로 `old_state` 를 열지 않고 즉시 클린 Pack 으로 커밋한다.
            let allow_cow = global_compat
                && pack_hits_count > 0
                && prev_pair.is_some()
                && dirty_in_plan > 0
                && dirty_in_plan * 10 < merge_plan.len();
            let old_state_ref = if global_compat && pack_hits_count > 0 {
                prev_pair.as_ref().map(|(m, p)| (m, p.as_path()))
            } else {
                None
            };

            // 공용 심볼릭 링크 `out/sem` 에서 기존 매니페스트에 이번 실행 밖의 타 빌드 법령이 있는 경우에만
            // 임시 디렉터리에 Pack 을 커밋해 공용 캐시 덮어쓰기를 방지한다 (#911).
            let has_foreign_shared_laws = shared_sem
                && prev_pair.as_ref().is_some_and(|(m, _)| {
                    m.laws.iter().any(|e| !all_non_ctx_ids.contains(&e.law_id))
                });
            let pack_commit_dir = if has_foreign_shared_laws {
                let scratch = out.join(format!(".segpack.shared.tmp.{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&scratch);
                std::fs::create_dir_all(&scratch)
                    .unwrap_or_else(|e| die(&format!("{}: {e}", scratch.display())));
                scratch
            } else {
                sem_dir.clone()
            };

            let commit_out = match klaw_rec::segpack::commit_manifest_and_pack(
                klaw_rec::segpack::CommitPackInputs {
                    sem_dir: &pack_commit_dir,
                    code_build_sig: junyong::JUNYONG_CODE_HASH.to_string(),
                    sem_version: &version,
                    rec_ver_sig,
                    json_style: style_u8,
                    np_enabled: knp.is_some(),
                    knp_env_sig: knp_env_sig.clone(),
                    extra_ord_deleg_sig: extra_ord_deleg_sig.clone(),
                    line_scan_cache: new_line_scan_cache,
                    plan: &merge_plan,
                    old_state: old_state_ref,
                    allow_cow,
                    opts: klaw_rec::segpack::PackBuildOptions::default(),
                    shards_out_dir: Some(&sd),
                    typing_sink: typing_file_opt
                        .as_mut()
                        .map(|w| w as &mut dyn std::io::Write),
                    penalty_sink: pen_tmp_writer
                        .as_mut()
                        .map(|w| w as &mut dyn std::io::Write),
                    cached_coverage_base_json: cached_cov_bytes,
                    cached_penalty_stats_json: cached_pen_bytes,
                    cached_junyong: None,
                },
            ) {
                Ok(co) => co,
                Err(e) => {
                    drop(typing_file_opt);
                    drop(pen_tmp_writer);
                    if let Some((ttmp, _)) = &typing_tmp_opt {
                        let _ = std::fs::remove_file(ttmp);
                    }
                    if let Some((tmp, _)) = &pen_tmp_opt {
                        let _ = std::fs::remove_file(tmp);
                    }
                    if has_foreign_shared_laws {
                        let _ = std::fs::remove_dir_all(&pack_commit_dir);
                    }
                    if segpack_attempt == 0 && old_state_ref.is_some() {
                        eprintln!(
                        "klaw-sem: 경고: 병합 중 기존 Pack 손상 감지 — 손상된 Pack 을 폐기하고 클린 재구축합니다: {e}"
                    );
                        if !shared_sem {
                            klaw_rec::segpack::purge_corrupt_pack_pair(&sem_dir);
                        }
                        continue;
                    }
                    die(&format!("segpack commit: {e}"))
                }
            };
            if has_foreign_shared_laws {
                let _ = std::fs::remove_dir_all(&pack_commit_dir);
            }

            let pack_cow_chunks = commit_out.stats.cow_reused_chunks;
            let pack_rebuilt_chunks = commit_out.stats.rebuilt_chunks;
            let mut committed_manifest = commit_out.manifest;
            let n_typing = committed_manifest.typing_channel.total_rows;
            let n_pen_rows = committed_manifest.penalty_channel.total_rows as usize;

            if let Some(mut tf) = typing_file_opt {
                tf.flush().unwrap();
            }
            if let Some((ttmp, tp)) = &typing_tmp_opt {
                std::fs::rename(ttmp, tp).unwrap_or_else(|e| {
                    let _ = std::fs::remove_file(ttmp);
                    die(&format!("{tp}: {e}"))
                });
            }
            if let Some(mut pf) = pen_tmp_writer {
                pf.flush().unwrap();
            }
            if let Err(e) = publish_shards(&out, &sd_final, &sd) {
                let _ = std::fs::remove_dir_all(&sd);
                if let Some((tmp, _)) = &pen_tmp_opt {
                    let _ = std::fs::remove_file(tmp);
                }
                die(&e);
            }
            let t_sem = t0.elapsed().as_secs_f64();

            if let (Some(p), Some(k)) = (o.get("knp-templates"), knp.as_ref()) {
                k.write_templates(Path::new(p))
                    .unwrap_or_else(|e| die(&format!("knp-templates: {e}")));
            }

            // 3. 준용 전파
            let mut n_moved = 0u64;
            if errors.is_empty() {
                if let Some(edges) = &jy_edges_opt {
                    let jy_cache_path: Option<PathBuf> = o
                        .get("junyong-cache")
                        .map(PathBuf::from)
                        .or_else(|| Some(sem_dir.join("_junyong")));
                    let jenv = junyong::JunyongEnv {
                        out: &out,
                        style,
                        chains: Some(&chains),
                        ord_deleg: ord_deleg.as_ref(),
                        knp: knp.as_ref(),
                        cache_dir: jy_cache_path.as_deref(),
                        knp_sig: &knp_env_sig,
                    };
                    let snap = junyong::propagate_reported_with_snapshot(
                        edges,
                        &src_laws,
                        &dst_expired,
                        &jenv,
                    )
                    .unwrap_or_else(|e| die(&format!("propagate_junyong: {e}")));
                    snap.stats.warn();
                    n_moved = snap.stats.moved;

                    if !has_foreign_shared_laws {
                        let ord_sig_str = ord_deleg.as_ref().map(|d| d.sig.as_str()).unwrap_or("");
                        let law_map: HashMap<String, &klaw_rec::segpack::ManifestLawEntry> =
                            committed_manifest
                                .laws
                                .iter()
                                .map(|e| (e.law_id.clone(), e))
                                .collect();
                        let exp_map: HashMap<String, &[klaw_rec::rec::ExpRow]> = scanned_items
                            .iter()
                            .filter(|it| !it.line_scan.context)
                            .filter_map(|it| {
                                it.line_scan
                                    .pre_ctx
                                    .as_ref()
                                    .ok()
                                    .map(|p| (it.line_scan.law_id.clone(), p.expired_rows()))
                            })
                            .collect();
                        if let Some(ws) = compute_junyong_snapshot_sig(
                            edges,
                            style_u8,
                            &knp_env_sig,
                            ord_sig_str,
                            &law_map,
                            &exp_map,
                        ) {
                            committed_manifest.cached_junyong =
                                Some(klaw_rec::segpack::CachedJunyongSnapshot {
                                    edges_sig: ws,
                                    moved: n_moved,
                                    norm_appends: snap.shard_appends,
                                    audit_bytes: if snap.audit_bytes.is_empty() {
                                        None
                                    } else {
                                        Some(snap.audit_bytes)
                                    },
                                });
                            let _ = committed_manifest.save_manifest_only(&sem_dir, 3);
                        }
                    }
                } else {
                    if let Err(e) = clear_stale_audit(&out) {
                        die(&e);
                    }
                }
            }

            // 4. coverage
            if let Some(js) = &jy_edge_stats {
                if let Some(ro) = rep_base.as_object_mut() {
                    ro.insert("junyong_edges".into(), js.clone());
                }
            }
            if let Some(p) = o.get("coverage") {
                write_file(p, &pyjson::indent1(&rep_base));
            }

            // 5. penalty 산출물 원자적 마무리
            let mut pen = Value::Null;
            if errors.is_empty() && want_penalty {
                if let Some((tmp, pp)) = &pen_tmp_opt {
                    std::fs::rename(tmp, pp).unwrap_or_else(|e| {
                        let _ = std::fs::remove_file(tmp);
                        die(&format!("{pp}: {e}"))
                    });
                }
                if let Some(sp) = o.get("penalty-stats") {
                    write_file(sp, pyjson::std_string(&pen_stats_val).as_bytes());
                }
                pen = json!({"rows": n_pen_rows, "stats": pen_stats_val});
            } else if !errors.is_empty() {
                if let Some((tmp, _)) = &pen_tmp_opt {
                    let _ = std::fs::remove_file(tmp);
                }
                if let Err(e) = clear_stale_outputs(&o, &["penalty", "penalty-stats"]) {
                    die(&e);
                }
                if let Err(e) = clear_stale_audit(&out) {
                    die(&e);
                }
            }

            let ps = sem::phase_stats();
            let report = json!({
                "laws": n_laws,
                "cached": cached_n,
                "errors": errors.len(),
                "typing": n_typing,
                "junyong_moved": n_moved,
                "units": rep_base["units"],
                "parsed": rep_base["parsed"],
                "penalty": pen,
                "sem_seconds": (t_sem * 1000.0).round() / 1000.0,
                "phase_ms": ps.to_json_ms(),
                "norm_sent_cache": {"hits": ps.norm_cache_hits, "misses": ps.norm_cache_misses},
                "gpu": ksem_front::gpu_earley_stats_json(),
                "io": {
                    "laws_file_opens": sem::laws_file_open_count(),
                    "sem_file_opens": sem::sem_file_open_count(),
                    "pack_hits": pack_hits_count,
                    "pack_misses": pack_misses_count,
                    "cow_reused_chunks": pack_cow_chunks,
                    "rebuilt_chunks": pack_rebuilt_chunks,
                }
            });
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

            if sem_manifest_entries.len() as u64 != n_laws {
                die(&format!(
                    "sem manifest 건수 불일치: entries={} != n_laws={n_laws} (INV-02)",
                    sem_manifest_entries.len()
                ));
            }
            if shared_sem {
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
            let shard_manifest_entries: Vec<klaw_sem::manifest::ShardManifestEntry> = commit_out
                .written_shards
                .into_iter()
                .map(|(shard_file, sha256, rows, byte_len)| {
                    klaw_sem::manifest::ShardManifestEntry {
                        shard_file,
                        sha256,
                        rows,
                        byte_len,
                    }
                })
                .collect();
            let final_shard_files: usize = if n_moved > 0 {
                match klaw_sem::manifest::build_shards_manifest_from_dir(&sd_final) {
                    Ok((_, entries)) => entries.len(),
                    Err(e) => die(&format!("shards manifest: {e}")),
                }
            } else {
                let cnt = shard_manifest_entries.len();
                if let Err(e) =
                    klaw_sem::manifest::write_shards_manifest(&sd_final, shard_manifest_entries)
                {
                    die(&format!("shards manifest: {e}"));
                }
                cnt
            };
            if let Err(e) = write_shards_complete(&sd_final, n_laws, final_shard_files) {
                die(&e);
            }
            return;
        }
    }

    // 비-Pack 경로 (`--rec-ver` 미지정 또는 `--knp-collect` 실행):
    // 단일 패스에서 열린 `laws_file` 핸들을 그대로 재사용해 `laws.jsonl` 추가 오픈(0회)과
    // `penalty` 워커 선계산을 동일하게 보장한다 (#36).
    let _unit_cas_batch = sem::begin_unit_cas_batch(&sem_dir);
    let env = Env {
        sem_dir: &sem_dir,
        version: &version,
        style,
        chains: Some(&chains),
        knp: knp.as_ref(),
        ord_deleg: ord_deleg.as_ref(),
        rec: None,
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
    let mut src_laws: HashMap<String, Value> = HashMap::new();
    let mut dst_expired: HashMap<String, Vec<klaw_rec::rec::ExpRow>> = HashMap::new();

    let gpu_active = ksem_front::gpu_mode_active();
    let sem_dir_ref = &sem_dir;
    let rec_dir_ref = &rec_dir;
    let ord_err_ref = &ord_err_map;

    for chunk_items in scanned_items.chunks_mut(window.max(1)) {
        let mut loaded: Vec<(bool, String, Option<Value>)> = Vec::with_capacity(chunk_items.len());
        for it in chunk_items.iter_mut() {
            let lid = it.line_scan.law_id.clone();
            if it.line_scan.context {
                loaded.push((true, lid, None));
                continue;
            }
            if ord_err_ref.contains_key(&lid) {
                loaded.push((false, lid, None));
                continue;
            }
            let v = match it.parsed_law.take() {
                Some(v) => v,
                None => read_law_slice_from_open_file(
                    &laws_file,
                    &laws_path,
                    it.byte_offset,
                    it.byte_len,
                )
                .unwrap_or_else(|e| die(&e)),
            };
            loaded.push((false, lid, Some(v)));
        }

        if gpu_active {
            let mut texts = Vec::new();
            let mut items_u = Vec::new();
            for (is_c, lid, l_opt) in &loaded {
                if *is_c || ord_err_ref.contains_key(lid) {
                    continue;
                }
                if let Some(l) = l_opt {
                    if !sem_dir_ref.join(format!("{lid}.jsonl")).exists() {
                        collect_cleaned_units_for_gpu(l, &mut texts, &mut items_u);
                    }
                }
            }
            if !texts.is_empty() || !items_u.is_empty() {
                let _ = ksem_front::prewarm_earley_for_cleaned_units(&texts, &items_u);
            }
        }

        let mapped: Vec<
            Option<(
                String,
                Option<sem::WorkOut>,
                Option<Vec<klaw_rec::rec::ExpRow>>,
                Option<Value>,
                Option<String>,
                bool,
            )>,
        > = loaded
            .into_par_iter()
            .map(|(is_c, lid, l_opt)| {
                if is_c {
                    return ord_err_ref
                        .get(&lid)
                        .map(|msg| (lid, None, None, None, Some(msg.clone()), false));
                }
                if let Some(msg) = ord_err_ref.get(&lid) {
                    if klaw_sem::check_law_id(&lid).is_ok() {
                        let _ = std::fs::remove_file(sem_dir_ref.join(format!("{lid}.jsonl")));
                        let _ = std::fs::remove_file(klaw_rec::recpkl::rec_path(rec_dir_ref, &lid));
                    }
                    return Some((lid, None, None, None, Some(msg.clone()), true));
                }
                let l = l_opt.expect("non-ctx non-ord-err has law Value");
                let w = sem::worker(&l, &env);
                let exp_opt = if need_dst.contains(&lid) {
                    match klaw_rec::rec::parse_expired(l.get("expired")) {
                        Ok(v) if v.is_empty() => None,
                        Ok(v) => Some(v),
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
            })
            .collect();

        for item in mapped.into_iter().flatten() {
            let (lid, w, exp_opt, src_opt, ord_err, count_law) = item;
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
                continue;
            }
            let w = w.expect("추출 오류가 아니면 worker 결과가 있다");
            if let Some(e) = w.err {
                errors.insert(lid, e);
                continue;
            }
            cached_n += w.cached as u64;
            match w.sem_meta {
                Some(m) => sem_manifest_entries.push(m),
                None => {
                    errors.insert(
                        lid,
                        "sem_meta 누락: 매니페스트 무결성 위반 (INV-02/05)".to_string(),
                    );
                    continue;
                }
            }
            if let Some(pen_pair) = w.penalty {
                precomputed_penalty.insert(lid.clone(), pen_pair);
            }
            {
                let st = w.st.as_ref().unwrap();
                let exp: [i64; 5] = w.expired.map(|(_, n)| n);
                klaw_sem::total::check_st_expired(st, &exp).unwrap_or_else(|e| die(&e));
                total.absorb(st).unwrap_or_else(|e| die(&e));
            }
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
        }
    }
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
    if let Err(e) = publish_shards(&out, &sd_final, &sd) {
        let _ = std::fs::remove_dir_all(&sd);
        die(&e);
    }
    let t_sem = t0.elapsed().as_secs_f64();

    if let (Some(p), Some(k)) = (o.get("knp-templates"), knp.as_ref()) {
        k.write_templates(Path::new(p))
            .unwrap_or_else(|e| die(&format!("knp-templates: {e}")));
    }

    let mut n_moved = 0u64;
    if errors.is_empty() {
        if let Some(edges) = jy_edges_opt {
            let jy_cache_path: Option<PathBuf> = if o.contains_key("knp-collect") {
                None
            } else {
                o.get("junyong-cache").map(PathBuf::from)
            };
            let jenv = junyong::JunyongEnv {
                out: &out,
                style,
                chains: Some(&chains),
                ord_deleg: ord_deleg.as_ref(),
                knp: knp.as_ref(),
                cache_dir: jy_cache_path.as_deref(),
                knp_sig: &knp_env_sig,
            };
            let rep = junyong::propagate_reported(&edges, &src_laws, &dst_expired, &jenv)
                .unwrap_or_else(|e| die(&format!("propagate_junyong: {e}")));
            rep.warn();
            n_moved = rep.moved;
        } else {
            if let Err(e) = clear_stale_audit(&out) {
                die(&e);
            }
        }
    }

    let mut rep = coverage(&total, &errors, &version, knp.is_some()).unwrap_or_else(|e| die(&e));
    if let Some(js) = &jy_edge_stats {
        if let Some(ro) = rep.as_object_mut() {
            ro.insert("junyong_edges".into(), js.clone());
        }
    }
    if let Some(p) = o.get("coverage") {
        write_file(p, &pyjson::indent1(&rep));
    }

    let mut pen = Value::Null;
    if errors.is_empty() && want_penalty {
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
        if let Err(e) = clear_stale_outputs(&o, &["penalty", "penalty-stats"]) {
            die(&e);
        }
        if let Err(e) = clear_stale_audit(&out) {
            die(&e);
        }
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
        "io": {
            "laws_file_opens": sem::laws_file_open_count(),
            "sem_file_opens": sem::sem_file_open_count(),
            "pack_hits": 0,
            "pack_misses": 0,
            "cow_reused_chunks": 0,
            "rebuilt_chunks": 0,
        }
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
    if sem_manifest_entries.len() as u64 != n_laws {
        die(&format!(
            "sem manifest 건수 불일치: entries={} != n_laws={n_laws} (INV-02)",
            sem_manifest_entries.len()
        ));
    }
    if shared_sem {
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
