//! #762 경계 회귀 시험: 비되감기 입력·출력=입력·부분 산출물·꼴 가리기·인자.
//!
//! `klaw-resolve` 실행 파일을 직접 띄워 확인한다. 입력은 `klaw-xml parse` 가 내는 좁은 견본을 손으로 쓴다.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn find_or_build_bin(pkg_and_bin: &str) -> PathBuf {
    let env_key = format!("CARGO_BIN_EXE_{pkg_and_bin}");
    if let Ok(p) = std::env::var(&env_key) {
        return PathBuf::from(p);
    }
    let exe = std::env::current_exe().expect("current exe");
    let mut dir = exe.parent().map(|p| p.to_path_buf());
    while let Some(d) = dir {
        let cand = d.join(pkg_and_bin);
        if cand.is_file() {
            return cand;
        }
        dir = d.parent().map(|p| p.to_path_buf());
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ws_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .unwrap_or(&manifest_dir);
    let mut cmd = Command::new(cargo);
    cmd.current_dir(ws_root)
        .args(["build", "--locked", "-p", pkg_and_bin, "--bin", pkg_and_bin]);
    let mut probe = std::env::current_exe().ok();
    while let Some(p) = probe {
        if p.file_name().and_then(|s| s.to_str()) == Some("debug") {
            if let Some(tdir) = p.parent() {
                cmd.arg("--target-dir").arg(tdir);
                break;
            }
        }
        probe = p.parent().map(|x| x.to_path_buf());
    }
    let st = cmd
        .status()
        .expect("cargo build fallback for binary target");
    assert!(st.success(), "cargo build --bin {pkg_and_bin} failed: {st}");
    let mut dir = std::env::current_exe()
        .expect("current exe")
        .parent()
        .map(|p| p.to_path_buf());
    while let Some(d) = dir {
        let cand = d.join(pkg_and_bin);
        if cand.is_file() {
            return cand;
        }
        dir = d.parent().map(|p| p.to_path_buf());
    }
    panic!("binary {pkg_and_bin} not found even after build fallback");
}

fn bin() -> String {
    find_or_build_bin("klaw-resolve")
        .to_string_lossy()
        .into_owned()
}

/// 조 셋짜리 작은 말뭉치. `A` 는 자기 제2조를, `C` 는 문맥 전용 `을법`(B)의 제1조를 인용한다.
const LAWS: &[&str] = &[
    r#"{"id":"A","name":"갑법","kind":"법률","context":false,"articles":[{"code":1000,"text":"제1조(목적) 이 법은 제2조에 따른다.","paras":[]},{"code":2000,"text":"제2조(본문) 본문","paras":[]}]}"#,
    r#"{"id":"B","name":"을법","kind":"법률","context":true,"articles":[{"code":1000,"deleted":false}]}"#,
    r#"{"id":"C","name":"병법","kind":"법률","context":false,"articles":[{"code":1000,"text":"제1조(목적) 「을법」 제1조에 따른다.","paras":[]}]}"#,
];

fn wrapped(law: &str) -> String {
    format!(r#"{{"file": "x.xml", "law": {}, "err": null}}"#, law)
}

fn wrapped_corpus() -> String {
    let mut s = String::new();
    for l in LAWS {
        s.push_str(&wrapped(l));
        s.push('\n');
    }
    s
}

struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        let p =
            std::env::temp_dir().join(format!("klaw_resolve_762_{}_{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("임시 디렉터리");
        Tmp(p)
    }
    fn dir(&self) -> &Path {
        &self.0
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn write(&self, name: &str, body: &str) -> PathBuf {
        let p = self.path(name);
        fs::write(&p, body).expect("입력 쓰기");
        p
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(cwd: &Path, args: &[&str], stdin: Option<&[u8]>) -> Output {
    let mut c = Command::new(bin());
    c.args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let mut child = c.spawn().expect("klaw-resolve 실행");
    if let Some(data) = stdin {
        child
            .stdin
            .as_mut()
            .expect("stdin")
            .write_all(data)
            .expect("stdin 쓰기");
    }
    child.wait_with_output().expect("종료 코드")
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap_or_default()
}

/// `--annex` 를 붙여 풀고 산출물 넷을 돌려준다.
fn resolve(dir: &Path, inputs: &[&str]) -> Output {
    let mut args = vec!["--annex", "--out", "out"];
    args.extend_from_slice(inputs);
    run(dir, &args, None)
}

#[test]
fn stdin_input_is_read_once_and_resolved_instead_of_coming_out_empty() {
    // 예전에는 첫 패스가 스트림을 다 먹어 법령 0건으로 성공했다 (#762).
    let t = Tmp::new("stdin");
    let body = wrapped_corpus();
    let file = t.write("laws.jsonl", &body);
    let o = resolve(t.dir(), &[file.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    let want = read(&t.path("out/refs.jsonl"));
    assert_eq!(want.lines().count(), 2, "{}", want);

    let o = run(
        t.dir(),
        &["--annex", "--out", "stdin_out", "/dev/stdin"],
        Some(body.as_bytes()),
    );
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(read(&t.path("stdin_out/refs.jsonl")), want);
    assert_eq!(
        read(&t.path("stdin_out/deleg.jsonl")),
        read(&t.path("out/deleg.jsonl"))
    );
}

#[test]
fn fifo_input_is_read_once_and_fully_used() {
    let t = Tmp::new("fifo");
    let body = wrapped_corpus();
    let file = t.write("laws.jsonl", &body);
    let o = resolve(t.dir(), &[file.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    let want = read(&t.path("out/refs.jsonl"));

    let fifo = t.path("in.fifo");
    let st = Command::new("mkfifo").arg(&fifo).status().expect("mkfifo");
    assert!(st.success(), "mkfifo 실패");
    // 쓰기는 읽는 쪽이 열 때까지 막히므로 따로 돌린다.
    let mut args = vec!["--annex", "--out", "fifo_out"];
    let fifo_s = fifo.to_str().unwrap().to_string();
    args.push(&fifo_s);
    let child = Command::new(bin())
        .args(&args)
        .current_dir(t.dir())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .spawn()
        .expect("klaw-resolve 실행");
    let mut w = fs::OpenOptions::new()
        .write(true)
        .open(&fifo)
        .expect("FIFO 열기");
    w.write_all(body.as_bytes()).expect("FIFO 쓰기");
    drop(w);
    let o = child.wait_with_output().expect("종료 코드");
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(read(&t.path("fifo_out/refs.jsonl")), want);
}

#[test]
fn output_that_is_also_the_input_is_refused_and_the_input_survives() {
    // 예전에는 1차 패스 뒤 출력 파일을 절삭해 빈 성공으로 끝났다 (#762).
    let t = Tmp::new("overlap");
    fs::create_dir_all(t.path("out")).unwrap();
    let body = wrapped_corpus();
    let input = t.write("out/refs.jsonl", &body);
    let o = resolve(t.dir(), &[input.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(stderr(&o).contains("같은 파일"), "{}", stderr(&o));
    assert_eq!(read(&input), body, "입력이 절삭됐다");
    // 다른 산출물도 만들지 않는다.
    assert!(!t.path("out/deleg.jsonl").exists());
}

#[test]
fn failed_run_keeps_previous_outputs_and_leaves_no_partial_files() {
    let t = Tmp::new("atomic");
    let good = t.write("good.jsonl", &wrapped_corpus());
    let o = resolve(t.dir(), &[good.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    let before: Vec<String> = ["refs", "deleg", "junyong", "annex"]
        .iter()
        .map(|n| read(&t.path(&format!("out/{}.jsonl", n))))
        .collect();

    // 2번째 창에서야 드러날 스키마 오류: 1차 읽기가 먼저 잡고, 산출물은 건드리지 않는다.
    let mut bad = wrapped_corpus();
    bad.push_str(r#"{"id":"Z","name":"깨짐","context":false,"articles":[{"code":1000}]}"#);
    bad.push('\n');
    let broken = t.write("broken.jsonl", &bad);
    let o = resolve(t.dir(), &[broken.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(stderr(&o).contains("broken.jsonl:4:"), "{}", stderr(&o));
    let after: Vec<String> = ["refs", "deleg", "junyong", "annex"]
        .iter()
        .map(|n| read(&t.path(&format!("out/{}.jsonl", n))))
        .collect();
    assert_eq!(before, after, "이전 산출물이 바뀌었다");
    let leftovers: Vec<String> = fs::read_dir(t.path("out"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "임시 파일이 남았다: {:?}", leftovers);
}

#[test]
fn shape_is_decided_per_file_so_a_blank_first_file_does_not_force_bare() {
    // 예전에는 첫 파일의 첫 줄로 전체 꼴을 정해, 빈 파일 뒤의 래퍼 줄을 맨 법령으로 읽다 죽었다 (#762).
    let t = Tmp::new("shape");
    let empty = t.write("empty.jsonl", "\n\n");
    let body = t.write("laws.jsonl", &wrapped_corpus());
    let o = resolve(t.dir(), &[empty.to_str().unwrap(), body.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(read(&t.path("out/refs.jsonl")).lines().count(), 2);
}

#[test]
fn mixed_shape_inside_one_file_is_refused_with_the_file_and_line() {
    let t = Tmp::new("mixed");
    let mut body = wrapped(LAWS[0]);
    body.push('\n');
    body.push_str(LAWS[1]);
    body.push('\n');
    let input = t.write("mixed.jsonl", &body);
    let o = resolve(t.dir(), &[input.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    let err = stderr(&o);
    assert!(err.contains("mixed.jsonl:2:"), "{}", err);
    assert!(err.contains("꼴이 섞인 입력"), "{}", err);
    assert!(!t.path("out/refs.jsonl").exists(), "산출물을 만들었다");
}

#[test]
fn error_line_with_a_broken_law_is_skipped_and_null_law_is_skipped() {
    // `err` 를 `law` 보다 먼저 보므로, 오류 줄의 law 가 부분 형태여도 전체가 죽지 않는다 (#762).
    let t = Tmp::new("errline");
    let mut body = wrapped(LAWS[0]);
    body.push('\n');
    body.push_str(r#"{"file":"broken.xml","law":{"id":"BROKEN","articles":[{"code":1000}]},"err":"줄 7: 끊김"}"#);
    body.push('\n');
    body.push_str(r#"{"file":"none.xml","law":null,"err":null}"#);
    body.push('\n');
    let input = t.write("err.jsonl", &body);
    let o = resolve(t.dir(), &[input.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(read(&t.path("out/refs.jsonl")).lines().count(), 1);
    assert!(stderr(&o).contains("법령 1 (풀 대상 1)"), "{}", stderr(&o));
}

#[test]
fn option_value_cannot_be_swallowed_and_jobs_out_of_range_is_rejected() {
    let t = Tmp::new("args");
    let input = t.write("laws.jsonl", &wrapped_corpus());
    let inp = input.to_str().unwrap().to_string();

    // `--out --annex` 는 `--annex` 라는 디렉터리를 만들지 않는다.
    let o = run(t.dir(), &["--out", "--annex", &inp], None);
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    assert!(!t.path("--annex").exists(), "`--annex` 디렉터리를 만들었다");

    for args in [
        vec!["--out", "a", "--out", "b", &inp],
        vec!["--out", "a", "--jobs", "1", "--jobs", "2", &inp],
        vec!["--out", "a", "--jobs", "0", &inp],
        vec!["--out", "a", "--jobs", "99999999999", &inp],
        vec!["--out", "a", "-x", &inp],
    ] {
        let o = run(
            t.dir(),
            &args.iter().map(|s| *s).collect::<Vec<&str>>(),
            None,
        );
        assert_eq!(o.status.code(), Some(2), "{:?}: {}", args, stderr(&o));
    }
}

#[test]
fn output_slot_that_is_a_directory_is_refused_before_any_file_is_written() {
    let t = Tmp::new("outdir");
    let input = t.write("laws.jsonl", &wrapped_corpus());
    fs::create_dir_all(t.path("out/junyong.jsonl")).unwrap();
    let o = resolve(t.dir(), &[input.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(stderr(&o).contains("디렉터리"), "{}", stderr(&o));
    // refs.jsonl 은 절삭되지도 만들어지지도 않는다.
    assert!(!t.path("out/refs.jsonl").exists());
}

#[test]
fn probe_reports_a_bad_line_instead_of_panicking() {
    let t = Tmp::new("probe");
    let o = run(t.dir(), &["probe"], Some(b"not json\n"));
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(stderr(&o).contains("1번째 줄"), "{}", stderr(&o));
    // 정상 줄은 그대로 맞춤을 낸다.
    let o = run(t.dir(), &["probe"], Some("\"제5조에 따른다\"\n".as_bytes()));
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(String::from_utf8_lossy(&o.stdout).contains("\"cite\""));
}

#[test]
fn listing_the_same_input_twice_drops_the_second_copy() {
    // 같은 파일을 두 번 나열하면 두 번째 사본은 이미 본 (id, kind) 라 빠진다(의도). 병합이 아니다.
    let t = Tmp::new("twice");
    let input = t.write("laws.jsonl", &wrapped_corpus());
    let one = resolve(t.dir(), &[input.to_str().unwrap()]);
    assert!(one.status.success(), "{}", stderr(&one));
    let want = read(&t.path("out/refs.jsonl"));
    let two = resolve(t.dir(), &[input.to_str().unwrap(), input.to_str().unwrap()]);
    assert!(two.status.success(), "{}", stderr(&two));
    assert_eq!(read(&t.path("out/refs.jsonl")), want);
}

#[test]
fn bom_and_crlf_and_missing_final_newline_are_read() {
    // 입력 생산자가 붙일 수 있는 것들: 첫 줄 BOM, CRLF, 마지막 줄 개행 없음 (#762).
    let t = Tmp::new("bom");
    let plain = t.write("plain.jsonl", &wrapped_corpus());
    let o = resolve(t.dir(), &[plain.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    let want = read(&t.path("out/refs.jsonl"));

    let body = format!("\u{feff}{}", wrapped_corpus().replace('\n', "\r\n"));
    let body = body.trim_end_matches("\r\n").to_string();
    let bom = t.write("bom.jsonl", &body);
    let o = resolve(t.dir(), &[bom.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(read(&t.path("out/refs.jsonl")), want);
}

#[test]
fn bare_law_line_with_law_and_err_fields_is_not_read_as_a_wrapper() {
    // 원본 법령 줄에 `law`·`err` 칸이 함께 있어도 바깥 법령을 읽는다(래퍼로 오판해 버리지 않는다).
    let t = Tmp::new("rawlawerr");
    let body = format!(
        "{{\"law\":null,\"err\":null,{}}}\n",
        LAWS[0].trim_start_matches('{').trim_end_matches('}')
    );
    let input = t.write("raw.jsonl", &body);
    let o = resolve(t.dir(), &[input.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert_eq!(read(&t.path("out/refs.jsonl")).lines().count(), 1);
    assert!(stderr(&o).contains("법령 1 (풀 대상 1)"), "{}", stderr(&o));
}

#[test]
fn context_key_typo_is_rejected_instead_of_unmarking_context_law() {
    // `contex: true` 오타는 모르는 칸으로 버려져 문맥 전용 법령이 풀 대상으로 바뀌면 안 된다 (#21).
    let t = Tmp::new("contex");
    let full = LAWS[1].replace(
        "{\"code\":1000,\"deleted\":false}",
        "{\"code\":1000,\"deleted\":false,\"text\":\"제1조(본문) 본문\",\"paras\":[]}",
    );
    let typo = full.replace("\"context\"", "\"contex\"");
    let body = format!("{}\n{}\n", wrapped(&typo), wrapped(LAWS[2]));
    let input = t.write("laws.jsonl", &body);
    let o = resolve(t.dir(), &[input.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(stderr(&o).contains("contex"), "{}", stderr(&o));
    assert!(stderr(&o).contains("context"), "{}", stderr(&o));

    // 양성 대조: 바른 `context: true` 와 생산자 칸(`expiry` 등)은 그대로 통과한다.
    let ok_law = full.replace(
        "\"articles\"",
        "\"expiry\":null,\"annexes\":[],\"articles\"",
    );
    let body = format!("{}\n{}\n", wrapped(&ok_law), wrapped(LAWS[2]));
    let input = t.write("ok.jsonl", &body);
    let o = resolve(t.dir(), &[input.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));

    // 깊은 중첩(50,000) 모르는 칸도 abort 없이 건너뛰고, 그 뒤 오타 키는 거부한다 (#21 blk-1).
    let deep = "[".repeat(50_000) + &"]".repeat(50_000);
    let deep_ok = LAWS[2].replace("\"articles\"", &format!("\"junk\":{},\"articles\"", deep));
    let input = t.write("deep.jsonl", &format!("{}\n", wrapped(&deep_ok)));
    let o = resolve(t.dir(), &[input.to_str().unwrap()]);
    assert!(o.status.success(), "{}", stderr(&o));
    // 오타 키는 깊은 값 뒤에 둔다(앞에 두면 깊은 값을 건너뛰기 전에 거부돼 경로를 안 지난다).
    let deep_typo = deep_ok.replace("\"articles\"", "\"contex\":true,\"articles\"");
    let junk_bracket = LAWS[2].replace(
        "\"articles\"",
        "\"junk\":[\"a]b\"],\"contex\":true,\"articles\"",
    );
    let input = t.write(
        "junk_bracket.jsonl",
        &format!("{}\n", wrapped(&junk_bracket)),
    );
    let o = resolve(t.dir(), &[input.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(stderr(&o).contains("contex"), "{}", stderr(&o));
    let input = t.write("deep_typo.jsonl", &format!("{}\n", wrapped(&deep_typo)));
    let o = resolve(t.dir(), &[input.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(stderr(&o).contains("contex"), "{}", stderr(&o));
}
