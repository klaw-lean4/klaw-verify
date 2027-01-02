//! klaw-rec records: 법령 JSONL 과 sem 캐시 → 법령별 (st, recs) JSONL 과 샤드 파일.
//!
//! 인자는 닫힌 목록이다: 모르는 옵션·`--` 없는 토큰·중복 옵션·옵션이 삼킨 값은 오류로 끝난다(#742).
//! 입력을 모두 연 뒤에야 `--out` 을 자르고 `--shards` 의 낡은 파일을 지운다(입력 경로 오타로 산출물을 잃지 않는다).

use klaw_rec::*;
use rayon::prelude::*;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: klaw-rec records --laws FILE --sem-dir DIR --sem-version V [--chains FILE] [--ord-deleg FILE] \
[--knp FILE] [--knp-collect FILE] [--kiwi-model DIR] [--kiwi-lib FILE] [--knp-templates FILE] [--knp-keep IDS.json] \
[--rec-dir DIR --rec-ver JSON [--rec-ids IDS.json]] [--shards DIR] [--out FILE|-] [--jobs N] [--window N]";

/// 받는 옵션 이름. 여기 없는 이름은 오류다.
const OPTIONS: &[&str] = &[
    "laws",
    "sem-dir",
    "sem-version",
    "chains",
    "ord-deleg",
    "knp",
    "knp-collect",
    "kiwi-model",
    "kiwi-lib",
    "knp-templates",
    "knp-keep",
    "rec-dir",
    "rec-ver",
    "rec-ids",
    "shards",
    "out",
    "jobs",
    "window",
];

/// `--out` 임시 파일. 실패로 끝날 때(process::exit 는 Drop 을 부르지 않는다) 남기지 않도록 지운다.
static TMP_OUT_PATH: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
/// 샤드 임시 폴더. 실패로 끝날 때 지운다.
static TMP_SHARD_DIR: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

fn die(msg: &str) -> ! {
    if let Ok(mut g) = TMP_OUT_PATH.lock() {
        if let Some(p) = g.take() {
            let _ = std::fs::remove_file(p);
        }
    }
    if let Ok(mut g) = TMP_SHARD_DIR.lock() {
        if let Some(p) = g.take() {
            let _ = std::fs::remove_dir_all(p);
        }
    }
    eprintln!("klaw-rec: {msg}");
    std::process::exit(2)
}

/// 레코드 색인 파일 잠금. klaw-sem 과 같은 `_rec_index.lock` 을 써서 단독 실행과 본 경로가
/// 같은 `_rec_index.pkl` 을 동시에 읽고-고치고-쓰다 서로의 갱신을 잃지 않게 한다 (#22 리뷰).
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

fn lock_rec_index(dir: &Path) -> IndexLock {
    let path = dir.join("_rec_index.lock");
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

/// 같은 폴더 안의 임시 파일 경로. 같은 디스크에 있어야 rename 이 원자적이다.
fn tmp_out_path(target: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = target
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "out".to_string());
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{name}.tmp.{}.{seq}", std::process::id());
    match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    }
}

/// 스레드 수·창 크기 상한(#904).
const MAX_JOBS: usize = 1024;
const MAX_WINDOW: usize = 1_048_576;

/// 인자를 닫힌 목록으로 읽는다. `laws FILE`(대시 없음), `--job 4`(오타), `--laws --sem-dir D`(값 삼킴),
/// `--laws a --laws b`(중복)는 모두 오류다.
fn parse_args(argv: &[String]) -> Result<HashMap<String, String>, String> {
    if argv.first().map(|s| s.as_str()) != Some("records") {
        return Err(USAGE.into());
    }
    let mut o: HashMap<String, String> = HashMap::new();
    let mut i = 1;
    while i < argv.len() {
        let tok = &argv[i];
        let Some(name) = tok.strip_prefix("--") else {
            return Err(format!("알 수 없는 인자 {tok:?} (옵션은 --이름 꼴입니다)"));
        };
        if !OPTIONS.contains(&name) {
            return Err(format!("알 수 없는 옵션 --{name}"));
        }
        if o.contains_key(name) {
            return Err(format!("옵션 --{name} 이(가) 두 번 나왔습니다"));
        }
        let Some(v) = argv.get(i + 1) else {
            return Err(format!("옵션 --{name} 에 값이 없습니다"));
        };
        if v.starts_with("--") {
            return Err(format!(
                "옵션 --{name} 에 값이 없습니다 (다음 토큰 {v:?} 은(는) 옵션입니다)"
            ));
        }
        o.insert(name.to_string(), v.clone());
        i += 2;
    }
    Ok(o)
}

/// 음이 아닌 정수 옵션. 비숫자·음수·거대 값은 패닉이 아니라 오류다(#742).
fn num(opt: &HashMap<String, String>, k: &str, default: usize) -> Result<usize, String> {
    match opt.get(k) {
        None => Ok(default),
        Some(s) => s
            .parse::<usize>()
            .map_err(|_| format!("--{k}: 음이 아닌 정수가 아닙니다: {s:?}")),
    }
}

/// 검사를 마친 실행 인자.
struct Config {
    laws: String,
    sem_dir: PathBuf,
    version: String,
    chains: Option<String>,
    ord_deleg: Option<String>,
    knp: Option<String>,
    knp_collect: Option<String>,
    kiwi_model: Option<String>,
    kiwi_lib: Option<String>,
    knp_templates: Option<String>,
    knp_keep: Option<String>,
    rec_dir: Option<PathBuf>,
    rec_ver: Option<String>,
    rec_ids: Option<String>,
    shards: Option<PathBuf>,
    out: Option<String>,
    jobs: usize,
    window: usize,
}

impl Config {
    fn parse(argv: &[String]) -> Result<Config, String> {
        let opt = parse_args(argv)?;
        let g = |k: &str| opt.get(k).cloned();
        let laws = g("laws").ok_or(USAGE)?;
        let sem_dir = PathBuf::from(g("sem-dir").ok_or(USAGE)?);
        let version = match opt.get("sem-version") {
            Some(v) if !v.is_empty() => v.clone(),
            Some(_) => return Err("--sem-version 이 비어 있습니다".into()),
            None => {
                return Err(format!(
                    "--sem-version 이 필요합니다 (sem 캐시 버전 대조) — {USAGE}"
                ))
            }
        };
        let jobs = num(&opt, "jobs", 0)?;
        if jobs > MAX_JOBS {
            return Err(format!("--jobs 상한({MAX_JOBS})을 넘었습니다: {jobs}"));
        }
        let threads = if jobs > 0 {
            jobs
        } else {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        };
        let window = num(&opt, "window", threads * 4)?;
        if window == 0 {
            return Err("--window 는 1 이상이어야 합니다 (0 은 한 건씩 처리하는 뜻으로 조용히 바뀌었습니다)".into());
        }
        if window > MAX_WINDOW {
            return Err(format!(
                "--window 상한({MAX_WINDOW})을 넘었습니다: {window}"
            ));
        }
        // 짝이 맞아야 뜻이 있는 옵션: 없으면 조용히 무시되던 것들이다(#742).
        if opt.contains_key("rec-dir") && !opt.contains_key("rec-ver") {
            return Err("--rec-dir 에는 --rec-ver 가 필요합니다".into());
        }
        if opt.contains_key("rec-ver") && !opt.contains_key("rec-dir") {
            return Err("--rec-ver 는 --rec-dir 와 함께 씁니다".into());
        }
        if opt.contains_key("rec-ids") && !opt.contains_key("rec-dir") {
            return Err("--rec-ids 는 --rec-dir 와 함께 씁니다".into());
        }
        if opt.contains_key("kiwi-lib") && !opt.contains_key("kiwi-model") {
            return Err("--kiwi-lib 는 --kiwi-model 과 함께 씁니다".into());
        }
        if opt.contains_key("knp-keep") && !opt.contains_key("kiwi-model") {
            return Err("--knp-keep 는 --kiwi-model 과 함께 씁니다".into());
        }
        if opt.contains_key("knp-templates")
            && !opt.contains_key("knp")
            && !opt.contains_key("kiwi-model")
        {
            return Err("--knp-templates 는 --knp 나 --kiwi-model 과 함께 씁니다".into());
        }
        Ok(Config {
            laws,
            sem_dir,
            version,
            chains: g("chains"),
            ord_deleg: g("ord-deleg"),
            knp: g("knp"),
            knp_collect: g("knp-collect"),
            kiwi_model: g("kiwi-model"),
            kiwi_lib: g("kiwi-lib"),
            knp_templates: g("knp-templates"),
            knp_keep: g("knp-keep"),
            rec_dir: g("rec-dir").map(PathBuf::from),
            rec_ver: g("rec-ver"),
            rec_ids: g("rec-ids"),
            shards: g("shards").map(PathBuf::from),
            out: g("out"),
            jobs,
            window,
        })
    }
}

/// JSON 객체 파일(`--chains`) 읽기.
fn read_json_object(p: &str, what: &str) -> serde_json::Map<String, Value> {
    let f = File::open(p).unwrap_or_else(|e| die(&format!("{what} {p}: {e}")));
    match serde_json::from_reader(BufReader::new(f)) {
        Ok(Value::Object(m)) => m,
        Ok(_) => die(&format!("{what} {p}: JSON 객체가 아닙니다")),
        Err(e) => die(&format!("{what} {p}: {e}")),
    }
}

fn read_string_list(p: &str, what: &str) -> HashSet<String> {
    let f = File::open(p).unwrap_or_else(|e| die(&format!("{what} {p}: {e}")));
    match serde_json::from_reader::<_, Vec<String>>(BufReader::new(f)) {
        Ok(v) => v.into_iter().collect(),
        Err(e) => die(&format!("{what} {p}: 문자열 목록이 아닙니다: {e}")),
    }
}

/// 샤드 폴더를 확인하고 낡은 `*.jsonl`(대소문자 무시) 목록을 돌려준다. 지우지는 않는다.
/// 읽기 오류를 건너뛰거나(`flatten`) 이름이 `*.jsonl` 인 폴더를 일부 지운 뒤 패닉하지 않는다.
fn stale_shards(d: &Path) -> Vec<PathBuf> {
    std::fs::create_dir_all(d).unwrap_or_else(|e| die(&format!("shards {}: {e}", d.display())));
    let rd = std::fs::read_dir(d).unwrap_or_else(|e| die(&format!("shards {}: {e}", d.display())));
    let mut stale: Vec<PathBuf> = vec![];
    for e in rd {
        let e = e.unwrap_or_else(|err| die(&format!("shards {}: {err}", d.display())));
        let p = e.path();
        if p.extension()
            .map(|x| x.to_string_lossy().eq_ignore_ascii_case("jsonl"))
            .unwrap_or(false)
        {
            stale.push(p);
        }
    }
    for p in &stale {
        match std::fs::symlink_metadata(p) {
            Ok(m) if m.is_dir() => die(&format!(
                "shards {}: {} 은(는) 폴더입니다 (지우지 않고 멈춥니다)",
                d.display(),
                p.display()
            )),
            Ok(_) => {}
            Err(e) => die(&format!("shards: {}: {e}", p.display())),
        }
    }
    stale
}

/// 스테이징 샤드를 기존 샤드와 바꿔 끼운다 (#22 리뷰, INV-07 원자적 스테이징).
/// 옛 샤드를 먼저 백업 폴더로 옮기고 새 샤드를 넣는다. 중간에 실패하면 넣은 새 파일을
/// 스테이징으로 되돌리고 백업을 복원해 옛 완전 샤드와 새 완전 샤드 중 하나만 남긴다.
/// 복원까지 실패하면 백업·스테이징을 지우지 않고 경로를 오류에 남긴다.
fn commit_shards(staging: &Path, d: &Path) -> Result<(), String> {
    let mut new_names: Vec<std::ffi::OsString> = vec![];
    for e in std::fs::read_dir(staging).map_err(|e| format!("shards {}: {e}", staging.display()))? {
        let e = e.map_err(|e| format!("shards {}: {e}", staging.display()))?;
        new_names.push(e.file_name());
    }
    new_names.sort();
    let mut old_names: Vec<std::ffi::OsString> = vec![];
    for e in std::fs::read_dir(d).map_err(|e| format!("shards {}: {e}", d.display()))? {
        let e = e.map_err(|e| format!("shards {}: {e}", d.display()))?;
        let p = e.path();
        if p.extension()
            .map(|x| x.to_string_lossy().eq_ignore_ascii_case("jsonl"))
            .unwrap_or(false)
        {
            if std::fs::symlink_metadata(&p)
                .map(|m| m.is_dir())
                .unwrap_or(false)
            {
                return Err(format!(
                    "shards {}: {} 은(는) 폴더입니다 (지우지 않고 멈춥니다)",
                    d.display(),
                    p.display()
                ));
            }
            old_names.push(e.file_name());
        }
    }
    old_names.sort();
    let backup = d.join(format!(".klaw-rec-old-{}", std::process::id()));
    if backup.exists() {
        return Err(format!(
            "shards {}: 백업 폴더가 이미 있어 덮지 않습니다 (스테이징 {} 보존)",
            backup.display(),
            staging.display()
        ));
    }
    std::fs::create_dir(&backup).map_err(|e| {
        format!(
            "shards {}: {e} (스테이징 {} 보존)",
            backup.display(),
            staging.display()
        )
    })?;
    let rollback =
        |placed: &[std::ffi::OsString], moved_old: &[std::ffi::OsString]| -> Vec<String> {
            let mut errs = vec![];
            for name in placed {
                if let Err(e) = std::fs::rename(d.join(name), staging.join(name)) {
                    errs.push(format!("{}: {e}", d.join(name).display()));
                }
            }
            for name in moved_old {
                if let Err(e) = std::fs::rename(backup.join(name), d.join(name)) {
                    errs.push(format!("{}: {e}", backup.join(name).display()));
                }
            }
            errs
        };
    let fail =
        |what: String, placed: &[std::ffi::OsString], moved_old: &[std::ffi::OsString]| -> String {
            let errs = rollback(placed, moved_old);
            if errs.is_empty() {
                let _ = std::fs::remove_dir(&backup);
                format!(
                    "{what} (옛 샤드 복원 완료, 스테이징 {} 보존)",
                    staging.display()
                )
            } else {
                format!(
                    "{what} (옛 샤드 복원 실패: {}; 백업 {}·스테이징 {} 보존)",
                    errs.join(", "),
                    backup.display(),
                    staging.display()
                )
            }
        };
    let mut moved_old: Vec<std::ffi::OsString> = vec![];
    for name in &old_names {
        if let Err(e) = std::fs::rename(d.join(name), backup.join(name)) {
            return Err(fail(
                format!("shard {}: {e}", d.join(name).display()),
                &[],
                &moved_old,
            ));
        }
        moved_old.push(name.clone());
    }
    let mut placed: Vec<std::ffi::OsString> = vec![];
    for name in &new_names {
        if let Err(e) = std::fs::rename(staging.join(name), d.join(name)) {
            return Err(fail(
                format!("shard {}: {e}", d.join(name).display()),
                &placed,
                &moved_old,
            ));
        }
        placed.push(name.clone());
    }
    // 교체 완료 뒤 정리 실패는 교체 자체를 실패로 만들지 않되 침묵하지 않는다.
    if let Err(e) = std::fs::remove_dir_all(&backup) {
        eprintln!("klaw-rec: 옛 샤드 백업 {} 정리 실패: {e}", backup.display());
    }
    if let Err(e) = std::fs::remove_dir_all(staging) {
        eprintln!(
            "klaw-rec: 샤드 스테이징 {} 정리 실패: {e}",
            staging.display()
        );
    }
    Ok(())
}

/// 경로를 절대 경로로 펴되, 존재하는 가장 깊은 조상까지만 정규화(심볼릭 링크 해소)하고
/// 그 아래 아직 없는 조각은 어휘적으로 붙인다. `follow_final` 이 거짓이면 마지막 조각이
/// 심볼릭 링크여도 따라가지 않는다(링크 이름 자체가 어느 폴더에 있는지를 본다).
fn resolved(p: &Path, follow_final: bool) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    let (base, tail) = if follow_final {
        (abs.clone(), None)
    } else {
        match (abs.parent(), abs.file_name()) {
            (Some(parent), Some(name)) => (parent.to_path_buf(), Some(name.to_os_string())),
            _ => (abs.clone(), None),
        }
    };
    for anc in base.ancestors() {
        if let Ok(c) = std::fs::canonicalize(anc) {
            let mut r = c;
            if let Ok(rest) = base.strip_prefix(anc) {
                for comp in rest.components() {
                    match comp {
                        std::path::Component::Normal(x) => r.push(x),
                        std::path::Component::ParentDir => {
                            r.pop();
                        }
                        _ => {}
                    }
                }
            }
            if let Some(name) = tail {
                r.push(name);
            }
            return r;
        }
    }
    abs
}

/// 같은 파일을 가리키는가. 서로 다른 이름의 하드링크는 정규화한 경로가 달라도 같은
/// 파일이므로, 둘 다 있으면 장치·inode 도 견준다. 아직 없는 경로는 조상을 정규화해
/// 견준다(심볼릭 링크·`./` 표기 차이로 같은 산출물을 두 번 여는 것을 막는다).
fn same_path(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(x), Ok(y)) = (std::fs::metadata(a), std::fs::metadata(b)) {
            if x.dev() == y.dev() && x.ino() == y.ino() {
                return true;
            }
        }
    }
    resolved(a, true) == resolved(b, true)
}

/// 산출물이 입력 디렉터리 안에 있는가. 이름 자체가 안에 있는 경우(`--shards` 안
/// `*.jsonl` 은 연 뒤 정리 단계가 지운다)와, 밖의 심볼릭 링크가 안의 파일을
/// 가리키는 경우(`--sem-dir` 캐시를 자른다) 모두 본다(#751 재리뷰).
fn inside_dir(p: &Path, dir: &Path) -> bool {
    let d = resolved(dir, true);
    resolved(p, false).starts_with(&d) || resolved(p, true).starts_with(&d)
}

fn cache_sig_json() -> String {
    format!(
        "{{\"bin\":\"klaw-rec\",\"schema\":1,\"code_sem_hash\":\"{}\",\"sub_hashes\":{{}},\"data_hashes\":{{}}}}",
        env!("KLAW_REC_CODE_SEM_HASH"),
    )
}

fn main() {
    // `std::env::args()` 는 비UTF-8 인자에서 패닉한다. 명시 오류(종료 코드 2)로 바꿔 끼운다 (#904).
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| match a.into_string() {
            Ok(s) => s,
            Err(os) => die(&format!(
                "인자가 UTF-8 이 아닙니다: {}",
                os.to_string_lossy()
            )),
        })
        .collect();
    if argv.first().map(String::as_str) == Some("--cache-sig") {
        if argv.len() != 1 {
            die("--cache-sig 는 추가 인자를 받지 않습니다");
        }
        println!("{}", cache_sig_json());
        return;
    }
    let cfg = Config::parse(&argv).unwrap_or_else(|e| die(&e));

    // 입력을 모두 먼저 연다: 여기서 실패하면 `--out` 도 `--shards` 도 아직 손대지 않았다.
    let laws_file =
        File::open(&cfg.laws).unwrap_or_else(|e| die(&format!("laws {}: {e}", cfg.laws)));
    let chains = cfg.chains.as_deref().map(|p| read_json_object(p, "chains"));
    let ord_deleg: Option<std::sync::Arc<klaw_rec::rec::OrdDeleg>> = cfg
        .ord_deleg
        .as_deref()
        .and_then(|p| klaw_rec::rec::load_ord_deleg(p).unwrap_or_else(|e| die(&e)))
        .map(std::sync::Arc::new);
    let rec_ids: Option<HashSet<String>> = cfg
        .rec_ids
        .as_deref()
        .map(|p| read_string_list(p, "rec-ids"));
    let knp = cfg
        .knp
        .as_deref()
        .map(|p| read_knp(Path::new(p)).unwrap_or_else(|e| die(&format!("knp: {e}"))));
    let live = match &cfg.kiwi_model {
        Some(_) => {
            let o: HashMap<String, String> = [
                ("kiwi-model", cfg.kiwi_model.clone()),
                ("kiwi-lib", cfg.kiwi_lib.clone()),
                ("knp-keep", cfg.knp_keep.clone()),
                ("knp-templates", cfg.knp_templates.clone()),
            ]
            .into_iter()
            .filter_map(|(k, v)| v.map(|v| (k.to_string(), v)))
            .collect();
            live_knp(&o).unwrap_or_else(|e| die(&e))
        }
        None => None,
    };
    let knp = knp.or(live);
    let rec_ver = cfg
        .rec_ver
        .as_deref()
        .map(|v| recpkl::ver_of(v).unwrap_or_else(|e| die(&e)));
    if let Some(d) = &cfg.rec_dir {
        std::fs::create_dir_all(d)
            .unwrap_or_else(|e| die(&format!("rec dir {}: {e}", d.display())));
    }
    if cfg.knp_collect.is_some() {
        let _ = rec::KNP_COLLECT.set(Default::default());
    }

    // 산출 파일은 먼저 열어 두고(권한·경로 오류를 미리 본다) 자르기는 샤드 정리가 끝난 뒤에 한다.
    // 본 출력 뒤에 쓰는 `--knp-templates`·`--knp-collect` 도 마찬가지다: 처리 뒤에야 열면
    // 경로 오류가 이미 쓴 본 산출물과 함께 종료 코드 2 로 나간다(#751).
    // 산출물이 서로·읽는 파일 입력과 같은 파일이면 뒤의 자르기가 앞의 산출물이나
    // 입력을 덮어쓰고도 종료 코드 0 이 되므로, 열기 전에 거부한다(#751).
    let mut outputs: Vec<(&str, &str)> = vec![];
    if let Some(p) = cfg.out.as_deref().filter(|p| *p != "-") {
        outputs.push(("out", p));
    }
    if knp.is_some() {
        if let Some(p) = cfg.knp_templates.as_deref() {
            outputs.push(("knp-templates", p));
        }
    }
    if let Some(p) = cfg.knp_collect.as_deref() {
        outputs.push(("knp-collect", p));
    }
    let mut inputs: Vec<(&str, &str)> = vec![("laws", cfg.laws.as_str())];
    for (what, p) in [
        ("chains", cfg.chains.as_deref()),
        ("rec-ids", cfg.rec_ids.as_deref()),
        ("knp", cfg.knp.as_deref()),
        ("knp-keep", cfg.knp_keep.as_deref()),
        ("kiwi-lib", cfg.kiwi_lib.as_deref()),
    ] {
        if let Some(p) = p {
            inputs.push((what, p));
        }
    }
    // `--ord-deleg` 는 쉼표로 나눈 경로 목록이다.
    if let Some(csv) = cfg.ord_deleg.as_deref() {
        for p in csv.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            inputs.push(("ord-deleg", p));
        }
    }
    // 디렉터리 입력 안에 산출물을 두면 샤드 정리가 지우거나 캐시·모델 파일을
    // 자르고도 종료 코드 0 이 되므로, 파일 입력과 마찬가지로 열기 전에 거부한다.
    let mut input_dirs: Vec<(&str, &Path)> = vec![("sem-dir", cfg.sem_dir.as_path())];
    if let Some(d) = &cfg.shards {
        input_dirs.push(("shards", d.as_path()));
    }
    if let Some(d) = &cfg.rec_dir {
        input_dirs.push(("rec-dir", d.as_path()));
    }
    if let Some(d) = &cfg.kiwi_model {
        input_dirs.push(("kiwi-model", Path::new(d.as_str())));
    }
    for (i, (what, p)) in outputs.iter().enumerate() {
        for (input, q) in &inputs {
            if same_path(Path::new(p), Path::new(q)) {
                die(&format!("{what} {p}: 입력 --{input} 와 같은 파일입니다"));
            }
        }
        for (input, d) in &input_dirs {
            if inside_dir(Path::new(p), d) {
                die(&format!(
                    "{what} {p}: 입력 --{input} 디렉터리 안에 있습니다"
                ));
            }
        }
        for (other, q) in &outputs[..i] {
            if same_path(Path::new(p), Path::new(q)) {
                die(&format!("{what} {p}: --{other} 와 같은 파일입니다"));
            }
        }
    }
    let open_out = |what: &str, p: &str| {
        File::options()
            .write(true)
            .create(true)
            .open(p)
            .unwrap_or_else(|e| die(&format!("{what} {p}: {e}")))
    };
    let templates_file = match (cfg.knp_templates.as_deref(), knp.as_ref()) {
        (Some(p), Some(_)) => Some(open_out("knp-templates", p)),
        _ => None,
    };
    let collect_file = cfg
        .knp_collect
        .as_deref()
        .map(|p| open_out("knp-collect", p));
    // `--out` 은 임시 파일에 쓰고 전부 성공한 뒤 rename 한다(#904). 예전에는 먼저 자르고
    // 직접 썼다: 중간 오류에 옛 산출물이 사라지고 부분 JSONL만 남았으며, process::exit 가
    // BufWriter 꼬리를 버렸다.
    let mut out_commit: Option<(PathBuf, PathBuf)> = None;
    let out_file = match cfg.out.as_deref() {
        None | Some("-") => None,
        Some(p) => {
            // 심볼릭 링크면 링크 자체를 끊어 덮지 않고 대상 파일을 교체한다.
            // 깨진 링크는 대상 경로를 어휘적으로 풀어 그 자리에 쓴다 (#904).
            let final_path = {
                let raw = PathBuf::from(p);
                match std::fs::symlink_metadata(&raw) {
                    Ok(m) if m.file_type().is_symlink() => {
                        let target = std::fs::read_link(&raw)
                            .unwrap_or_else(|e| die(&format!("out {p}: {e}")));
                        if target.is_absolute() {
                            target
                        } else {
                            raw.parent().map(|d| d.join(&target)).unwrap_or(target)
                        }
                    }
                    _ => raw,
                }
            };
            if let Ok(meta) = std::fs::metadata(&final_path) {
                if meta.is_dir() {
                    die(&format!("out {p}: 폴더입니다"));
                }
            }
            let existing_perms = std::fs::metadata(&final_path)
                .ok()
                .filter(|m| m.is_file())
                .map(|m| m.permissions());
            let tmp = tmp_out_path(&final_path);
            let f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .unwrap_or_else(|e| die(&format!("out {p}: {e}")));
            if let Some(perms) = existing_perms {
                let _ = f.set_permissions(perms);
            }
            if let Ok(mut g) = TMP_OUT_PATH.lock() {
                *g = Some(tmp.clone());
            }
            out_commit = Some((tmp, final_path));
            Some(f)
        }
    };
    // 샤드 폴더를 먼저 확인만 해 둔다(파일명 `*.jsonl` 폴더 등은 여기서 멈춘다).
    // 샤드는 임시 폴더에 모아 두고 전부 성공(n_err == 0 && n_skip == 0)했을 때만 바꿔 끼운다 (#22):
    // 부분 오류 결과가 완전한 샤드를 덮어쓰지 않게 한다.
    let mut staging: Option<PathBuf> = None;
    if let Some(d) = &cfg.shards {
        let _ = stale_shards(d);
        let st = d.join(format!(".klaw-rec-tmp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&st);
        std::fs::create_dir_all(&st)
            .unwrap_or_else(|e| die(&format!("shards {}: {e}", st.display())));
        if let Ok(mut g) = TMP_SHARD_DIR.lock() {
            *g = Some(st.clone());
        }
        staging = Some(st);
    }
    let mut out: Box<dyn Write> = match out_file {
        Some(f) => Box::new(BufWriter::new(f)),
        None => Box::new(BufWriter::new(std::io::stdout().lock())),
    };
    if cfg.jobs > 0 {
        rayon::ThreadPoolBuilder::new()
            .num_threads(cfg.jobs)
            .build_global()
            .unwrap_or_else(|e| die(&format!("jobs: {e}")));
    }

    let sem_dir = &cfg.sem_dir;
    let version = cfg.version.as_str();
    let shard_dir = &staging;
    let rec_dir = &cfg.rec_dir;
    let window = cfg.window;
    // 레코드 캐시 색인 항목의 입력 서명: `klaw-sem` 의 `law_input_sig + "|opt:" + rec_opt_sig` 와 같아야
    // 단독 실행이 쓴 색인 항목을 본 경로가 재사용한다 (#22).
    let rec_opt: Option<String> = match (&cfg.rec_dir, &rec_ver) {
        (Some(_), Some(_)) => Some(
            recpkl::opt_sig(
                &cfg.version,
                cfg.knp.as_deref(),
                cfg.kiwi_model.as_deref(),
                cfg.kiwi_lib.as_deref(),
                cfg.knp_collect.is_some(),
                cfg.ord_deleg.as_deref(),
                cfg.knp_keep.as_deref(),
            )
            .unwrap_or_else(|e| die(&format!("rec-opt: {e}"))),
        ),
        _ => None,
    };
    let mut files: HashMap<(&'static str, u32), BufWriter<File>> = HashMap::new();
    let rd = BufReader::new(laws_file);
    let mut lines = rd.lines();
    let (mut n_laws, mut n_err, mut n_dup, mut n_skip_err, mut n_skip_null) =
        (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut seen: HashSet<String> = HashSet::new();
    let mut rec_index_entries: Vec<(String, recpkl::P)> = Vec::new();
    let mut lineno = 0usize;

    enum Job {
        Law(Value, Option<String>),
        Skipped(String),
    }

    loop {
        // 창 크기: 한 번에 들고 있는 법령 수. 큰 법령 하나의 sem 줄이 수십 MB 라 작게 둔다.
        // 창이 커도 선할당하지 않는다(거대한 `--window` 로 메모리를 잡아 죽지 않게).
        let mut batch: Vec<Job> = Vec::with_capacity(window.min(4096));
        for l in lines.by_ref() {
            let l = match l {
                Ok(l) => l,
                Err(e) => die(&format!("laws {}: {e}", cfg.laws)),
            };
            lineno += 1;
            if l.trim().is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(&l)
                .unwrap_or_else(|e| die(&format!("laws {}:{lineno}: {e}", cfg.laws)));
            // klaw-xml parse 의 줄({"file","law","err"})이면 law 를 꺼낸다
            let law =
                if v.get("file").is_some() && v.get("law").is_some() && v.get("articles").is_none()
                {
                    if klaw_rec::util::truthy(v.get("err")) {
                        // 파싱 실패 줄도 출력에 행으로 남긴다(입력 줄 수와 출력 행 수를 맞추고 건너뛴 사실을 산출물에 적는다, #22).
                        n_skip_err += 1;
                        batch.push(Job::Skipped(format!(
                            "laws {}:{lineno}: 파싱 오류(err) 줄을 건너뛰었습니다",
                            cfg.laws
                        )));
                        if batch.len() >= window {
                            break;
                        }
                        continue;
                    }
                    match v.get("law") {
                        Some(Value::Null) | None => {
                            n_skip_null += 1;
                            batch.push(Job::Skipped(format!(
                                "laws {}:{lineno}: law 가 null 인 줄을 건너뛰었습니다",
                                cfg.laws
                            )));
                            if batch.len() >= window {
                                break;
                            }
                            continue;
                        }
                        Some(x) => x.clone(),
                    }
                } else {
                    v
                };
            // 중복 법령 id: 샤드에 두 번 들어가고 레코드 캐시는 같은 파일에 병렬로 쓴다(#742).
            let lid = text::py_str(law.get("id").unwrap_or(&Value::Null));
            let dup = if seen.contains(&lid) {
                n_dup += 1;
                Some(format!(
                    "laws {}:{lineno}: 중복된 법령 id {lid:?}",
                    cfg.laws
                ))
            } else {
                seen.insert(lid);
                None
            };
            batch.push(Job::Law(law, dup));
            if batch.len() >= window {
                break;
            }
        }
        if batch.is_empty() {
            break;
        }
        type Sl = Result<Vec<(&'static str, u32, Vec<u8>)>, String>;
        let res: Vec<(LawOut, Sl, Option<(String, recpkl::P)>, bool)> = batch
            .par_iter()
            .map(|job| {
                let (law, dup) = match job {
                    Job::Skipped(msg) => {
                        let o = LawOut {
                            id: Value::Null,
                            st: None,
                            recs: None,
                            err: Some(msg.clone()),
                        };
                        return (o, Ok(vec![]), None, true);
                    }
                    Job::Law(law, dup) => (law, dup),
                };
                if let Some(e) = dup {
                    let o = LawOut {
                        id: law.get("id").cloned().unwrap_or(Value::Null),
                        st: None,
                        recs: None,
                        err: Some(e.clone()),
                    };
                    return (o, Ok(vec![]), None, false);
                }
                let mut o = process_law(
                    law,
                    sem_dir,
                    version,
                    chains.as_ref(),
                    knp.as_ref(),
                    ord_deleg.as_ref(),
                );
                let mut idx_entry = None;
                if let (Some(rd), Some(ver), Some(st), Some(recs)) =
                    (rec_dir, &rec_ver, &o.st, &o.recs)
                {
                    let lid = text::py_str(&o.id);
                    // volatile(시행 전 조문 있음) 법령은 본 경로처럼 레코드 캐시를 쓰지 않는다.
                    let vol = klaw_rec::util::law_has_future(law);
                    if !vol && rec_ids.as_ref().map(|s| s.contains(&lid)).unwrap_or(true) {
                        let r = recpkl::ctx_sig(law, chains.as_ref(), ord_deleg.as_ref()).and_then(
                            |cs| {
                                recpkl::write_rec(rd, ver, law, cs.clone(), st, recs)?;
                                let sha =
                                    recpkl::P::from_json(law.get("sha256").unwrap_or(&Value::Null));
                                let sig = recpkl::P::Str(format!(
                                    "{}{}",
                                    klaw_rec::util::law_input_sig(law),
                                    format!("|opt:{}", rec_opt.as_deref().unwrap_or(""))
                                ));
                                Ok(recpkl::P::Tuple(vec![sha, cs, sig]))
                            },
                        );
                        match r {
                            Ok(v) => idx_entry = Some((lid, v)),
                            Err(e) => {
                                o.err = Some(e);
                                o.st = None;
                                o.recs = None;
                            }
                        }
                    }
                }
                let mut sl = match &o.recs {
                    Some(r) if shard_dir.is_some() => shard_lines(r),
                    _ => Ok(vec![]),
                };
                if let Err(e) = &sl {
                    o.err = Some(e.clone());
                    o.st = None;
                    o.recs = None;
                    idx_entry = None;
                    sl = Ok(vec![]);
                }
                if o.err.is_some() {
                    idx_entry = None;
                }
                (o, sl, idx_entry, false)
            })
            .collect();
        drop(batch);
        for (o, sl, idx_entry, skipped) in res {
            if !skipped {
                n_laws += 1;
                if o.err.is_some() {
                    n_err += 1;
                }
            }
            if let Some(e) = idx_entry {
                rec_index_entries.push(e);
            }
            if let Err(e) = serde_json::to_writer(&mut out, &o.to_json()) {
                die(&format!("out write: {e}"));
            }
            if let Err(e) = out.write_all(b"\n") {
                die(&format!("out write: {e}"));
            }
            if let (Some(d), Ok(sl)) = (shard_dir, sl) {
                if o.err.is_none() && !skipped {
                    for (kind, n, b) in sl {
                        let f = match files.entry((kind, n)) {
                            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                            std::collections::hash_map::Entry::Vacant(e) => {
                                let p = d.join(format!("{kind}-{n:02}.jsonl"));
                                match File::create(&p) {
                                    Ok(f) => e.insert(BufWriter::new(f)),
                                    Err(err) => die(&format!("shard {}: {err}", p.display())),
                                }
                            }
                        };
                        if let Err(e) = f.write_all(&b) {
                            die(&format!("shard write: {e}"));
                        }
                    }
                }
            }
        }
    }
    for (_, mut f) in files {
        if let Err(e) = f.flush() {
            die(&format!("shards flush: {e}"));
        }
    }
    if let Err(e) = out.flush() {
        die(&format!("out flush: {e}"));
    }
    // 레코드 캐시 색인 갱신: 단독 실행이 쓴 레코드 파일도 색인에 올려야 본 경로가 재사용한다 (#22).
    if let (Some(rd), Some(ver)) = (&cfg.rec_dir, &rec_ver) {
        if !rec_index_entries.is_empty() {
            let idx_path = rd
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."))
                .join("_rec_index.pkl");
            // 읽기-수정-쓰기 구간을 klaw-sem 과 같은 잠금으로 직렬화한다 (#22 리뷰).
            let idx_dir = idx_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("."));
            let _index_lock = lock_rec_index(&idx_dir);
            let mut idx = match recpkl::Index::try_load(&idx_path, ver) {
                Ok(i) => i,
                Err(e) => {
                    eprintln!("klaw-rec: rec index 경고: {e} — 손상된 색인을 새로 씁니다");
                    recpkl::Index {
                        ver: ver.clone(),
                        map: Default::default(),
                    }
                }
            };
            let mut dirty = false;
            for (lid, v) in rec_index_entries.drain(..) {
                if idx.map.get(&lid) != Some(&v) {
                    idx.map.insert(lid, v);
                    dirty = true;
                }
            }
            if dirty {
                idx.save(&idx_path)
                    .unwrap_or_else(|e| die(&format!("rec index {}: {e}", idx_path.display())));
            }
        }
    }
    if let (Some(f), Some(k)) = (templates_file, knp.as_ref()) {
        f.set_len(0)
            .unwrap_or_else(|e| die(&format!("knp-templates: {e}")));
        let mut w = BufWriter::new(f);
        k.write_templates_to(&mut w)
            .unwrap_or_else(|e| die(&format!("knp-templates: {e}")));
    }
    if let Some(f) = collect_file {
        // 모은 주어 글을 정렬해 한 줄에 하나(JSON 문자열)씩
        let mut v: Vec<String> = rec::KNP_COLLECT
            .get()
            .unwrap()
            .lock()
            .unwrap()
            .drain()
            .collect();
        v.sort();
        f.set_len(0)
            .unwrap_or_else(|e| die(&format!("knp-collect: {e}")));
        let mut w = BufWriter::new(f);
        for t in v {
            if let Err(e) = serde_json::to_writer(&mut w, &t) {
                die(&format!("knp-collect write: {e}"));
            }
            if let Err(e) = w.write_all(b"\n") {
                die(&format!("knp-collect write: {e}"));
            }
        }
        if let Err(e) = w.flush() {
            die(&format!("knp-collect flush: {e}"));
        }
    }
    let n_skip = n_skip_err + n_skip_null;
    if n_skip == 0 {
        eprintln!("klaw-rec: laws={n_laws} errors={n_err} duplicates={n_dup}");
    } else {
        eprintln!("klaw-rec: laws={n_laws} errors={n_err} duplicates={n_dup} skipped={n_skip} (err={n_skip_err}, null={n_skip_null})");
    }
    // 부분 오류도 성공(0)으로 접지 않는다 (#22): 오류·건너뛴 줄이 하나라도 있으면 1 로 끝난다.
    // 다만 쓸 수 있는 법령이 하나도 없으면(n_laws == 0 || n_err == n_laws) 옛 `--out` 을 덮지 않고,
    // 부분 성공이면 오류 행이 담긴 `--out` 을 남기고 샤드는 바꾸지 않는다.
    let nothing_usable = n_laws == 0 || n_err == n_laws;
    if nothing_usable {
        drop(out);
        if let Ok(mut g) = TMP_OUT_PATH.lock() {
            if let Some(p) = g.take() {
                let _ = std::fs::remove_file(p);
            }
        }
        if let Ok(mut g) = TMP_SHARD_DIR.lock() {
            if let Some(p) = g.take() {
                let _ = std::fs::remove_dir_all(p);
            }
        }
        eprintln!("klaw-rec: 쓸 수 있는 법령이 하나도 없습니다");
        std::process::exit(1);
    }
    if let Some((tmp, final_path)) = out_commit.take() {
        drop(out);
        if let Err(e) = std::fs::rename(&tmp, &final_path) {
            die(&format!(
                "out {}: 이름 바꾸기 실패: {e}",
                final_path.display()
            ));
        }
        if let Ok(mut g) = TMP_OUT_PATH.lock() {
            *g = None;
        }
    }
    let partial = n_err > 0 || n_skip > 0;
    match (&staging, &cfg.shards) {
        (Some(st), Some(d)) if !partial => {
            // 교체가 시작되면 실패해도 스테이징을 지우지 않는다: die() 가 지우지 않도록 먼저 푼다 (#22 리뷰).
            if let Ok(mut g) = TMP_SHARD_DIR.lock() {
                *g = None;
            }
            if let Err(e) = commit_shards(st, d) {
                die(&e);
            }
        }
        (Some(st), _) => {
            let _ = std::fs::remove_dir_all(st);
            if let Ok(mut g) = TMP_SHARD_DIR.lock() {
                *g = None;
            }
        }
        _ => {}
    }
    if partial {
        eprintln!("klaw-rec: 일부 법령이 오류({n_err})이거나 건너뛰어({n_skip}) 종료 코드 1 로 끝냅니다 (샤드는 바꾸지 않았습니다)");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|x| x.to_string()).collect()
    }

    fn cfg_err(xs: &[&str]) -> String {
        match Config::parse(&args(xs)) {
            Ok(_) => panic!("오류여야 합니다: {xs:?}"),
            Err(e) => e,
        }
    }

    #[test]
    fn rejects_unknown_duplicate_and_valueless_options() {
        // `--job 4` 같은 오타는 무시되지 않는다
        let e = cfg_err(&[
            "records",
            "--laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
            "--job",
            "4",
        ]);
        assert!(e.contains("알 수 없는 옵션 --job"), "{e}");
        // 대시 없는 `laws FILE` 은 옵션이 아니다
        let e = cfg_err(&[
            "records",
            "laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
        ]);
        assert!(e.contains("알 수 없는 인자"), "{e}");
        // 같은 옵션이 두 번
        let e = cfg_err(&[
            "records",
            "--laws",
            "a",
            "--laws",
            "b",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
        ]);
        assert!(e.contains("두 번"), "{e}");
        // 옵션이 다음 옵션을 값으로 삼키지 않는다
        let e = cfg_err(&["records", "--laws", "--sem-dir", "d", "--sem-version", "1"]);
        assert!(e.contains("값이 없습니다"), "{e}");
        // 값 없이 끝나는 옵션
        let e = cfg_err(&["records", "--laws"]);
        assert!(e.contains("값이 없습니다"), "{e}");
    }

    #[test]
    fn rejects_bad_numbers_and_requires_sem_version() {
        assert!(cfg_err(&[
            "records",
            "--laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
            "--jobs",
            "x"
        ])
        .contains("--jobs"));
        assert!(cfg_err(&[
            "records",
            "--laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
            "--jobs",
            "-1"
        ])
        .contains("--jobs"));
        assert!(cfg_err(&[
            "records",
            "--laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
            "--window",
            "0"
        ])
        .contains("--window"));
        assert!(cfg_err(&[
            "records",
            "--laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            ""
        ])
        .contains("비어"));
        assert!(cfg_err(&["records", "--laws", "a", "--sem-dir", "d"]).contains("--sem-version"));
    }

    #[test]
    fn rejects_options_without_their_pair() {
        assert!(cfg_err(&[
            "records",
            "--laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
            "--rec-dir",
            "r"
        ])
        .contains("--rec-ver"));
        assert!(cfg_err(&[
            "records",
            "--laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
            "--rec-ver",
            "1"
        ])
        .contains("--rec-dir"));
        assert!(cfg_err(&[
            "records",
            "--laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
            "--rec-ids",
            "i"
        ])
        .contains("--rec-dir"));
        assert!(cfg_err(&[
            "records",
            "--laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
            "--kiwi-lib",
            "l"
        ])
        .contains("--kiwi-model"));
        assert!(cfg_err(&[
            "records",
            "--laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
            "--knp-keep",
            "k"
        ])
        .contains("--kiwi-model"));
        assert!(cfg_err(&[
            "records",
            "--laws",
            "a",
            "--sem-dir",
            "d",
            "--sem-version",
            "1",
            "--knp-templates",
            "t"
        ])
        .contains("--knp"));
    }

    #[test]
    fn commit_shards_swaps_and_keeps_non_shard_files() {
        let d =
            std::env::temp_dir().join(format!("klaw_rec_commit_shards_ok_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let shards = d.join("shards");
        let staging = shards.join(".klaw-rec-tmp-test");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(shards.join("norm-00.jsonl"), b"OLD\n").unwrap();
        std::fs::write(shards.join("def-01.jsonl"), b"OLD2\n").unwrap();
        std::fs::write(shards.join("keep.txt"), b"KEEP\n").unwrap();
        std::fs::write(staging.join("norm-00.jsonl"), b"NEW\n").unwrap();
        commit_shards(&staging, &shards).unwrap();
        assert_eq!(
            std::fs::read(shards.join("norm-00.jsonl")).unwrap(),
            b"NEW\n"
        );
        assert!(
            !shards.join("def-01.jsonl").exists(),
            "낡은 샤드는 남지 않는다"
        );
        assert_eq!(std::fs::read(shards.join("keep.txt")).unwrap(), b"KEEP\n");
        assert!(!staging.exists(), "스테이징은 정리된다");
        let leftovers: Vec<_> = std::fs::read_dir(&shards)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("klaw-rec-old"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "백업 폴더가 남지 않는다: {leftovers:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn commit_shards_rolls_back_on_rename_failure() {
        let d = std::env::temp_dir().join(format!(
            "klaw_rec_commit_shards_fail_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        let shards = d.join("shards");
        let staging = shards.join(".klaw-rec-tmp-test");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(shards.join("norm-00.jsonl"), b"OLD\n").unwrap();
        // 이름이 겹치는 폴더가 있으면 파일 rename 이 실패한다 (교체 중간 실패 흉내).
        std::fs::create_dir_all(shards.join("blocker")).unwrap();
        std::fs::write(staging.join("norm-00.jsonl"), b"NEW\n").unwrap();
        std::fs::write(staging.join("blocker"), b"NEW2\n").unwrap();
        // 정렬 순서상 blocker 보다 먼저 들어가 placed 롤백까지 거치는 파일
        std::fs::write(staging.join("aaa-00.jsonl"), b"NEW3\n").unwrap();
        let err = commit_shards(&staging, &shards).unwrap_err();
        assert!(err.contains("복원 완료"), "{err}");
        // 옛 완전 샤드가 복원되고 새 샤드 원본은 스테이징에 보존된다.
        assert_eq!(
            std::fs::read(shards.join("norm-00.jsonl")).unwrap(),
            b"OLD\n"
        );
        assert_eq!(
            std::fs::read(staging.join("norm-00.jsonl")).unwrap(),
            b"NEW\n"
        );
        assert_eq!(std::fs::read(staging.join("blocker")).unwrap(), b"NEW2\n");
        assert!(
            !shards.join("aaa-00.jsonl").exists(),
            "먼저 들어간 새 샤드도 되돌린다"
        );
        assert_eq!(
            std::fs::read(staging.join("aaa-00.jsonl")).unwrap(),
            b"NEW3\n"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn reads_a_full_command_line() {
        let c = Config::parse(&args(&[
            "records",
            "--laws",
            "laws.jsonl",
            "--sem-dir",
            "out/sem",
            "--sem-version",
            "v1",
            "--chains",
            "c.json",
            "--knp",
            "k.jsonl",
            "--shards",
            "out/shards",
            "--out",
            "-",
            "--jobs",
            "2",
            "--window",
            "8",
        ]))
        .unwrap();
        assert_eq!(c.laws, "laws.jsonl");
        assert_eq!(c.sem_dir, PathBuf::from("out/sem"));
        assert_eq!(c.version, "v1");
        assert_eq!(c.jobs, 2);
        assert_eq!(c.window, 8);
        assert_eq!(c.out.as_deref(), Some("-"));
        assert!(c.rec_dir.is_none());
    }
}
