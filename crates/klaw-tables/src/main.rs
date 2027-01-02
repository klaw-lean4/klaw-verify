//! klaw-tables: 빌드 tables 단계(ksem/klawc.py stage_tables) 가운데 ktax·kequiv·kmirror 를 Rust 로.
//! kcap(위임 한도)은 klaw-num 몫이라 여기서 돌리지 않는다.
//!
//! klaw-tables run --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]
//!   LAWS.jsonl: 한 줄에 법령 dict 하나(b.laws 순서) 또는 klaw-xml 의 {"file","law","err"}
//!   OUT 에 brackets.jsonl, equiv.jsonl, number_roles.jsonl, mirrors.jsonl 과 (--no-lean 이 아니면)
//!   lean/KLawC/{Brackets/*.lean, Equivs/P*.lean, Mirrors.lean} 을 쓰고, 표준 출력에 통계 JSON 한 줄.
//! klaw-tables amend --laws LAWS.jsonl --out OUT [--no-lean] [--jobs N]
//!   kamend_impact.run (src/kamend.rs): amend_impact.jsonl, lean/KLawC/AmendImpact.lean
//!
//! 실행 경계 규칙 (#765): 인자 값 누락·흡수·중복, 범위 밖 `--jobs`, 잘못된 날짜·목록 파일,
//! 깨진 법령 줄·래퍼 `err`, 법령 0건, 입력=출력 경로는 모두 표준오류 + 종료 코드 2 로 멈춘다.
//! 산출물은 `out` 안 임시 디렉터리에 모아 **모든 단계가 성공한 뒤에만** `out` 으로 옮기므로,
//! 어느 단계가 실패해도 이전 산출물과 섞이지 않는다 (#822).

mod cli;
mod frac;
mod json;
mod kamend;
mod kdeleg;
mod kequiv;
mod khours;
mod klimit;
mod kmirror;
mod kquorum;
mod ksurch;
mod ktax;
mod ktrty;
mod law;
mod lean;
mod probe;
mod py;
#[allow(dead_code)]
mod pytables;
mod re;
mod specs;
mod subpass_cache;
#[cfg(test)]
mod subpass_deps;
mod xmltext;

use json::J;
use law::{InputStats, Law, Line};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const WINDOW: usize = 256;

/// 이 단계가 `--out` 아래에 쓰는 산출물. 입력 경로와 겹치면 실행 전에 멈춘다(#765).
const ARTIFACTS: [&str; 11] = [
    "brackets.jsonl",
    "equiv.jsonl",
    "number_roles.jsonl",
    "mirrors.jsonl",
    "deleg.jsonl",
    "limitation.jsonl",
    "quorum.jsonl",
    "surcharges.jsonl",
    "hours.jsonl",
    "amend_impact.jsonl",
    "treaty_cites.jsonl",
];

/// `--no-lean` 으로 다시 돌 때 갱신되지 않고 남는 Lean 모듈(`emit` 이 쓰는 자리)과 모듈 이름.
const LEAN_MODULE_SPECS: [(&str, &str); 7] = [
    ("lean/KLawC/Mirrors.lean", "KLawC.Mirrors"),
    ("lean/KLawC/Delegs.lean", "KLawC.Delegs"),
    ("lean/KLawC/AmendImpact.lean", "KLawC.AmendImpact"),
    ("lean/KLawC/HoursChecks.lean", "KLawC.HoursChecks"),
    ("lean/KLawC/Limitations.lean", "KLawC.Limitations"),
    ("lean/KLawC/Quorums.lean", "KLawC.Quorums"),
    ("lean/KLawC/Surcharges.lean", "KLawC.Surcharges"),
];

/// 실패로 끝날 때 지울 임시 산출물. `process::exit` 는 `Drop` 을 부르지 않으므로 `die_msg` 가 직접 지운다.
fn temps() -> &'static Mutex<Vec<PathBuf>> {
    static T: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(Vec::new()))
}

/// 아직 `out` 으로 옮기지 않은 이번 실행의 임시 디렉터리(하나).
fn stage_slot() -> &'static Mutex<Option<PathBuf>> {
    static S: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// 사유를 표준오류에 찍고 2 로 끝난다. 남은 임시 산출물은 지운다.
fn die_msg(msg: &str) -> ! {
    for p in temps().lock().expect("임시 파일 목록").drain(..) {
        let _ = std::fs::remove_file(p);
    }
    if let Some(d) = stage_slot().lock().expect("임시 디렉터리").take() {
        let _ = std::fs::remove_dir_all(d);
    }
    eprintln!("{msg}");
    std::process::exit(2);
}

fn die(e: frac::ValueError) -> ! {
    die_msg(&format!("ValueError: {}", e.0))
}

/// 이번 실행이 `out` 에 내놓을 파일을 모으는 임시 디렉터리 (#822).
///
/// 예전에는 단계마다 산출물을 곧바로 `out` 에서 바꿔 달았다. 그래서 뒤 단계(`surch`·`amend`·
/// `deleg`·`limit`·`quorum`·`hours`)가 실패하면 새 산출물과 옛 산출물이 섞인 채 끝났고,
/// Lean 모듈은 JSONL 을 바꾸기 전에 먼저 바뀌었다. 모든 계산을 이 디렉터리에서 끝낸 뒤에만
/// `out` 으로 옮기면, 어느 단계가 실패해도 `out` 은 이전 실행 그대로 남는다.
struct Stage {
    dir: PathBuf,
}

impl Stage {
    fn new(out: &Path) -> Stage {
        let pid = std::process::id();
        for n in 0..10_000u32 {
            let dir = out.join(format!(".klaw-tables-stage.{pid}.{n}"));
            // `create_dir` 는 이미 있는 파일·디렉터리·심볼릭 링크를 지우거나 따라가지 않고 원자적으로 거절한다 (#822).
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    *stage_slot().lock().expect("임시 디렉터리") = Some(dir.clone());
                    return Stage { dir };
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => die_msg(&format!("{} 를 만들지 못했습니다: {e}", dir.display())),
            }
        }
        die_msg(&format!(
            "{} 에 임시 작업 디렉터리를 만들지 못했습니다",
            out.display()
        ))
    }

    /// 성공했을 때만 부른다. 내용이 달라진 파일만 `out` 으로 옮긴다(같은 파일은 건드리지 않는다).
    fn commit(self, out: &Path) {
        if let Err(e) = commit_tree(&self.dir, out) {
            die_msg(&format!(
                "{} 의 산출물을 {} 로 옮기지 못했습니다: {e}",
                self.dir.display(),
                out.display()
            ));
        }
        *stage_slot().lock().expect("임시 디렉터리") = None;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// 두 파일의 바이트가 같은지 조각 단위로 비교한다. 통째로 읽으면 큰 산출물만큼 메모리를 쓴다.
fn files_equal(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (ma, mb) = (std::fs::metadata(a)?, std::fs::metadata(b)?);
    if !ma.is_file() || !mb.is_file() || ma.len() != mb.len() {
        return Ok(false);
    }
    let (mut fa, mut fb) = (File::open(a)?, File::open(b)?);
    let (mut ba, mut bb) = ([0u8; 64 * 1024], [0u8; 64 * 1024]);
    loop {
        let na = fa.read(&mut ba)?;
        let nb = fb.read(&mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

/// 임시 디렉터리의 파일을 `out` 의 같은 자리로 옮긴다. 바이트가 같으면 옮기지 않고 지운다
/// (증분 실행이 바뀌지 않은 산출물의 시각을 그대로 쓰도록).
///
/// 파일별 `rename` 이라 교체 단계 자체가 중간에 실패하면 이미 옮긴 파일은 되돌아가지 않는다.
/// 그 경우 오류에 실패 지점과 이미 교체된 파일 목록을 드러내, 섞인 상태를 침묵으로 넘기지 않는다.
fn commit_tree(stage: &Path, out: &Path) -> std::io::Result<()> {
    let mut files: Vec<PathBuf> = Vec::new();
    let mut stack = vec![stage.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)? {
            let e = e?;
            if e.file_type()?.is_dir() {
                stack.push(e.path());
            } else {
                files.push(e.path());
            }
        }
    }
    files.sort();
    let mut replaced: Vec<String> = Vec::new();
    for p in &files {
        let rel = match p.strip_prefix(stage) {
            Ok(r) => r.to_path_buf(),
            Err(_) => return Err(std::io::Error::other("임시 디렉터리 밖의 경로")),
        };
        let target = out.join(&rel);
        let step = (|| -> std::io::Result<bool> {
            match files_equal(&target, p) {
                Ok(true) => {
                    let _ = std::fs::remove_file(p);
                    Ok(false)
                }
                Ok(false) => {
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::rename(p, &target)?;
                    Ok(true)
                }
                // 대상이 아직 없으면 교체로 진행하고, 그 밖의 읽기 실패는 드러낸다.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::rename(p, &target)?;
                    Ok(true)
                }
                Err(e) => Err(e),
            }
        })();
        match step {
            Ok(true) => replaced.push(rel.display().to_string()),
            Ok(false) => {}
            Err(e) => {
                return Err(std::io::Error::other(format!(
                    "{} 교체 실패: {e} (이미 교체된 파일 {}건: {})",
                    rel.display(),
                    replaced.len(),
                    if replaced.is_empty() {
                        "없음".to_string()
                    } else {
                        replaced.join(", ")
                    }
                )));
            }
        }
    }
    Ok(())
}

/// 산출물을 고유한 `.이름.<pid>.<n>.tmp` 에 새로 만들고(`create_new`), 다 쓴 뒤에만 제자리로 바꿔 단다.
struct TempArtifact {
    tmp: PathBuf,
}

impl TempArtifact {
    fn create(out: &Path, name: &str) -> (BufWriter<File>, TempArtifact) {
        let pid = std::process::id();
        for n in 0..10_000u32 {
            let tmp = out.join(format!(".{name}.{pid}.{n}.tmp"));
            match OpenOptions::new().write(true).create_new(true).open(&tmp) {
                Ok(f) => {
                    temps().lock().expect("임시 파일 목록").push(tmp.clone());
                    return (BufWriter::new(f), TempArtifact { tmp });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => die_msg(&format!(
                    "{}/{} 를 쓰지 못했습니다: {e}",
                    out.display(),
                    name
                )),
            }
        }
        die_msg(&format!(
            "{}/{} 의 임시 파일을 만들지 못했습니다",
            out.display(),
            name
        ))
    }

    fn commit(mut w: BufWriter<File>, a: TempArtifact, out: &Path, name: &str) {
        if let Err(e) = w.flush() {
            die_msg(&format!(
                "{}/{} 를 쓰지 못했습니다: {e}",
                out.display(),
                name
            ));
        }
        drop(w);
        if let Err(e) = std::fs::rename(&a.tmp, out.join(name)) {
            die_msg(&format!(
                "{}/{} 를 바꿔 달지 못했습니다: {e}",
                out.display(),
                name
            ));
        }
        temps()
            .lock()
            .expect("임시 파일 목록")
            .retain(|p| p != &a.tmp);
    }
}

/// 계산이 모두 끝난 뒤 한 번에 바꿔 달 임시 산출물. 실패할 수 있는 계산보다 먼저 교체하면
/// 새 산출물과 옛 산출물이 섞인다 (#765 리뷰 후속).
type PendingArtifact = (BufWriter<File>, TempArtifact, &'static str);

fn commit_pending(out: &Path, pending: Vec<PendingArtifact>) {
    for (w, tmp, name) in pending {
        TempArtifact::commit(w, tmp, out, name);
    }
}

fn write_or_die(w: &mut impl Write, body: &[u8], out: &Path, name: &str) {
    if let Err(e) = w.write_all(body) {
        die_msg(&format!(
            "{}/{} 를 쓰지 못했습니다: {e}",
            out.display(),
            name
        ));
    }
}

/// 입력 파일이 이번 실행이 덮어쓸 산출물과 같은 파일이면 멈춘다(예전에는 입력이 절삭됐다, #765).
///
/// Lean 모듈 자리(`lean/` 아래, `--no-lean` 이 아닐 때 생성기가 쓰거나 지우는 곳)도 대상이다.
/// 임시 파일은 이제 `out` 이 아니라 임시 디렉터리에 생기므로 입력과 겹치지 않는다 (#822).
fn check_input_is_not_output(laws_path: &str, out: &Path) -> Result<(), String> {
    if laws_path == "-" {
        return Ok(());
    }
    let input = std::fs::canonicalize(laws_path)
        .map_err(|e| format!("--laws {laws_path} 를 열지 못했습니다: {e}"))?;
    for name in ARTIFACTS
        .iter()
        .copied()
        .chain(LEAN_MODULE_SPECS.iter().map(|(rel, _)| *rel))
    {
        let target = out.join(name);
        let same = std::fs::canonicalize(&target)
            .map(|c| c == input)
            .unwrap_or(false);
        if same {
            return Err(format!(
                "입력 파일이 출력 파일과 같습니다: {laws_path} = {}/{name} (출력이 입력을 절삭하므로 실행하지 않습니다)",
                out.display()
            ));
        }
    }
    // 생성기가 낡은 모듈을 지우는 디렉터리(`ktax::emit`·`kequiv::emit`) 안의 파일은 이름과 상관없이 덮어써질 수 있다.
    for dir in ["lean/KLawC/Brackets", "lean/KLawC/Equivs"] {
        let Ok(d) = std::fs::canonicalize(out.join(dir)) else {
            continue;
        };
        if input.starts_with(&d) {
            return Err(format!(
                "입력 파일이 생성기가 관리하는 Lean 디렉터리 안에 있습니다: {laws_path} ({}/{dir})",
                out.display()
            ));
        }
    }
    Ok(())
}

/// 단독 하위 명령(`deleg`·`limit`·`quorum`·`surch`·`hours`·`amend`·`trty`) 입구의 겹침 검사.
///
/// 각 하위 명령이 인자를 따로 읽으므로, 넘기기 전에 마지막 `--laws`·`--out` 값만 훑어
/// `run`·`all` 과 같은 검사를 적용한다. 값이 없거나 입력이 아직 없으면 하위 명령의
/// 기존 인자·파일 오류 처리에 맡긴다.
fn check_subcommand_input_is_not_output(args: &[String]) {
    let mut laws_path: Option<&str> = None;
    let mut refs_path: Option<&str> = None;
    let mut out: Option<&str> = None;
    let mut i = 0;
    while i < args.len() {
        // 값을 받는 인자는 값까지 건너뛴다. 값 자리에 온 `--laws` 같은 문자열을 인자로 오인하지 않는다.
        let takes_value = matches!(
            args[i].as_str(),
            "--laws"
                | "--out"
                | "--date"
                | "--jobs"
                | "--files-list"
                | "--trty"
                | "--refs"
                | "--cache-dir"
        );
        if takes_value && i + 1 < args.len() {
            match args[i].as_str() {
                "--laws" => laws_path = Some(args[i + 1].as_str()),
                "--refs" => refs_path = Some(args[i + 1].as_str()),
                "--out" => out = Some(args[i + 1].as_str()),
                _ => {}
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    let Some(out) = out else {
        return;
    };
    for inp in [laws_path, refs_path].into_iter().flatten() {
        if inp == "-" || std::fs::canonicalize(inp).is_err() {
            continue;
        }
        if let Err(e) = check_input_is_not_output(inp, Path::new(out)) {
            die_msg(&e);
        }
    }
}

/// `--no-lean` 일 때 갱신되지 않는 Lean 모듈 수.
fn count_stale_lean(out: &Path) -> usize {
    let mut n = 0usize;
    for (dir, prefix) in [("lean/KLawC/Brackets", "L"), ("lean/KLawC/Equivs", "P")] {
        if let Ok(rd) = std::fs::read_dir(out.join(dir)) {
            n += rd
                .flatten()
                .filter(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    name.starts_with(prefix) && name.ends_with(".lean")
                })
                .count();
        }
    }
    n + LEAN_MODULE_SPECS
        .iter()
        .filter(|(m, _)| out.join(m).is_file())
        .count()
}

/// 같은 이름·id 가 두 번 나오는 줄을 경고하고 수를 센다(예전에는 마지막이 조용히 이겼다, #765).
#[derive(Default)]
struct Seen {
    names: HashMap<String, (String, bool)>,
    ids: HashMap<String, String>,
    warned: HashSet<String>,
    printed: usize,
    err_printed: usize,
    stats: InputStats,
    emitted_warnings: Vec<String>,
}

const DUP_PRINT_LIMIT: usize = 20;

impl Seen {
    fn emit_stderr(&mut self, line: String) {
        eprintln!("{line}");
        self.emitted_warnings.push(line);
    }

    fn warn(&mut self, msg: String) {
        self.printed += 1;
        if self.printed <= DUP_PRINT_LIMIT {
            self.emit_stderr(format!("경고: {msg}"));
        } else if self.printed == DUP_PRINT_LIMIT + 1 {
            self.emit_stderr(format!(
                "경고: 같은 이름·id 경고가 더 있습니다 (앞 {DUP_PRINT_LIMIT}개만 알렸습니다)"
            ));
        }
    }

    /// 처리한 줄 하나(법령)를 센다. 같은 이름·id 가 다시 나오면 처음 한 번만 경고한다.
    fn note(&mut self, lname: &str, id: &str, ctx: bool) {
        self.stats.lines += 1;
        self.stats.laws += 1;
        if ctx {
            self.stats.context += 1;
        }
        match self.names.get(lname) {
            Some((prev_id, prev_ctx)) => {
                let dup = prev_id != id || (!*prev_ctx && !ctx);
                if dup {
                    self.stats.dup_name += 1;
                    if self.warned.insert(format!("name:{lname}")) {
                        self.warn(format!(
                            "같은 이름의 법령이 두 번 나옵니다: 「{lname}」 id {prev_id} → {id} (마지막 것을 씁니다)"
                        ));
                    }
                }
                self.names.insert(lname.to_string(), (id.to_string(), ctx));
            }
            None => {
                self.names.insert(lname.to_string(), (id.to_string(), ctx));
            }
        }
        match self.ids.get(id) {
            Some(prev) if prev != lname => {
                self.stats.dup_id += 1;
                if self.warned.insert(format!("id:{id}")) {
                    self.warn(format!(
                        "같은 법령 id 가 두 이름으로 나옵니다: id {id} — 「{prev}」, 「{lname}」 (각각 따로 셉니다)"
                    ));
                }
            }
            _ => {
                self.ids
                    .entry(id.to_string())
                    .or_insert_with(|| lname.to_string());
            }
        }
    }

    /// 문맥 골격으로 의도적으로 건너뛴 줄.
    fn note_context_skip(&mut self) {
        self.stats.lines += 1;
        self.stats.laws += 1;
        self.stats.context += 1;
    }

    /// 래퍼가 `err` 를 실은 줄(앞 단계가 그 법령을 읽지 못했다). 조용히 지우지 않고 남기고 센다.
    fn note_err(&mut self, linen: usize, file: &str, err: &str) {
        self.stats.lines += 1;
        self.stats.err += 1;
        self.err_printed += 1;
        let where_ = if file.is_empty() {
            format!("입력 {linen}번째 줄: klaw-xml 이 남긴 err — {err}")
        } else {
            format!("입력 {linen}번째 줄: klaw-xml 이 남긴 err ({file}) — {err}")
        };
        if self.err_printed <= DUP_PRINT_LIMIT {
            self.emit_stderr(format!(
                "경고: {where_} (이 법령은 표·대응 검사에서 빠집니다)"
            ));
        } else if self.err_printed == DUP_PRINT_LIMIT + 1 {
            self.emit_stderr(format!(
                "경고: klaw-xml 이 남긴 err 가 더 있습니다 (앞 {DUP_PRINT_LIMIT}개만 알렸습니다)"
            ));
        }
    }
}

/// 한 줄을 읽는다. 래퍼 `err`·스키마 위반은 그 줄 번호와 사유를 붙여 멈춘다 (#765).
/// 한 줄을 읽는다. 래퍼 `err`·스키마 위반은 사유 문자열로 돌려주고, 부르는 쪽이 **입력 차례대로**
/// 첫 실패에서 멈춘다(병렬 처리 중에 프로세스를 죽이면 어느 줄이 보고될지 정해지지 않는다).
fn read_line_checked(line: &str, linen: usize, compact: bool) -> Result<Line, String> {
    Law::read_line(line, compact).map_err(|e| format!("입력 {linen}번째 줄: {e}"))
}

/// 창 단위로 읽어 병렬 처리한다. `map` 은 줄과 1부터 세는 번호를 받는다.
fn for_each_window<T, M, C>(input: &mut dyn BufRead, laws_path: &str, map: M, mut consume: C)
where
    T: Send,
    M: Fn(&str, usize) -> Result<T, String> + Sync,
    C: FnMut(T),
{
    let mut lines = input.lines();
    let mut seq = 0usize;
    loop {
        let mut win: Vec<(usize, String)> = Vec::with_capacity(WINDOW);
        while win.len() < WINDOW {
            match lines.next() {
                Some(Ok(l)) => {
                    seq += 1;
                    if l.trim().is_empty() {
                        continue;
                    }
                    win.push((seq, l));
                }
                Some(Err(e)) => die_msg(&format!("--laws {laws_path} 를 읽지 못했습니다: {e}")),
                None => break,
            }
        }
        if win.is_empty() {
            break;
        }
        let res: Vec<Result<T, String>> = win.par_iter().map(|(n, l)| map(l, *n)).collect();
        drop(win);
        for r in res {
            match r {
                Ok(v) => consume(v),
                Err(e) => die_msg(&e),
            }
        }
    }
}

struct Done {
    law: Option<Law>, // 대응 검사에 쓸 법령이면 남긴다
    lname: String,
    id: String,
    ctx: bool,
    tables: Vec<ktax::Table>,
    brackets: String,
    roles: String,
}

enum Item {
    Done(Done),
    /// 문맥 골격이라 표·대응 검사에서 뺀 줄
    ContextSkip,
    /// 래퍼가 `err` 를 실은 줄 — 건너뛰되 경고와 통계로 드러낸다
    ErrSkip {
        file: String,
        err: String,
        linen: usize,
    },
}

fn work(line: &str, linen: usize) -> Result<Item, String> {
    let l = match read_line_checked(line, linen, false)? {
        Line::Law(l) => *l,
        Line::ErrLine { file, err } => return Ok(Item::ErrSkip { file, err, linen }),
    };
    if l.is_context() {
        // `--part K/N` 의 지방세특례제한법 샤드에서 조문 본문이 보존된 국세 대응법은 mirror 용으로만 유지한다 (#561).
        let lname = l.lname();
        if kmirror::NATIONAL.contains(&lname.as_str())
            && l.articles
                .iter()
                .any(|a| !a.text.is_empty() || a.paras.iter().any(|p| !p.text.is_empty()))
        {
            return Ok(Item::Done(Done {
                id: l.id_str(),
                lname,
                ctx: true,
                law: Some(l),
                tables: Vec::new(),
                brackets: String::new(),
                roles: String::new(),
            }));
        }
        return Ok(Item::ContextSkip);
    }
    let tables =
        ktax::scan_law(&l).map_err(|e| format!("입력 {linen}번째 줄: ValueError: {}", e.0))?;
    let mut brackets = String::new();
    for t in &tables {
        ktax::table_json(t).write(&mut brackets);
        brackets.push('\n');
    }
    let id_j = l.id_json();
    let mut roles = String::new();
    for n in kmirror::law_numbers(&l, false)
        .map_err(|e| format!("입력 {linen}번째 줄: ValueError: {}", e.0))?
    {
        kmirror::number_role_line(&id_j, &n, &mut roles);
    }
    let lname = l.lname();
    let keep = lname == kmirror::LOCAL || kmirror::NATIONAL.contains(&lname.as_str());
    Ok(Item::Done(Done {
        id: l.id_str(),
        lname,
        ctx: false,
        law: if keep { Some(l) } else { None },
        tables,
        brackets,
        roles,
    }))
}

struct AllDone {
    law: Law,
    mirror_track: bool,
    mirror_keep: bool,
    lname: String,
    id: String,
    tables: Vec<ktax::Table>,
    brackets: String,
    roles: String,
}

enum AllItem {
    Done(AllDone),
    ErrSkip {
        file: String,
        err: String,
        linen: usize,
    },
}

fn work_all(line: &str, linen: usize) -> Result<AllItem, String> {
    let l = match read_line_checked(line, linen, true)? {
        Line::Law(l) => *l,
        Line::ErrLine { file, err } => return Ok(AllItem::ErrSkip { file, err, linen }),
    };
    let lname = l.lname();
    let id = l.id_str();
    if l.is_context() {
        let preserved_nat = kmirror::NATIONAL.contains(&lname.as_str())
            && l.articles
                .iter()
                .any(|a| !a.text.is_empty() || a.paras.iter().any(|p| !p.text.is_empty()));
        return Ok(AllItem::Done(AllDone {
            law: l,
            mirror_track: preserved_nat,
            mirror_keep: preserved_nat,
            lname,
            id,
            tables: Vec::new(),
            brackets: String::new(),
            roles: String::new(),
        }));
    }
    let tables =
        ktax::scan_law(&l).map_err(|e| format!("입력 {linen}번째 줄: ValueError: {}", e.0))?;
    let mut brackets = String::new();
    for t in &tables {
        ktax::table_json(t).write(&mut brackets);
        brackets.push('\n');
    }
    let id_j = l.id_json();
    let mut roles = String::new();
    for n in kmirror::law_numbers(&l, false)
        .map_err(|e| format!("입력 {linen}번째 줄: ValueError: {}", e.0))?
    {
        kmirror::number_role_line(&id_j, &n, &mut roles);
    }
    let mirror_keep = lname == kmirror::LOCAL || kmirror::NATIONAL.contains(&lname.as_str());
    Ok(AllItem::Done(AllDone {
        law: l,
        mirror_track: true,
        mirror_keep,
        lname,
        id,
        tables,
        brackets,
        roles,
    }))
}

#[derive(Clone, Copy, Default)]
struct CounterBase {
    box_before: i64,
    bad_before: i64,
    unk_before: i64,
    code_before: i64,
    empty_before: i64,
}

impl CounterBase {
    fn capture() -> Self {
        Self {
            box_before: ktax::box_problem_count(),
            bad_before: ktax::bad_number_count(),
            unk_before: law::unknown_key_count(),
            code_before: law::code_problem_count(),
            empty_before: law::empty_law_count(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_run_summary(
    tables: &[ktax::Table],
    by_first: &HashMap<String, (usize, String)>,
    keep: &HashMap<String, Law>,
    n_roles: i64,
    stage: &Path,
    out: &Path,
    no_lean: bool,
    input: &InputStats,
    cbase: CounterBase,
) -> (J, Vec<PendingArtifact>, Vec<String>) {
    // 실패할 수 있는 계산(equiv·mirror)을 모두 끝내기 전에는 어떤 산출물도 교체하지 않는다.
    // equiv·mirrors 는 임시 파일로만 쓰고, 부르는 쪽이 brackets·number_roles 와 함께 한 번에 교체한다.
    let mut grades: BTreeMap<String, i64> = BTreeMap::new();
    for t in tables {
        for f in &t.faults {
            *grades
                .entry(format!("{}/{}", f.grade.unwrap(), f.kind))
                .or_default() += 1;
        }
    }
    let read = tables
        .iter()
        .filter(|t| !t.rows.is_empty() && t.failed.is_empty())
        .count();
    let tax = J::Obj(vec![
        ("tables", J::I(tables.len() as i64)),
        ("read", J::I(read as i64)),
        (
            "rows",
            J::I(tables.iter().map(|t| t.rows.len() as i64).sum()),
        ),
        (
            "row_failed",
            J::I(tables.iter().map(|t| t.failed.len() as i64).sum()),
        ),
        (
            "faults",
            J::I(tables.iter().map(|t| t.faults.len() as i64).sum()),
        ),
        // 닫히지 않았거나 겹친 상자로 잃은 표 조각 수 (#822).
        (
            "box_problems",
            J::I(ktax::box_problem_count() - cbase.box_before),
        ),
        // 잘못된 숫자 표기라 값을 만들지 않고 건너뛴 수 (#105).
        (
            "bad_numbers",
            J::I(ktax::bad_number_count() - cbase.bad_before),
        ),
    ]);

    let eqs = kequiv::scan(tables);
    let cnt = |s: &str| J::I(eqs.iter().filter(|e| e.status == s).count() as i64);
    let equiv = J::Obj(vec![
        ("pairs", J::I(eqs.len() as i64)),
        ("ok", cnt("ok")),
        ("counterexample", cnt("counterexample")),
        ("hold", cnt("hold")),
    ]);

    let names = [kmirror::LOCAL, kmirror::NATIONAL[0], kmirror::NATIONAL[1]];
    let have = names.iter().all(|n| keep.contains_key(*n))
        && keep.get(kmirror::LOCAL).is_some_and(|l| !l.is_context());
    let numbers: Vec<Vec<kmirror::Num>> = if have {
        names
            .iter()
            .map(|n| kmirror::law_numbers(&keep[*n], true).unwrap_or_else(|e| die(e)))
            .collect()
    } else {
        vec![]
    };
    if have {
        for n in names {
            let id = &by_first[n].1;
            let winner = by_first
                .iter()
                .filter(|(_, v)| &v.1 == id)
                .max_by_key(|(_, v)| v.0)
                .unwrap()
                .0;
            if winner != n {
                die_msg(&format!(
                    "지원하지 않는 입력: 「{n}」과 「{winner}」이 같은 법령 id {id} 를 쓴다"
                ));
            }
        }
    }
    let pack = if have {
        let mut it = numbers.into_iter();
        let ls = [&keep[names[0]], &keep[names[1]], &keep[names[2]]];
        Some(kmirror::Pack {
            laws: ls,
            ids: [ls[0].id_json(), ls[1].id_json(), ls[2].id_json()],
            numbers: [it.next().unwrap(), it.next().unwrap(), it.next().unwrap()],
        })
    } else {
        None
    };
    let (mjs, mitems, mut mst) = kmirror::scan(pack.as_ref()).unwrap_or_else(|e| die(e));
    mst.insert("numberRoles".into(), n_roles);

    // 계산이 끝난 뒤에야 임시 산출물을 쓰고 Lean 모듈을 낸다. 교체는 부르는 쪽 몫이다.
    let mut pending: Vec<PendingArtifact> = Vec::new();
    {
        let (mut f, tmp) = TempArtifact::create(stage, "equiv.jsonl");
        for e in &eqs {
            write_or_die(
                &mut f,
                (e.json.dumps() + "\n").as_bytes(),
                stage,
                "equiv.jsonl",
            );
        }
        pending.push((f, tmp, "equiv.jsonl"));
    }
    {
        let (mut f, tmp) = TempArtifact::create(stage, "mirrors.jsonl");
        for j in &mjs {
            write_or_die(
                &mut f,
                (j.dumps() + "\n").as_bytes(),
                stage,
                "mirrors.jsonl",
            );
        }
        pending.push((f, tmp, "mirrors.jsonl"));
    }
    let tmods = if no_lean {
        vec![]
    } else {
        ktax::emit(tables, stage)
    };
    let emods = if no_lean {
        vec![]
    } else {
        kequiv::emit(&eqs, tables, stage)
    };
    let mmods = if no_lean {
        vec![]
    } else {
        kmirror::emit(&mitems, stage)
    };

    let stale = if no_lean { count_stale_lean(out) } else { 0 };
    if stale > 0 {
        eprintln!(
            "경고: 이전 Lean 모듈 {stale}개가 --no-lean 이라 갱신되지 않았습니다 ({} 의 lean/ 이 지금 산출물과 다를 수 있습니다)",
            out.display()
        );
    }

    let strs = |v: &[String]| J::Arr(v.iter().map(|s| J::s(s)).collect());
    let summary = J::Obj(vec![
        ("tax", tax),
        (
            "tax_grades",
            J::Arr(
                grades
                    .iter()
                    .map(|(k, v)| J::Arr(vec![J::s(k), J::I(*v)]))
                    .collect(),
            ),
        ),
        ("equiv", equiv),
        (
            "mirror",
            J::Obj(
                mst.iter()
                    .map(|(k, v)| {
                        (
                            Box::leak(k.clone().into_boxed_str()) as &'static str,
                            J::I(*v),
                        )
                    })
                    .collect(),
            ),
        ),
        ("tmods", strs(&tmods)),
        ("emods", strs(&emods)),
        ("mmods", strs(&mmods)),
        (
            "input",
            J::Obj(vec![
                ("lines", J::I(input.lines)),
                ("laws", J::I(input.laws)),
                ("err", J::I(input.err)),
                ("context", J::I(input.context)),
                ("empty", J::Bool(input.laws == 0)),
                ("dup_name", J::I(input.dup_name)),
                ("dup_id", J::I(input.dup_id)),
                (
                    "unknown_keys",
                    J::I(law::unknown_key_count() - cbase.unk_before),
                ),
                // 음수·중복 코드와 조문 0건 법령: 조용히 지나가던 입력 모양 문제 (#822).
                (
                    "code_problems",
                    J::I(law::code_problem_count() - cbase.code_before),
                ),
                (
                    "empty_law",
                    J::I(law::empty_law_count() - cbase.empty_before),
                ),
            ]),
        ),
        ("lean_stale", J::I(stale as i64)),
    ]);
    let mut mods = tmods;
    mods.extend(emods);
    mods.extend(mmods);
    (summary, pending, mods)
}

/// 요약 한 줄을 표준출력에 쓴다. 닫힌 파이프(`| head` 등)에서 패닉하지 않고 명시 오류로 끝난다 (#822).
pub(crate) fn print_summary(j: &J) {
    use std::io::Write;
    let mut o = std::io::stdout().lock();
    if let Err(e) = writeln!(o, "{}", j.dumps()).and_then(|_| o.flush()) {
        die_msg(&format!("표준 출력에 요약을 쓰지 못했습니다: {e}"));
    }
}

fn push_json_mods(dst: &mut Vec<String>, obj: &J, key: &str) {
    if let J::Obj(kv) = obj {
        for (k, v) in kv {
            if *k == key {
                if let J::Arr(items) = v {
                    for it in items {
                        if let J::Str(s) = it {
                            dst.push(s.clone());
                        }
                    }
                }
            }
        }
    }
}

/// `out` 에 남은 낡은 Lean 모듈을 이번에 낸 모듈 목록으로 정리한다(임시 디렉터리 밖이라 따로 한다).
/// 디렉터리형(`Brackets/`·`Equivs/`)뿐 아니라 이번에 0건이 되어 생성되지 않은 단일 파일 모듈
/// (`Mirrors.lean`·`Delegs.lean` 등)도 함께 지운다 (#822).
fn prune_lean_out(out: &Path, mods: &[String], singles: &[(&str, &str)]) {
    let dirs = [
        ("lean/KLawC/Brackets", "KLawC.Brackets."),
        ("lean/KLawC/Equivs", "KLawC.Equivs."),
    ];
    for (dir, prefix) in dirs {
        let keep: HashSet<String> = mods
            .iter()
            .filter(|m| m.starts_with(prefix))
            .filter_map(|m| m.rsplit('.').next().map(|s| format!("{s}.lean")))
            .collect();
        lean::prune_stale_lean_checked(&out.join(dir), &keep);
    }
    let keep_mods: HashSet<&str> = mods.iter().map(String::as_str).collect();
    for (rel, mod_name) in singles {
        if !keep_mods.contains(mod_name) {
            lean::remove_stale_lean_file_checked(&out.join(rel));
        }
    }
}

/// `run`(단독 입구)은 쓸 수 있는 법령이 하나도 없으면 멈춘다 (#765).
fn no_laws_msg(laws_path: &str, stats: &InputStats) -> ! {
    die_msg(&format!(
        "입력에 법령이 없습니다: {laws_path} (줄 {}건 가운데 err {}건, 읽은 법령 0건)",
        stats.lines, stats.err
    ))
}

/// `all`(파이프라인 입구)은 0건을 오류로 멈추지 않고 드러낸다.
///
/// 드라이버(`klaw-build`)는 `--part K/N` 셔드나 원문을 하나도 읽지 못한 코퍼스를 이 단계에 그대로 넣고,
/// 0이 아닌 종료 코드는 곧 그 코퍼스 전체의 빌드 실패다. 드라이버는 이미 못 읽은 파일을 따로 세므로
/// 여기서는 표준오류 경고와 `input` 통계(`laws`·`err`·`empty`)로 "검사했는데 비어 있음"을 구분해 남긴다.
fn warn_no_laws(laws_path: &str, stats: &InputStats) {
    let what = if stats.lines == 0 {
        "입력이 비어 있습니다"
    } else if stats.err == stats.lines {
        "입력이 전부 klaw-xml err 입니다"
    } else {
        "읽은 법령이 0건입니다"
    };
    eprintln!(
        "경고: {what}: {laws_path} (줄 {}건, err {}건) — 표·대응 검사 산출물이 비어 있습니다",
        stats.lines, stats.err
    );
}

/// `stage_tables` 의 7개 `klaw-tables` 서브패스(`run`, `deleg`, `surch`, `limit`, `amend`, `quorum`, `hours`)를
/// 단일 JSONL 스트리밍 적재 1회로 통합 실행해 중복 파싱과 동시 프로세스 힙 중첩을 없앤다 (#576).
pub(crate) static LAWS_PARSED_LINES: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[derive(Clone, Copy)]
pub(crate) struct SubHashes<'a> {
    pub ktax: &'a str,
    pub kequiv: &'a str,
    pub ktrty: &'a str,
    pub kdeleg: &'a str,
    pub ksurch: &'a str,
    pub klimit: &'a str,
    pub kmirror: &'a str,
    pub kamend: &'a str,
    pub kquorum: &'a str,
    pub khours: &'a str,
}

impl SubHashes<'static> {
    pub const fn compiled() -> Self {
        Self {
            ktax: env!("KLAW_TABLES_SUB_KTAX_HASH"),
            kequiv: env!("KLAW_TABLES_SUB_KEQUIV_HASH"),
            ktrty: env!("KLAW_TABLES_SUB_KTRTY_HASH"),
            kdeleg: env!("KLAW_TABLES_SUB_KDELEG_HASH"),
            ksurch: env!("KLAW_TABLES_SUB_KSURCH_HASH"),
            klimit: env!("KLAW_TABLES_SUB_KLIMIT_HASH"),
            kmirror: env!("KLAW_TABLES_SUB_KMIRROR_HASH"),
            kamend: env!("KLAW_TABLES_SUB_KAMEND_HASH"),
            kquorum: env!("KLAW_TABLES_SUB_KQUORUM_HASH"),
            khours: env!("KLAW_TABLES_SUB_KHOURS_HASH"),
        }
    }
}

fn sha256_file_streaming(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[derive(serde::Deserialize, Default)]
struct InnerLawFileProbe {
    #[serde(default)]
    file: String,
}

#[derive(serde::Deserialize, Default)]
struct LawFileProbe {
    #[serde(default)]
    file: String,
    #[serde(default)]
    law: Option<InnerLawFileProbe>,
}

/// 외부 부칙 XML 파일 입력의 바이트 해시를 계산한다 (`#51` B2: `INV-05`, `INV-06`).
/// - 파일 수(`512`) 또는 `laws.jsonl` 크기(`4MiB`) 상한 단축을 두지 않고, `--files-list` 및
///   `laws.jsonl` 의 모든 `file` 참조 경로를 항상 스트리밍 바이트 해시한다.
/// - 디스크에 항목(깨진 심볼릭 링크·권한 거부·디렉터리 등)이 존재하나 내용 해시에 실패하면 `None` 을 반환해
///   캐시를 비활성화한다(과잉 무효화 허용, 과소 무효화 금지).
fn khours_files_sig(laws_path: &str, files: &[String]) -> Option<String> {
    use rayon::prelude::*;
    use sha2::{Digest, Sha256};

    if laws_path == "-" {
        return None;
    }

    let mut basename_has_cands: HashSet<String> = HashSet::new();
    let mut unique_paths: Vec<String> = Vec::new();
    let mut seen_unique: HashSet<String> = HashSet::new();
    for p in files {
        if let Some(bn) = Path::new(p).file_name().and_then(|s| s.to_str()) {
            basename_has_cands.insert(bn.to_string());
        }
        if seen_unique.insert(p.clone()) {
            unique_paths.push(p.clone());
        }
    }

    // 크기 상한 없이 laws.jsonl 전체를 스트리밍 스캔해 khours::resolve_xml_bytes 가 직접 읽을 수 있는 모든 law.file 수집
    let f = File::open(laws_path).ok()?;
    let rd = BufReader::with_capacity(1 << 20, f);
    let mut law_file_refs: Vec<String> = Vec::new();
    for line_res in rd.lines() {
        let line = line_res.ok()?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(probe) = serde_json::from_str::<LawFileProbe>(trimmed) {
            let mut extracted = Vec::with_capacity(2);
            if !probe.file.is_empty() {
                extracted.push(probe.file);
            }
            if let Some(inner) = probe.law {
                if !inner.file.is_empty() && !extracted.contains(&inner.file) {
                    extracted.push(inner.file);
                }
            }
            for fp in extracted {
                // 래퍼 바깥 file 과 내부 law.file 을 모두 수집해 inner XML 단독 변경도 누락 없이 해시한다 (#51 Round 2 N1).
                if !basename_has_cands.contains(&fp) && seen_unique.insert(fp.clone()) {
                    unique_paths.push(fp.clone());
                }
                law_file_refs.push(fp);
            }
        }
    }

    let hash_one = |p: &String| -> Result<(String, Option<String>), ()> {
        let path = Path::new(p);
        match sha256_file_streaming(path) {
            Ok(sha) => Ok((p.clone(), Some(sha))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // 깨진 심볼릭 링크(symlink_metadata 존재 + open NotFound)는 캐시 비활성화로 거른다.
                if std::fs::symlink_metadata(path).is_ok() {
                    Err(())
                } else {
                    Ok((p.clone(), None))
                }
            }
            Err(_) => Err(()),
        }
    };

    let hashed_vec: Vec<Result<(String, Option<String>), ()>> = if unique_paths.len() >= 16 {
        unique_paths.par_iter().map(hash_one).collect()
    } else {
        unique_paths.iter().map(hash_one).collect()
    };

    let mut digest_map: HashMap<String, Option<String>> =
        HashMap::with_capacity(unique_paths.len());
    for item in hashed_vec {
        let (p, opt_sha) = item.ok()?;
        digest_map.insert(p, opt_sha);
    }

    let mut h = Sha256::new();
    h.update(b"klaw-tables-khours-files-v2\0");
    h.update((files.len() as u64).to_le_bytes());
    for p in files {
        h.update((p.len() as u64).to_le_bytes());
        h.update(p.as_bytes());
        match digest_map.get(p).and_then(|x| x.as_deref()) {
            Some(sha) => {
                h.update([1u8]);
                h.update(sha.as_bytes());
            }
            None => h.update([0u8]),
        }
    }
    h.update((law_file_refs.len() as u64).to_le_bytes());
    for fp in &law_file_refs {
        h.update((fp.len() as u64).to_le_bytes());
        h.update(fp.as_bytes());
        if basename_has_cands.contains(fp) {
            h.update([2u8]);
        } else {
            match digest_map.get(fp).and_then(|x| x.as_deref()) {
                Some(sha) => {
                    h.update([1u8]);
                    h.update(sha.as_bytes());
                }
                None => h.update([0u8]),
            }
        }
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
type PostProbeHook = Box<dyn FnOnce(&Path, &[(&str, String)]) + Send>;

#[cfg(test)]
static POST_PROBE_RACE_HOOK: std::sync::Mutex<Vec<(PathBuf, PostProbeHook)>> =
    std::sync::Mutex::new(Vec::new());

fn format_no_laws_warning(laws_path: &str, stats: &InputStats) -> String {
    let what = if stats.lines == 0 {
        "입력이 비어 있습니다"
    } else if stats.err == stats.lines {
        "입력이 전부 klaw-xml err 입니다"
    } else {
        "읽은 법령이 0건입니다"
    };
    format!(
        "경고: {what}: {laws_path} (줄 {}건, err {}건) — 표·대응 검사 산출물이 비어 있습니다",
        stats.lines, stats.err
    )
}

fn work_all_selective(
    line: &str,
    linen: usize,
    need_ktax: bool,
    need_kmirror: bool,
) -> Result<AllItem, String> {
    LAWS_PARSED_LINES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let l = match read_line_checked(line, linen, true)? {
        Line::Law(l) => *l,
        Line::ErrLine { file, err } => return Ok(AllItem::ErrSkip { file, err, linen }),
    };
    let lname = l.lname();
    let id = l.id_str();
    if l.is_context() {
        let preserved_nat = kmirror::NATIONAL.contains(&lname.as_str())
            && l.articles
                .iter()
                .any(|a| !a.text.is_empty() || a.paras.iter().any(|p| !p.text.is_empty()));
        return Ok(AllItem::Done(AllDone {
            law: l,
            mirror_track: preserved_nat,
            mirror_keep: preserved_nat,
            lname,
            id,
            tables: Vec::new(),
            brackets: String::new(),
            roles: String::new(),
        }));
    }
    let (tables, brackets) = if need_ktax {
        let ts =
            ktax::scan_law(&l).map_err(|e| format!("입력 {linen}번째 줄: ValueError: {}", e.0))?;
        let mut b = String::new();
        for t in &ts {
            ktax::table_json(t).write(&mut b);
            b.push('\n');
        }
        (ts, b)
    } else {
        (Vec::new(), String::new())
    };
    let roles = if need_kmirror {
        let id_j = l.id_json();
        let mut r = String::new();
        for n in kmirror::law_numbers(&l, false)
            .map_err(|e| format!("입력 {linen}번째 줄: ValueError: {}", e.0))?
        {
            kmirror::number_role_line(&id_j, &n, &mut r);
        }
        r
    } else {
        String::new()
    };
    let mirror_keep =
        need_kmirror && (lname == kmirror::LOCAL || kmirror::NATIONAL.contains(&lname.as_str()));
    Ok(AllItem::Done(AllDone {
        law: l,
        mirror_track: need_kmirror,
        mirror_keep,
        lname,
        id,
        tables,
        brackets,
        roles,
    }))
}

fn collect_json_mods(obj: &J, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    push_json_mods(&mut out, obj, key);
    out
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_all_with_hashes(
    laws_path: &str,
    out: &Path,
    date: &str,
    eff_hours_date: &str,
    files: &[String],
    no_lean: bool,
    cache_dir: Option<&Path>,
    hashes: SubHashes<'_>,
) -> (J, Option<subpass_cache::SubpassStats>) {
    use subpass_cache::{
        evict_corrupt_if_same_file, harvest_stage_files, load_subpass, materialize_stage_files,
        run_subpasses_cached_with_meta, subpass_key, SubpassPack,
    };

    std::fs::create_dir_all(out)
        .unwrap_or_else(|e| die_msg(&format!("{} 를 만들지 못했습니다: {e}", out.display())));
    if let Err(e) = check_input_is_not_output(laws_path, out) {
        die_msg(&e);
    }

    let cache_setup: Option<(PathBuf, Vec<(&'static str, String)>)> = cache_dir.and_then(|croot| {
        if laws_path == "-" {
            return None;
        }
        let laws_p = Path::new(laws_path);
        let _laws_len = std::fs::metadata(laws_p).ok()?.len();
        let laws_sha = sha256_file_streaming(laws_p).ok()?;
        let nl = if no_lean { "no_lean=1" } else { "no_lean=0" };
        let base_in = format!("{laws_sha}|{nl}");
        let hours_files_sha = match khours_files_sig(laws_path, files) {
            Some(sha) => sha,
            None => {
                eprintln!(
                    "[주의] klaw-tables: khours 외부 XML 해시 계산 불가 — 과소 무효화 방지를 위해 비캐시 경로로 실행합니다"
                );
                return None;
            }
        };
        // 서브패스 간 전이적 코드 의존 그래프 반영 (#51 B1: INV-06)
        // kequiv <- ktax, kmirror <- ktax, ksurch <- ktax, kamend <- ktax + kmirror
        // ktax 패의 `tax.bad_numbers` 는 본문 추출 스캔(kmirror::extract_numbers)이 센 값이므로
        // kmirror 코드 해시도 ktax 패 키에 넣는다 (#105 validNB-1).
        let ktax_code = format!("{}|{}", hashes.ktax, hashes.kmirror);
        let kequiv_code = format!("{}|{}", hashes.ktax, hashes.kequiv);
        let kmirror_code = format!("{}|{}", hashes.ktax, hashes.kmirror);
        let ksurch_code = format!("{}|{}", hashes.ktax, hashes.ksurch);
        let kamend_code = format!("{}|{}|{}", hashes.ktax, hashes.kmirror, hashes.kamend);
        let cdir = croot.join("tables_v1");
        if let Err(e) = std::fs::create_dir_all(&cdir) {
            eprintln!(
                "[주의] klaw-tables: subpass_cache 디렉터리 생성 실패({}) — 비캐시 경로로 실행합니다: {e}",
                cdir.display()
            );
            return None;
        }
        // 실행 순서(ksurch 후 annexes 해제, kamend 후 amendment 해제)를 그대로 유지해 부분 히트에서도 100% 0-Diff 보장
        let keys = vec![
            ("ktax", subpass_key("ktax", &ktax_code, &base_in)),
            ("kequiv", subpass_key("kequiv", &kequiv_code, &base_in)),
            ("kmirror", subpass_key("kmirror", &kmirror_code, &base_in)),
            ("ksurch", subpass_key("ksurch", &ksurch_code, &base_in)),
            ("kamend", subpass_key("kamend", &kamend_code, &base_in)),
            (
                "kdeleg",
                subpass_key("kdeleg", hashes.kdeleg, &format!("{base_in}|date={date}")),
            ),
            ("klimit", subpass_key("klimit", hashes.klimit, &base_in)),
            ("kquorum", subpass_key("kquorum", hashes.kquorum, &base_in)),
            (
                "khours",
                subpass_key(
                    "khours",
                    hashes.khours,
                    &format!("{base_in}|hdate={eff_hours_date}|files={hours_files_sha}"),
                ),
            ),
            ("ktrty", subpass_key("ktrty", hashes.ktrty, "run_all_unused")),
        ];
        Some((cdir, keys))
    });

    if let Some((cdir, keys)) = cache_setup {
        // 사전 프로브는 초기 스캔 힌트로만 사용하고, 본 실행 중 동시 삭제·손상으로 미스가 발생하면
        // 필요한 스캔 플래그를 승격해 코퍼스를 재적재함으로써 빈 팩 캐시 오염을 원천 차단한다 (#51 B3: INV-03/06/07).
        let hit_names: HashSet<&str> = keys
            .iter()
            .filter(|(name, sig)| {
                load_subpass(&cdir, name, sig)
                    .is_some_and(|raw| *name == "ktrty" || SubpassPack::decode(&raw).is_ok())
            })
            .map(|(name, _)| *name)
            .collect();
        let hint_ktax = !hit_names.contains("ktax") || !hit_names.contains("kequiv");
        let hint_kmirror = !hit_names.contains("kmirror");

        #[cfg(test)]
        {
            let matched_hook = {
                let mut hooks = POST_PROBE_RACE_HOOK
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                hooks
                    .iter()
                    .position(|(target_cdir, _)| target_cdir == &cdir)
                    .map(|idx| hooks.remove(idx).1)
            };
            if let Some(hook) = matched_hook {
                hook(&cdir, &keys);
            }
        }

        struct LoadedCorpus {
            laws: Vec<Law>,
            amend_kept: Vec<Law>,
            tables: Vec<ktax::Table>,
            brackets_bytes: Vec<u8>,
            roles_bytes: Vec<u8>,
            n_roles: i64,
            by_first: HashMap<String, (usize, String)>,
            keep: HashMap<String, Law>,
            seen: Seen,
            box_problems: i64,
            bad_numbers: i64,
            unknown_keys: i64,
            code_problems: i64,
            empty_law: i64,
            loaded_ktax: bool,
            loaded_kmirror: bool,
            annexes_cleared: bool,
            amendment_cleared: bool,
        }

        let load_corpus = |want_ktax: bool, want_kmirror: bool| -> LoadedCorpus {
            let f = File::open(laws_path).unwrap_or_else(|e| {
                die_msg(&format!("--laws {laws_path} 를 열지 못했습니다: {e}"))
            });
            let mut input: Box<dyn BufRead> = Box::new(BufReader::with_capacity(1 << 20, f));
            let box_before = ktax::box_problem_count();
            let bad_before = ktax::bad_number_count();
            let unk_before = law::unknown_key_count();
            let code_before = law::code_problem_count();
            let empty_before = law::empty_law_count();

            let mut brackets_bytes: Vec<u8> = Vec::new();
            let mut roles_bytes: Vec<u8> = Vec::new();
            let mut tables: Vec<ktax::Table> = Vec::new();
            let mut by_first: HashMap<String, (usize, String)> = HashMap::new();
            let mut keep: HashMap<String, Law> = HashMap::new();
            let mut amend_kept: Vec<Law> = Vec::new();
            let mut laws: Vec<Law> = Vec::new();
            let mut seen = Seen::default();
            let mut n_roles = 0i64;
            let mut order = 0usize;

            for_each_window(
                &mut *input,
                laws_path,
                |line, linen| work_all_selective(line, linen, want_ktax, want_kmirror),
                |item| {
                    let d = match item {
                        AllItem::Done(d) => d,
                        AllItem::ErrSkip { file, err, linen } => {
                            seen.note_err(linen, &file, &err);
                            return;
                        }
                    };
                    seen.note(&d.lname, &d.id, d.law.is_context());
                    if want_ktax {
                        brackets_bytes.extend_from_slice(d.brackets.as_bytes());
                        tables.extend(d.tables);
                    }
                    if want_kmirror {
                        roles_bytes.extend_from_slice(d.roles.as_bytes());
                        n_roles += d.roles.bytes().filter(|&b| b == b'\n').count() as i64;
                        if d.mirror_track {
                            let e = by_first
                                .entry(d.lname.clone())
                                .or_insert((order, String::new()));
                            e.1 = d.id.clone();
                        }
                        if d.mirror_keep {
                            keep.insert(d.lname.clone(), d.law.clone());
                        }
                    }
                    order += 1;
                    if kamend::is_kept_law(&d.law) {
                        amend_kept.push(d.law.clone());
                    }
                    laws.push(d.law);
                },
            );
            if seen.stats.laws == 0 {
                let w = format_no_laws_warning(laws_path, &seen.stats);
                seen.emit_stderr(w);
            }
            LoadedCorpus {
                laws,
                amend_kept,
                tables,
                brackets_bytes,
                roles_bytes,
                n_roles,
                by_first,
                keep,
                seen,
                box_problems: ktax::box_problem_count() - box_before,
                bad_numbers: ktax::bad_number_count() - bad_before,
                unknown_keys: law::unknown_key_count() - unk_before,
                code_problems: law::code_problem_count() - code_before,
                empty_law: law::empty_law_count() - empty_before,
                loaded_ktax: want_ktax,
                loaded_kmirror: want_kmirror,
                annexes_cleared: false,
                amendment_cleared: false,
            }
        };

        let stage = Stage::new(out);
        let mut corpus_opt: Option<LoadedCorpus> = None;

        let cached_res = run_subpasses_cached_with_meta(&cdir, &keys, |subpass| {
            if subpass == "ktrty" {
                return Ok(Vec::new());
            }
            let sub_dir = stage.dir.join(format!("._sub_{subpass}"));
            let _ = std::fs::remove_dir_all(&sub_dir);
            std::fs::create_dir_all(&sub_dir)
                .map_err(|e| format!("mkdir {}: {e}", sub_dir.display()))?;

            let req_ktax = hint_ktax || matches!(subpass, "ktax" | "kequiv");
            // ktax 패의 `tax.bad_numbers` 는 본문 추출 스캔(kmirror)이 센 값이다. ktax 만
            // 재실행되는 선택 실행에서도 같은 스캔을 켜 0 이 기록되지 않게 한다. 이미 적재한
            // 코퍼스는 다시 읽지 않으므로 kmirror 서브패스와 이중 집계되지 않는다 (#105 validNB-1).
            let req_kmirror = hint_kmirror || matches!(subpass, "kmirror" | "ktax");
            let must_reload = match corpus_opt.as_ref() {
                None => true,
                Some(ex) => {
                    (req_ktax && !ex.loaded_ktax)
                        || (req_kmirror && !ex.loaded_kmirror)
                        || (subpass == "ksurch" && ex.annexes_cleared)
                        || (subpass == "kamend" && ex.amendment_cleared)
                }
            };
            if must_reload {
                let prev_ktax = corpus_opt.as_ref().is_some_and(|ex| ex.loaded_ktax);
                let prev_kmirror = corpus_opt.as_ref().is_some_and(|ex| ex.loaded_kmirror);
                corpus_opt = Some(load_corpus(
                    req_ktax || prev_ktax,
                    req_kmirror || prev_kmirror,
                ));
            }
            let c = corpus_opt.as_mut().expect("loaded corpus");
            let pack = match subpass {
                "ktax" => {
                    if !c.loaded_ktax {
                        return Err("internal invariant: ktax scan missing".into());
                    }
                    let mut grades: BTreeMap<String, i64> = BTreeMap::new();
                    for t in &c.tables {
                        for f in &t.faults {
                            *grades
                                .entry(format!("{}/{}", f.grade.unwrap(), f.kind))
                                .or_default() += 1;
                        }
                    }
                    let read = c
                        .tables
                        .iter()
                        .filter(|t| !t.rows.is_empty() && t.failed.is_empty())
                        .count();
                    let tax = J::Obj(vec![
                        ("tables", J::I(c.tables.len() as i64)),
                        ("read", J::I(read as i64)),
                        (
                            "rows",
                            J::I(c.tables.iter().map(|t| t.rows.len() as i64).sum()),
                        ),
                        (
                            "row_failed",
                            J::I(c.tables.iter().map(|t| t.failed.len() as i64).sum()),
                        ),
                        (
                            "faults",
                            J::I(c.tables.iter().map(|t| t.faults.len() as i64).sum()),
                        ),
                        ("box_problems", J::I(c.box_problems)),
                        ("bad_numbers", J::I(c.bad_numbers)),
                    ]);
                    let tax_grades = J::Arr(
                        grades
                            .iter()
                            .map(|(k, v)| J::Arr(vec![J::s(k), J::I(*v)]))
                            .collect(),
                    );
                    let input_j = J::Obj(vec![
                        ("lines", J::I(c.seen.stats.lines)),
                        ("laws", J::I(c.seen.stats.laws)),
                        ("err", J::I(c.seen.stats.err)),
                        ("context", J::I(c.seen.stats.context)),
                        ("empty", J::Bool(c.seen.stats.laws == 0)),
                        ("dup_name", J::I(c.seen.stats.dup_name)),
                        ("dup_id", J::I(c.seen.stats.dup_id)),
                        ("unknown_keys", J::I(c.unknown_keys)),
                        ("code_problems", J::I(c.code_problems)),
                        ("empty_law", J::I(c.empty_law)),
                    ]);
                    std::fs::write(sub_dir.join("brackets.jsonl"), &c.brackets_bytes)
                        .map_err(|e| format!("brackets.jsonl: {e}"))?;
                    let tmods = if no_lean {
                        vec![]
                    } else {
                        ktax::emit(&c.tables, &sub_dir)
                    };
                    let files = harvest_stage_files(&sub_dir)?;
                    let _ = std::fs::remove_dir_all(&sub_dir);
                    SubpassPack {
                        summary_json: tax.dumps(),
                        extra_jsons: vec![tax_grades.dumps(), input_j.dumps()],
                        mods: tmods,
                        warnings: c.seen.emitted_warnings.clone(),
                        files,
                    }
                }
                "kequiv" => {
                    if !c.loaded_ktax {
                        return Err("internal invariant: ktax scan missing for kequiv".into());
                    }
                    let eqs = kequiv::scan(&c.tables);
                    let cnt = |s: &str| J::I(eqs.iter().filter(|e| e.status == s).count() as i64);
                    let equiv = J::Obj(vec![
                        ("pairs", J::I(eqs.len() as i64)),
                        ("ok", cnt("ok")),
                        ("counterexample", cnt("counterexample")),
                        ("hold", cnt("hold")),
                    ]);
                    let mut eq_bytes = Vec::new();
                    for e in &eqs {
                        eq_bytes.extend_from_slice(e.json.dumps().as_bytes());
                        eq_bytes.push(b'\n');
                    }
                    std::fs::write(sub_dir.join("equiv.jsonl"), &eq_bytes)
                        .map_err(|e| format!("equiv.jsonl: {e}"))?;
                    let emods = if no_lean {
                        vec![]
                    } else {
                        kequiv::emit(&eqs, &c.tables, &sub_dir)
                    };
                    let files = harvest_stage_files(&sub_dir)?;
                    let _ = std::fs::remove_dir_all(&sub_dir);
                    SubpassPack {
                        summary_json: equiv.dumps(),
                        extra_jsons: Vec::new(),
                        mods: emods,
                        warnings: Vec::new(),
                        files,
                    }
                }
                "kmirror" => {
                    if !c.loaded_kmirror {
                        return Err("internal invariant: kmirror scan missing".into());
                    }
                    let names = [kmirror::LOCAL, kmirror::NATIONAL[0], kmirror::NATIONAL[1]];
                    let have = names.iter().all(|n| c.keep.contains_key(*n))
                        && c.keep.get(kmirror::LOCAL).is_some_and(|l| !l.is_context());
                    let numbers: Vec<Vec<kmirror::Num>> = if have {
                        names
                            .iter()
                            .map(|n| {
                                kmirror::law_numbers(&c.keep[*n], true).unwrap_or_else(|e| die(e))
                            })
                            .collect()
                    } else {
                        vec![]
                    };
                    if have {
                        for n in names {
                            let id = &c.by_first[n].1;
                            let winner = c
                                .by_first
                                .iter()
                                .filter(|(_, v)| &v.1 == id)
                                .max_by_key(|(_, v)| v.0)
                                .unwrap()
                                .0;
                            if winner != n {
                                die_msg(&format!(
                                    "지원하지 않는 입력: 「{n}」과 「{winner}」이 같은 법령 id {id} 를 쓴다"
                                ));
                            }
                        }
                    }
                    let pack_in = if have {
                        let mut it = numbers.into_iter();
                        let ls = [&c.keep[names[0]], &c.keep[names[1]], &c.keep[names[2]]];
                        Some(kmirror::Pack {
                            laws: ls,
                            ids: [ls[0].id_json(), ls[1].id_json(), ls[2].id_json()],
                            numbers: [it.next().unwrap(), it.next().unwrap(), it.next().unwrap()],
                        })
                    } else {
                        None
                    };
                    let (mjs, mitems, mut mst) =
                        kmirror::scan(pack_in.as_ref()).unwrap_or_else(|e| die(e));
                    mst.insert("numberRoles".into(), c.n_roles);
                    std::fs::write(sub_dir.join("number_roles.jsonl"), &c.roles_bytes)
                        .map_err(|e| format!("number_roles.jsonl: {e}"))?;
                    let mut m_bytes = Vec::new();
                    for j in &mjs {
                        m_bytes.extend_from_slice(j.dumps().as_bytes());
                        m_bytes.push(b'\n');
                    }
                    std::fs::write(sub_dir.join("mirrors.jsonl"), &m_bytes)
                        .map_err(|e| format!("mirrors.jsonl: {e}"))?;
                    let mmods = if no_lean {
                        vec![]
                    } else {
                        kmirror::emit(&mitems, &sub_dir)
                    };
                    let mirror_j = J::Obj(
                        mst.iter()
                            .map(|(k, v)| {
                                (
                                    Box::leak(k.clone().into_boxed_str()) as &'static str,
                                    J::I(*v),
                                )
                            })
                            .collect(),
                    );
                    let files = harvest_stage_files(&sub_dir)?;
                    let _ = std::fs::remove_dir_all(&sub_dir);
                    SubpassPack {
                        summary_json: mirror_j.dumps(),
                        extra_jsons: Vec::new(),
                        mods: mmods,
                        warnings: Vec::new(),
                        files,
                    }
                }
                "ksurch" => {
                    let surch =
                        ksurch::run(&c.laws, &sub_dir, no_lean).unwrap_or_else(|e| die_msg(&e));
                    for l in &mut c.laws {
                        l.annexes = Vec::new();
                    }
                    c.annexes_cleared = true;
                    let mods = collect_json_mods(&surch, "mods");
                    let files = harvest_stage_files(&sub_dir)?;
                    let _ = std::fs::remove_dir_all(&sub_dir);
                    SubpassPack {
                        summary_json: surch.dumps(),
                        extra_jsons: Vec::new(),
                        mods,
                        warnings: Vec::new(),
                        files,
                    }
                }
                "kamend" => {
                    if !c.annexes_cleared {
                        for l in &mut c.laws {
                            l.annexes = Vec::new();
                        }
                        c.annexes_cleared = true;
                    }
                    let amend = kamend::run_with_kept(&c.amend_kept, &sub_dir, no_lean)
                        .unwrap_or_else(|e| die(e));
                    c.amend_kept.clear();
                    for l in &mut c.laws {
                        l.amendment = String::new();
                    }
                    c.amendment_cleared = true;
                    let mods = collect_json_mods(&amend, "amods");
                    let files = harvest_stage_files(&sub_dir)?;
                    let _ = std::fs::remove_dir_all(&sub_dir);
                    SubpassPack {
                        summary_json: amend.dumps(),
                        extra_jsons: Vec::new(),
                        mods,
                        warnings: Vec::new(),
                        files,
                    }
                }
                other => {
                    if !c.annexes_cleared {
                        for l in &mut c.laws {
                            l.annexes = Vec::new();
                        }
                        c.annexes_cleared = true;
                    }
                    if !c.amendment_cleared {
                        c.amend_kept.clear();
                        for l in &mut c.laws {
                            l.amendment = String::new();
                        }
                        c.amendment_cleared = true;
                    }
                    let sum = match other {
                        "kdeleg" => kdeleg::run(&c.laws, &sub_dir, date, no_lean),
                        "klimit" => klimit::run(&c.laws, &sub_dir, no_lean),
                        "kquorum" => kquorum::run(&c.laws, &sub_dir, no_lean),
                        "khours" => khours::run(&c.laws, &sub_dir, no_lean, eff_hours_date, files)
                            .unwrap_or_else(|e| die_msg(&e)),
                        _ => unreachable!("unexpected subpass: {other}"),
                    };
                    let mods = collect_json_mods(&sum, "mods");
                    let files = harvest_stage_files(&sub_dir)?;
                    let _ = std::fs::remove_dir_all(&sub_dir);
                    SubpassPack {
                        summary_json: sum.dumps(),
                        extra_jsons: Vec::new(),
                        mods,
                        warnings: Vec::new(),
                        files,
                    }
                }
            };
            pack.encode()
        });

        match cached_res {
            Ok((rows, stats)) => {
                let mut by_name: HashMap<String, SubpassPack> = HashMap::with_capacity(rows.len());
                let mut decode_ok = true;
                for (name, raw, opened_md_opt) in rows {
                    if name == "ktrty" {
                        continue;
                    }
                    match SubpassPack::decode(&raw) {
                        Ok(p) => {
                            if name == "ktax" && p.extra_jsons.len() != 2 {
                                eprintln!(
                                    "[주의] klaw-tables: subpass_cache 패킷 스키마 손상(ktax extra_jsons={} != 2) — 폐기 후 비캐시 재실행합니다",
                                    p.extra_jsons.len()
                                );
                                if let (Some((_, sig)), Some(opened_md)) = (
                                    keys.iter().find(|(n, _)| *n == name),
                                    opened_md_opt.as_ref(),
                                ) {
                                    evict_corrupt_if_same_file(
                                        &cdir,
                                        &subpass_cache::subpass_path(&cdir, &name, sig),
                                        opened_md,
                                    );
                                }
                                decode_ok = false;
                                break;
                            }
                            if let Err(e) = materialize_stage_files(&stage.dir, &p.files) {
                                eprintln!(
                                    "[주의] klaw-tables: subpass_cache 산출물 복원 실패({name}): {e} — 폐기 후 비캐시 재실행합니다"
                                );
                                if let (Some((_, sig)), Some(opened_md)) = (
                                    keys.iter().find(|(n, _)| *n == name),
                                    opened_md_opt.as_ref(),
                                ) {
                                    evict_corrupt_if_same_file(
                                        &cdir,
                                        &subpass_cache::subpass_path(&cdir, &name, sig),
                                        opened_md,
                                    );
                                }
                                decode_ok = false;
                                break;
                            }
                            by_name.insert(name, p);
                        }
                        Err(e) => {
                            eprintln!(
                                "[주의] klaw-tables: subpass_cache 패킷 손상({name}): {e} — 폐기 후 비캐시 재실행합니다"
                            );
                            if let (Some((_, sig)), Some(opened_md)) = (
                                keys.iter().find(|(n, _)| *n == name),
                                opened_md_opt.as_ref(),
                            ) {
                                evict_corrupt_if_same_file(
                                    &cdir,
                                    &subpass_cache::subpass_path(&cdir, &name, sig),
                                    opened_md,
                                );
                            }
                            decode_ok = false;
                            break;
                        }
                    }
                }
                if decode_ok && by_name["ktax"].extra_jsons.len() == 2 {
                    // ktax 가 캐시에서 복원된 경우(이번 실행에서 코퍼스를 새로 적재하지 않았거나 ktax 를 건너뛴 경우) stderr 경고를 동일하게 재생한다.
                    if hit_names.contains("ktax") && corpus_opt.is_none() {
                        for w in &by_name["ktax"].warnings {
                            eprintln!("{w}");
                        }
                    }
                    let stale = if no_lean { count_stale_lean(out) } else { 0 };
                    if stale > 0 {
                        eprintln!(
                            "경고: 이전 Lean 모듈 {stale}개가 --no-lean 이라 갱신되지 않았습니다 ({} 의 lean/ 이 지금 산출물과 다를 수 있습니다)",
                            out.display()
                        );
                    }
                    let strs = |v: &[String]| J::Arr(v.iter().map(|s| J::s(s)).collect());
                    let ktax_p = &by_name["ktax"];
                    let kequiv_p = &by_name["kequiv"];
                    let kmirror_p = &by_name["kmirror"];
                    let sres = J::Obj(vec![
                        ("tax", J::Raw(ktax_p.summary_json.clone())),
                        ("tax_grades", J::Raw(ktax_p.extra_jsons[0].clone())),
                        ("equiv", J::Raw(kequiv_p.summary_json.clone())),
                        ("mirror", J::Raw(kmirror_p.summary_json.clone())),
                        ("tmods", strs(&ktax_p.mods)),
                        ("emods", strs(&kequiv_p.mods)),
                        ("mmods", strs(&kmirror_p.mods)),
                        ("input", J::Raw(ktax_p.extra_jsons[1].clone())),
                        ("lean_stale", J::I(stale as i64)),
                    ]);

                    stage.commit(out);
                    if !no_lean {
                        let mut all_mods = Vec::new();
                        for sub in [
                            "ktax", "kequiv", "kmirror", "kdeleg", "ksurch", "klimit", "kamend",
                            "kquorum", "khours",
                        ] {
                            all_mods.extend(by_name[sub].mods.iter().cloned());
                        }
                        prune_lean_out(out, &all_mods, &LEAN_MODULE_SPECS);
                    }

                    let all_summary = J::Obj(vec![
                        ("run", sres),
                        ("deleg", J::Raw(by_name["kdeleg"].summary_json.clone())),
                        ("surch", J::Raw(by_name["ksurch"].summary_json.clone())),
                        ("limit", J::Raw(by_name["klimit"].summary_json.clone())),
                        ("amend", J::Raw(by_name["kamend"].summary_json.clone())),
                        ("quorum", J::Raw(by_name["kquorum"].summary_json.clone())),
                        ("hours", J::Raw(by_name["khours"].summary_json.clone())),
                    ]);
                    return (all_summary, Some(stats));
                }
            }
            Err(e) => {
                eprintln!(
                    "[주의] klaw-tables: subpass_cache 실행 실패 — 비캐시 경로로 폴백합니다: {e}"
                );
            }
        }
        *stage_slot().lock().expect("임시 디렉터리") = None;
        let _ = std::fs::remove_dir_all(&stage.dir);
    }

    // 비캐시(또는 stdin `-` / 캐시 폴백) 경로
    let stage = Stage::new(out);
    let mut input: Box<dyn BufRead> = if laws_path == "-" {
        Box::new(BufReader::new(std::io::stdin()))
    } else {
        let f = File::open(laws_path)
            .unwrap_or_else(|e| die_msg(&format!("--laws {laws_path} 를 열지 못했습니다: {e}")));
        Box::new(BufReader::with_capacity(1 << 20, f))
    };
    let (fb, fb_tmp) = TempArtifact::create(&stage.dir, "brackets.jsonl");
    let (fr, fr_tmp) = TempArtifact::create(&stage.dir, "number_roles.jsonl");
    let mut fb = fb;
    let mut fr = fr;
    let mut tables: Vec<ktax::Table> = Vec::new();
    let mut by_first: HashMap<String, (usize, String)> = HashMap::new();
    let mut keep: HashMap<String, Law> = HashMap::new();
    let mut amend_kept: Vec<Law> = Vec::new();
    let mut laws: Vec<Law> = Vec::new();
    let cbase = CounterBase::capture();
    let mut seen = Seen::default();
    let mut n_roles = 0i64;
    let mut order = 0usize;
    for_each_window(&mut *input, laws_path, work_all, |item| {
        LAWS_PARSED_LINES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = match item {
            AllItem::Done(d) => d,
            AllItem::ErrSkip { file, err, linen } => {
                seen.note_err(linen, &file, &err);
                return;
            }
        };
        seen.note(&d.lname, &d.id, d.law.is_context());
        write_or_die(&mut fb, d.brackets.as_bytes(), out, "brackets.jsonl");
        write_or_die(&mut fr, d.roles.as_bytes(), out, "number_roles.jsonl");
        n_roles += d.roles.bytes().filter(|&b| b == b'\n').count() as i64;
        tables.extend(d.tables);
        if d.mirror_track {
            let e = by_first
                .entry(d.lname.clone())
                .or_insert((order, String::new()));
            e.1 = d.id.clone();
        }
        order += 1;
        if d.mirror_keep {
            keep.insert(d.lname.clone(), d.law.clone());
        }
        if kamend::is_kept_law(&d.law) {
            amend_kept.push(d.law.clone());
        }
        laws.push(d.law);
    });
    if seen.stats.laws == 0 {
        warn_no_laws(laws_path, &seen.stats);
    }
    let (sres, pending, mods) = finish_run_summary(
        &tables,
        &by_first,
        &keep,
        n_roles,
        &stage.dir,
        out,
        no_lean,
        &seen.stats,
        cbase,
    );
    commit_pending(
        &stage.dir,
        vec![
            (fb, fb_tmp, "brackets.jsonl"),
            (fr, fr_tmp, "number_roles.jsonl"),
        ]
        .into_iter()
        .chain(pending)
        .collect(),
    );
    drop(tables);
    drop(by_first);
    drop(keep);

    let surch = ksurch::run(&laws, &stage.dir, no_lean).unwrap_or_else(|e| die_msg(&e));
    for l in &mut laws {
        l.annexes = Vec::new();
    }

    let amend = kamend::run_with_kept(&amend_kept, &stage.dir, no_lean).unwrap_or_else(|e| die(e));
    drop(amend_kept);
    for l in &mut laws {
        l.amendment = String::new();
    }

    let deleg = kdeleg::run(&laws, &stage.dir, date, no_lean);
    let limit = klimit::run(&laws, &stage.dir, no_lean);
    let quorum = kquorum::run(&laws, &stage.dir, no_lean);

    let hours = khours::run(&laws, &stage.dir, no_lean, eff_hours_date, files)
        .unwrap_or_else(|e| die_msg(&e));

    stage.commit(out);
    if !no_lean {
        let mut all_mods = mods;
        push_json_mods(&mut all_mods, &deleg, "mods");
        push_json_mods(&mut all_mods, &surch, "mods");
        push_json_mods(&mut all_mods, &limit, "mods");
        push_json_mods(&mut all_mods, &amend, "amods");
        push_json_mods(&mut all_mods, &quorum, "mods");
        push_json_mods(&mut all_mods, &hours, "mods");
        prune_lean_out(out, &all_mods, &LEAN_MODULE_SPECS);
    }

    let all_summary = J::Obj(vec![
        ("run", sres),
        ("deleg", deleg),
        ("surch", surch),
        ("limit", limit),
        ("amend", amend),
        ("quorum", quorum),
        ("hours", hours),
    ]);
    (all_summary, None)
}

fn run_all(args: &[String]) {
    let (
        mut laws_path,
        mut out,
        mut date,
        mut hours_date,
        mut files_list,
        mut jobs,
        mut cache_dir_opt,
    ) = (
        None::<String>,
        None::<PathBuf>,
        None::<String>,
        None::<String>,
        None::<String>,
        None::<usize>,
        None::<String>,
    );
    let mut no_lean = false;
    let mut no_lean_seen = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--laws" => {
                let v = cli::value(args, &mut i, "--laws");
                cli::set_once(&mut laws_path, "--laws", v);
            }
            "--out" => {
                let v = cli::value(args, &mut i, "--out");
                cli::set_once(&mut out, "--out", PathBuf::from(v));
            }
            "--date" => {
                let v = cli::value(args, &mut i, "--date");
                cli::set_once(&mut date, "--date", cli::date(&v, "--date"));
            }
            "--hours-date" => {
                let v = cli::value(args, &mut i, "--hours-date");
                cli::set_once(
                    &mut hours_date,
                    "--hours-date",
                    cli::date(&v, "--hours-date"),
                );
            }
            "--files-list" => {
                let v = cli::value(args, &mut i, "--files-list");
                cli::set_once(&mut files_list, "--files-list", v);
            }
            "--jobs" => {
                let v = cli::value(args, &mut i, "--jobs");
                cli::set_once(&mut jobs, "--jobs", cli::jobs(&v));
            }
            "--cache-dir" => {
                let v = cli::value(args, &mut i, "--cache-dir");
                cli::set_once(&mut cache_dir_opt, "--cache-dir", v);
            }
            "--no-lean" => cli::flag_once(&mut no_lean_seen, "--no-lean", &mut no_lean),
            a => cli::usage(&format!("모르는 인자 {a}")),
        }
        i += 1;
    }
    let out = out.unwrap_or_else(|| cli::usage("--out 이 없습니다"));
    let laws_path = laws_path.unwrap_or_else(|| cli::usage("--laws 가 없습니다"));
    let date = date.unwrap_or_default();
    let eff_hours_date = hours_date.unwrap_or_else(|| date.clone());
    let cache_dir = cache_dir_opt
        .or_else(|| std::env::var("KLAW_TABLES_CACHE_DIR").ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    cli::init_pool(jobs.unwrap_or(0));
    std::fs::create_dir_all(&out)
        .unwrap_or_else(|e| die_msg(&format!("{} 를 만들지 못했습니다: {e}", out.display())));
    if let Err(e) = check_input_is_not_output(&laws_path, &out) {
        die_msg(&e);
    }
    let files = match files_list.as_deref() {
        Some(p) => cli::read_files_list(p).unwrap_or_else(|e| die_msg(&e)),
        None => Vec::new(),
    };
    let (all_summary, cache_stats) = run_all_with_hashes(
        &laws_path,
        &out,
        &date,
        &eff_hours_date,
        &files,
        no_lean,
        cache_dir.as_deref(),
        SubHashes::compiled(),
    );
    if let Some(st) = cache_stats {
        debug_assert_eq!(st.hits + st.misses, subpass_cache::SUBPASSES.len());
    }
    print_summary(&all_summary);
}

fn cache_sig_json() -> String {
    format!(
        "{{\"bin\":\"klaw-tables\",\"schema\":1,\"code_sem_hash\":\"{}\",\"sub_hashes\":{{\"ktax\":\"{}\",\"kequiv\":\"{}\",\"ktrty\":\"{}\",\"kdeleg\":\"{}\",\"ksurch\":\"{}\",\"klimit\":\"{}\",\"kmirror\":\"{}\",\"kamend\":\"{}\",\"kquorum\":\"{}\",\"khours\":\"{}\"}},\"data_hashes\":{{}}}}",
        env!("KLAW_TABLES_CODE_SEM_HASH"),
        env!("KLAW_TABLES_SUB_KTAX_HASH"),
        env!("KLAW_TABLES_SUB_KEQUIV_HASH"),
        env!("KLAW_TABLES_SUB_KTRTY_HASH"),
        env!("KLAW_TABLES_SUB_KDELEG_HASH"),
        env!("KLAW_TABLES_SUB_KSURCH_HASH"),
        env!("KLAW_TABLES_SUB_KLIMIT_HASH"),
        env!("KLAW_TABLES_SUB_KMIRROR_HASH"),
        env!("KLAW_TABLES_SUB_KAMEND_HASH"),
        env!("KLAW_TABLES_SUB_KQUORUM_HASH"),
        env!("KLAW_TABLES_SUB_KHOURS_HASH"),
    )
}

fn main() {
    // `std::env::args()` 는 UTF-8 이 아닌 인자에서 패닉한다. 명시 오류(종료 코드 2)로 바꾼다 (#822).
    let mut args: Vec<String> = Vec::new();
    for a in std::env::args_os() {
        match a.into_string() {
            Ok(s) => args.push(s),
            Err(v) => cli::usage(&format!("인자가 UTF-8 이 아닙니다: {v:?}")),
        }
    }
    if args.len() >= 2 && args[1] == "--cache-sig" {
        if args.len() != 2 {
            cli::usage("--cache-sig 는 추가 인자를 받지 않습니다");
        }
        println!("{}", cache_sig_json());
        return;
    }
    if args.len() >= 2 && args[1] == "all" {
        run_all(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "probe" {
        probe::run(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "amend" {
        check_subcommand_input_is_not_output(&args[2..]);
        kamend::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "deleg" {
        check_subcommand_input_is_not_output(&args[2..]);
        kdeleg::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "quorum" {
        check_subcommand_input_is_not_output(&args[2..]);
        kquorum::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "hours" {
        check_subcommand_input_is_not_output(&args[2..]);
        khours::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "surch" {
        check_subcommand_input_is_not_output(&args[2..]);
        ksurch::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "limit" {
        check_subcommand_input_is_not_output(&args[2..]);
        klimit::main(&args[2..]);
        return;
    }
    if args.len() >= 2 && args[1] == "trty" {
        check_subcommand_input_is_not_output(&args[2..]);
        ktrty::main(&args[2..]);
        return;
    }
    if args.len() < 2 || args[1] != "run" {
        cli::usage("하위 명령이 없습니다");
    }
    let (mut laws_path, mut out, mut jobs) = (None::<String>, None::<PathBuf>, None::<usize>);
    let mut no_lean = false;
    let mut no_lean_seen = false;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--laws" => {
                let v = cli::value(&args, &mut i, "--laws");
                cli::set_once(&mut laws_path, "--laws", v);
            }
            "--out" => {
                let v = cli::value(&args, &mut i, "--out");
                cli::set_once(&mut out, "--out", PathBuf::from(v));
            }
            "--jobs" => {
                let v = cli::value(&args, &mut i, "--jobs");
                cli::set_once(&mut jobs, "--jobs", cli::jobs(&v));
            }
            "--no-lean" => cli::flag_once(&mut no_lean_seen, "--no-lean", &mut no_lean),
            a => cli::usage(&format!("모르는 인자 {a}")),
        }
        i += 1;
    }
    let out = out.unwrap_or_else(|| cli::usage("--out 이 없습니다"));
    let laws_path = laws_path.unwrap_or_else(|| cli::usage("--laws 가 없습니다"));
    cli::init_pool(jobs.unwrap_or(0));
    std::fs::create_dir_all(&out)
        .unwrap_or_else(|e| die_msg(&format!("{} 를 만들지 못했습니다: {e}", out.display())));
    if let Err(e) = check_input_is_not_output(&laws_path, &out) {
        die_msg(&e);
    }
    let stage = Stage::new(&out);
    let mut input: Box<dyn BufRead> = if laws_path == "-" {
        Box::new(BufReader::new(std::io::stdin()))
    } else {
        let f = File::open(&laws_path)
            .unwrap_or_else(|e| die_msg(&format!("--laws {laws_path} 를 열지 못했습니다: {e}")));
        Box::new(BufReader::with_capacity(1 << 20, f))
    };
    let (fb, fb_tmp) = TempArtifact::create(&stage.dir, "brackets.jsonl");
    let (fr, fr_tmp) = TempArtifact::create(&stage.dir, "number_roles.jsonl");
    let mut fb = fb;
    let mut fr = fr;
    let mut tables: Vec<ktax::Table> = Vec::new();
    // by = {lname: law}: 마지막 법령이 남고, 순서는 lname 이 처음 나온 자리
    let mut by_first: HashMap<String, (usize, String)> = HashMap::new();
    let mut keep: HashMap<String, Law> = HashMap::new();
    let mut seen = Seen::default();
    let mut n_roles = 0i64;
    let mut order = 0usize;
    for_each_window(&mut *input, &laws_path, work, |item| match item {
        Item::ContextSkip => seen.note_context_skip(),
        Item::ErrSkip { file, err, linen } => seen.note_err(linen, &file, &err),
        Item::Done(d) => {
            seen.note(&d.lname, &d.id, d.ctx);
            write_or_die(&mut fb, d.brackets.as_bytes(), &out, "brackets.jsonl");
            write_or_die(&mut fr, d.roles.as_bytes(), &out, "number_roles.jsonl");
            n_roles += d.roles.bytes().filter(|&b| b == b'\n').count() as i64;
            tables.extend(d.tables);
            let e = by_first
                .entry(d.lname.clone())
                .or_insert((order, String::new()));
            e.1 = d.id.clone();
            order += 1;
            if let Some(l) = d.law {
                keep.insert(d.lname, l);
            }
        }
    });
    if seen.stats.laws == 0 {
        no_laws_msg(&laws_path, &seen.stats);
    }
    let (summary, pending, mods) = finish_run_summary(
        &tables,
        &by_first,
        &keep,
        n_roles,
        &stage.dir,
        &out,
        no_lean,
        &seen.stats,
        CounterBase::default(),
    );
    commit_pending(
        &stage.dir,
        vec![
            (fb, fb_tmp, "brackets.jsonl"),
            (fr, fr_tmp, "number_roles.jsonl"),
        ]
        .into_iter()
        .chain(pending)
        .collect(),
    );
    // JSONL 과 Lean 모듈을 함께 옮긴다. 예전에는 Lean 을 먼저 `out` 에 쓴 뒤 JSONL 을 바꿔,
    // 교체가 실패하면 Lean 만 새것이 됐다 (#822).
    stage.commit(&out);
    if !no_lean {
        prune_lean_out(&out, &mods, &[LEAN_MODULE_SPECS[0]]);
    }
    print_summary(&summary);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 같은 프로세스 안에서 전역 `BAD_NUMBERS` 원자 카운터를 쓰는 테스트끼리 겹치지 않게 한다.
    /// (통합 시험은 별도 프로세스라 무관하다.)
    static INPROC_COUNTER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[cfg(unix)]
    #[test]
    fn stage_new_does_not_delete_or_follow_preexisting_symlink_at_slot_zero() {
        let root =
            std::env::temp_dir().join(format!("klaw-tables-stage-symlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let out = root.join("out");
        let victim = root.join("victim");
        std::fs::create_dir_all(&out).unwrap();
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::write(victim.join("keep.txt"), "원본").unwrap();

        let slot0 = out.join(format!(".klaw-tables-stage.{}.0", std::process::id()));
        std::os::unix::fs::symlink(&victim, &slot0).unwrap();

        let stage = Stage::new(&out);
        assert_ne!(stage.dir, slot0);
        assert!(stage
            .dir
            .ends_with(format!(".klaw-tables-stage.{}.1", std::process::id())));
        std::fs::write(stage.dir.join("brackets.jsonl"), "{}\n").unwrap();
        stage.commit(&out);

        assert_eq!(
            std::fs::read_to_string(victim.join("keep.txt")).unwrap(),
            "원본"
        );
        assert!(
            !victim.join("brackets.jsonl").exists(),
            "심볼릭 링크 대상 디렉터리에 파일이 쓰이면 안 됨"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn commit_tree_partial_failure_names_replaced_files() {
        let root =
            std::env::temp_dir().join(format!("klaw-tables-commit-partial-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let (stage, out) = (root.join("stage"), root.join("out"));
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::create_dir_all(out.join("b.txt")).unwrap();
        std::fs::write(out.join("b.txt/keep"), "x").unwrap();
        std::fs::write(stage.join("a.txt"), "새것").unwrap();
        std::fs::write(stage.join("b.txt"), "새것").unwrap();
        std::fs::write(out.join("a.txt"), "옛것").unwrap();
        let e = commit_tree(&stage, &out).unwrap_err().to_string();
        assert!(e.contains("b.txt 교체 실패"), "{e}");
        assert!(e.contains("이미 교체된 파일 1건: a.txt"), "{e}");
        assert_eq!(std::fs::read_to_string(out.join("a.txt")).unwrap(), "새것");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stage0_repro_buildsig_truncation_token_collision_and_omitted_files() {
        let mid_v1 = "#[cfg(test)]\nfn helper() {}\npub fn prod_after_test() -> u32 { 1 }";
        let mid_v2 = "#[cfg(test)]\nfn helper() {}\npub fn prod_after_test() -> u32 { 2 }";
        assert_ne!(
            super::buildsig_for_test::strip_rust_for_hash(mid_v1),
            super::buildsig_for_test::strip_rust_for_hash(mid_v2),
            "production code after #[cfg(test)] item must not be truncated"
        );

        assert_ne!(
            super::buildsig_for_test::strip_rust_for_hash("fn f() { let _ = a && b; }"),
            super::buildsig_for_test::strip_rust_for_hash("fn f() { let _ = a & &b; }"),
            "distinct operator token sequences (`&&` vs `& &`) must not collide"
        );

        let missing_dir =
            std::env::temp_dir().join(format!("klaw_verify_stage0_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing_dir);
        std::fs::create_dir_all(&missing_dir).unwrap();
        let res = std::panic::catch_unwind(|| {
            super::buildsig_for_test::hash_files(&missing_dir, &["src/nonexistent.rs"], "KLW_TEST")
        });
        let _ = std::fs::remove_dir_all(&missing_dir);
        assert!(
            res.is_err(),
            "missing listed source file must panic instead of silent empty hash"
        );
    }

    #[test]
    fn inv10_cache_sig_schema_core_folding_subpass_isolation_and_invariance() {
        let sig_v: serde_json::Value = serde_json::from_str(&super::cache_sig_json()).unwrap();
        assert_eq!(sig_v["bin"], "klaw-tables");
        assert_eq!(sig_v["schema"], 1);
        assert!(sig_v["code_sem_hash"]
            .as_str()
            .unwrap()
            .starts_with("KLW_TBL_ALL_"));
        let subs = sig_v["sub_hashes"].as_object().unwrap();
        let expected_subs = [
            "ktax", "kequiv", "ktrty", "kdeleg", "ksurch", "klimit", "kmirror", "kamend",
            "kquorum", "khours",
        ];
        assert_eq!(subs.len(), expected_subs.len());
        for k in expected_subs {
            assert!(subs.contains_key(k), "missing sub_hash key: {k}");
        }

        let base_src = r###"
            pub fn calc(a: i32, b: i32) -> bool {
                let q = '"';
                let raw = r##"#[cfg(test)] fn fake() {}"##;
                let _ = (q, raw);
                (a + 1 <= b) && (a << 1 > 0)
            }
            #[cfg(test)]
            mod tests {
                #[test]
                fn t1() { assert_eq!(1, 1); }
            }
            pub fn after_test() -> &'static str { "^\\d+$" }
        "###;
        let noisy_src = base_src
            .replace("            #[cfg(test)]", "            #[ cfg ( test ) ]")
            .replace(
                "assert_eq!(1, 1);",
                "/* test-only edit */ assert_eq!(2 + 2, 4);",
            )
            .replace("\n", "\r\n")
            .replace(
                "pub fn calc",
                "// header comment\r\n/* outer /* nested */ */\r\npub   fn   calc",
            );
        assert_eq!(
            super::buildsig_for_test::normalize_rust_tokens(base_src),
            super::buildsig_for_test::normalize_rust_tokens(&noisy_src),
            "comments, CRLF, whitespace, and #[ cfg ( test ) ] body edits must be invariant"
        );

        let cfg_all_v1 =
            "#[cfg(all(unix, test))]\nfn unix_test() { let _ = 1; }\npub fn live() -> u8 { 7 }";
        let cfg_all_v2 =
            "#[cfg(all(unix, test))]\nfn unix_test() { let _ = 999; }\npub fn live() -> u8 { 7 }";
        assert_eq!(
            super::buildsig_for_test::normalize_rust_tokens(cfg_all_v1),
            super::buildsig_for_test::normalize_rust_tokens(cfg_all_v2),
        );

        for (a, b) in [
            ("fn f() { let _ = a <= b; }", "fn f() { let _ = a < = b; }"),
            ("fn f() { let _ = a || b; }", "fn f() { let _ = a | | b; }"),
            ("fn f() { let _ = a << b; }", "fn f() { let _ = a < < b; }"),
            (base_src, &base_src.replace(r"^\\d+$", r"^\\d{2,}$")),
            (base_src, &base_src.replace("a + 1", "a + 2")),
        ] {
            assert_ne!(
                super::buildsig_for_test::normalize_rust_tokens(a),
                super::buildsig_for_test::normalize_rust_tokens(b),
            );
        }

        let dir = std::env::temp_dir().join(format!(
            "klaw_verify_inv10_sig_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"demo\"\n# comment 1\n[dependencies]\nregex = \"1.10\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/cli.rs"), "pub fn shared() -> usize { 1 }\n").unwrap();
        std::fs::write(
            dir.join("src/kquorum.rs"),
            "pub fn quorum() -> usize { 3 }\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/ktax.rs"), "pub fn tax() -> usize { 10 }\n").unwrap();
        std::fs::write(
            dir.join("src/tests.rs"),
            "#[test] fn only_test() { assert!(true); }\n",
        )
        .unwrap();

        let compute = |d: &std::path::Path| -> (String, String, String) {
            let rs = super::buildsig_for_test::collect_rs_rel(d, "src", &["src/tests.rs"]);
            assert!(!rs.iter().any(|r| r == "src/tests.rs"));
            let mut core: Vec<String> = rs
                .iter()
                .filter(|r| r.as_str() != "src/kquorum.rs" && r.as_str() != "src/ktax.rs")
                .cloned()
                .collect();
            core.push("Cargo.toml".into());
            let core_refs: Vec<&str> = core.iter().map(String::as_str).collect();
            let core_h = super::buildsig_for_test::hash_files(d, &core_refs, "CORE");
            let rq = super::buildsig_for_test::hash_files(d, &["src/kquorum.rs"], "RAW_Q");
            let rt = super::buildsig_for_test::hash_files(d, &["src/ktax.rs"], "RAW_T");
            let sq = super::buildsig_for_test::hash_str(&format!("{core_h}|q|{rq}"), "SUB_Q");
            let st = super::buildsig_for_test::hash_str(&format!("{core_h}|t|{rt}"), "SUB_T");
            let mut all = rs;
            all.push("Cargo.toml".into());
            let all_refs: Vec<&str> = all.iter().map(String::as_str).collect();
            let all_h = super::buildsig_for_test::hash_files(d, &all_refs, "ALL");
            (all_h, sq, st)
        };

        let (all0, q0, t0) = compute(&dir);

        std::fs::write(
            dir.join("src/tests.rs"),
            "#[test] fn only_test() { assert_eq!(9, 9); }\n",
        )
        .unwrap();
        std::fs::write(dir.join("Cargo.toml"), "# extra toml comment\n[package]\nname = \"demo\"\n\n[dependencies]\nregex = \"1.10\"\n").unwrap();
        assert_eq!(compute(&dir), (all0.clone(), q0.clone(), t0.clone()));

        std::fs::write(
            dir.join("src/kquorum.rs"),
            "pub fn quorum() -> usize { 5 }\n",
        )
        .unwrap();
        let (all1, q1, t1) = compute(&dir);
        assert_ne!(all1, all0);
        assert_ne!(q1, q0);
        assert_eq!(
            t1, t0,
            "untouched subpass hash must remain invariant when only kquorum.rs changes"
        );

        std::fs::write(dir.join("src/cli.rs"), "pub fn shared() -> usize { 2 }\n").unwrap();
        let (all2, q2, t2) = compute(&dir);
        assert_ne!(all2, all1);
        assert_ne!(q2, q1);
        assert_ne!(
            t2, t1,
            "shared core helper edit must invalidate all subpasses"
        );

        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"demo\"\n[dependencies]\nregex = \"1.11\"\n",
        )
        .unwrap();
        let (all3, q3, t3) = compute(&dir);
        assert_ne!(all3, all2);
        assert_ne!(q3, q2);
        assert_ne!(
            t3, t2,
            "Cargo.toml dependency edit must invalidate code_sem_hash and subpasses"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inv10_buildsig_toml_multiline_lock_closure_and_non_item_cfg_test_controls() {
        use super::buildsig_for_test::{
            extract_crate_lock_closure, hash_files, normalize_rust_tokens,
            push_common_crate_build_meta, strip_toml_comments,
        };

        // 1. TOML 인라인 주석·공백 불변성 (음성) 대 다중 줄 문자열 선두 공백 보존 (양성, 과소 무효화 금지)
        let toml_a = "[package]\nname = \"demo\" # inline comment A\nversion=\"0.1.0\"\nhash_lit = \"a # not comment\"\n";
        let toml_b = "# header\r\n[package]\r\nname=\"demo\"   # inline comment B\r\nversion = \"0.1.0\"\r\nhash_lit = \"a # not comment\"\r\n";
        assert_eq!(
            strip_toml_comments(toml_a),
            strip_toml_comments(toml_b),
            "TOML inline comments, CRLF, and key/value spacing outside strings must be invariant"
        );
        let ml_indented = "desc = \"\"\"\n  hello\n\"\"\"\n";
        let ml_unindented = "desc = \"\"\"\nhello\n\"\"\"\n";
        assert_ne!(
            strip_toml_comments(ml_indented),
            strip_toml_comments(ml_unindented),
            "TOML multiline string leading whitespace must never collide"
        );
        let ml_lit_a = "desc = '''\n  literal #1\n'''\n";
        let ml_lit_b = "desc = '''\nliteral #1\n'''\n";
        assert_ne!(
            strip_toml_comments(ml_lit_a),
            strip_toml_comments(ml_lit_b),
            "TOML multiline literal string leading whitespace must never collide"
        );

        // 2. 비아이템 #[cfg(test)] (구조체 필드·열거형 변형·함수 매개변수·매치 암·let·else) 및 #[cfg_attr(test, ...)] 대조
        let non_item_a = r#"
            #![cfg_attr(test, allow(dead_code))]
            #[derive(Clone)]
            #[cfg_attr(test, derive(Debug))]
            pub struct S {
                pub a: u32,
                #[cfg(test)]
                pub debug_hook: Option<Vec<Result<u32, String>>>,
                pub b: u8,
                #[cfg(test)]
                pub tail_only: u64
            }
            pub enum E {
                Live(u32),
                #[cfg(test)]
                Mock { x: u32 }
            }
            #[derive(Debug)]
            #[cfg(test)]
            struct HelperOnly { v: usize }
            pub fn run(
                x: u32,
                #[cfg(test)] _probe: u32
            ) -> u32 {
                #[cfg(test)]
                let _guard = if x < 10 { 1 } else { 2 } + 3;
                match x {
                    #[cfg(test)]
                    999 if x < 1000 => 42,
                    v => v + 1,
                }
            }
        "#;
        let non_item_b = non_item_a
            .replace("allow(dead_code)", "allow(unused_imports)")
            .replace("derive(Debug)", "derive(PartialEq)")
            .replace("Option<Vec<Result<u32, String>>>", "String")
            .replace("tail_only: u64", "tail_only: u128")
            .replace("Mock { x: u32 }", "Mock { x: u64, y: bool }")
            .replace("v: usize", "v: u128")
            .replace("_probe: u32", "_probe: &str")
            .replace("{ 1 } else { 2 } + 3", "{ 100 } else { 200 } + 999")
            .replace("999 if x < 1000 => 42", "888 if x < 900 => 77");
        let norm_a = normalize_rust_tokens(non_item_a);
        let norm_b = normalize_rust_tokens(&non_item_b);
        assert!(
            !norm_a.starts_with("RAW\0"),
            "valid non-item #[cfg(test)] constructs must not trigger whole-file RAW fallback"
        );
        assert_eq!(
            norm_a, norm_b,
            "edits inside non-item #[cfg(test)] fields/variants/params/arms/let-else and #[cfg_attr(test, ...)] must be invariant"
        );
        let non_item_prod_edit = non_item_a.replace("v + 1", "v + 2");
        assert_ne!(
            norm_a,
            normalize_rust_tokens(&non_item_prod_edit),
            "production logic after non-item #[cfg(test)] arms/fields must rotate hash"
        );
        // 과소 무효화 금지: #[cfg(any(test, unix))] 는 프로덕션 빌드에 살아 있으므로 절대 제거되면 안 된다.
        let cfg_any_a = "#[cfg(any(test, unix))]\npub fn plat() -> u32 { 1 }\n";
        let cfg_any_b = "#[cfg(any(test, unix))]\npub fn plat() -> u32 { 2 }\n";
        assert_ne!(
            normalize_rust_tokens(cfg_any_a),
            normalize_rust_tokens(cfg_any_b),
            "#[cfg(any(test, ...))] may be active in production and must NEVER be stripped"
        );

        // 3. Cargo.lock#<pkg> 전이 의존 클로저 격리 및 공통 빌드 메타(루트 Cargo.toml·rust-toolchain.toml·buildsig.rs·build.rs) 감도
        let lock_base = r#"version = 4

[[package]]
name = "alpha-bin"
version = "0.1.0"
dependencies = [
 "shared-dep",
]

[[package]]
name = "sibling-gpu"
version = "0.1.0"
dependencies = [
 "gpu-only",
]

[[package]]
name = "shared-dep"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "1111"

[[package]]
name = "gpu-only"
version = "2.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "aaaa"
"#;
        let lock_sibling_changed = lock_base.replace("checksum = \"aaaa\"", "checksum = \"bbbb\"");
        let lock_transitive_changed =
            lock_base.replace("checksum = \"1111\"", "checksum = \"2222\"");
        assert_eq!(
            extract_crate_lock_closure(lock_base, "alpha-bin"),
            extract_crate_lock_closure(&lock_sibling_changed, "alpha-bin"),
            "unrelated sibling crate dependency bump must not invalidate alpha-bin lock closure"
        );
        assert_ne!(
            extract_crate_lock_closure(lock_base, "alpha-bin"),
            extract_crate_lock_closure(&lock_transitive_changed, "alpha-bin"),
            "transitive dependency checksum/tag change must invalidate alpha-bin lock closure"
        );

        let ws = std::env::temp_dir().join(format!(
            "klaw_verify_meta_closure_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let crate_dir = ws.join("crates").join("alpha-bin");
        std::fs::create_dir_all(crate_dir.join("src")).unwrap();
        std::fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n[profile.release]\noverflow-checks = false\n",
        )
        .unwrap();
        std::fs::write(
            ws.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"1.100.1\"\n",
        )
        .unwrap();
        std::fs::write(ws.join("Cargo.lock"), lock_base).unwrap();
        std::fs::write(
            ws.join("crates").join("buildsig.rs"),
            "pub const SIG_VER: u32 = 1;\n",
        )
        .unwrap();
        std::fs::write(
            crate_dir.join("Cargo.toml"),
            "[package]\nname = \"alpha-bin\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(crate_dir.join("build.rs"), "fn main() { let _v = 1; }\n").unwrap();
        std::fs::write(
            crate_dir.join("src").join("main.rs"),
            "fn main() { println!(\"ok\"); }\n",
        )
        .unwrap();

        let eval_ws = || -> String {
            let mut rels = vec!["src/main.rs".to_string()];
            push_common_crate_build_meta(&mut rels, "alpha-bin");
            let refs: Vec<&str> = rels.iter().map(String::as_str).collect();
            hash_files(&crate_dir, &refs, "KLW_ALPHA")
        };

        let h0 = eval_ws();
        // 형제 전용 lock 변경 -> 불변
        std::fs::write(ws.join("Cargo.lock"), &lock_sibling_changed).unwrap();
        assert_eq!(eval_ws(), h0);

        // 전이 의존 lock 변경 -> 회전
        std::fs::write(ws.join("Cargo.lock"), &lock_transitive_changed).unwrap();
        let h1 = eval_ws();
        assert_ne!(h1, h0);

        // 워크스페이스 루트 Cargo.toml 프로파일 변경 -> 회전
        std::fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/*\"]\n[profile.release]\noverflow-checks = true\n",
        )
        .unwrap();
        let h2 = eval_ws();
        assert_ne!(h2, h1);

        // rust-toolchain.toml 변경 -> 회전
        std::fs::write(
            ws.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"1.101.0\"\n",
        )
        .unwrap();
        let h3 = eval_ws();
        assert_ne!(h3, h2);

        // crates/buildsig.rs 변경 -> 회전
        std::fs::write(
            ws.join("crates").join("buildsig.rs"),
            "pub const SIG_VER: u32 = 2;\n",
        )
        .unwrap();
        let h4 = eval_ws();
        assert_ne!(h4, h3);

        // build.rs 변경 -> 회전
        std::fs::write(crate_dir.join("build.rs"), "fn main() { let _v = 2; }\n").unwrap();
        let h5 = eval_ws();
        assert_ne!(h5, h4);

        // Cargo.lock 삭제 시 침묵 폴백 없이 패닉 (과소 무효화 절대 금지)
        std::fs::remove_file(ws.join("Cargo.lock")).unwrap();
        assert!(
            std::panic::catch_unwind(eval_ws).is_err(),
            "missing Cargo.lock must fail loudly instead of silently omitting lock closure"
        );

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn inv10_buildsig_generic_param_cfg_test_preserves_production_body() {
        use super::buildsig_for_test::normalize_rust_tokens;

        // 양성: 제네릭 매개변수 목록의 `#[cfg(test)]` 뒤에 오는 프로덕션 본문·필드·변형·타입이
        // 토큰 스킵에 소비되지 않아야 한다 (구 `skip_annotated_item` 은 지역 `angle=0` 으로 `>` 를
        // 처리하지 못해 뒤따르는 `{ ... }` 를 통째로 버려 과소 무효화가 났다, #38 validNB-2).
        let rotate_cases: [(&str, &str, &str); 11] = [
            (
                "struct tail cfg(test) generic param: field type edit",
                "pub struct S<#[cfg(test)] T> { pub x: u32 }\npub fn use_s(_: S<u8>) -> u32 { 0 }\n",
                "pub struct S<#[cfg(test)] T> { pub x: u64 }\npub fn use_s(_: S<u8>) -> u32 { 0 }\n",
            ),
            (
                "struct prior param + tail cfg(test) generic param: field edit",
                "struct S<A, #[cfg(test)] T> { pub x: u32, pub y: A }\n",
                "struct S<A, #[cfg(test)] T> { pub x: u32, pub y: A, pub z: bool }\n",
            ),
            (
                "fn tail cfg(test) generic param: body edit",
                "pub fn f<#[cfg(test)] T>(t: u32) -> u32 { t + 1 }\n",
                "pub fn f<#[cfg(test)] T>(t: u32) -> u32 { t + 2 }\n",
            ),
            (
                "enum tail cfg(test) generic param: variant edit",
                "pub enum E<#[cfg(test)] T> { A(u32), B }\n",
                "pub enum E<#[cfg(test)] T> { A(u64), B }\n",
            ),
            (
                "impl tail cfg(test) generic param: method body edit",
                "impl<#[cfg(test)] T> Foo for Bar { fn f(&self) -> u32 { 1 } }\n",
                "impl<#[cfg(test)] T> Foo for Bar { fn f(&self) -> u32 { 2 } }\n",
            ),
            (
                "trait tail cfg(test) generic param: default body edit",
                "trait Tr<#[cfg(test)] T> { fn f(&self) -> u32 { 1 } }\n",
                "trait Tr<#[cfg(test)] T> { fn f(&self) -> u32 { 2 } }\n",
            ),
            (
                "type alias tail cfg(test) generic param: rhs edit",
                "type Al<#[cfg(test)] T> = Vec<u32>;\n",
                "type Al<#[cfg(test)] T> = Vec<u64>;\n",
            ),
            (
                "const generic param tail cfg(test): array length edit",
                "pub struct CS<#[cfg(test)] const N: usize> { pub x: [u8; N] }\n",
                "pub struct CS<#[cfg(test)] const N: usize> { pub x: [u8; N + 1] }\n",
            ),
            (
                "prior bound `Into<Vec<u8>>` + tail cfg(test) param: body edit",
                "fn g<A: Into<Vec<u8>>, #[cfg(test)] T = Vec<u8>>(a: A) -> A { a }\n",
                "fn g<A: Into<Vec<u8>>, #[cfg(test)] T = Vec<u8>>(a: A) -> A { let _ = a; a }\n",
            ),
            (
                "impl block method tail cfg(test) generic param: body edit",
                "impl Foo { fn f<#[cfg(test)] T>(&self) -> u32 { 1 } }\n",
                "impl Foo { fn f<#[cfg(test)] T>(&self) -> u32 { 2 } }\n",
            ),
            (
                "lifetime generic param tail cfg(test): field type edit",
                "pub struct L<#[cfg(test)] 'a> { pub x: &'a u32 }\n",
                "pub struct L<#[cfg(test)] 'a> { pub x: &'a u64 }\n",
            ),
        ];
        for (name, a, b) in rotate_cases {
            let na = normalize_rust_tokens(a);
            let nb = normalize_rust_tokens(b);
            assert!(
                !na.starts_with("RAW\0"),
                "{name}: valid generic-param #[cfg(test)] must not trigger whole-file RAW fallback"
            );
            assert_ne!(
                na, nb,
                "{name}: production code after generic-param #[cfg(test)] must rotate the hash"
            );
        }

        // 음성: 테스트 전용 제네릭 매개변수의 이름·경계·기본값 변경은 정규화 출력을 바꾸지 않는다.
        // 일반 `#[cfg(test)]` 필드·아이템·매개변수 제거도 그대로 보존된다.
        let invariant_cases: [(&str, &str, &str); 7] = [
            (
                "test-only generic param name edit",
                "pub struct S<A, #[cfg(test)] T> { pub x: A }\n",
                "pub struct S<A, #[cfg(test)] U> { pub x: A }\n",
            ),
            (
                "test-only generic param bound edit",
                "pub struct S<#[cfg(test)] T: Clone> { pub x: u32 }\n",
                "pub struct S<#[cfg(test)] T: Copy + Send> { pub x: u32 }\n",
            ),
            (
                "test-only generic param default type edit (nested `>>`)",
                "fn g<A: Into<Vec<u8>>, #[cfg(test)] T = Vec<u8>>(a: A) -> A { a }\n",
                "fn g<A: Into<Vec<u8>>, #[cfg(test)] T = Vec<u64>>(a: A) -> A { a }\n",
            ),
            (
                "test-only const generic param name/default edit",
                "pub struct CS<#[cfg(test)] const N: usize> { pub x: [u8; N] }\n",
                "pub struct CS<#[cfg(test)] const M: usize = 4> { pub x: [u8; N] }\n",
            ),
            (
                "regular #[cfg(test)] struct field type edit",
                "pub struct S { pub a: u32, #[cfg(test)] pub hook: u32 }\n",
                "pub struct S { pub a: u32, #[cfg(test)] pub hook: Vec<u8> }\n",
            ),
            (
                "regular #[cfg(test)] item body edit",
                "#[cfg(test)]\nfn helper() -> u32 { 1 }\npub fn live() -> u32 { 2 }\n",
                "#[cfg(test)]\nfn helper() -> u32 { 99 }\npub fn live() -> u32 { 2 }\n",
            ),
            (
                "regular #[cfg(test)] fn parameter edit",
                "pub fn run(x: u32, #[cfg(test)] _probe: u32) -> u32 { x + 1 }\n",
                "pub fn run(x: u32, #[cfg(test)] _probe: &str) -> u32 { x + 1 }\n",
            ),
        ];
        for (name, a, b) in invariant_cases {
            assert_eq!(
                normalize_rust_tokens(a),
                normalize_rust_tokens(b),
                "{name}: test-only edit must stay invariant"
            );
        }

        // 일반 `#[cfg(test)]` 필드·아이템은 실제로 제거되어 프로덕션 토큰만 남아야 한다.
        let with_test_items = "pub struct S { pub a: u32, #[cfg(test)] pub hook: u32 }\n#[cfg(test)]\nfn helper() -> u32 { 1 }\npub fn live() -> u32 { 2 }\n";
        let without_test_items = "pub struct S { pub a: u32, }\npub fn live() -> u32 { 2 }\n";
        let norm_with = normalize_rust_tokens(with_test_items);
        assert_eq!(norm_with, normalize_rust_tokens(without_test_items));
        assert!(
            !norm_with.contains("hook"),
            "#[cfg(test)] field must be stripped: {norm_with}"
        );
        assert!(
            !norm_with.contains("helper"),
            "#[cfg(test)] item must be stripped: {norm_with}"
        );
        assert_ne!(
            norm_with,
            normalize_rust_tokens(
                &with_test_items
                    .replace("pub fn live() -> u32 { 2 }", "pub fn live() -> u32 { 3 }")
            ),
            "production edit after removed #[cfg(test)] items must still rotate"
        );
    }

    #[test]
    fn inv10_run_all_subpass_cache_cold_warm_partial_and_corrupt_zero_diff() {
        let _inproc = INPROC_COUNTER_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        use std::sync::atomic::Ordering;
        let root = std::env::temp_dir().join(format!(
            "klaw_tables_e2e_cache_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        let xml_path = root.join("labor.xml");
        std::fs::write(
            &xml_path,
            r#"<?xml version="1.0" encoding="UTF-8"?><법령><기본정보><법령ID>001001</법령ID><법령명_한글>시험근로법</법령명_한글></기본정보><조문/><부칙><부칙단위><부칙공포일>20200101</부칙공포일><부칙내용>제1조의 개정규정은 2025년 12월 31일까지 효력을 가진다.</부칙내용></부칙단위></부칙></법령>"#,
        )
        .unwrap();
        let files = vec![xml_path.to_string_lossy().into_owned()];

        let laws_jsonl = root.join("laws.jsonl");
        let law1 = serde_json::json!({
            "id": "001001",
            "file": xml_path.to_string_lossy(),
            "sha256": "aaaa",
            "name": "시험근로법",
            "kind": "법률",
            "effective": "20260101",
            "context": false,
            "amendment": "",
            "annexes": [],
            "articles": [
                {
                    "code": 1000,
                    "title": "근로시간",
                    "text": "제1조(근로시간) 1주간의 근로시간은 휴게시간을 제외하고 40시간을 초과할 수 없다.",
                    "deleted": false,
                    "paras": [
                        {
                            "no": 1,
                            "text": "① 위원회의 회의는 재적위원 과반수의 출석으로 개의하고, 출석위원 과반수의 찬성으로 의결한다.",
                            "deleted": false,
                            "items": []
                        }
                    ]
                }
            ]
        });
        let law2 = serde_json::json!({
            "id": "001002",
            "file": "tax.xml",
            "sha256": "bbbb",
            "name": "조세특례제한법",
            "kind": "법률",
            "effective": "20260101",
            "context": false,
            "amendment": "제10조제1항 중 \"100분의 10\"을 \"100분의 20\"으로 한다.",
            "annexes": [],
            "articles": [
                {
                    "code": 10000,
                    "title": "세액공제",
                    "text": "제10조(세액공제) 필요한 사항은 대통령령으로 정한다.",
                    "deleted": false,
                    "paras": []
                }
            ]
        });
        std::fs::write(&laws_jsonl, format!("{}\n{}\n", law1, law2)).unwrap();
        let laws_str = laws_jsonl.to_string_lossy().into_owned();

        let out_uncached = root.join("out_uncached");
        let out_cached = root.join("out_cached");
        let cache_dir = root.join("cache");
        let base_hashes = SubHashes::compiled();

        // 1) 비캐시 기준 실행 (cold reference)
        let (sum_ref, st_ref) = run_all_with_hashes(
            &laws_str,
            &out_uncached,
            "20260101",
            "20260101",
            &files,
            false,
            None,
            base_hashes,
        );
        assert!(st_ref.is_none());
        let ref_tree = subpass_cache::harvest_stage_files(&out_uncached).unwrap();
        assert!(!ref_tree.is_empty());

        // 2) 콜드 캐시 실행: 10개 미스 + 비캐시 대비 전 출력 파일·요약 JSON 바이트 0-Diff
        let (sum_cold, st_cold) = run_all_with_hashes(
            &laws_str,
            &out_cached,
            "20260101",
            "20260101",
            &files,
            false,
            Some(&cache_dir),
            base_hashes,
        );
        assert_eq!(
            st_cold,
            Some(subpass_cache::SubpassStats {
                hits: 0,
                misses: 10
            })
        );
        assert_eq!(sum_cold.dumps(), sum_ref.dumps());
        assert_eq!(
            subpass_cache::harvest_stage_files(&out_cached).unwrap(),
            ref_tree
        );

        // 3) 무변경 웜 실행 (INV-10 음성 대조): 10/10 히트 + laws.jsonl 파싱 0줄 + 바이트 0-Diff
        let out_warm = root.join("out_warm");
        LAWS_PARSED_LINES.store(0, Ordering::Relaxed);
        let (sum_warm, st_warm) = run_all_with_hashes(
            &laws_str,
            &out_warm,
            "20260101",
            "20260101",
            &files,
            false,
            Some(&cache_dir),
            base_hashes,
        );
        assert_eq!(
            st_warm,
            Some(subpass_cache::SubpassStats {
                hits: 10,
                misses: 0
            })
        );
        assert_eq!(
            LAWS_PARSED_LINES.load(Ordering::Relaxed),
            0,
            "10/10 full cache hit must skip parsing laws.jsonl completely"
        );
        assert_eq!(sum_warm.dumps(), sum_ref.dumps());
        assert_eq!(
            subpass_cache::harvest_stage_files(&out_warm).unwrap(),
            ref_tree
        );

        // 4) kquorum 단독 서브해시 변경 (INV-10 양성 대조): 9 히트 1 미스 + 바이트 0-Diff
        let mut h_quorum_v2 = base_hashes;
        h_quorum_v2.kquorum = "KLW_TBL_KQUORUM_mutated_v2";
        let out_partial = root.join("out_partial");
        let (sum_part, st_part) = run_all_with_hashes(
            &laws_str,
            &out_partial,
            "20260101",
            "20260101",
            &files,
            false,
            Some(&cache_dir),
            h_quorum_v2,
        );
        assert_eq!(
            st_part,
            Some(subpass_cache::SubpassStats { hits: 9, misses: 1 })
        );
        assert_eq!(sum_part.dumps(), sum_ref.dumps());
        assert_eq!(
            subpass_cache::harvest_stage_files(&out_partial).unwrap(),
            ref_tree
        );

        // 5) ktax 서브해시 변경 시 ktax -> {kequiv, kmirror, ksurch, kamend} 5개 전이 의존 연쇄 무효화 (5 히트 5 미스, #51 B1)
        let mut h_tax_v2 = h_quorum_v2;
        h_tax_v2.ktax = "KLW_TBL_KTAX_mutated_v2";
        let (sum_tax, st_tax) = run_all_with_hashes(
            &laws_str,
            &out_partial,
            "20260101",
            "20260101",
            &files,
            false,
            Some(&cache_dir),
            h_tax_v2,
        );
        assert_eq!(
            st_tax,
            Some(subpass_cache::SubpassStats { hits: 5, misses: 5 }),
            "ktax change must invalidate ktax, kequiv, kmirror, ksurch, and kamend"
        );
        assert_eq!(sum_tax.dumps(), sum_ref.dumps());

        // 5b) kmirror 서브해시 변경 시 kmirror -> kamend 의존 연쇄 + ktax 패 키(kmirror 해시 포함,
        //     #105 validNB-1: ktax 패의 tax.bad_numbers 는 kmirror 스캔이 센 값)까지 7 히트 3 미스
        let mut h_tax_v2 = h_tax_v2;
        h_tax_v2.kmirror = "KLW_TBL_KMIRROR_mutated_v2";
        let (sum_mir, st_mir) = run_all_with_hashes(
            &laws_str,
            &out_partial,
            "20260101",
            "20260101",
            &files,
            false,
            Some(&cache_dir),
            h_tax_v2,
        );
        assert_eq!(
            st_mir,
            Some(subpass_cache::SubpassStats { hits: 7, misses: 3 }),
            "kmirror change must invalidate ktax (bad_numbers key), kmirror, and dependent kamend"
        );
        assert_eq!(sum_mir.dumps(), sum_ref.dumps());

        // 6) khours 부칙 XML 원문만 디스크에서 수정 시 khours 단독 무효화 (9 히트 1 미스) 및 새 콜드와 0-Diff
        std::fs::write(
            &xml_path,
            r#"<?xml version="1.0" encoding="UTF-8"?><법령><기본정보><법령ID>001001</법령ID><법령명_한글>시험근로법</법령명_한글></기본정보><조문/><부칙><부칙단위><부칙공포일>20200101</부칙공포일><부칙내용>제1조의 개정규정은 2029년 12월 31일까지 효력을 가진다.</부칙내용></부칙단위></부칙></법령>"#,
        )
        .unwrap();
        let out_xml_cold = root.join("out_xml_cold");
        let (sum_xml_cold, _) = run_all_with_hashes(
            &laws_str,
            &out_xml_cold,
            "20260101",
            "20260101",
            &files,
            false,
            None,
            h_tax_v2,
        );
        let (sum_xml_inc, st_xml_inc) = run_all_with_hashes(
            &laws_str,
            &out_partial,
            "20260101",
            "20260101",
            &files,
            false,
            Some(&cache_dir),
            h_tax_v2,
        );
        assert_eq!(
            st_xml_inc,
            Some(subpass_cache::SubpassStats { hits: 9, misses: 1 }),
            "khours XML modification must invalidate khours cache entry"
        );
        assert_eq!(sum_xml_inc.dumps(), sum_xml_cold.dumps());
        assert_eq!(
            subpass_cache::harvest_stage_files(&out_partial).unwrap(),
            subpass_cache::harvest_stage_files(&out_xml_cold).unwrap()
        );

        // 7) E2E 손상 팩 복구 및 비캐시 폴백 바이트 0-Diff (#51 Review B NB3)
        let tdir = cache_dir.join("tables_v1");
        let mut corrupted_any = false;
        for ent in std::fs::read_dir(&tdir).unwrap().flatten() {
            let nm = ent.file_name().to_string_lossy().into_owned();
            if nm.starts_with("kdeleg_") && nm.ends_with(".pack") {
                // 봉투는 유효하나 내부 SubpassPack 페이로드가 깨진 경우 -> decode 실패 후 비캐시 폴백 0-Diff 검증
                let sig = nm
                    .strip_prefix("kdeleg_")
                    .unwrap()
                    .strip_suffix(".pack")
                    .unwrap();
                subpass_cache::store_subpass(&tdir, "kdeleg", sig, b"KLWTPK1\0corrupt_inner")
                    .unwrap();
                corrupted_any = true;
                break;
            }
        }
        assert!(corrupted_any);
        let out_corrupt_recover = root.join("out_corrupt_recover");
        let (sum_corrupt, _st_corrupt) = run_all_with_hashes(
            &laws_str,
            &out_corrupt_recover,
            "20260101",
            "20260101",
            &files,
            false,
            Some(&cache_dir),
            h_tax_v2,
        );
        assert_eq!(sum_corrupt.dumps(), sum_xml_cold.dumps());
        assert_eq!(
            subpass_cache::harvest_stage_files(&out_corrupt_recover).unwrap(),
            subpass_cache::harvest_stage_files(&out_xml_cold).unwrap()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_issue51_cross_subpass_deps_gt4mib_gt512_files_and_probe_race() {
        let _inproc = INPROC_COUNTER_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!(
            "klaw_tables_51_guards_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        // A. B1 검증: build.rs 와 동일한 공백 분리 토큰 시퀀스 파서로 실제 10개 서브패스 소스의
        //    직접 교차 의존 간선을 추출해 양성(실제 간선 정확히 발견) + 음성(가짜 간선·그룹 임포트 감지)을 모두 단언!
        let sub_sources: [(&str, &str); 10] = [
            ("ktax", include_str!("ktax.rs")),
            ("kequiv", include_str!("kequiv.rs")),
            ("ktrty", include_str!("ktrty.rs")),
            ("kdeleg", include_str!("kdeleg.rs")),
            ("ksurch", include_str!("ksurch.rs")),
            ("klimit", include_str!("klimit.rs")),
            ("kmirror", include_str!("kmirror.rs")),
            ("kamend", include_str!("kamend.rs")),
            ("kquorum", include_str!("kquorum.rs")),
            ("khours", include_str!("khours.rs")),
        ];
        let known: Vec<&str> = sub_sources.iter().map(|(m, _)| *m).collect();
        let detect_deps = |norm_tokens: &str, self_mod: &str| {
            super::subpass_deps::detect_direct_subpass_deps(norm_tokens, self_mod, &known)
        };

        for (self_mod, src) in sub_sources {
            let norm = super::buildsig_for_test::normalize_rust_tokens(src);
            let found = detect_deps(&norm, self_mod);
            let expected: std::collections::BTreeSet<String> = match self_mod {
                "kequiv" | "ksurch" | "kmirror" => ["ktax"].into_iter().map(String::from).collect(),
                "kamend" => ["kmirror", "ktax"].into_iter().map(String::from).collect(),
                _ => std::collections::BTreeSet::new(),
            };
            assert_eq!(
                found, expected,
                "subpass {self_mod} direct cross-subpass dependency set mismatch (non-vacuous positive+negative guard)"
            );
        }
        // 그룹 임포트 및 super:: 경로 양성/음성 대조 검증
        let synth_src = r#"
            use crate::{ktax::{krw, NUMK}, kdeleg as d, law::Law};
            fn call_it() { let _ = super::khours::run; let s = "crate::kquorum::fake"; let _ = s; }
            #[cfg(test)]
            mod tests { use crate::ktrty; }
        "#;
        let synth_norm = super::buildsig_for_test::normalize_rust_tokens(synth_src);
        let synth_found = detect_deps(&synth_norm, "ksurch");
        assert_eq!(
            synth_found,
            ["kdeleg", "khours", "ktax"]
                .into_iter()
                .map(String::from)
                .collect::<std::collections::BTreeSet<_>>(),
            "grouped crate::{{...}}, super::, string-literal exclusion, and #[cfg(test)] exclusion must all work"
        );
        // 속성(`#[cfg(any(unix, windows))]`)이 붙은 그룹 항목, self 중첩 그룹, super::super::, 글로브(`use crate::*;`) 양성 대조 검증
        let attr_group_src = r#"
            use crate::{
                #[cfg(any(unix, windows))]
                ktax::{krw, NUMK},
                #[allow(unused_imports)]
                self::{kmirror, #[cfg(unix)] kquorum as q},
                law::Law,
            };
            use super::super::khours::run;
        "#;
        let attr_norm = super::buildsig_for_test::normalize_rust_tokens(attr_group_src);
        let attr_found = detect_deps(&attr_norm, "ksurch");
        assert_eq!(
            attr_found,
            ["khours", "kmirror", "kquorum", "ktax"]
                .into_iter()
                .map(String::from)
                .collect::<std::collections::BTreeSet<_>>(),
            "attributes with commas inside grouped imports and nested self::{{...}} groups must preserve item-head discovery"
        );
        let glob_norm = super::buildsig_for_test::normalize_rust_tokens("use crate::*;");
        let glob_found = detect_deps(&glob_norm, "ksurch");
        assert_eq!(
            glob_found.len(),
            9,
            "glob import `use crate::*;` must conservatively depend on all 9 sibling subpasses"
        );
        assert!(!glob_found.contains("ksurch"));
        // 공백·대괄호·중괄호·가짜 경로가 포함된 문자열/원시 문자열/문자 리터럴 속성 대조 검증 (#51 N3)
        let lit_attr_src = r##"
            use crate::{
                #[cfg(feature = "a ] b")]
                ktax,
                #[doc = r#" ] } , crate::ktrty "#]
                self::{#[cfg(feature = "x \" ] y")] kmirror, kquorum},
            };
            const SEP: char = ' ';
        "##;
        let lit_attr_norm = super::buildsig_for_test::normalize_rust_tokens(lit_attr_src);
        let lit_attr_found = detect_deps(&lit_attr_norm, "ksurch");
        assert_eq!(
            lit_attr_found,
            ["kmirror", "kquorum", "ktax"]
                .into_iter()
                .map(String::from)
                .collect::<std::collections::BTreeSet<_>>(),
            "whitespace/brackets inside string or raw-string attribute literals must not split tokens or hide ktax"
        );

        // B. B2 검증 1: >4 MiB laws.jsonl + 빈 --files-list 에서도 부칙 XML 변경 시 khours 무효화 필수
        let xml_big = root.join("labor_big.xml");
        let xml_v1 = r#"<?xml version="1.0" encoding="UTF-8"?><법령><기본정보><법령ID>002001</법령ID><법령명_한글>대형근로법</법령명_한글></기본정보><조문/><부칙><부칙단위><부칙공포일>20200101</부칙공포일><부칙내용>제1조의 개정규정은 2025년 12월 31일까지 효력을 가진다.</부칙내용></부칙단위></부칙></법령>"#;
        let xml_v2 = r#"<?xml version="1.0" encoding="UTF-8"?><법령><기본정보><법령ID>002001</법령ID><법령명_한글>대형근로법</법령명_한글></기본정보><조문/><부칙><부칙단위><부칙공포일>20200101</부칙공포일><부칙내용>제1조의 개정규정은 2029년 12월 31일까지 효력을 가진다.</부칙내용></부칙단위></부칙></법령>"#;
        assert_eq!(
            xml_v1.len(),
            xml_v2.len(),
            "동일 바이트 길이 교체 대조 보장"
        );
        std::fs::write(&xml_big, xml_v1).unwrap();

        let big_laws_path = root.join("big_laws.jsonl");
        let pad_note = "가".repeat(1_500_000); // > 4.5 MiB UTF-8
        let big_law = serde_json::json!({
            "id": "002001",
            "file": xml_big.to_string_lossy(),
            "sha256": "cccc",
            "name": "대형근로법",
            "kind": "법률",
            "effective": "20260101",
            "context": false,
            "amendment": "",
            "annexes": [],
            "articles": [
                {
                    "code": 1000,
                    "title": "근로시간",
                    "text": "제1조(근로시간) 1주간의 근로시간은 휴게시간을 제외하고 40시간을 초과할 수 없다.",
                    "deleted": false,
                    "paras": [
                        {
                            "no": 1,
                            "text": format!("① 100만원 이하의 과태료를 부과한다. 비고: {pad_note}"),
                            "deleted": false,
                            "items": [
                                {"no": 1, "text": "1. 과세표준이 1,000만원 이하인 경우: 과세표준의 100분의 10", "deleted": false, "subs": []},
                                {"no": 2, "text": "2. 과세표준이 1,000만원 초과인 경우: 100만원+1,000만원을 초과하는 금액의 100분의 20", "deleted": false, "subs": []}
                            ]
                        }
                    ]
                }
            ]
        });
        std::fs::write(&big_laws_path, format!("{big_law}\n")).unwrap();
        assert!(
            std::fs::metadata(&big_laws_path).unwrap().len() > 4 * 1024 * 1024,
            "laws.jsonl must exceed 4 MiB"
        );
        let big_laws_str = big_laws_path.to_string_lossy().into_owned();
        let empty_files: Vec<String> = Vec::new();
        let cache_big = root.join("cache_big");
        let out_big = root.join("out_big");
        let base_h = SubHashes::compiled();

        let (_, st_b0) = run_all_with_hashes(
            &big_laws_str,
            &out_big,
            "20260101",
            "20260101",
            &empty_files,
            false,
            Some(&cache_big),
            base_h,
        );
        assert_eq!(
            st_b0,
            Some(subpass_cache::SubpassStats {
                hits: 0,
                misses: 10
            })
        );
        let (_, st_b1) = run_all_with_hashes(
            &big_laws_str,
            &out_big,
            "20260101",
            "20260101",
            &empty_files,
            false,
            Some(&cache_big),
            base_h,
        );
        assert_eq!(
            st_b1,
            Some(subpass_cache::SubpassStats {
                hits: 10,
                misses: 0
            })
        );

        // >4 MiB laws.jsonl 상태에서 부칙 XML 만 수정 -> khours 반드시 미스 (9 히트 1 미스) 및 비캐시 0-Diff
        std::fs::write(&xml_big, xml_v2).unwrap();
        let out_big_ref = root.join("out_big_ref");
        let (sum_big_ref, _) = run_all_with_hashes(
            &big_laws_str,
            &out_big_ref,
            "20260101",
            "20260101",
            &empty_files,
            false,
            None,
            base_h,
        );
        let (sum_big_inc, st_b2) = run_all_with_hashes(
            &big_laws_str,
            &out_big,
            "20260101",
            "20260101",
            &empty_files,
            false,
            Some(&cache_big),
            base_h,
        );
        assert_eq!(
            st_b2,
            Some(subpass_cache::SubpassStats { hits: 9, misses: 1 }),
            ">4 MiB laws.jsonl with empty --files-list must still invalidate khours on XML change"
        );
        assert_eq!(sum_big_inc.dumps(), sum_big_ref.dumps());
        assert_eq!(
            subpass_cache::harvest_stage_files(&out_big).unwrap(),
            subpass_cache::harvest_stage_files(&out_big_ref).unwrap()
        );

        // C. B2 검증 2: >512 개 --files-list + 동일 파일 크기 + 동일 mtime 복원 시에도 바이트 내용 해시로 무효화 필수
        let many_dir = root.join("many_xmls");
        std::fs::create_dir_all(&many_dir).unwrap();
        let mut many_files = Vec::with_capacity(520);
        let active_xml = many_dir.join("labor_big.xml");
        let fixed_mt =
            std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_123_456);
        std::fs::write(&active_xml, xml_v1).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&active_xml)
            .unwrap()
            .set_modified(fixed_mt)
            .unwrap();
        many_files.push(active_xml.to_string_lossy().into_owned());
        for idx in 1..520 {
            let p = many_dir.join(format!("dummy_{idx:04}.xml"));
            std::fs::write(&p, b"<dummy/>").unwrap();
            many_files.push(p.to_string_lossy().into_owned());
        }
        assert!(many_files.len() > 512);

        let many_laws_path = root.join("many_laws.jsonl");
        let mut basename_law = big_law.clone();
        basename_law["file"] = serde_json::Value::String("labor_big.xml".into());
        basename_law["articles"][0]["paras"][0]["text"] =
            serde_json::Value::String("① 100만원 이하의 과태료를 부과한다.".into());
        std::fs::write(&many_laws_path, format!("{basename_law}\n")).unwrap();
        let many_laws_str = many_laws_path.to_string_lossy().into_owned();
        let cache_many = root.join("cache_many");
        let out_many = root.join("out_many");

        let (_, st_m0) = run_all_with_hashes(
            &many_laws_str,
            &out_many,
            "20260101",
            "20260101",
            &many_files,
            false,
            Some(&cache_many),
            base_h,
        );
        assert_eq!(
            st_m0,
            Some(subpass_cache::SubpassStats {
                hits: 0,
                misses: 10
            })
        );

        // 동일 길이 xml_v2 로 덮어쓰고 mtime 까지 이전 시각으로 완전히 되돌림 (rsync -t / 스냅샷 복원 시뮬레이션)
        std::fs::write(&active_xml, xml_v2).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&active_xml)
            .unwrap()
            .set_modified(fixed_mt)
            .unwrap();
        let (_, st_m1) = run_all_with_hashes(
            &many_laws_str,
            &out_many,
            "20260101",
            "20260101",
            &many_files,
            false,
            Some(&cache_many),
            base_h,
        );
        assert_eq!(
            st_m1,
            Some(subpass_cache::SubpassStats { hits: 9, misses: 1 }),
            ">512 files with identical len and mtime must still invalidate khours via content hash"
        );

        // D. B3 검증: 사전 프로브(10/10 히트 -> hint_ktax=false, hint_kmirror=false) 직후 동시 프로세스가
        //    ktax 및 kmirror 팩을 삭제하더라도 코퍼스를 ktax+kmirror 스캔 모드로 승격 재적재해
        //    비어 있지 않은 정상 산출물(brackets.jsonl, number_roles.jsonl)을 복원·재저장해야 함!
        let out_race_ref = root.join("out_race_ref");
        let (sum_race_ref, _) = run_all_with_hashes(
            &many_laws_str,
            &out_race_ref,
            "20260101",
            "20260101",
            &many_files,
            false,
            None,
            base_h,
        );
        let ref_race_tree = subpass_cache::harvest_stage_files(&out_race_ref).unwrap();
        let ref_brackets = std::fs::read(out_race_ref.join("brackets.jsonl")).unwrap();
        let ref_roles = std::fs::read(out_race_ref.join("number_roles.jsonl")).unwrap();
        assert!(
            !ref_brackets.is_empty() && !ref_roles.is_empty(),
            "테스트 픽스처의 brackets.jsonl 및 number_roles.jsonl 은 반드시 비어 있지 않아야 빈 팩 독성 회귀를 증명할 수 있음"
        );

        // N1 추가 대조: 래퍼 형태 {"file": "dummy_0001.xml", "law": {"file": "<real_inner_path>", ...}} 에서
        // 바깥 file 이 --files-list 베이스네임 후보에 있더라도 inner law.file 바이트 변경 시 시그니처가 반드시 달라져야 함!
        let inner_only_xml = root.join("wrapper_inner_only.xml");
        std::fs::write(&inner_only_xml, xml_v1).unwrap();
        let wrapper_laws_path = root.join("wrapper_laws.jsonl");
        let wrapper_row = serde_json::json!({
            "file": "dummy_0001.xml",
            "law": {
                "id": "002999",
                "file": inner_only_xml.to_string_lossy(),
                "name": "래퍼내부파일법",
                "kind": "법률",
                "articles": []
            }
        });
        std::fs::write(&wrapper_laws_path, format!("{wrapper_row}\n")).unwrap();
        let sig_wrap_1 =
            super::khours_files_sig(wrapper_laws_path.to_str().unwrap(), &many_files).unwrap();
        std::fs::write(&inner_only_xml, xml_v2).unwrap();
        let sig_wrap_2 =
            super::khours_files_sig(wrapper_laws_path.to_str().unwrap(), &many_files).unwrap();
        assert_ne!(
            sig_wrap_1, sig_wrap_2,
            "wrapper inner law.file XML edit must change khours_files_sig even when outer file matches --files-list"
        );

        super::POST_PROBE_RACE_HOOK.lock().unwrap().push((
            cache_many.join("tables_v1"),
            Box::new(|cdir, keys| {
                for (name, sig) in keys {
                    if *name == "ktax" || *name == "kmirror" {
                        std::fs::remove_file(subpass_cache::subpass_path(cdir, name, sig)).unwrap();
                    }
                }
            }),
        ));
        let out_race_inc = root.join("out_race_inc");
        let (sum_race_inc, st_race) = run_all_with_hashes(
            &many_laws_str,
            &out_race_inc,
            "20260101",
            "20260101",
            &many_files,
            false,
            Some(&cache_many),
            base_h,
        );
        assert_eq!(
            st_race,
            Some(subpass_cache::SubpassStats { hits: 8, misses: 2 })
        );
        assert_eq!(sum_race_inc.dumps(), sum_race_ref.dumps());
        assert_eq!(
            subpass_cache::harvest_stage_files(&out_race_inc).unwrap(),
            ref_race_tree
        );

        // 재저장된 ktax/kmirror 팩이 독성 빈 팩이 아닌 정상 팩인지 후속 10/10 웜 히트로 교차 검증
        let out_race_warm = root.join("out_race_warm");
        let (sum_race_warm, st_race_warm) = run_all_with_hashes(
            &many_laws_str,
            &out_race_warm,
            "20260101",
            "20260101",
            &many_files,
            false,
            Some(&cache_many),
            base_h,
        );
        assert_eq!(
            st_race_warm,
            Some(subpass_cache::SubpassStats {
                hits: 10,
                misses: 0
            })
        );
        assert_eq!(sum_race_warm.dumps(), sum_race_ref.dumps());
        assert_eq!(
            subpass_cache::harvest_stage_files(&out_race_warm).unwrap(),
            ref_race_tree
        );

        // E. INV-10 자가 치유 대조:
        //    (E-1) 외측 KLWTS01 SHA-256 과 내측 KLWTPK1 문법은 유효하지만 ktax 필수 extra_jsons(2개)가
        //          누락된 스키마 손상 팩이 주입된 경우, 영구 폴백 루프에 빠지지 않고 신원 대조 퇴거 +
        //          임시 stage_dir 무잔재 정리 + 비캐시 폴백 0-Diff 를 달성하고 다음 실행에서 정상 재시드되어야 함.
        //    (E-2) 중간 서브패스(kamend)의 내측 KLWTPK1 패킷이 손상되어 ktax 등의 stage 파일이 일부만
        //          복원된 뒤 중단되더라도, 해당 kamend 팩만 퇴거되고 부분 stage_dir 이 완전히 정리된 채
        //          비캐시 폴백이 콜드 기준과 바이트 0-Diff 산출물을 내고 다음 실행에서 9 hit / 1 miss 로 복구되어야 함.
        {
            let cdir_many = cache_many.join("tables_v1");
            let find_sig = |target: &str| -> String {
                let laws_sha = super::sha256_file_streaming(&many_laws_path).unwrap();
                let base_in = format!("{laws_sha}|no_lean=0");
                match target {
                    // ktax 패 키에는 kmirror 해시가 함께 들어간다 (#105 validNB-1).
                    "ktax" => {
                        let ktax_code = format!("{}|{}", base_h.ktax, base_h.kmirror);
                        subpass_cache::subpass_key("ktax", &ktax_code, &base_in)
                    }
                    "kamend" => {
                        let kamend_code =
                            format!("{}|{}|{}", base_h.ktax, base_h.kmirror, base_h.kamend);
                        subpass_cache::subpass_key("kamend", &kamend_code, &base_in)
                    }
                    "klimit" => subpass_cache::subpass_key("klimit", base_h.klimit, &base_in),
                    _ => unreachable!(),
                }
            };

            let ktax_sig = find_sig("ktax");
            let bad_ktax_pack = subpass_cache::SubpassPack {
                summary_json: "{\"tables\":0}".into(),
                extra_jsons: vec!["[]".into()], // expected 2 (tax_grades, input), got 1
                mods: Vec::new(),
                warnings: Vec::new(),
                files: vec![("brackets.jsonl".into(), b"{\"stale\":true}\n".to_vec())],
            };
            subpass_cache::store_subpass(
                &cdir_many,
                "ktax",
                &ktax_sig,
                &bad_ktax_pack.encode().unwrap(),
            )
            .unwrap();

            let out_bad_ktax = root.join("out_bad_ktax");
            let (sum_bad_ktax, st_bad_ktax) = run_all_with_hashes(
                &many_laws_str,
                &out_bad_ktax,
                "20260101",
                "20260101",
                &many_files,
                false,
                Some(&cache_many),
                base_h,
            );
            assert_eq!(
                st_bad_ktax, None,
                "malformed ktax extra_jsons pack must fall back cleanly to non-cache path"
            );
            assert!(
                !subpass_cache::subpass_path(&cdir_many, "ktax", &ktax_sig).exists(),
                "malformed ktax extra_jsons pack must be evicted so subsequent runs self-heal"
            );
            assert_eq!(sum_bad_ktax.dumps(), sum_race_ref.dumps());
            assert_eq!(
                subpass_cache::harvest_stage_files(&out_bad_ktax).unwrap(),
                ref_race_tree
            );

            // 퇴거 직후 재실행 시 ktax 만 재계산(9 hit / 1 miss)되어 영구 폴백이 해소됨을 검증
            let out_reseed_ktax = root.join("out_reseed_ktax");
            let (sum_reseed_ktax, st_reseed_ktax) = run_all_with_hashes(
                &many_laws_str,
                &out_reseed_ktax,
                "20260101",
                "20260101",
                &many_files,
                false,
                Some(&cache_many),
                base_h,
            );
            assert_eq!(
                st_reseed_ktax,
                Some(subpass_cache::SubpassStats { hits: 9, misses: 1 })
            );
            assert_eq!(sum_reseed_ktax.dumps(), sum_race_ref.dumps());

            // (E-2) 사전 프로브(10/10 히트) 직후 중간 서브패스(kamend)에 외측 봉투만 유효하고 내측 KLWTPK1 이
            //       깨진 패킷이 들어온 경우: 선행 서브패스(ktax 등)가 stage.dir 에 파일을 먼저 썼더라도
            //       폴백 시 오염 없이 제거되고 kamend 가 퇴거되어 다음 실행에서 9 hit / 1 miss 로 복구됨
            let kamend_sig = find_sig("kamend");
            let kamend_sig_clone = kamend_sig.clone();
            super::POST_PROBE_RACE_HOOK.lock().unwrap().push((
                cdir_many.clone(),
                Box::new(move |cdir, _| {
                    subpass_cache::store_subpass(
                        cdir,
                        "kamend",
                        &kamend_sig_clone,
                        b"BAD_INNER_KLWTPK1_PAYLOAD",
                    )
                    .unwrap();
                }),
            ));
            let out_mid_corrupt = root.join("out_mid_corrupt");
            let (sum_mid_corrupt, st_mid_corrupt) = run_all_with_hashes(
                &many_laws_str,
                &out_mid_corrupt,
                "20260101",
                "20260101",
                &many_files,
                false,
                Some(&cache_many),
                base_h,
            );
            assert_eq!(st_mid_corrupt, None);
            assert!(
                !subpass_cache::subpass_path(&cdir_many, "kamend", &kamend_sig).exists(),
                "mid-loop corrupt inner SubpassPack must be evicted"
            );
            assert_eq!(sum_mid_corrupt.dumps(), sum_race_ref.dumps());
            assert_eq!(
                subpass_cache::harvest_stage_files(&out_mid_corrupt).unwrap(),
                ref_race_tree
            );
            let stage_leftovers: Vec<_> = std::fs::read_dir(&root)
                .unwrap()
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .contains(".klaw_tables_stage")
                })
                .collect();
            assert!(
                stage_leftovers.is_empty(),
                "aborted cached stage.dir must leave zero leftover stage dirs"
            );

            let out_mid_recover = root.join("out_mid_recover");
            let (sum_mid_recover, st_mid_recover) = run_all_with_hashes(
                &many_laws_str,
                &out_mid_recover,
                "20260101",
                "20260101",
                &many_files,
                false,
                Some(&cache_many),
                base_h,
            );
            assert_eq!(
                st_mid_recover,
                Some(subpass_cache::SubpassStats { hits: 9, misses: 1 })
            );
            assert_eq!(sum_mid_recover.dumps(), sum_race_ref.dumps());

            // (E-3) 외측 봉투(KLWTS01)와 내측 SubpassPack::decode(KLWTPK1)를 모두 통과하지만
            //       materialize_stage_files 에서 결정적으로 실패하는 패킷(동일 경로의 파일/디렉터리 충돌):
            //       폴백으로 출력 무결성을 지키는 동시에 해당 패킷을 신원 대조 퇴거해 영구 폴백을 방지하고,
            //       다음 실행에서 9 hit / 1 miss 로 자기치유되어야 한다 (#67 validNB-1, INV-03/INV-10).
            let klimit_sig = find_sig("klimit");
            let valid_klimit_raw =
                subpass_cache::load_subpass(&cdir_many, "klimit", &klimit_sig).unwrap();
            let unmaterializable_pack = subpass_cache::SubpassPack {
                summary_json: "{}".to_string(),
                extra_jsons: Vec::new(),
                mods: Vec::new(),
                warnings: Vec::new(),
                files: vec![
                    ("conflict_entry".to_string(), b"as-file\n".to_vec()),
                    (
                        "conflict_entry/nested.jsonl".to_string(),
                        b"as-child\n".to_vec(),
                    ),
                ],
            };
            let unmaterializable_bytes = unmaterializable_pack.encode().unwrap();
            assert!(
                subpass_cache::SubpassPack::decode(&unmaterializable_bytes).is_ok(),
                "precondition: pack must pass decode() so materialize_stage_files Err branch is exercised"
            );
            subpass_cache::store_subpass(
                &cdir_many,
                "klimit",
                &klimit_sig,
                &unmaterializable_bytes,
            )
            .unwrap();
            assert!(subpass_cache::subpass_path(&cdir_many, "klimit", &klimit_sig).exists());

            let out_mat_fail = root.join("out_mat_fail");
            let (sum_mat_fail, st_mat_fail) = run_all_with_hashes(
                &many_laws_str,
                &out_mat_fail,
                "20260101",
                "20260101",
                &many_files,
                false,
                Some(&cache_many),
                base_h,
            );
            assert_eq!(st_mat_fail, None);
            assert!(
                !subpass_cache::subpass_path(&cdir_many, "klimit", &klimit_sig).exists(),
                "unmaterializable subpass pack must be evicted on materialize_stage_files failure"
            );
            assert_eq!(sum_mat_fail.dumps(), sum_race_ref.dumps());
            assert_eq!(
                subpass_cache::harvest_stage_files(&out_mat_fail).unwrap(),
                ref_race_tree
            );

            // 동시 복구 신원 보존 대조: 이미 열었던 깨진 inode 가 다른 프로세스에 의해 유효 팩으로 교체된 뒤에는
            // evict_corrupt_if_same_file 이 새 유효 팩을 지우지 않아야 한다.
            subpass_cache::store_subpass(
                &cdir_many,
                "klimit",
                &klimit_sig,
                &unmaterializable_bytes,
            )
            .unwrap();
            let (_, stale_bad_md) =
                subpass_cache::load_subpass_with_meta(&cdir_many, "klimit", &klimit_sig).unwrap();
            subpass_cache::store_subpass(&cdir_many, "klimit", &klimit_sig, &valid_klimit_raw)
                .unwrap();
            subpass_cache::evict_corrupt_if_same_file(
                &cdir_many,
                &subpass_cache::subpass_path(&cdir_many, "klimit", &klimit_sig),
                &stale_bad_md,
            );
            assert!(
                subpass_cache::subpass_path(&cdir_many, "klimit", &klimit_sig).exists(),
                "concurrently replaced valid pack must not be deleted by stale inode eviction"
            );
            // 다시 깨진 팩을 심고 퇴거 -> 직후 실행에서 9 hit / 1 miss 로 자기치유 확인
            subpass_cache::store_subpass(
                &cdir_many,
                "klimit",
                &klimit_sig,
                &unmaterializable_bytes,
            )
            .unwrap();
            let out_mat_fail2 = root.join("out_mat_fail2");
            let (_, st_mat_fail2) = run_all_with_hashes(
                &many_laws_str,
                &out_mat_fail2,
                "20260101",
                "20260101",
                &many_files,
                false,
                Some(&cache_many),
                base_h,
            );
            assert_eq!(st_mat_fail2, None);

            let out_mat_recover = root.join("out_mat_recover");
            let (sum_mat_recover, st_mat_recover) = run_all_with_hashes(
                &many_laws_str,
                &out_mat_recover,
                "20260101",
                "20260101",
                &many_files,
                false,
                Some(&cache_many),
                base_h,
            );
            assert_eq!(
                st_mat_recover,
                Some(subpass_cache::SubpassStats { hits: 9, misses: 1 })
            );
            assert_eq!(sum_mat_recover.dumps(), sum_race_ref.dumps());
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn inv10_validnb1_bad_numbers_cache_key_and_selective_zero_diff() {
        let _inproc = INPROC_COUNTER_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!(
            "klaw_tables_badnum_cache_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();

        // 본문 잘못된 표기 1건(31,0000원) + 상자 표 잘못된 표기 2건(1,0000만원 이하,
        // 1,0000분의 20). `all` 의 tax.bad_numbers 는 정확히 3 이어야 한다.
        let box_text = "┌──────────────────────┬────────────────────────────────────────┐\n\
                        │과세표준              │세율                                    │\n\
                        ├──────────────────────┼────────────────────────────────────────┤\n\
                        │1,0000만원 이하       │과세표준의 100분의 10                   │\n\
                        ├──────────────────────┼────────────────────────────────────────┤\n\
                        │1천만원 초과 5천만원 이하│100만원 + (1천만원을 초과하는 금액의 1,0000분의 20)│\n\
                        ├──────────────────────┼────────────────────────────────────────┤\n\
                        │5천만원 초과          │200만원 + (5천만원을 초과하는 금액의 100분의 30)│\n\
                        └──────────────────────┴────────────────────────────────────────┘";
        let laws_jsonl = root.join("laws.jsonl");
        let law = serde_json::json!({
            "id": "009901",
            "name": "시험세법",
            "kind": "법률",
            "effective": "20260101",
            "context": false,
            "amendment": "",
            "annexes": [],
            "articles": [{
                "code": 386000,
                "title": "세율",
                "text": "제386조(세율)",
                "deleted": false,
                "paras": [
                    {"no": 1, "text": "수수료는 31,0000원 이상으로 한다. 정상 금액 1,000원도 있다.", "deleted": false, "items": []},
                    {"no": 2, "text": box_text, "deleted": false, "items": []}
                ]
            }]
        });
        std::fs::write(&laws_jsonl, format!("{law}\n")).unwrap();
        let laws_str = laws_jsonl.to_string_lossy().into_owned();
        let files: Vec<String> = Vec::new();
        let base_hashes = SubHashes::compiled();
        let bad_numbers_of = |sum: &J| -> i64 {
            let v: serde_json::Value = serde_json::from_str(&sum.dumps()).unwrap();
            v["run"]["tax"]["bad_numbers"].as_i64().unwrap()
        };

        // 1) 비캐시 기준 실행
        let out_ref = root.join("out_ref");
        let (sum_ref, st_ref) = run_all_with_hashes(
            &laws_str,
            &out_ref,
            "20260101",
            "20260101",
            &files,
            true,
            None,
            base_hashes,
        );
        assert!(st_ref.is_none());
        assert_eq!(bad_numbers_of(&sum_ref), 3, "본문 1 + 표 2 = 3");
        let ref_tree = subpass_cache::harvest_stage_files(&out_ref).unwrap();

        // 2) 콜드 캐시: 10 미스 + 비캐시와 요약·산출물 바이트 0-Diff
        let cache_dir = root.join("cache");
        let out_cold = root.join("out_cold");
        let (sum_cold, st_cold) = run_all_with_hashes(
            &laws_str,
            &out_cold,
            "20260101",
            "20260101",
            &files,
            true,
            Some(&cache_dir),
            base_hashes,
        );
        assert_eq!(
            st_cold,
            Some(subpass_cache::SubpassStats {
                hits: 0,
                misses: 10
            })
        );
        assert_eq!(sum_cold.dumps(), sum_ref.dumps());
        assert_eq!(
            subpass_cache::harvest_stage_files(&out_cold).unwrap(),
            ref_tree
        );
        assert_eq!(bad_numbers_of(&sum_cold), 3);

        // 3) 웜 캐시: 10 히트 + 0-Diff
        let out_warm = root.join("out_warm");
        let (sum_warm, st_warm) = run_all_with_hashes(
            &laws_str,
            &out_warm,
            "20260101",
            "20260101",
            &files,
            true,
            Some(&cache_dir),
            base_hashes,
        );
        assert_eq!(
            st_warm,
            Some(subpass_cache::SubpassStats {
                hits: 10,
                misses: 0
            })
        );
        assert_eq!(sum_warm.dumps(), sum_ref.dumps());
        assert_eq!(bad_numbers_of(&sum_warm), 3);

        // 4) 선택 실행: ktax 팩만 지운 상태(kmirror 팩은 히트)에서 ktax 만 재실행된다.
        //    ktax 패의 tax.bad_numbers 가 0 으로 떨어지지 않고, 다시 쓴 팩으로 이어지는
        //    다음 웜 실행까지 0-Diff 여야 한다 (#105 validNB-1).
        let tdir = cache_dir.join("tables_v1");
        let mut removed_ktax = 0usize;
        for ent in std::fs::read_dir(&tdir).unwrap().flatten() {
            let nm = ent.file_name().to_string_lossy().into_owned();
            if nm.starts_with("ktax_") && nm.ends_with(".pack") {
                std::fs::remove_file(ent.path()).unwrap();
                removed_ktax += 1;
            }
        }
        assert_eq!(
            removed_ktax, 1,
            "ktax 캐시 팩 하나를 지워 선택 실행을 만든다"
        );
        let out_sel = root.join("out_sel");
        let (sum_sel, st_sel) = run_all_with_hashes(
            &laws_str,
            &out_sel,
            "20260101",
            "20260101",
            &files,
            true,
            Some(&cache_dir),
            base_hashes,
        );
        assert_eq!(
            st_sel,
            Some(subpass_cache::SubpassStats { hits: 9, misses: 1 })
        );
        assert_eq!(
            sum_sel.dumps(),
            sum_ref.dumps(),
            "ktax 단독 재실행이 요약을 바꾸면 안 된다"
        );
        assert_eq!(
            bad_numbers_of(&sum_sel),
            3,
            "선택 실행에서 bad_numbers 가 0 으로 떨어짐"
        );
        assert_eq!(
            subpass_cache::harvest_stage_files(&out_sel).unwrap(),
            ref_tree
        );
        let out_sel_warm = root.join("out_sel_warm");
        let (sum_sel_warm, st_sel_warm) = run_all_with_hashes(
            &laws_str,
            &out_sel_warm,
            "20260101",
            "20260101",
            &files,
            true,
            Some(&cache_dir),
            base_hashes,
        );
        assert_eq!(
            st_sel_warm,
            Some(subpass_cache::SubpassStats {
                hits: 10,
                misses: 0
            })
        );
        assert_eq!(
            sum_sel_warm.dumps(),
            sum_ref.dumps(),
            "선택 실행이 다시 쓴 ktax 팩이 0-Diff 여야 함"
        );
        assert_eq!(bad_numbers_of(&sum_sel_warm), 3);

        // 5) kmirror 서브해시만 바뀐 경우: ktax 패의 bad_numbers 는 kmirror 스캔이 세므로
        //    ktax 키도 함께 무효화돼야 한다 (ktax·kmirror·kamend 3 미스, 7 히트).
        let mut h_mir = base_hashes;
        h_mir.kmirror = "KLW_TBL_KMIRROR_mutated_badnum";
        let out_ref_mir = root.join("out_ref_mir");
        let (sum_ref_mir, st_ref_mir) = run_all_with_hashes(
            &laws_str,
            &out_ref_mir,
            "20260101",
            "20260101",
            &files,
            true,
            None,
            h_mir,
        );
        assert!(st_ref_mir.is_none());
        let out_mir = root.join("out_mir");
        let (sum_mir, st_mir) = run_all_with_hashes(
            &laws_str,
            &out_mir,
            "20260101",
            "20260101",
            &files,
            true,
            Some(&cache_dir),
            h_mir,
        );
        assert_eq!(
            st_mir,
            Some(subpass_cache::SubpassStats { hits: 7, misses: 3 }),
            "kmirror 해시 변경은 ktax 패의 bad_numbers 도 다시 세야 한다 (ktax·kmirror·kamend 미스)"
        );
        assert_eq!(sum_mir.dumps(), sum_ref_mir.dumps());
        assert_eq!(bad_numbers_of(&sum_mir), 3);

        let _ = std::fs::remove_dir_all(&root);
    }

    // 알려진 SHA-256 고정값(Python hashlib 실측). "abc"는 0x01·0x03·0x00 바이트를,
    // 65537B는 선행 0x00 바이트를 포함하므로 `{b:02x}` → `{b:x}` 뮤턴트를 검출한다.
    const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const SHA256_EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const SHA256_A_65535: &str = "6e1bebca6a8229364a162a72ef064826c4cd7457bf54f190ef782bd9deff3e42";
    const SHA256_A_65536: &str = "bf718b6f653bebc184e1479f1935b8da974d701b893afcf49e701f3e2f9f9c5a";
    const SHA256_A_65537: &str = "008ffc88d3c96a9f307524eb361e47c5222a887fc45fa0c1fb8d429c5c23b430";

    fn assert_canonical_sha256_hex(got: &str, want: &str, label: &str) {
        assert_eq!(got.len(), 64, "{label}: SHA-256 hex는 64자여야 함: {got}");
        assert!(
            got.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "{label}: 소문자 hex 64자여야 함: {got}"
        );
        assert_eq!(
            got, want,
            "{label}: 알려진 SHA-256 벡터와 바이트 동일해야 함"
        );
    }

    /// 독립 hex 인코딩(니블 조회표). 프로덕션의 `format!("{b:02x}")` 경로를 쓰지 않는다.
    fn hex_lower_independent(bytes: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            s.push(HEX[(b >> 4) as usize] as char);
            s.push(HEX[(b & 0x0f) as usize] as char);
        }
        s
    }

    /// INV-10: `sha256_file_streaming`의 64 KiB 스트리밍 루프와 `{b:02x}` hex 인코딩을 고정한다.
    #[test]
    fn inv10_sha256_file_streaming_pins_zero_padded_lowercase_hex_and_64k_boundaries() {
        let root =
            std::env::temp_dir().join(format!("klaw_tables_sha_hex76_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let abc = root.join("abc.bin");
        std::fs::write(&abc, b"abc").unwrap();
        assert_canonical_sha256_hex(
            &sha256_file_streaming(&abc).unwrap(),
            SHA256_ABC,
            "sha256_file_streaming abc",
        );

        let empty = root.join("empty.bin");
        std::fs::write(&empty, b"").unwrap();
        assert_canonical_sha256_hex(
            &sha256_file_streaming(&empty).unwrap(),
            SHA256_EMPTY,
            "sha256_file_streaming empty",
        );

        for (n, want) in [
            (65535usize, SHA256_A_65535),
            (65536usize, SHA256_A_65536),
            (65537usize, SHA256_A_65537),
        ] {
            let p = root.join(format!("a-{n}.bin"));
            std::fs::write(&p, vec![b'a'; n]).unwrap();
            let got = sha256_file_streaming(&p).unwrap();
            assert_canonical_sha256_hex(&got, want, &format!("sha256_file_streaming {n}B 경계"));
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// INV-10: `khours_files_sig`가 최종 시그니처를 64자 zero-padded 소문자 hex로 내고,
    /// 파일 내용 해시도 `sha256_file_streaming`의 zero-padded hex를 그대로 접어 넣는지 고정한다.
    /// 경로 문자열이 해시에 들어가므로, 실행 환경 경로에 무관하게 최종 다이제스트에 선행 0
    /// 바이트가 있는 고정 입력을 파일 내용 변형으로 결정적으로 찾는다.
    #[test]
    fn inv10_khours_files_sig_pins_zero_padded_64_char_lowercase_hex() {
        use sha2::{Digest, Sha256};
        let root = std::env::temp_dir().join(format!(
            "klaw_tables_khours_sig_hex76_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let abc = root.join("abc.xml");
        let boundary = root.join("a-65537.bin");
        std::fs::write(&boundary, vec![b'a'; 65537]).unwrap();
        let abc_s = abc.to_string_lossy().into_owned();
        let boundary_s = boundary.to_string_lossy().into_owned();
        let laws = root.join("laws.jsonl");
        let laws_s = laws.to_string_lossy().into_owned();
        let boundary_hex = SHA256_A_65537.to_string();

        // (파일 내용, 기대 시그니처) — 내부 파일 해시와 최종 다이제스트 모두 선행 0 바이트를
        // 포함해야 `sha256_file_streaming` 뮤턴트와 최종 hex 포맷 뮤턴트가 둘 다 검출된다.
        let mut chosen_want: Option<String> = None;
        for i in 0..64u32 {
            let content = if i == 0 {
                b"abc".to_vec()
            } else {
                format!("abc-{i}").into_bytes()
            };
            std::fs::write(&abc, &content).unwrap();
            let abc_digest = Sha256::digest(&content);
            if !abc_digest.iter().any(|&b| b < 0x10) {
                continue;
            }
            let abc_hex = hex_lower_independent(&abc_digest);
            std::fs::write(
                &laws,
                format!("{{\"file\":{}}}\n", serde_json::to_string(&abc_s).unwrap()),
            )
            .unwrap();

            // 프로덕션 알고리즘 독립 재현: 파일 해시는 전체 버퍼 1회 다이제스트로 구하고,
            // 최종 hex는 니블 조회표로 인코딩한다.
            let files = vec![abc_s.clone(), boundary_s.clone()];
            let mut h = Sha256::new();
            h.update(b"klaw-tables-khours-files-v2\0");
            h.update((files.len() as u64).to_le_bytes());
            for (p, digest_hex) in [(&abc_s, &abc_hex), (&boundary_s, &boundary_hex)] {
                h.update((p.len() as u64).to_le_bytes());
                h.update(p.as_bytes());
                h.update([1u8]);
                h.update(digest_hex.as_bytes());
            }
            // laws.jsonl의 {"file": abc_s} → law_file_refs 1건(전체 경로는 basename 후보가
            // 아니라 digest_map 조회 경로로 접힌다).
            h.update(1u64.to_le_bytes());
            h.update((abc_s.len() as u64).to_le_bytes());
            h.update(abc_s.as_bytes());
            h.update([1u8]);
            h.update(abc_hex.as_bytes());
            let digest: [u8; 32] = h.finalize().into();
            if digest.iter().any(|&b| b < 0x10) {
                chosen_want = Some(hex_lower_independent(&digest));
                break;
            }
        }
        let want = chosen_want
            .expect("64회 내용 변형 안에서 선행 0 바이트를 포함한 고정 픽스처를 찾지 못함");

        let files = vec![abc_s.clone(), boundary_s.clone()];
        let sig = khours_files_sig(&laws_s, &files).expect("khours_files_sig");
        assert_eq!(sig.len(), 64, "khours_files_sig hex 길이 64 위반: {sig}");
        assert!(
            sig.bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)),
            "khours_files_sig 소문자 hex 64자 위반: {sig}"
        );
        assert_eq!(sig, want, "khours_files_sig 고정 기대값과 불일치");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
#[path = "../../buildsig.rs"]
mod buildsig_for_test;
