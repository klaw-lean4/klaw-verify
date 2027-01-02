//! klaw-num call   [--jobs N]                         표준입력 JSONL {"fn", "args"} → {"ok": 값} 또는 {"err": 문구}
//! klaw-num fines  --laws FILE [--jobs N]             kfine.check_fines: 레코드마다 한 줄 JSONL (표준출력)
//! klaw-num caps   --laws FILE --out DIR [--no-lean] [--jobs N]
//!                                                    kcap.run: DIR/caps.jsonl, DIR/lean/KLawC/Caps.lean, 요약 한 줄
use klaw_num::json::{from_serde, J};
use klaw_num::laws::Law;
use klaw_num::{calls, kcap, kfine, read_laws};
use rayon::prelude::*;
use std::io::{BufRead, Write};

/// 참·거짓 환경변수(#903): 없거나 비면 기본값, `0`·`false`·`off` 등은 끔, 해석할 수 없는
/// 값은 경고하고 기본값. 값의 존재만 보지 않으므로 `KN_TIME=0` 이 시간 로그를 켜지 않는다.
fn env_flag(key: &str, default: bool) -> bool {
    match std::env::var(key) {
        Ok(raw) => {
            let t = raw.trim();
            if t.is_empty() {
                return default;
            }
            match t.to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" | "y" | "t" => true,
                "0" | "false" | "no" | "off" | "n" | "f" | "disabled" | "disable" => false,
                _ => {
                    eprintln!("klaw-num: {key}={t:?} 를 참·거짓으로 해석할 수 없어 기본값({default})을 씁니다");
                    default
                }
            }
        }
        Err(std::env::VarError::NotPresent) => default,
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!("klaw-num: {key} 값이 UTF-8 이 아니어서 기본값({default})을 씁니다");
            default
        }
    }
}

fn usage() -> ! {
    eprintln!("usage: klaw-num call [--jobs N] | fines --laws FILE [--jobs N] | caps --laws FILE --out DIR [--no-lean] [--jobs N]");
    std::process::exit(2);
}

/// `--jobs` 상한. 이보다 큰 값은 스레드 풀을 만들다 멈추므로 받지 않는다(#754).
const MAX_JOBS: usize = 256;

struct Opts {
    jobs: usize,
    laws: Option<String>,
    out: Option<String>,
    no_lean: bool,
}

/// 명령마다 받는 옵션을 고정한다(#754). 예전에는 `fines --out`, `call --laws`, `caps check --no-lean` 처럼
/// 명령과 무관한 옵션을 조용히 받았고, 마지막 값이 이기고, 값 자리의 다음 옵션을 파일명으로 읽었다.
fn parse_args(cmd: &str, args: Vec<String>) -> Opts {
    let mut o = Opts {
        jobs: 0,
        laws: None,
        out: None,
        no_lean: false,
    };
    let mut seen: Vec<&'static str> = Vec::new();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let flag: &'static str = match a.as_str() {
            "--jobs" => "--jobs",
            "--laws" => "--laws",
            "--out" => "--out",
            "--no-lean" => "--no-lean",
            _ => usage(),
        };
        let allowed = match cmd {
            "call" => matches!(flag, "--jobs"),
            "fines" => matches!(flag, "--jobs" | "--laws"),
            "caps" => matches!(flag, "--jobs" | "--laws" | "--out" | "--no-lean"),
            _ => false,
        };
        if !allowed || seen.contains(&flag) {
            usage();
        }
        seen.push(flag);
        match flag {
            "--jobs" => {
                let v = it.next().unwrap_or_else(|| usage());
                let n: usize = v.parse().unwrap_or_else(|_| usage());
                if n == 0 || n > MAX_JOBS {
                    usage();
                }
                o.jobs = n;
            }
            "--laws" | "--out" => {
                let v = it.next().unwrap_or_else(|| usage());
                if v.starts_with("--") {
                    usage();
                }
                if flag == "--laws" {
                    o.laws = Some(v);
                } else {
                    o.out = Some(v);
                }
            }
            _ => o.no_lean = true,
        }
    }
    match cmd {
        "fines" if o.laws.is_none() => usage(),
        "caps" if o.laws.is_none() || o.out.is_none() => usage(),
        _ => {}
    }
    o
}

fn err_json(msg: &str) -> String {
    J::obj(vec![("err", J::Str(msg.to_string()))]).dump()
}

fn write_line(w: &mut impl Write, s: &str) {
    if let Err(e) = writeln!(w, "{}", s) {
        eprintln!("표준출력 쓰기 실패: {}", e);
        std::process::exit(1);
    }
}

/// 존재하지 않는 경로는 있는 조상까지 정규화한 뒤 남은 조각을 붙인다(심볼릭 링크·상대 경로를 풀어 비교).
/// #828 재리뷰: 조각을 하나씩 밟으며 심볼릭 링크를 그 자리에서 풀어야, 링크를 거친 뒤의 `..` 가
/// 링크가 가리키는 쪽 부모로 올라간다(어휘로 접으면 입력과 같은 자리여도 겹침 검사를 통과한다).
fn canon_ish(p: &std::path::Path) -> std::path::PathBuf {
    use std::collections::VecDeque;
    use std::path::{Component, PathBuf};
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    // 남은 조각 큐: 링크를 풀면 그 대상 조각을 앞에 다시 넣는다.
    let mut queue: VecDeque<std::ffi::OsString> = abs
        .components()
        .map(|c| match c {
            Component::RootDir => std::ffi::OsString::from("/"),
            Component::CurDir => std::ffi::OsString::from("."),
            Component::ParentDir => std::ffi::OsString::from(".."),
            Component::Normal(s) => s.to_os_string(),
            Component::Prefix(pr) => pr.as_os_str().to_os_string(),
        })
        .collect();
    let mut out = PathBuf::new();
    let mut links = 0usize;
    while let Some(comp) = queue.pop_front() {
        if comp == "/" {
            out = PathBuf::from("/");
        } else if comp == "." {
            // 그대로 둔다.
        } else if comp == ".." {
            out.pop();
        } else {
            let cand = out.join(&comp);
            match std::fs::symlink_metadata(&cand) {
                Ok(m) if m.file_type().is_symlink() => {
                    links += 1;
                    if links > 40 {
                        // 링크 순환: 더 풀지 않고 어휘 경로로 비교한다(실제 쓰기도 같은 자리에서 실패한다).
                        out = cand;
                        for rest in queue {
                            if rest == ".." {
                                out.pop();
                            } else if rest != "." && rest != "/" {
                                out.push(rest);
                            }
                        }
                        return out;
                    }
                    match std::fs::read_link(&cand) {
                        Ok(target) => {
                            let mut front: VecDeque<std::ffi::OsString> = target
                                .components()
                                .map(|c| match c {
                                    Component::RootDir => std::ffi::OsString::from("/"),
                                    Component::CurDir => std::ffi::OsString::from("."),
                                    Component::ParentDir => std::ffi::OsString::from(".."),
                                    Component::Normal(s) => s.to_os_string(),
                                    Component::Prefix(pr) => pr.as_os_str().to_os_string(),
                                })
                                .collect();
                            front.extend(queue);
                            queue = front;
                            // 상대 대상은 링크가 있는 디렉터리(out) 기준으로 푼다: out 은 그대로 둔다.
                        }
                        Err(_) => out = cand,
                    }
                }
                _ => out = cand,
            }
        }
    }
    out
}

/// #897: 조문이 빈 비문맥 법령만 있는 입력은 본문이 잘린 입력일 수 있으므로 빈 성공으로 끝내지 않는다.
fn reject_empty_articles(ls: &[Law], path: &str) {
    let non_ctx: Vec<&Law> = ls.iter().filter(|l| !l.context).collect();
    let empty = non_ctx.iter().filter(|l| l.articles.is_empty()).count();
    if empty > 0 {
        eprintln!("경고: {}: 조문이 빈 비문맥 법령이 {}건 있다", path, empty);
    }
    if !non_ctx.is_empty() && non_ctx.iter().all(|l| l.articles.is_empty()) {
        eprintln!(
            "{}: 비문맥 법령의 조문이 하나도 없다(입력이 잘렸을 수 있다)",
            path
        );
        std::process::exit(1);
    }
}

fn cache_sig_json() -> String {
    format!(
        "{{\"bin\":\"klaw-num\",\"schema\":1,\"code_sem_hash\":\"{}\",\"sub_hashes\":{{\"fines\":\"{}\"}},\"data_hashes\":{{}}}}",
        env!("KLAW_NUM_CODE_SEM_HASH"),
        env!("KLAW_NUM_SUB_FINES_HASH"),
    )
}

fn main() {
    // `std::env::args()` 는 비UTF-8 인자에서 패닉한다. 명시 오류(종료 코드 2)로 바꾼다 (#904).
    let mut args = std::env::args_os().skip(1).map(|a| match a.into_string() {
        Ok(s) => s,
        Err(os) => {
            eprintln!(
                "klaw-num: 인자가 UTF-8 이 아닙니다: {}",
                os.to_string_lossy()
            );
            usage()
        }
    });
    let cmd = args.next().unwrap_or_else(|| usage());
    if cmd == "--cache-sig" {
        if args.next().is_some() {
            eprintln!("klaw-num: --cache-sig 는 추가 인자를 받지 않습니다");
            usage();
        }
        println!("{}", cache_sig_json());
        return;
    }
    if !matches!(cmd.as_str(), "call" | "fines" | "caps") {
        usage();
    }
    let o = parse_args(&cmd, args.collect());
    // #817: `--out` 이 입력 법령 파일과 겹치면 읽은 뒤 입력을 산출물로 덮어쓴다. 그 자리에서 거절한다.
    if cmd == "caps" {
        if let (Some(laws), Some(out)) = (o.laws.as_deref(), o.out.as_deref()) {
            if laws != "-" {
                let lp = canon_ish(std::path::Path::new(laws));
                let dir = std::path::PathBuf::from(out);
                let caps_p = canon_ish(&dir.join("caps.jsonl"));
                let lean_p = canon_ish(&dir.join("lean").join("KLawC").join("Caps.lean"));
                if lp == caps_p || lp == lean_p {
                    eprintln!(
                        "--out {} 의 산출물이 입력 법령 파일 {} 과 같은 파일이다: 입력을 덮어쓰지 않는다",
                        dir.display(),
                        laws
                    );
                    std::process::exit(2);
                }
                // #867: 경로가 달라도 하드링크(같은 inode)면 입력과 산출물이 이어진 것이다.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let same_inode = |a: &std::path::Path, b: &std::path::Path| -> bool {
                        match (std::fs::metadata(a), std::fs::metadata(b)) {
                            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
                            _ => false,
                        }
                    };
                    if same_inode(&lp, &caps_p) || same_inode(&lp, &lean_p) {
                        eprintln!(
                            "--out {} 의 산출물이 입력 법령 파일 {} 과 같은 파일(하드링크)이다: 입력을 덮어쓰지 않는다",
                            dir.display(),
                            laws
                        );
                        std::process::exit(2);
                    }
                }
            }
        }
    }
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(o.jobs)
        .build()
        .unwrap_or_else(|e| {
            eprintln!("스레드 풀을 만들 수 없다: {}", e);
            std::process::exit(2);
        });
    let stdout = std::io::stdout();
    let mut w = std::io::BufWriter::new(stdout.lock());
    match cmd.as_str() {
        "call" => {
            std::panic::set_hook(Box::new(|_| {}));
            // #817: 빈 줄도 한 줄로 답한다(입력 줄 수와 출력 줄 수가 어긋나지 않게).
            // #867: UTF-8 이 아닌 줄이 있어도 패닉으로 배치 전체를 무너뜨리지 않고 그 줄만 오류로 답한다.
            // #910: 전 줄을 다 받은 뒤에야 처리하던 것을 4096줄마다 처리·출력·flush 하도록 바꾼다.
            // 끝나지 않는 스트림에서도 출력 없이 입력만 메모리에 쌓이지 않는다.
            // 줄 수만이 아니라 바이트로도 묶음을 끊는다. 개행 없는 거대 단일 줄이
            // 상한 없이 쌓이지 않도록 한 줄 상한을 넘으면 그 줄만 오류로 답하고
            // 줄 끝까지 버린 뒤 다음 줄부터 정상 처리한다.
            const MAX_CALL_LINE_BYTES: usize = 16 * 1024 * 1024;
            const MAX_CALL_BATCH_BYTES: usize = 64 * 1024 * 1024;
            let mut reader = std::io::stdin().lock();
            let mut batch: Vec<Result<String, String>> = Vec::with_capacity(4096);
            let mut batch_bytes = 0usize;
            let mut buf: Vec<u8> = Vec::new();
            let mut too_long = false;
            let mut exhausted = false;
            let mut eof = false;
            loop {
                // 한 줄을 모은다. 줄의 나머지를 기다리느라 멈추기 전에는 이미 끝난 줄들의 답을 내보낸다.
                let mut complete: Option<Result<String, String>> = None;
                while complete.is_none() && !eof {
                    let avail = match reader.fill_buf() {
                        Ok(a) => a,
                        Err(e) => {
                            eprintln!("표준입력 읽기 실패: {}", e);
                            std::process::exit(1);
                        }
                    };
                    if avail.is_empty() {
                        eof = true;
                        exhausted = true;
                        break;
                    }
                    let avail_len = avail.len();
                    match avail.iter().position(|b| *b == b'\n') {
                        Some(k) => {
                            let chunk = &avail[..k];
                            let room = MAX_CALL_LINE_BYTES.saturating_sub(buf.len());
                            if chunk.len() > room {
                                too_long = true;
                                buf.extend_from_slice(&chunk[..room]);
                            } else {
                                buf.extend_from_slice(chunk);
                            }
                            let consumed = k + 1;
                            reader.consume(consumed);
                            exhausted = consumed == avail_len;
                            if buf.last() == Some(&b'\r') {
                                buf.pop();
                            }
                            complete = Some(if too_long {
                                Err(format!("line exceeds {MAX_CALL_LINE_BYTES} bytes"))
                            } else {
                                match std::str::from_utf8(&buf) {
                                    Ok(s) => Ok(s.to_string()),
                                    Err(e) => Err(format!("UTF-8: {}", e)),
                                }
                            });
                            buf.clear();
                            too_long = false;
                        }
                        None => {
                            let room = MAX_CALL_LINE_BYTES.saturating_sub(buf.len());
                            if avail.len() > room {
                                too_long = true;
                                buf.extend_from_slice(&avail[..room]);
                            } else {
                                buf.extend_from_slice(avail);
                            }
                            let consumed = avail.len();
                            reader.consume(consumed);
                            // 다음 fill_buf 가 줄의 나머지를 기다리며 멈출 수 있다.
                            exhausted = true;
                            if !batch.is_empty() {
                                process_call_batch(&pool, &batch, &mut w);
                                batch.clear();
                                batch_bytes = 0;
                            }
                        }
                    }
                }
                if let Some(line) = complete {
                    if let Ok(s) = &line {
                        batch_bytes += s.len();
                    }
                    batch.push(line);
                    if batch.len() >= 4096 || batch_bytes >= MAX_CALL_BATCH_BYTES {
                        process_call_batch(&pool, &batch, &mut w);
                        batch.clear();
                        batch_bytes = 0;
                    }
                }
                // 다음 읽기가 멈출 수 있으면(읽을 바이트를 다 썼으면) 미뤄 둔 묶음을 내보낸다.
                if exhausted && !batch.is_empty() {
                    process_call_batch(&pool, &batch, &mut w);
                    batch.clear();
                    batch_bytes = 0;
                }
                if eof {
                    // EOF 에서 개행 없이 끝난 마지막 줄이 남았으면 한 줄로 답한다.
                    if !buf.is_empty() || too_long {
                        if buf.last() == Some(&b'\r') {
                            buf.pop();
                        }
                        batch.push(if too_long {
                            Err(format!("line exceeds {MAX_CALL_LINE_BYTES} bytes"))
                        } else {
                            match std::str::from_utf8(&buf) {
                                Ok(s) => Ok(s.to_string()),
                                Err(e) => Err(format!("UTF-8: {}", e)),
                            }
                        });
                        buf.clear();
                    }
                    break;
                }
            }
            if !batch.is_empty() {
                process_call_batch(&pool, &batch, &mut w);
            }
        }
        "fines" => {
            let ls = read_laws(o.laws.as_deref().unwrap());
            // #817: 빈 입력을 "과태료 없음" 성공으로 내지 않는다.
            if ls.is_empty() {
                eprintln!("{}: 법령이 하나도 없다", o.laws.as_deref().unwrap());
                std::process::exit(1);
            }
            // #867: 문맥 골격(context)만 있으면 대상 법령이 없는 것이다.
            if !ls.iter().any(|l| !l.context) {
                eprintln!(
                    "{}: 문맥 골격이 아닌 대상 법령이 하나도 없다",
                    o.laws.as_deref().unwrap()
                );
                std::process::exit(1);
            }
            let ctx = kfine::Ctx::new(&ls);
            let idx: Vec<usize> = (0..ls.len()).collect();
            for win in idx.chunks(512) {
                let res: Vec<Vec<J>> = pool.install(|| {
                    win.par_iter()
                        .map_init(kfine::Memo::default, |m, &i| kfine::law_fines(&ctx, m, i))
                        .collect()
                });
                for recs in res {
                    for r in recs {
                        write_line(&mut w, &r.dump());
                    }
                }
            }
        }
        "caps" => {
            let t0 = std::time::Instant::now();
            let ls = read_laws(o.laws.as_deref().unwrap());
            if env_flag("KN_TIME", false) {
                eprintln!("load {:.2}s", t0.elapsed().as_secs_f64());
            }
            // #817: 빈 입력을 "짝 0건" 성공으로 내거나 기존 Caps.lean 을 지우지 않는다.
            if ls.is_empty() {
                eprintln!("{}: 법령이 하나도 없다", o.laws.as_deref().unwrap());
                std::process::exit(1);
            }
            // #867: 문맥 골격만 있는 입력도 대상 법령이 없는 것이다.
            if !ls.iter().any(|l| !l.context) {
                eprintln!(
                    "{}: 문맥 골격이 아닌 대상 법령이 하나도 없다",
                    o.laws.as_deref().unwrap()
                );
                std::process::exit(1);
            }
            reject_empty_articles(&ls, o.laws.as_deref().unwrap());
            let dir = std::path::PathBuf::from(o.out.unwrap());
            let (pairs, why) = match kcap::scan(&ls, o.jobs) {
                Ok(x) => x,
                Err(e) => {
                    eprintln!("{}", e);
                    std::process::exit(1);
                }
            };
            if env_flag("KN_TIME", false) {
                eprintln!("scan {:.2}s", t0.elapsed().as_secs_f64());
            }
            // #867: Lean 과 caps.jsonl 을 함께 바꾼다. 하나의 쓰기가 실패해도 둘이 어긋나지 않는다.
            let mut mods = vec![];
            let cpath = dir.join("lean").join("KLawC").join("Caps.lean");
            // #754: `--no-lean` 이거나 짝이 없으면 낡은 Caps.lean 이 새 결과와 함께 남지 않게 지운다.
            let lean_text = if o.no_lean {
                None
            } else {
                kcap::lean_text(&pairs)
            };
            if lean_text.is_some() {
                mods.push(J::s("KLawC.Caps"));
            }
            let mut caps_text = String::new();
            for p in &pairs {
                caps_text.push_str(&p.j.dump());
                caps_text.push('\n');
            }
            let caps_path = dir.join("caps.jsonl");
            kcap::write_outputs(&cpath, lean_text.as_deref(), &caps_path, &caps_text)
                .unwrap_or_else(|e| {
                    eprintln!("{}: {}", dir.display(), e);
                    std::process::exit(1);
                });
            let summary = J::obj(vec![
                ("pairs", J::i(pairs.len() as i64)),
                (
                    "violations",
                    J::i(pairs.iter().filter(|p| !p.ok).count() as i64),
                ),
                (
                    "why",
                    J::Obj(
                        why.into_iter()
                            .map(|(k, v)| (k.to_string(), J::i(v)))
                            .collect(),
                    ),
                ),
                ("mods", J::Arr(mods)),
            ]);
            write_line(&mut w, &summary.dump());
        }
        _ => usage(),
    }
    // #817: BufWriter 의 마지막 flush 실패를 버리지 않는다(쓰기 실패인데 종료 코드 0 으로 끝나던 자리).
    if let Err(e) = w.flush() {
        eprintln!("표준출력 flush 실패: {}", e);
        std::process::exit(1);
    }
}

/// `call` 한 묶음을 병렬로 처리해 차례로 쓴다 (#910).
fn process_call_batch(
    pool: &rayon::ThreadPool,
    win: &[Result<String, String>],
    w: &mut impl Write,
) {
    let res: Vec<String> = pool.install(|| {
        win.par_iter()
            .map(|line| match line {
                Ok(line) => {
                    // #754: 한 줄의 깨진 JSON·실수 인자가 나머지 줄 결과까지 날리지 않게 줄마다 가둔다.
                    std::panic::catch_unwind(|| call_one(line)).unwrap_or_else(|p| {
                        let m = p
                            .downcast_ref::<String>()
                            .cloned()
                            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                            .unwrap_or_default();
                        err_json(&format!("panic: {}", m))
                    })
                }
                Err(e) => err_json(e),
            })
            .collect()
    });
    for r in res {
        write_line(w, &r);
    }
    if let Err(e) = w.flush() {
        eprintln!("표준출력 쓰기 실패: {}", e);
        std::process::exit(1);
    }
}

/// `call` 한 줄. 형이 맞지 않는 값은 `종료` 대신 `err` 한 줄로 돌려준다(#754).
fn call_one(line: &str) -> String {
    let v: serde_json::Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => return err_json(&format!("JSON: {}", e)),
    };
    let name = match v.get("fn").and_then(|x| x.as_str()) {
        Some(s) => s.to_string(),
        None => return err_json("fn 이 문자열이 아니다"),
    };
    let args = match v.get("args") {
        None | Some(serde_json::Value::Null) => vec![],
        Some(serde_json::Value::Array(a)) => match from_serde(&serde_json::Value::Array(a.clone()))
        {
            Ok(J::Arr(a)) => a,
            Ok(_) => unreachable!(),
            Err(e) => return err_json(&e),
        },
        Some(other) => return err_json(&format!("args 는 배열이어야 한다: {}", other)),
    };
    match calls::call(&name, &args) {
        Ok(j) => J::obj(vec![("ok", j)]).dump(),
        Err(e) => err_json(&e),
    }
}

#[cfg(test)]
mod tests_903 {
    use super::*;

    #[test]
    fn issue_903_kn_time_flag_tokens() {
        let key = "KN_TIME_TEST_903";
        for off in ["0", "false", "OFF", "disabled", ""] {
            std::env::set_var(key, off);
            assert!(!env_flag(key, true) || off.is_empty(), "{off}");
        }
        std::env::set_var(key, "1");
        assert!(env_flag(key, false));
        std::env::set_var(key, "maybe");
        assert!(!env_flag(key, false));
        std::env::remove_var(key);
    }
}
