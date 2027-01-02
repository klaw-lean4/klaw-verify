//! klaw-check CLI 경계 시험 (#766).
//!
//! 이슈 #766 이 지적한 침묵 소실·변형·프로세스 붕괴를 실행 경계에서 확인한다.
//! 모든 시험은 실제 바이너리를 띄워 종료 코드·표준 오류·산출물 파일을 본다.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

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

/// 기준 법령 한 벌: 제1조·제2조.
const LAW: &str = concat!(
    r#"{"id":"L1","name":"가시험법","effective":"20260101","articles":["#,
    r#"{"code":1000,"text":"제1조(목적) 이 법은 시험을 목적으로 한다."},"#,
    r#"{"code":2000,"text":"제2조(적용) 제1조에 따른다."}]}"#,
    "\n"
);
/// 제2조 → 제1조 인용 한 줄.
const REF: &str = concat!(
    r#"{"src":"L1","src_name":"가시험법","src_art":2000,"src_para":0,"src_item":0,"#,
    r#""dst":"L1","dst_art":1000,"dst_para":0,"dst_item":0,"quote":"제1조","alts":null}"#,
    "\n"
);

/// 읽은 것으로 세는 최소 결정례: 주문·전문이 하나도 없는 XML 은 `detc_seen` 에
/// 들지 않는다 (#24, INV-03).
const DETC_OK: &str = "<DetcService><사건번호>2024헌바1</사건번호><주문>가시험법 제1조는 헌법에 위반되지 아니한다.</주문></DetcService>";

/// 필수 입력 0건 오류(#24)를 피하는 중립 위임 행: 총리령 위임은 검사 대상이 아니다.
const DELEG: &str = concat!(
    r#"{"law":"L1","law_name":"가시험법","art":1000,"para":0,"to":"총리령","quote":"총리령으로 정한다"}"#,
    "\n"
);
/// 중립 인용 행: 외부 인용이라 법령 집합과 무관하게 결함을 내지 않는다.
const REF_EXTERNAL: &str = concat!(
    r#"{"src":"L1","src_name":"가시험법","src_art":1000,"src_para":0,"src_item":0,"#,
    r#""dst":null,"dst_name":"외부법령","dst_art":1000,"dst_para":0,"dst_item":0,"quote":"외부법령 제1조"}"#,
    "\n"
);

struct Case {
    dir: PathBuf,
}

impl Case {
    fn new(name: &str) -> Case {
        let dir = std::env::temp_dir().join(format!(
            "klaw-check-766-{}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst),
            name
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Case { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn s(&self, name: &str) -> String {
        self.path(name).to_str().unwrap().to_string()
    }

    fn write(&self, name: &str, body: &str) -> String {
        let p = self.path(name);
        std::fs::write(&p, body).unwrap();
        p.to_str().unwrap().to_string()
    }

    fn mkdir(&self, name: &str) -> String {
        let p = self.path(name);
        std::fs::create_dir_all(&p).unwrap();
        p.to_str().unwrap().to_string()
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap_or_default()
    }

    fn run(&self, args: &[String]) -> Output {
        Command::new(find_or_build_bin("klaw-check"))
            .arg("check")
            .args(args)
            .output()
            .unwrap()
    }

    /// 필수 인자 한 벌(법령·인용·위임·준용색인·결함출력).
    fn base(&self) -> Vec<String> {
        vec![
            "--laws".into(),
            self.write("laws.jsonl", LAW),
            "--refs".into(),
            self.write("refs.jsonl", REF),
            "--deleg".into(),
            self.write("deleg.jsonl", DELEG),
            "--junyong-idx".into(),
            self.write("jidx.txt", ""),
            "--faults-out".into(),
            self.s("faults.jsonl"),
        ]
    }
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn arg(args: &mut Vec<String>, k: &str, v: &str) {
    args.push(k.into());
    args.push(v.into());
}

fn stats(c: &Case) -> String {
    c.read("s.json")
}

fn with_stats(mut args: Vec<String>, c: &Case) -> Vec<String> {
    arg(&mut args, "--stats-out", &c.s("s.json"));
    args
}

// ------------------------------------------------------------ 1. 출력 = 입력

#[test]
fn faults_out_equal_to_refs_input_is_refused_and_input_kept() {
    let c = Case::new("faults_eq_refs");
    let refs = c.write("refs.jsonl", REF);
    let laws = c.write("laws.jsonl", LAW);
    let deleg = c.write("deleg.jsonl", DELEG);
    let jidx = c.write("jidx.txt", "");
    let o = c.run(&[
        "--laws".into(),
        laws,
        "--refs".into(),
        refs.clone(),
        "--deleg".into(),
        deleg,
        "--junyong-idx".into(),
        jidx,
        "--faults-out".into(),
        refs.clone(),
    ]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("같은 파일"), "{}", stderr(&o));
    assert_eq!(
        std::fs::read_to_string(&refs).unwrap(),
        REF,
        "인용 입력이 절삭되면 안 된다"
    );
}

#[test]
fn stats_out_equal_to_laws_input_is_refused_and_laws_kept() {
    let c = Case::new("stats_eq_laws");
    let mut args = c.base();
    let laws = c.s("laws.jsonl");
    arg(&mut args, "--stats-out", &laws);
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("같은 파일"), "{}", stderr(&o));
    assert_eq!(std::fs::read_to_string(c.path("laws.jsonl")).unwrap(), LAW);
}

#[test]
fn refs_out_and_ok_out_must_differ() {
    let c = Case::new("refs_eq_ok");
    let mut args = c.base();
    arg(&mut args, "--refs-out", &c.s("both.jsonl"));
    arg(&mut args, "--ok-out", &c.s("both.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("같은 파일"), "{}", stderr(&o));
    assert!(!c.path("both.jsonl").exists());
}

#[test]
fn failure_mid_run_keeps_previous_outputs_and_stats() {
    let c = Case::new("stale_outputs");
    let refs = c.write("refs.jsonl", &format!("{REF}{REF}not json\n"));
    let laws = c.write("laws.jsonl", LAW);
    let deleg = c.write("deleg.jsonl", DELEG);
    let jidx = c.write("jidx.txt", "");
    c.write("faults.jsonl", "{\"old\":true}\n");
    c.write("s.json", "{\"laws\": 99}\n");
    let o = c.run(&[
        "--laws".into(),
        laws,
        "--refs".into(),
        refs,
        "--deleg".into(),
        deleg,
        "--junyong-idx".into(),
        jidx,
        "--faults-out".into(),
        c.s("faults.jsonl"),
        "--stats-out".into(),
        c.s("s.json"),
    ]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert_eq!(
        c.read("faults.jsonl"),
        "{\"old\":true}\n",
        "실패한 실행이 이전 결함 산출물을 지우면 안 된다"
    );
    assert_eq!(
        c.read("s.json"),
        "{\"laws\": 99}\n",
        "실패한 실행이 낡은 통계를 새 통계로 바꾸면 안 된다"
    );
    // 임시 파일이 남지 않는다
    let leftovers: Vec<_> = std::fs::read_dir(&c.dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("klaw-check-") && n.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "임시 파일이 남았다: {leftovers:?}");
}

#[test]
fn success_writes_outputs_atomically() {
    let c = Case::new("success_outputs");
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--refs-out", &c.s("refs2.jsonl"));
    arg(&mut args, "--ok-out", &c.s("ok.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(c.read("faults.jsonl"), "");
    for f in ["refs2.jsonl", "ok.jsonl"] {
        let got = c.read(f);
        assert!(got.contains("\"status\": \"ok\""), "{f}: {got}");
        assert_eq!(got.lines().count(), 1, "{f}: {got}");
    }
    assert!(stats(&c).contains("\"refs\": 1"), "{}", stats(&c));
}

// ------------------------------------------------------------ 2. 빈 입력·detc

#[test]
fn empty_laws_input_is_an_error() {
    let c = Case::new("empty_laws");
    let empty = c.write("empty.jsonl", "");
    let o = c.run(&[
        "--laws".into(),
        empty.clone(),
        "--refs".into(),
        empty.clone(),
        "--deleg".into(),
        empty.clone(),
        "--junyong-idx".into(),
        empty,
        "--faults-out".into(),
        c.s("faults.jsonl"),
    ]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("0건"), "{}", stderr(&o));
}

#[test]
fn missing_detc_directory_is_an_error() {
    let c = Case::new("missing_detc");
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--detc", &c.s("nodir"));
    arg(&mut args, "--snapshot", "20260101");
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("--detc"), "{}", stderr(&o));
}

#[test]
fn detc_with_empty_item_is_an_error() {
    let c = Case::new("detc_empty_item");
    let dir = c.mkdir("d");
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--detc", &format!("{dir},,"));
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("빈 항목"), "{}", stderr(&o));
}

#[test]
fn snapshot_needs_detc_and_must_be_a_date() {
    let c = Case::new("snapshot");
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--snapshot", "20260101");
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("--detc"), "{}", stderr(&o));

    let dir = c.mkdir("d");
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--detc", &dir);
    arg(&mut args, "--snapshot", "garbage");
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("--snapshot"), "{}", stderr(&o));
}

#[test]
fn duplicate_detc_directory_is_counted_once() {
    let c = Case::new("detc_dup_dir");
    let dir = c.mkdir("d");
    std::fs::write(Path::new(&dir).join("a.xml"), DETC_OK).unwrap();
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--detc", &format!("{dir},{dir}"));
    arg(&mut args, "--snapshot", "20260101");
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let st = stats(&c);
    assert!(st.contains("\"detc_seen\": 1"), "{st}");
}

#[cfg(unix)]
#[test]
fn detc_directory_alias_is_counted_once() {
    let c = Case::new("detc_alias");
    let dir = c.mkdir("d");
    std::fs::write(Path::new(&dir).join("a.xml"), DETC_OK).unwrap();
    let alias = c.path("alias");
    std::os::unix::fs::symlink(&dir, &alias).unwrap();
    let mut args = with_stats(c.base(), &c);
    arg(
        &mut args,
        "--detc",
        &format!("{dir},{}", alias.to_str().unwrap()),
    );
    arg(&mut args, "--snapshot", "20260101");
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let st = stats(&c);
    assert!(st.contains("\"detc_seen\": 1"), "{st}");
    assert!(st.contains("\"detc_dup_dirs\": 1"), "{st}");
}

#[test]
fn unreadable_detc_files_are_reported_in_stats() {
    let c = Case::new("detc_unreadable");
    let dir = c.mkdir("d");
    let d = Path::new(&dir);
    std::fs::write(d.join("ok.xml"), DETC_OK).unwrap();
    std::fs::write(d.join("broken.xml"), "<NotXML").unwrap();
    std::fs::write(d.join("binary.xml"), [0xff, 0xfe, 0x00]).unwrap();
    std::fs::write(d.join(".hidden.xml"), "<root/>").unwrap();
    std::fs::write(d.join("UP.XML"), "<root/>").unwrap();
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--detc", &dir);
    arg(&mut args, "--snapshot", "20260101");
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let st = stats(&c);
    assert!(st.contains("\"detc_seen\": 1"), "{st}");
    assert!(st.contains("\"detc_unreadable\": 2"), "{st}");
    assert!(st.contains("\"detc_skipped\": 2"), "{st}");
    assert!(stderr(&o).contains("읽지 못했"), "{}", stderr(&o));
}

#[test]
fn detc_directory_of_fieldless_xml_is_an_error() {
    // 주문·전문 없는 XML 만 있으면 읽은 결정례가 0건이라 공허 통과하지 않는다 (#24).
    let c = Case::new("detc_fieldless");
    let dir = c.mkdir("d");
    let d = Path::new(&dir);
    std::fs::write(d.join("wrong.xml"), "<root><bar>본문</bar></root>").unwrap();
    std::fs::write(
        d.join("case_only.xml"),
        "<DetcService><사건번호>2024헌바1</사건번호></DetcService>",
    )
    .unwrap();
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--detc", &dir);
    arg(&mut args, "--snapshot", "20260101");
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(
        stderr(&o).contains("읽은 헌재결정례가 0건"),
        "{}",
        stderr(&o)
    );

    // 대조 양성: 주문 있는 결정례가 하나라도 있으면 성공하고 나머지는 unreadable 로 남는다.
    std::fs::write(d.join("ok.xml"), DETC_OK).unwrap();
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let st = stats(&c);
    assert!(st.contains("\"detc_seen\": 1"), "{st}");
    assert!(st.contains("\"detc_unreadable\": 2"), "{st}");
}

#[test]
fn prec_and_expc_directories_of_zero_seen_xml_are_errors() {
    // #24 (#164 후속): --prec 와 --expc 도 디렉터리별 읽은 건수가 0건이면
    // --detc 와 같이 종료 코드 2 로 멈춰 공허 통과를 막는다(INV-03).
    // 1. --prec 음성: 판결 내용 없는 XML 만 있으면 오류다.
    let c_prec = Case::new("prec_fieldless");
    let pdir = c_prec.mkdir("p");
    let pd = Path::new(&pdir);
    std::fs::write(pd.join("wrong.xml"), "<root><bar>본문</bar></root>").unwrap();
    std::fs::write(
        pd.join("case_only.xml"),
        "<PrecService><사건번호>2024다1</사건번호><법원명>대법원</법원명></PrecService>",
    )
    .unwrap();
    let mut pargs = with_stats(c_prec.base(), &c_prec);
    arg(&mut pargs, "--prec", &pdir);
    let o = c_prec.run(&pargs);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(
        stderr(&o).contains("--prec: 읽은 대법원판례가 0건"),
        "{}",
        stderr(&o)
    );

    // --prec 대조 양성: 판결 내용 섹션이 있는 판례가 하나라도 있으면 성공한다.
    std::fs::write(
        pd.join("ok.xml"),
        "<PrecService><사건번호>2024다2</사건번호><법원명>대법원</법원명><판결요지>요지를 적는다.</판결요지></PrecService>",
    )
    .unwrap();
    let o = c_prec.run(&pargs);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let pst = stats(&c_prec);
    assert!(pst.contains("\"prec_seen\": 1"), "{pst}");
    assert!(pst.contains("\"prec_unreadable\": 2"), "{pst}");

    // 서로소 디렉터리를 함께 줘도 빈 두 번째 디렉터리가 첫 디렉터리의 seen 에 가려지지 않는다.
    let pempty = c_prec.mkdir("p_empty");
    let mut pargs_multi = with_stats(c_prec.base(), &c_prec);
    arg(&mut pargs_multi, "--prec", &format!("{pdir},{pempty}"));
    let o_multi = c_prec.run(&pargs_multi);
    assert_eq!(code(&o_multi), 2, "{}", stderr(&o_multi));
    assert!(
        stderr(&o_multi).contains("--prec: 읽은 대법원판례가 0건"),
        "{}",
        stderr(&o_multi)
    );

    // 2. --expc 음성: 회답·이유 없는 XML 만 있으면 오류다.
    let c_expc = Case::new("expc_fieldless");
    let edir = c_expc.mkdir("e");
    let ed = Path::new(&edir);
    std::fs::write(ed.join("wrong.xml"), "<root><bar>본문</bar></root>").unwrap();
    std::fs::write(
        ed.join("jirui_only.xml"),
        "<ExpcService><안건번호>24-0001</안건번호><질의요지>질의만 있음</질의요지></ExpcService>",
    )
    .unwrap();
    let mut eargs = with_stats(c_expc.base(), &c_expc);
    arg(&mut eargs, "--expc", &edir);
    let o = c_expc.run(&eargs);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(
        stderr(&o).contains("--expc: 읽은 유권해석이 0건"),
        "{}",
        stderr(&o)
    );

    // --expc 대조 양성: 회답이 있는 유권해석이 하나라도 있으면 성공한다.
    std::fs::write(
        ed.join("ok.xml"),
        "<ExpcService><안건번호>24-0002</안건번호><회답>회답 본문이다.</회답></ExpcService>",
    )
    .unwrap();
    let o = c_expc.run(&eargs);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let est = stats(&c_expc);
    assert!(est.contains("\"expc_seen\": 1"), "{est}");
    assert!(est.contains("\"expc_unreadable\": 2"), "{est}");

    let eempty = c_expc.mkdir("e_empty");
    let mut eargs_multi = with_stats(c_expc.base(), &c_expc);
    arg(&mut eargs_multi, "--expc", &format!("{edir},{eempty}"));
    let o_multi = c_expc.run(&eargs_multi);
    assert_eq!(code(&o_multi), 2, "{}", stderr(&o_multi));
    assert!(
        stderr(&o_multi).contains("--expc: 읽은 유권해석이 0건"),
        "{}",
        stderr(&o_multi)
    );
}

// ------------------------------------------------------------ 3. 인자 경계

#[test]
fn duplicate_option_is_an_error() {
    let c = Case::new("dup_opt");
    let other = c.write("other.jsonl", &LAW.replace("\"L1\"", "\"L2\""));
    let mut args = c.base();
    arg(&mut args, "--laws", &other);
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("두 번"), "{}", stderr(&o));
}

#[test]
fn wrapped_and_plain_together_is_an_error() {
    let c = Case::new("wrapped_plain");
    let mut args = c.base();
    args.push("--laws-wrapped".into());
    args.push("--laws-plain".into());
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("두 번"), "{}", stderr(&o));
}

#[test]
fn option_value_is_not_eaten_by_next_option() {
    let c = Case::new("eat_opt");
    let args = vec!["--laws".to_string(), "--refs".into()];
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("값이 없다"), "{}", stderr(&o));
}

#[test]
fn jobs_range_is_checked() {
    let c = Case::new("jobs");
    for j in ["0", "999999999"] {
        let mut args = c.base();
        arg(&mut args, "--jobs", j);
        let o = c.run(&args);
        assert_eq!(code(&o), 2, "--jobs {j}: {}", stderr(&o));
        assert!(stderr(&o).contains("--jobs"), "{}", stderr(&o));
    }
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--jobs", "2");
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
}

#[test]
fn date_with_stray_separators_is_an_error() {
    let c = Case::new("date");
    for d in ["2 0 2 6 0 1 0 2", "2026--01--02", "2026.01.02"] {
        let mut args = c.base();
        arg(&mut args, "--date", d);
        let o = c.run(&args);
        assert_eq!(code(&o), 2, "--date {d}: {}", stderr(&o));
    }
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--date", "2026-01-02");
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
}

#[cfg(unix)]
#[test]
fn non_utf8_argument_is_an_error_not_a_panic() {
    use std::os::unix::ffi::OsStrExt;
    let c = Case::new("non_utf8");
    let mut args: Vec<std::ffi::OsString> = c.base().into_iter().map(Into::into).collect();
    args.push("--annex".into());
    args.push(std::ffi::OsStr::from_bytes(b"\xff\xfe").to_os_string());
    let o = Command::new(find_or_build_bin("klaw-check"))
        .arg("check")
        .args(&args)
        .output()
        .unwrap();
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(!stderr(&o).contains("panicked"), "{}", stderr(&o));
}

// ------------------------------------------------------------ 4. wrapped 꼴

#[test]
fn wrapped_line_without_err_key_is_detected_per_line() {
    let c = Case::new("wrapped_auto");
    let laws = c.write(
        "wrapped.jsonl",
        concat!(
            r#"{"file":"a.xml","law":{"id":"L1","name":"가시험법","articles":["#,
            r#"{"code":1000,"text":"제1조(목적) 이 법은 시험을 목적으로 한다."}]}}"#,
            "\n"
        ),
    );
    let empty = c.write("empty.jsonl", "");
    let refs_neutral = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let mut args = with_stats(vec!["--laws".into(), laws], &c);
    arg(&mut args, "--refs", &refs_neutral);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(stats(&c).contains("\"laws\": 1"), "{}", stats(&c));
}

#[test]
fn plain_line_with_law_key_needs_explicit_flag() {
    let c = Case::new("plain_with_law");
    let body = concat!(
        r#"{"id":"L1","name":"가시험법","law":"x","err":null,"articles":["#,
        r#"{"code":1000,"text":"제1조(목적) 이 법은 시험을 목적으로 한다."}]}"#,
        "\n"
    );
    let empty = c.write("empty.jsonl", "");
    let refs_neutral = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let build = |extra: &[&str]| -> Vec<String> {
        let mut args = vec!["--laws".to_string(), c.s("mixed.jsonl")];
        for e in extra {
            args.push((*e).to_string());
        }
        arg(&mut args, "--refs", &refs_neutral);
        arg(&mut args, "--deleg", &deleg_neutral);
        arg(&mut args, "--junyong-idx", &empty);
        arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
        with_stats(args, &c)
    };
    c.write("mixed.jsonl", body);
    let o = c.run(&build(&[]));
    assert_eq!(
        code(&o),
        2,
        "가릴 수 없는 줄은 명시 옵션을 요구해야 한다: {}",
        stderr(&o)
    );
    c.write("mixed.jsonl", body);
    let o = c.run(&build(&["--laws-plain"]));
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(stats(&c).contains("\"laws\": 1"), "{}", stats(&c));
}

#[test]
fn wrapped_line_with_empty_err_and_null_law_is_an_error() {
    let c = Case::new("wrapped_empty");
    let laws = c.write(
        "w.jsonl",
        "{\"file\":\"a.xml\",\"err\":\"   \",\"law\":null}\n",
    );
    let empty = c.write("empty.jsonl", "");
    let refs_neutral = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let mut args = vec!["--laws".to_string(), laws, "--laws-wrapped".into()];
    arg(&mut args, "--refs", &refs_neutral);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("err 도 law 도 없다"), "{}", stderr(&o));
}

#[test]
fn falsy_nonstring_err_is_not_a_law_error() {
    let c = Case::new("wrapped_err0");
    let laws = c.write(
        "w.jsonl",
        concat!(
            r#"{"file":"a.xml","err":0,"law":{"id":"L1","name":"가시험법","articles":["#,
            r#"{"code":1000,"text":"제1조(목적) 이 법은 시험을 목적으로 한다."}]}}"#,
            "\n"
        ),
    );
    let empty = c.write("empty.jsonl", "");
    let refs_neutral = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let mut args = with_stats(
        vec!["--laws".to_string(), laws, "--laws-wrapped".into()],
        &c,
    );
    arg(&mut args, "--refs", &refs_neutral);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
}

#[test]
fn law_without_articles_is_an_error() {
    let c = Case::new("no_articles");
    let laws = c.write(
        "l.jsonl",
        "{\"id\":\"L1\",\"name\":\"가시험법\",\"artikles\":[]}\n",
    );
    let empty = c.write("empty.jsonl", "");
    let refs_neutral = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let mut args = vec!["--laws".to_string(), laws];
    arg(&mut args, "--refs", &refs_neutral);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("articles"), "{}", stderr(&o));
}

#[test]
fn duplicate_law_id_is_reported() {
    let c = Case::new("dup_law_id");
    let laws = c.write("l.jsonl", &format!("{LAW}{LAW}"));
    let empty = c.write("empty.jsonl", "");
    let refs_neutral = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let mut args = with_stats(vec!["--laws".to_string(), laws], &c);
    arg(&mut args, "--refs", &refs_neutral);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stats(&c).contains("\"laws_duplicate_ids\": 1"),
        "{}",
        stats(&c)
    );
    assert!(stderr(&o).contains("중복"), "{}", stderr(&o));
}

#[test]
fn duplicate_law_name_is_reported() {
    // #24: 같은 정규화 이름의 서로 다른 법령이 둘이면 이름 조회는 나중 것이
    // 차지하는데, 그 충돌이 어디에도 남지 않아 위임·대안 해소가 침묵으로
    // 나중 법령으로 갔다. 중복 ID 와 같이 경고와 통계에 남겨야 한다.
    let c = Case::new("dup_law_name");
    let law2 = LAW.replace("\"id\":\"L1\"", "\"id\":\"L2\"");
    let laws = c.write("l.jsonl", &format!("{LAW}{law2}"));
    let empty = c.write("empty.jsonl", "");
    let refs_neutral = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let mut args = with_stats(vec!["--laws".to_string(), laws], &c);
    arg(&mut args, "--refs", &refs_neutral);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stats(&c).contains("\"laws_duplicate_names\": 1"),
        "{}",
        stats(&c)
    );
    assert!(stderr(&o).contains("이름이 중복"), "{}", stderr(&o));
    // 음성 대조: 이름이 하나뿐이면 중복 이름은 0건이고 경고도 없다.
    let c2 = Case::new("dup_law_name_none");
    let laws2 = c2.write("l.jsonl", LAW);
    let empty2 = c2.write("empty.jsonl", "");
    let refs2 = c2.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg2 = c2.write("deleg_neutral.jsonl", DELEG);
    let mut args2 = with_stats(vec!["--laws".to_string(), laws2], &c2);
    arg(&mut args2, "--refs", &refs2);
    arg(&mut args2, "--deleg", &deleg2);
    arg(&mut args2, "--junyong-idx", &empty2);
    arg(&mut args2, "--faults-out", &c2.s("faults.jsonl"));
    let o2 = c2.run(&args2);
    assert_eq!(code(&o2), 0, "{}", stderr(&o2));
    assert!(
        stats(&c2).contains("\"laws_duplicate_names\": 0"),
        "{}",
        stats(&c2)
    );
    assert!(!stderr(&o2).contains("이름이 중복"), "{}", stderr(&o2));
}

#[test]
fn duplicate_ref_key_is_an_error() {
    let c = Case::new("dup_ref_key");
    let laws = c.write("laws.jsonl", LAW);
    let refs = c.write(
        "refs.jsonl",
        concat!(
            r#"{"src":"L1","src_name":"가시험법","src_art":2000,"src_para":0,"src_item":0,"#,
            r#""dst":"L1","dst":"L1","dst_art":1000,"dst_para":0,"dst_item":0,"quote":"제1조"}"#,
            "\n"
        ),
    );
    let empty = c.write("empty.jsonl", "");
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let mut args = vec!["--laws".to_string(), laws];
    arg(&mut args, "--refs", &refs);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("'dst'"), "{}", stderr(&o));
}

// ------------------------------------------------------------ 5~6. 참거짓·타입

#[test]
fn string_false_context_is_an_error() {
    let c = Case::new("context_str_false");
    let laws = c.write(
        "l.jsonl",
        concat!(
            r#"{"id":"L1","name":"가시험법","context":"false","articles":["#,
            r#"{"code":1000,"text":"제1조(목적) 하나."},{"code":1000,"text":"제1조(목적) 둘."}]}"#,
            "\n"
        ),
    );
    let empty = c.write("empty.jsonl", "");
    let refs_neutral = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let mut args = vec!["--laws".to_string(), laws];
    arg(&mut args, "--refs", &refs_neutral);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("참거짓"), "{}", stderr(&o));
}

#[test]
fn bool_and_negative_codes_are_errors() {
    let c = Case::new("bad_codes");
    let empty = c.write("empty.jsonl", "");
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    for (name, art) in [("bool", "true"), ("neg", "-99999999999999999999")] {
        let refs = c.write(
            &format!("refs_{name}.jsonl"),
            &format!(
                concat!(
                    r#"{{"src":"L1","src_name":"가시험법","src_art":2000,"src_para":0,"src_item":0,"#,
                    r#""dst":"L1","dst_art":{},"dst_para":0,"dst_item":0,"quote":"q"}}"#,
                    "\n"
                ),
                art
            ),
        );
        let mut args = vec!["--laws".to_string(), c.write("laws.jsonl", LAW)];
        arg(&mut args, "--refs", &refs);
        arg(&mut args, "--deleg", &deleg_neutral);
        arg(&mut args, "--junyong-idx", &empty);
        arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
        let o = c.run(&args);
        assert_eq!(code(&o), 2, "{name}: {}", stderr(&o));
    }
}

#[test]
fn numeric_src_is_an_error() {
    let c = Case::new("numeric_src");
    let laws = c.write("laws.jsonl", LAW);
    let refs = c.write(
        "refs.jsonl",
        concat!(
            r#"{"src":123,"src_name":"가시험법","src_art":2000,"src_para":0,"src_item":0,"#,
            r#""dst":"L1","dst_art":1000,"dst_para":0,"dst_item":0,"quote":"제1조"}"#,
            "\n"
        ),
    );
    let empty = c.write("empty.jsonl", "");
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let mut args = vec!["--laws".to_string(), laws];
    arg(&mut args, "--refs", &refs);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("src"), "{}", stderr(&o));
}

#[test]
fn addendum_date_array_is_an_error_not_a_panic() {
    let c = Case::new("addendum_date");
    let laws = c.write(
        "l.jsonl",
        concat!(
            r#"{"id":"L1","name":"가시험법","addendum":"제2조의 개정규정은 2026년 1월 1일부터 시행한다.","#,
            r#""addendum_date":[2026,1,1],"articles":["#,
            r#"{"code":1000,"text":"제1조(목적) 이 법은 시험을 목적으로 한다."},"#,
            r#"{"code":2000,"text":"제2조(적용) 제1조에 따른다."}]}"#,
            "\n"
        ),
    );
    let empty = c.write("empty.jsonl", "");
    let refs_neutral = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let mut args = vec!["--laws".to_string(), laws];
    arg(&mut args, "--refs", &refs_neutral);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(
        code(&o),
        2,
        "패닉(101)이 아니라 명시 오류여야 한다: {}",
        stderr(&o)
    );
    assert!(!stderr(&o).contains("panicked"), "{}", stderr(&o));
}

#[test]
fn junyong_idx_bom_and_duplicates_are_handled() {
    let c = Case::new("jidx_bom");
    let args = with_stats(c.base(), &c);
    // base() 가 jidx.txt 를 비워 두므로, 같은 경로에 BOM 붙은 내용을 다시 쓴다.
    c.write("jidx.txt", "\u{feff}0\n0\n");
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let st = stats(&c);
    assert!(st.contains("\"junyong\": 1"), "{st}");
    assert!(st.contains("\"junyong_idx_dups\": 1"), "{st}");
}

// ------------------------------------------------------------ 리뷰 지적 해소 (#804)

#[test]
fn empty_snapshot_is_an_error() {
    let c = Case::new("empty_snapshot");
    let dir = c.mkdir("d");
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--detc", &dir);
    arg(&mut args, "--snapshot", "");
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("--snapshot"), "{}", stderr(&o));
}

#[test]
fn nested_detc_directory_is_counted_once() {
    let c = Case::new("detc_nested");
    let dir = c.mkdir("d");
    let sub = Path::new(&dir).join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("a.xml"), DETC_OK).unwrap();
    // 자식을 먼저 줘도 부모에 포함되므로 한 번만 센다.
    let mut args = with_stats(c.base(), &c);
    arg(
        &mut args,
        "--detc",
        &format!("{},{}", sub.to_str().unwrap(), dir),
    );
    arg(&mut args, "--snapshot", "20260101");
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let st = stats(&c);
    assert!(st.contains("\"detc_seen\": 1"), "{st}");
    assert!(st.contains("\"detc_dup_dirs\": 1"), "{st}");
}

#[cfg(unix)]
#[test]
fn detc_fifo_xml_is_skipped_not_read() {
    let c = Case::new("detc_fifo");
    let dir = c.mkdir("d");
    let d = Path::new(&dir);
    std::fs::write(d.join("ok.xml"), DETC_OK).unwrap();
    let fifo = d.join("pipe.xml");
    let st = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(st.success());
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--detc", &dir);
    arg(&mut args, "--snapshot", "20260101");
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let s = stats(&c);
    assert!(s.contains("\"detc_seen\": 1"), "{s}");
    assert!(s.contains("\"detc_skipped\": 1"), "{s}");
}

#[test]
fn duplicate_law_key_is_an_error() {
    let c = Case::new("dup_law_key");
    let laws = c.write(
        "laws.jsonl",
        "{\"id\":\"L1\",\"id\":\"L2\",\"name\":\"가시험법\",\"articles\":[]}\n",
    );
    let empty = c.write("empty.jsonl", "");
    let refs_neutral = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let mut args = vec!["--laws".to_string(), laws];
    arg(&mut args, "--refs", &refs_neutral);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("두 번"), "{}", stderr(&o));
}

#[test]
fn stats_out_directory_keeps_previous_outputs() {
    let c = Case::new("stats_is_dir");
    c.write("faults.jsonl", "{\"old\":true}\n");
    let stats_dir = c.mkdir("s.json");
    let mut args = c.base();
    arg(&mut args, "--stats-out", &stats_dir);
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert_eq!(
        c.read("faults.jsonl"),
        "{\"old\":true}\n",
        "통계 확정 실패가 앞 산출물만 새것으로 바꾸면 안 된다"
    );
    assert!(c.path("s.json").is_dir(), "디렉터리를 옮겨 버리면 안 된다");
}

#[test]
fn refs_out_directory_keeps_previous_outputs_and_stats() {
    let c = Case::new("refs_is_dir");
    c.write("faults.jsonl", "{\"old\":true}\n");
    c.write("s.json", "{\"laws\": 99}\n");
    let refs_dir = c.mkdir("refs2.jsonl");
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--refs-out", &refs_dir);
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert_eq!(c.read("faults.jsonl"), "{\"old\":true}\n");
    assert_eq!(c.read("s.json"), "{\"laws\": 99}\n");
    assert!(
        c.path("refs2.jsonl").is_dir(),
        "디렉터리를 옮겨 버리면 안 된다"
    );
}

#[test]
fn external_ref_and_src_unit_types_are_checked() {
    let c = Case::new("external_ref_types");
    let empty = c.write("empty.jsonl", "");
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    for (name, bad_ref) in [
        (
            "ext_numeric_src",
            r#"{"src":123,"src_name":"가시험법","src_art":2000,"src_para":0,"src_item":0,"dst":null,"dst_art":1000,"dst_para":0,"dst_item":0,"quote":"타법 제1조"}"#,
        ),
        (
            "ext_bool_dst_art",
            r#"{"src":"L1","src_name":"가시험법","src_art":2000,"src_para":0,"src_item":0,"dst":null,"dst_art":true,"dst_para":0,"dst_item":0,"quote":"타법 제1조"}"#,
        ),
        (
            "ok_neg_src_art",
            r#"{"src":"L1","src_name":"가시험법","src_art":-1000,"src_para":0,"src_item":0,"dst":"L1","dst_art":1000,"dst_para":0,"dst_item":0,"quote":"제1조"}"#,
        ),
        (
            "str_false_same_law",
            r#"{"src":"L1","src_name":"가시험법","src_art":2000,"src_para":0,"src_item":0,"dst":"L1","dst_art":1000,"dst_para":0,"dst_item":0,"quote":"제1조","same_law":"false"}"#,
        ),
    ] {
        let refs = c.write(&format!("{name}.jsonl"), &format!("{bad_ref}\n"));
        let mut args = vec!["--laws".to_string(), c.write("laws.jsonl", LAW)];
        arg(&mut args, "--refs", &refs);
        arg(&mut args, "--deleg", &deleg_neutral);
        arg(&mut args, "--junyong-idx", &empty);
        arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
        let o = c.run(&args);
        assert_eq!(code(&o), 2, "{name}: {}", stderr(&o));
    }
}

#[test]
fn non_string_annex_and_deleg_to_are_errors() {
    let c = Case::new("annex_deleg_to");
    let annex = c.write(
        "annex.jsonl",
        "{\"law\":\"L1\",\"law_name\":\"가시험법\",\"art\":1000,\"para\":0,\"item\":0,\"kind\":1,\"annex\":1000,\"quote\":\"별표 1\",\"to\":123}\n",
    );
    let mut args = c.base();
    arg(&mut args, "--annex", &annex);
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("to"), "{}", stderr(&o));

    let deleg = c.write(
        "deleg_bad.jsonl",
        "{\"law\":\"L1\",\"law_name\":\"가시험법\",\"art\":1000,\"para\":0,\"to\":123,\"quote\":\"대통령령으로 정한다\"}\n",
    );
    let empty = c.write("empty.jsonl", "");
    let mut args = vec!["--laws".to_string(), c.write("laws.jsonl", LAW)];
    arg(&mut args, "--refs", &c.write("refs.jsonl", REF));
    arg(&mut args, "--deleg", &deleg);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(stderr(&o).contains("to"), "{}", stderr(&o));
}

#[test]
fn huge_eff_clause_n_and_non_object_expiry_are_errors() {
    let c = Case::new("eff_expiry_bounds");
    let empty = c.write("empty.jsonl", "");
    let refs_neutral = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg_neutral = c.write("deleg_neutral.jsonl", DELEG);
    let laws_huge_n = c.write(
        "huge_n.jsonl",
        concat!(
            r#"{"id":"L1","name":"가시험법","eff_clause":{"prom":[2026,1,1],"eff":[2026,1,2],"form":"elapsed","n":999999999999,"unit":"days"},"#,
            r#""articles":[{"code":1000,"text":"제1조(목적) 시험."}]}"#,
            "\n"
        ),
    );
    let mut args = vec!["--laws".to_string(), laws_huge_n];
    arg(&mut args, "--refs", &refs_neutral);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));

    let laws_bad_exp = c.write(
        "bad_exp.jsonl",
        concat!(
            r#"{"id":"L1","name":"가시험법","expiry":"false","#,
            r#""articles":[{"code":1000,"text":"제1조(목적) 시험."}]}"#,
            "\n"
        ),
    );
    let mut args = vec!["--laws".to_string(), laws_bad_exp];
    arg(&mut args, "--refs", &refs_neutral);
    arg(&mut args, "--deleg", &deleg_neutral);
    arg(&mut args, "--junyong-idx", &empty);
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
}

#[cfg(unix)]
#[test]
fn detc_broken_symlink_xml_is_counted_unreadable() {
    let c = Case::new("detc_broken_symlink");
    let dir = c.mkdir("d");
    let d = Path::new(&dir);
    std::fs::write(d.join("ok.xml"), DETC_OK).unwrap();
    std::os::unix::fs::symlink(d.join("missing_target.xml"), d.join("broken.xml")).unwrap();
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--detc", &dir);
    arg(&mut args, "--snapshot", "20260101");
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let s = stats(&c);
    assert!(s.contains("\"detc_seen\": 1"), "{s}");
    assert!(s.contains("\"detc_unreadable\": 1"), "{s}");
}

#[cfg(unix)]
#[test]
fn detc_link_duplicates_are_read_once_and_distinct_files_are_not_deduped() {
    // #24 (§5 잔여): 같은 파일을 가리키는 심볼릭 링크·하드 링크가 여럿이면 같은 결정례를
    // 여러 번 세고 결함도 중복으로 낸다. 파일 신원으로 접어 한 번만 읽고, 내용이 같아도
    // 서로 다른 파일은 각각 센다(INV-10 양성/음성).
    let c = Case::new("detc_link_dup");
    let dir = c.mkdir("d");
    let d = Path::new(&dir);
    // 가시험법 제1조를 위헌으로 선언하는 결정례 1건 -> 결함 1건.
    let body = "<결정례><사건번호>2024헌가1</사건번호><종국일자>20250115</종국일자><주문>가시험법 제1조는 헌법에 위반된다.</주문></결정례>";
    std::fs::write(d.join("a.xml"), body).unwrap();
    std::os::unix::fs::symlink(d.join("a.xml"), d.join("link.xml")).unwrap();
    std::fs::hard_link(d.join("a.xml"), d.join("hard.xml")).unwrap();
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--detc", &dir);
    arg(&mut args, "--snapshot", "20260101");
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let s = stats(&c);
    assert!(s.contains("\"detc_seen\": 1"), "{s}");
    assert!(s.contains("\"detc_faults\": 1"), "{s}");
    assert!(s.contains("\"detc_dup_files\": 2"), "{s}");
    assert!(s.contains("\"detc_unreadable\": 0"), "{s}");
    let faults = c.read("faults.jsonl");
    let n = faults
        .lines()
        .filter(|l| l.contains("unconstitutional"))
        .count();
    assert_eq!(n, 1, "링크 중복이 결함을 두 번 내면 안 된다: {faults}");
    assert!(
        stderr(&o).contains("같은 파일을 가리키는 링크가 2번"),
        "{}",
        stderr(&o)
    );

    // 음성 대조: 내용이 같아도 서로 다른 파일(다른 신원)은 접지 않는다.
    let c2 = Case::new("detc_same_content_two_files");
    let dir2 = c2.mkdir("d");
    let d2 = Path::new(&dir2);
    std::fs::write(d2.join("a.xml"), body).unwrap();
    std::fs::write(d2.join("b.xml"), body).unwrap();
    let mut args2 = with_stats(c2.base(), &c2);
    arg(&mut args2, "--detc", &dir2);
    arg(&mut args2, "--snapshot", "20260101");
    let o2 = c2.run(&args2);
    assert_eq!(code(&o2), 0, "{}", stderr(&o2));
    let s2 = stats(&c2);
    assert!(s2.contains("\"detc_seen\": 2"), "{s2}");
    assert!(s2.contains("\"detc_faults\": 2"), "{s2}");
    assert!(s2.contains("\"detc_dup_files\": 0"), "{s2}");
}

#[cfg(unix)]
#[test]
fn prec_and_expc_link_duplicates_are_counted_once() {
    // #24 (§5 잔여): 판례·유권해석 디렉터리에도 같은 파일 링크 접기를 적용한다.
    // 실제 결함이 나는 픽스처로 읽은 건수·결함 수가 링크 수만큼 늘지 않는지까지 단언한다 (validNB-2).
    let c = Case::new("prec_expc_link_dup");
    let laws_prec = c.write(
        "laws_prec.jsonl",
        concat!(
            r#"{"id":"L1","name":"가시험법","kind":"법률","effective":"20260101","base_date":"20240101","articles":[{"code":1000,"text":"제1조(목적) 목적이다."},{"code":2000,"text":"제2조(위임) 대통령령으로 정한다."}]}"#,
            "\n",
            r#"{"id":"D1","name":"가시험법 시행령","kind":"대통령령","effective":"20260101","base_date":"20240101","articles":[{"code":5000,"text":"제5조(한도) 초과 부담을 부과한다."},{"code":6000,"text":"제6조(절차) 개정 조항이다. <개정 2026. 2. 1.>"}]}"#,
            "\n"
        ),
    );
    let pdir = c.mkdir("p");
    let pd = Path::new(&pdir);
    let prec_body = r#"<PrecService><사건번호>2025두7777</사건번호><선고일자>2025. 8. 15.</선고일자>
        <판결요지>가시험법 시행령 제5조 및 같은 영 제6조 절차 규정은 모법인 가시험법 제2조의 위임범위를 일탈하여 무효이다.</판결요지></PrecService>"#;
    std::fs::write(pd.join("p.xml"), prec_body).unwrap();
    std::os::unix::fs::symlink(pd.join("p.xml"), pd.join("p_link.xml")).unwrap();
    std::fs::hard_link(pd.join("p.xml"), pd.join("p_hard.xml")).unwrap();
    let mut pargs = with_stats(c.base(), &c);
    let pl = pargs.iter().position(|x| x == "--laws").unwrap();
    pargs[pl + 1] = laws_prec;
    arg(&mut pargs, "--prec", &pdir);
    let o = c.run(&pargs);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let pst: serde_json::Value = serde_json::from_str(c.read("s.json").trim()).unwrap();
    assert_eq!(pst["prec_seen"], 1, "{pst}");
    assert_eq!(
        pst["prec_faults"], 2,
        "링크 중복이 결함을 여러 번 내면 안 된다: {pst}"
    );
    assert_eq!(pst["prec_dup_files"], 2, "{pst}");
    assert_eq!(pst["prec_unreadable"], 0, "{pst}");

    let laws_expc = c.write(
        "laws_expc.jsonl",
        concat!(
            r#"{"id":"L1","name":"가시험법","kind":"법률","doc":"eflaw","effective":"20260101","articles":[{"code":1000,"text":"제1조(목적) 목적."}]}"#,
            "\n",
            r#"{"id":"A1","name":"가시험 고시","kind":"고시","doc":"admrul","effective":"","prom_date":"20240110","articles":[{"code":5000,"text":"제5조(제한) 법령 위임 없는 제한."}]}"#,
            "\n",
            r#"{"id":"A2","name":"나시험 훈령","kind":"훈령","doc":"admrul","effective":"","prom_date":"20240210","articles":[{"code":3000,"text":"제3조(거부) 내부 지침 거부 사유를 적용한다. <개정 2026. 3. 1.>"}]}"#,
            "\n"
        ),
    );
    let edir = c.mkdir("e");
    let ed = Path::new(&edir);
    let expc_body = r#"<ExpcService>
        <안건번호>25-0888</안건번호>
        <해석일자>20250601</해석일자>
        <해석기관명>법제처</해석기관명>
        <회답>「가시험 고시」 제5조는 「가시험법」 제1조의 위임범위를 벗어나 효력이 없습니다.</회답>
    </ExpcService>"#;
    std::fs::write(ed.join("e.xml"), expc_body).unwrap();
    std::os::unix::fs::symlink(ed.join("e.xml"), ed.join("e_link.xml")).unwrap();
    std::fs::hard_link(ed.join("e.xml"), ed.join("e_hard.xml")).unwrap();
    let mut eargs = with_stats(c.base(), &c);
    let el = eargs.iter().position(|x| x == "--laws").unwrap();
    eargs[el + 1] = laws_expc;
    let er = eargs.iter().position(|x| x == "--refs").unwrap();
    eargs[er + 1] = c.write("refs_expc.jsonl", REF_EXTERNAL);
    arg(&mut eargs, "--expc", &edir);
    arg(&mut eargs, "--snapshot", "20261218");
    let o2 = c.run(&eargs);
    assert_eq!(code(&o2), 0, "{}", stderr(&o2));
    let est: serde_json::Value = serde_json::from_str(c.read("s.json").trim()).unwrap();
    assert_eq!(est["expc_seen"], 1, "{est}");
    assert_eq!(
        est["expc_faults"], 1,
        "링크 중복이 결함을 여러 번 내면 안 된다: {est}"
    );
    assert_eq!(est["expc_dup_files"], 2, "{est}");
    assert_eq!(est["expc_unreadable"], 0, "{est}");
}

#[cfg(unix)]
#[test]
fn detc_second_directory_of_links_is_not_zero_seen_and_broken_link_only_is_an_error() {
    // 압 디렉터리에서 읽은 파일로 전부 접히는 링크 전용 디렉터리는 0건 오류가 아니다(INV-03).
    let c = Case::new("detc_link_dirs");
    let d1 = c.mkdir("d1");
    let d2 = c.mkdir("d2");
    std::fs::write(Path::new(&d1).join("a.xml"), DETC_OK).unwrap();
    std::os::unix::fs::symlink(
        Path::new(&d1).join("a.xml"),
        Path::new(&d2).join("alias.xml"),
    )
    .unwrap();
    let mut args = with_stats(c.base(), &c);
    arg(&mut args, "--detc", &format!("{d1},{d2}"));
    arg(&mut args, "--snapshot", "20260101");
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let s = stats(&c);
    assert!(s.contains("\"detc_seen\": 1"), "{s}");
    assert!(s.contains("\"detc_dup_files\": 1"), "{s}");

    // 음성 대조: 끊긴 링크만 있는 디렉터리는 신원이 없어 접히지 않고 읽기 실패로 0건 오류다.
    let c2 = Case::new("detc_broken_link_only");
    let b1 = c2.mkdir("b1");
    let b2 = c2.mkdir("b2");
    std::fs::write(Path::new(&b1).join("a.xml"), DETC_OK).unwrap();
    std::os::unix::fs::symlink(
        Path::new(&b2).join("missing.xml"),
        Path::new(&b2).join("broken.xml"),
    )
    .unwrap();
    let mut args2 = with_stats(c2.base(), &c2);
    arg(&mut args2, "--detc", &format!("{b1},{b2}"));
    arg(&mut args2, "--snapshot", "20260101");
    let o2 = c2.run(&args2);
    assert_eq!(code(&o2), 2, "{}", stderr(&o2));
    assert!(
        stderr(&o2).contains("--detc: 읽은 헌재결정례가 0건"),
        "{}",
        stderr(&o2)
    );
}

#[cfg(unix)]
#[test]
fn detc_link_only_directory_to_unreadable_file_fails_in_both_orders() {
    // BLK-1 반례 A (INV-03, INV-06): 링크 전용 디렉터리가 앞 디렉터리의 '읽지 못한' 파일로만
    // 접히면 그 디렉터리의 읽은 결정례는 0건이다. 디렉터리 순서를 바꿔도 rc=2 로 멈춰야 한다.
    let c = Case::new("detc_invalid_link_only");
    let d1 = c.mkdir("d1");
    let d2 = c.mkdir("d2");
    std::fs::write(Path::new(&d1).join("good.xml"), DETC_OK).unwrap();
    std::fs::write(
        Path::new(&d1).join("bad.xml"),
        "<결정례><사건번호>2024헌가9</사건번호></결정례>",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        Path::new(&d1).join("bad.xml"),
        Path::new(&d2).join("only_bad_link.xml"),
    )
    .unwrap();
    std::fs::hard_link(
        Path::new(&d1).join("bad.xml"),
        Path::new(&d2).join("only_bad_hard.xml"),
    )
    .unwrap();
    for order in [format!("{d1},{d2}"), format!("{d2},{d1}")] {
        let mut args = with_stats(c.base(), &c);
        arg(&mut args, "--detc", &order);
        arg(&mut args, "--snapshot", "20260101");
        let o = c.run(&args);
        assert_eq!(code(&o), 2, "{order}: {}", stderr(&o));
        assert!(
            stderr(&o).contains("--detc: 읽은 헌재결정례가 0건"),
            "{order}: {}",
            stderr(&o)
        );
    }
}

#[cfg(unix)]
#[test]
fn detc_valid_and_mixed_link_directories_are_order_symmetric() {
    // BLK-1 반례 B 와 INV-06·INV-10: 디렉터리 나열 순서를 바꿔도 종료 코드·통계·결함
    // 산출물이 같아야 한다. 유효 링크만 담긴 디렉터리와 유효 링크 + 신규 불량 파일이 섞인
    // 디렉터리 모두 rc=0 이고, 유효한 결정례는 한 번만 읽힌다.
    let unconstit = "<결정례><사건번호>2024헌가1</사건번호><종국일자>20250115</종국일자><주문>가시험법 제1조는 헌법에 위반된다.</주문></결정례>";
    let c = Case::new("detc_link_order");
    let d1 = c.mkdir("d1");
    let d2 = c.mkdir("d2");
    std::fs::write(Path::new(&d1).join("good.xml"), unconstit).unwrap();
    std::os::unix::fs::symlink(
        Path::new(&d1).join("good.xml"),
        Path::new(&d2).join("valid_link.xml"),
    )
    .unwrap();
    std::fs::write(
        Path::new(&d2).join("new_bad.xml"),
        "<결정례><사건번호>2024헌가2</사건번호></결정례>",
    )
    .unwrap();
    let run_order = |tag: &str, order: &str| -> (i32, String, String, serde_json::Value) {
        let mut args = with_stats(c.base(), &c);
        let i = args.iter().position(|x| x == "--faults-out").unwrap();
        args[i + 1] = c.s(&format!("faults_{tag}.jsonl"));
        arg(&mut args, "--detc", order);
        arg(&mut args, "--snapshot", "20260101");
        let o = c.run(&args);
        let st: serde_json::Value = serde_json::from_str(c.read("s.json").trim()).unwrap();
        (
            code(&o),
            stderr(&o),
            c.read(&format!("faults_{tag}.jsonl")),
            st,
        )
    };
    let (rc_ab, err_ab, f_ab, st_ab) = run_order("ab", &format!("{d1},{d2}"));
    let (rc_ba, err_ba, f_ba, st_ba) = run_order("ba", &format!("{d2},{d1}"));
    assert_eq!(rc_ab, 0, "{err_ab}");
    assert_eq!(rc_ba, 0, "{err_ba}");
    assert_eq!(st_ab["detc_seen"], 1, "{st_ab}");
    assert_eq!(st_ba["detc_seen"], 1, "{st_ba}");
    assert_eq!(st_ab["detc_unreadable"], 1, "{st_ab}");
    assert_eq!(st_ba["detc_unreadable"], 1, "{st_ba}");
    assert_eq!(st_ab["detc_faults"], 1, "{st_ab}");
    assert_eq!(st_ba["detc_faults"], 1, "{st_ba}");
    assert_eq!(st_ab["check_faults"], 1, "{st_ab}");
    assert_eq!(st_ba["check_faults"], 1, "{st_ba}");
    assert_eq!(f_ab, f_ba, "디렉터리 순서가 결함 산출물을 바꾸면 안 된다");
    assert!(f_ab.contains("2024헌가1"), "{f_ab}");

    // 음성 대조: 유효 링크만 담긴 두 번째 디렉터리(신규 불량 없음)도 두 순서 모두 rc=0.
    let c2 = Case::new("detc_valid_link_only");
    let v1 = c2.mkdir("v1");
    let v2 = c2.mkdir("v2");
    std::fs::write(Path::new(&v1).join("good.xml"), unconstit).unwrap();
    std::os::unix::fs::symlink(
        Path::new(&v1).join("good.xml"),
        Path::new(&v2).join("alias.xml"),
    )
    .unwrap();
    for order in [format!("{v1},{v2}"), format!("{v2},{v1}")] {
        let mut args = with_stats(c2.base(), &c2);
        arg(&mut args, "--detc", &order);
        arg(&mut args, "--snapshot", "20260101");
        let o = c2.run(&args);
        assert_eq!(code(&o), 0, "{order}: {}", stderr(&o));
        let st = stats(&c2);
        assert!(st.contains("\"detc_seen\": 1"), "{order}: {st}");
        assert!(st.contains("\"detc_dup_files\": 1"), "{order}: {st}");
        assert!(st.contains("\"detc_faults\": 1"), "{order}: {st}");
    }
}

#[cfg(unix)]
#[test]
fn detc_symlink_alias_sorted_first_keeps_real_filename_for_case_fallback() {
    // validNB-1: `<사건번호>` 태그가 없는 결정례에서 basename 폴백(`case`)과 캐시 키(`base_nm`)가
    // 사전순으로 먼저 오는 심볼릭 링크 별칭(00_alias.xml)에 오염되면 안 된다.
    let c = Case::new("detc_alias_case_fallback");
    let d = c.mkdir("d");
    let real = Path::new(&d).join("2024헌가77.xml");
    std::fs::write(
        &real,
        "<결정례><종국일자>20250115</종국일자><주문>가시험법 제1조는 헌법에 위반된다.</주문></결정례>",
    )
    .unwrap();
    std::os::unix::fs::symlink(&real, Path::new(&d).join("00_alias.xml")).unwrap();
    std::os::unix::fs::symlink(&real, Path::new(&d).join("zz_alias.xml")).unwrap();
    let cache_dir = c.mkdir("cache");
    let mut args_cold = with_stats(c.base(), &c);
    let i = args_cold.iter().position(|x| x == "--faults-out").unwrap();
    args_cold[i + 1] = c.s("faults_cold.jsonl");
    arg(&mut args_cold, "--detc", &d);
    arg(&mut args_cold, "--snapshot", "20260101");
    arg(&mut args_cold, "--cache-dir", &cache_dir);
    let o = c.run(&args_cold);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let st = stats(&c);
    assert!(st.contains("\"detc_seen\": 1"), "{st}");
    assert!(st.contains("\"detc_dup_files\": 2"), "{st}");
    assert!(st.contains("\"detc_faults\": 1"), "{st}");
    let faults = c.read("faults_cold.jsonl");
    let lines: Vec<serde_json::Value> = faults
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 1, "{faults}");
    assert_eq!(
        lines[0]["case"], "2024헌가77.xml",
        "별칭 이름이 사건번호 폴백을 오염시켰다: {faults}"
    );

    // 웜 캐시도 같은 결과(캐시 키가 별칭이 아닌 실제 파일명 기준으로 안정).
    let mut args_warm = args_cold.clone();
    let i = args_warm.iter().position(|x| x == "--faults-out").unwrap();
    args_warm[i + 1] = c.s("faults_warm.jsonl");
    let o2 = c.run(&args_warm);
    assert_eq!(code(&o2), 0, "{}", stderr(&o2));
    assert_eq!(c.read("faults_warm.jsonl"), faults);
}

#[cfg(unix)]
#[test]
fn prec_and_expc_link_only_and_mixed_directories_are_order_symmetric() {
    // validNB-2: --prec·--expc 도 링크 전용 디렉터리 0건 가드가 (a) 유효 파일로 접히면
    // 순서 무관 rc=0, (b) 읽지 못한 파일로만 접히면 순서 무관 rc=2, (c) 유효 링크 +
    // 신규 불량 파일 혼합이면 순서 무관 rc=0 이어야 한다.
    let prec_ok = "<PrecService><사건번호>2024다2</사건번호><법원명>대법원</법원명><판결요지>요지를 적는다.</판결요지></PrecService>";
    let prec_bad = "<PrecService><사건번호>2024다1</사건번호><법원명>대법원</법원명></PrecService>";
    let expc_ok =
        "<ExpcService><안건번호>24-0002</안건번호><회답>회답 본문이다.</회답></ExpcService>";
    let expc_bad =
        "<ExpcService><안건번호>24-0001</안건번호><질의요지>질의만 있음</질의요지></ExpcService>";

    // (a) --prec 유효 링크 전용 디렉터리
    let c = Case::new("prec_links");
    let v1 = c.mkdir("v1");
    let v2 = c.mkdir("v2");
    std::fs::write(Path::new(&v1).join("ok.xml"), prec_ok).unwrap();
    std::os::unix::fs::symlink(
        Path::new(&v1).join("ok.xml"),
        Path::new(&v2).join("alias.xml"),
    )
    .unwrap();
    for order in [format!("{v1},{v2}"), format!("{v2},{v1}")] {
        let mut args = with_stats(c.base(), &c);
        arg(&mut args, "--prec", &order);
        let o = c.run(&args);
        assert_eq!(code(&o), 0, "{order}: {}", stderr(&o));
        let st = stats(&c);
        assert!(st.contains("\"prec_seen\": 1"), "{order}: {st}");
        assert!(st.contains("\"prec_dup_files\": 1"), "{order}: {st}");
    }
    // (b) --prec 앞 디렉터리에 유효한 판례가 있어도, 링크 전용 디렉터리가 읽지 못한 파일로만
    //      접히면 그 디렉터리의 0건은 오류다(앞 디렉터리의 seen 에 가려지면 안 된다).
    let c2 = Case::new("prec_bad_links");
    let b1 = c2.mkdir("b1");
    let b2 = c2.mkdir("b2");
    std::fs::write(Path::new(&b1).join("ok.xml"), prec_ok).unwrap();
    std::fs::write(Path::new(&b1).join("bad.xml"), prec_bad).unwrap();
    std::os::unix::fs::symlink(
        Path::new(&b1).join("bad.xml"),
        Path::new(&b2).join("alias.xml"),
    )
    .unwrap();
    for order in [format!("{b1},{b2}"), format!("{b2},{b1}")] {
        let mut args = with_stats(c2.base(), &c2);
        arg(&mut args, "--prec", &order);
        let o = c2.run(&args);
        assert_eq!(code(&o), 2, "{order}: {}", stderr(&o));
        assert!(
            stderr(&o).contains("--prec: 읽은 대법원판례가 0건"),
            "{order}: {}",
            stderr(&o)
        );
    }
    // (c) --prec 유효 링크 + 신규 불량 파일 혼합
    let c3 = Case::new("prec_mixed_links");
    let m1 = c3.mkdir("m1");
    let m2 = c3.mkdir("m2");
    std::fs::write(Path::new(&m1).join("ok.xml"), prec_ok).unwrap();
    std::os::unix::fs::symlink(
        Path::new(&m1).join("ok.xml"),
        Path::new(&m2).join("valid_link.xml"),
    )
    .unwrap();
    std::fs::write(Path::new(&m2).join("new_bad.xml"), prec_bad).unwrap();
    for order in [format!("{m1},{m2}"), format!("{m2},{m1}")] {
        let mut args = with_stats(c3.base(), &c3);
        arg(&mut args, "--prec", &order);
        let o = c3.run(&args);
        assert_eq!(code(&o), 0, "{order}: {}", stderr(&o));
        let st = stats(&c3);
        assert!(st.contains("\"prec_seen\": 1"), "{order}: {st}");
        assert!(st.contains("\"prec_unreadable\": 1"), "{order}: {st}");
        assert!(st.contains("\"prec_dup_files\": 1"), "{order}: {st}");
    }

    // (a') --expc 유효 링크 전용 디렉터리
    let c4 = Case::new("expc_links");
    let ev1 = c4.mkdir("ev1");
    let ev2 = c4.mkdir("ev2");
    std::fs::write(Path::new(&ev1).join("ok.xml"), expc_ok).unwrap();
    std::os::unix::fs::symlink(
        Path::new(&ev1).join("ok.xml"),
        Path::new(&ev2).join("alias.xml"),
    )
    .unwrap();
    for order in [format!("{ev1},{ev2}"), format!("{ev2},{ev1}")] {
        let mut args = with_stats(c4.base(), &c4);
        arg(&mut args, "--expc", &order);
        let o = c4.run(&args);
        assert_eq!(code(&o), 0, "{order}: {}", stderr(&o));
        let st = stats(&c4);
        assert!(st.contains("\"expc_seen\": 1"), "{order}: {st}");
        assert!(st.contains("\"expc_dup_files\": 1"), "{order}: {st}");
    }
    // (b') --expc 앞 디렉터리에 유효한 유권해석이 있어도, 링크 전용 디렉터리가 읽지 못한
    //       파일로만 접히면 그 디렉터리의 0건은 오류다.
    let c5 = Case::new("expc_bad_links");
    let eb1 = c5.mkdir("eb1");
    let eb2 = c5.mkdir("eb2");
    std::fs::write(Path::new(&eb1).join("ok.xml"), expc_ok).unwrap();
    std::fs::write(Path::new(&eb1).join("bad.xml"), expc_bad).unwrap();
    std::os::unix::fs::symlink(
        Path::new(&eb1).join("bad.xml"),
        Path::new(&eb2).join("alias.xml"),
    )
    .unwrap();
    for order in [format!("{eb1},{eb2}"), format!("{eb2},{eb1}")] {
        let mut args = with_stats(c5.base(), &c5);
        arg(&mut args, "--expc", &order);
        let o = c5.run(&args);
        assert_eq!(code(&o), 2, "{order}: {}", stderr(&o));
        assert!(
            stderr(&o).contains("--expc: 읽은 유권해석이 0건"),
            "{order}: {}",
            stderr(&o)
        );
    }
    // (c') --expc 유효 링크 + 신규 불량 파일 혼합
    let c6 = Case::new("expc_mixed_links");
    let em1 = c6.mkdir("em1");
    let em2 = c6.mkdir("em2");
    std::fs::write(Path::new(&em1).join("ok.xml"), expc_ok).unwrap();
    std::os::unix::fs::symlink(
        Path::new(&em1).join("ok.xml"),
        Path::new(&em2).join("valid_link.xml"),
    )
    .unwrap();
    std::fs::write(Path::new(&em2).join("new_bad.xml"), expc_bad).unwrap();
    for order in [format!("{em1},{em2}"), format!("{em2},{em1}")] {
        let mut args = with_stats(c6.base(), &c6);
        arg(&mut args, "--expc", &order);
        let o = c6.run(&args);
        assert_eq!(code(&o), 0, "{order}: {}", stderr(&o));
        let st = stats(&c6);
        assert!(st.contains("\"expc_seen\": 1"), "{order}: {st}");
        assert!(st.contains("\"expc_unreadable\": 1"), "{order}: {st}");
        assert!(st.contains("\"expc_dup_files\": 1"), "{order}: {st}");
    }
}

// ------------------------------------------------------------ #846 계약 회귀

#[test]
fn issue_846_duplicate_deleg_annex_faults_are_deduped_and_check_faults_include_detc() {
    let c = Case::new("issue846_dedup");
    let laws = c.write(
        "laws.jsonl",
        concat!(
            r#"{"id":"L1","name":"가시험법","effective":"20260101","articles":["#,
            r#"{"code":1000,"text":"제1조(목적) 이 법은 시험을 목적으로 한다."},"#,
            r#"{"code":2000,"text":"제2조(위임) 대통령령으로 정한다."}]}"#,
            "\n",
            r#"{"id":"D1","name":"가시험법 시행령","effective":"20260101","articles":["#,
            r#"{"code":1000,"text":"제1조(목적) 목적이다."}]}"#,
            "\n",
            r#"{"id":"L2","name":"문맥시험법","effective":"20260101","articles":["#,
            r#"{"code":2000,"text":"제2조(위임) 대통령령으로 정한다."}]}"#,
            "\n",
            r#"{"id":"D2","name":"문맥시험법 시행령","effective":"20260101","context":true,"articles":[]}"#,
            "\n"
        ),
    );
    // detc: 가시험법 제1조가 위헌이라는 결정례 1건 -> detc_faults 1
    let ddir = c.mkdir("detc");
    std::fs::write(
        Path::new(&ddir).join("case.xml"),
        "<결정례><사건번호>2024헌가1</사건번호><종국일자>20250115</종국일자><주문>가시험법 제1조는 헌법에 위반된다.</주문></결정례>",
    )
    .unwrap();
    // refs: ok 1 + amb 모호 ok 1 + fault 1 + external 1 + 시행령의 수신 인용(D1->L1 제1조) 1
    let refs = c.write(
        "refs.jsonl",
        concat!(
            r#"{"src":"L1","src_name":"가시험법","src_art":2000,"src_para":0,"src_item":0,"dst":"L1","dst_art":1000,"dst_para":0,"dst_item":0,"quote":"제1조"}"#, "\n",
            r#"{"src":"L1","src_name":"가시험법","src_art":2000,"src_para":0,"src_item":0,"dst":"L1","dst_art":1000,"dst_para":0,"dst_item":0,"quote":"제1조","amb":"paren_list","alts":["가시험법"]}"#, "\n",
            r#"{"src":"L1","src_name":"가시험법","src_art":2000,"src_para":0,"src_item":0,"dst":"L1","dst_art":9000,"dst_para":0,"dst_item":0,"quote":"제9조"}"#, "\n",
            r#"{"src":"L1","src_name":"가시험법","src_art":2000,"src_para":0,"src_item":0,"dst":null,"dst_art":1000,"dst_para":0,"dst_item":0,"quote":"외부 제1조"}"#, "\n",
            r#"{"src":"D1","src_name":"가시험법 시행령","src_art":1000,"src_para":0,"src_item":0,"dst":"L1","dst_art":1000,"dst_para":0,"dst_item":0,"quote":"법 제1조"}"#, "\n"
        ),
    );
    let deleg = c.write(
        "deleg.jsonl",
        concat!(
            r#"{"law":"L1","law_name":"가시험법","art":2000,"para":0,"to":"대통령령","quote":"대통령령으로 정한다"}"#,
            "\n",
            r#"{"law":"L1","law_name":"가시험법","art":2000,"para":0,"to":"대통령령","quote":"대통령령으로 정한다"}"#,
            "\n",
            r#"{"to":"고시"}"#,
            "\n",
            // 수신 완료: 시행령이 법 제1조를 인용한다
            r#"{"law":"L1","law_name":"가시험법","art":1000,"para":0,"to":"대통령령","quote":"대통령령으로 정한다"}"#,
            "\n",
            // 시행령이 문맥 전용
            r#"{"law":"L2","law_name":"문맥시험법","art":2000,"para":0,"to":"대통령령","quote":"대통령령으로 정한다"}"#,
            "\n",
            // 시행령이 코퍼스에 없음
            r#"{"law":"L9","law_name":"없는시험법","art":2000,"para":0,"to":"대통령령","quote":"대통령령으로 정한다"}"#,
            "\n"
        ),
    );
    let annex = c.write(
        "annex.jsonl",
        concat!(
            r#"{"law":"L1","law_name":"가시험법","art":1000,"para":0,"item":0,"kind":1,"annex":1000,"quote":"별표 1"}"#,
            "\n",
            r#"{"law":"L1","law_name":"가시험법","art":1000,"para":0,"item":0,"kind":1,"annex":1000,"quote":"별표 1"}"#,
            "\n"
        ),
    );
    let jidx = c.write("jidx.txt", "");
    let mut args = vec!["--laws".to_string(), laws];
    arg(&mut args, "--refs", &refs);
    arg(&mut args, "--deleg", &deleg);
    arg(&mut args, "--junyong-idx", &jidx);
    arg(&mut args, "--annex", &annex);
    arg(&mut args, "--detc", &ddir);
    arg(&mut args, "--snapshot", "20260101");
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    arg(&mut args, "--stats-out", &c.s("s.json"));
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let faults = c.read("faults.jsonl");
    let deleg_n = faults
        .lines()
        .filter(|l| l.contains("delegationUnreceived"))
        .count();
    let annex_n = faults
        .lines()
        .filter(|l| l.contains("danglingAnnex"))
        .count();
    let detc_n = faults
        .lines()
        .filter(|l| l.contains("unconstitutional"))
        .count();
    assert_eq!(deleg_n, 1, "중복 위임 행은 결함 1건으로 접힌다: {faults}");
    assert_eq!(annex_n, 1, "중복 별표 인용은 결함 1건으로 접힌다: {faults}");
    assert_eq!(detc_n, 1, "{faults}");
    let st = stats(&c);
    // 결함 줄: 위임 1(중복 접음) + 별표 1(중복 접음) + detc 1 + 인용 fault 1
    assert!(
        st.contains("\"check_faults\": 4"),
        "check_faults 는 detc 결함까지 센 결함 파일 줄 수여야 함: {st}"
    );
    assert!(st.contains("\"detc_faults\": 1"), "{st}");
    assert!(st.contains("\"refs_ok\": 3"), "{st}");
    assert!(st.contains("\"refs_ambig\": 1"), "{st}");
    assert!(st.contains("\"refs_fault\": 1"), "{st}");
    assert!(st.contains("\"refs_unverifiable\": 0"), "{st}");
    assert!(st.contains("\"refs_external\": 1"), "{st}");
    // deleg 통계는 행 수 기준: decree(5) == received(1) + unreceived(2, 중복 행 포함) + no_child(2)
    assert!(st.contains("\"rows\": 6"), "deleg 통계: {st}");
    assert!(st.contains("\"decree\": 5"), "deleg 통계: {st}");
    assert!(st.contains("\"received\": 1"), "deleg 통계: {st}");
    assert!(st.contains("\"unreceived\": 2"), "deleg 통계: {st}");
    assert!(st.contains("\"no_child\": 2"), "deleg 통계: {st}");
    assert!(st.contains("\"child_context\": 1"), "deleg 통계: {st}");
    assert!(st.contains("\"other\": 1"), "deleg 통계: {st}");
}

fn collect_packs_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            out.extend(collect_packs_under(&p));
        } else if p.extension().and_then(|s| s.to_str()) == Some("pack") {
            out.push(p);
        }
    }
    out.sort();
    out
}

#[test]
fn cli_cache_dir_tier_b_envelopes_roundtrip_and_evict_zero_byte_annex_and_compact_68() {
    let c = Case::new("tier_b_cli_68");
    let annex = c.write(
        "annex.jsonl",
        "{\"law\":\"L1\",\"law_name\":\"가시험법\",\"art\":1000,\"para\":0,\"item\":0,\"kind\":1,\"annex\":1000,\"quote\":\"별표 1\"}\n",
    );
    let cache_dir = c.mkdir("cache");
    let laws = c.write("laws.jsonl", LAW);
    let refs = c.write("refs.jsonl", REF);
    let deleg = c.write("deleg.jsonl", DELEG);
    let jidx = c.write("jidx.txt", "");
    let run_with_tag = |tag: &str| {
        let mut args = vec![
            "--laws".to_string(),
            laws.clone(),
            "--refs".into(),
            refs.clone(),
            "--deleg".into(),
            deleg.clone(),
            "--junyong-idx".into(),
            jidx.clone(),
        ];
        arg(&mut args, "--annex", &annex);
        arg(&mut args, "--cache-dir", &cache_dir);
        arg(
            &mut args,
            "--faults-out",
            &c.s(&format!("{tag}_faults.jsonl")),
        );
        arg(&mut args, "--stats-out", &c.s(&format!("{tag}_stats.json")));
        let o = c.run(&args);
        assert_eq!(code(&o), 0, "{tag}: {}", stderr(&o));
    };
    run_with_tag("cold");

    let vdir = std::fs::read_dir(&cache_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|x| x.path()))
        .find(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with("check_v_"))
        })
        .expect("check_v_* dir created");
    let annex_packs = collect_packs_under(&vdir.join("annex"));
    let compact_packs = collect_packs_under(&vdir.join("compact").join("env1"));
    assert_eq!(
        annex_packs.len(),
        1,
        "expected 1 KLWCA01 pack under annex/<xx>/"
    );
    assert_eq!(
        compact_packs.len(),
        1,
        "expected 1 KLWCC01 pack under compact/env1/<xx>/"
    );
    assert_eq!(&std::fs::read(&annex_packs[0]).unwrap()[..8], b"KLWCA01\0");
    assert_eq!(
        &std::fs::read(&compact_packs[0]).unwrap()[..8],
        b"KLWCC01\0"
    );

    std::fs::write(&annex_packs[0], b"").unwrap();
    std::fs::write(&compact_packs[0], b"").unwrap();
    run_with_tag("healed");
    assert_eq!(c.read("cold_faults.jsonl"), c.read("healed_faults.jsonl"));
    assert_eq!(c.read("cold_stats.json"), c.read("healed_stats.json"));
    assert!(std::fs::metadata(&annex_packs[0]).unwrap().len() >= 48);
    assert!(std::fs::metadata(&compact_packs[0]).unwrap().len() >= 48);
    assert_eq!(&std::fs::read(&annex_packs[0]).unwrap()[..8], b"KLWCA01\0");
    assert_eq!(
        &std::fs::read(&compact_packs[0]).unwrap()[..8],
        b"KLWCC01\0"
    );

    run_with_tag("warm");
    assert_eq!(c.read("cold_faults.jsonl"), c.read("warm_faults.jsonl"));
    assert_eq!(c.read("cold_stats.json"), c.read("warm_stats.json"));

    std::fs::write(&annex_packs[0], b"").unwrap();
    let annex_abort = c.write(
        "annex_abort.jsonl",
        "{\"law\":\"L0\",\"broken\"\n{\"law\":\"L1\",\"law_name\":\"가시험법\",\"art\":1000,\"para\":0,\"item\":0,\"kind\":1,\"annex\":1000,\"quote\":\"별표 1\"}\n",
    );
    let mut abort_args = vec![
        "--laws".to_string(),
        laws.clone(),
        "--refs".into(),
        refs.clone(),
        "--deleg".into(),
        deleg.clone(),
        "--junyong-idx".into(),
        jidx.clone(),
    ];
    arg(&mut abort_args, "--annex", &annex_abort);
    arg(&mut abort_args, "--cache-dir", &cache_dir);
    arg(&mut abort_args, "--faults-out", &c.s("abort_faults.jsonl"));
    arg(&mut abort_args, "--stats-out", &c.s("abort_stats.json"));
    let abort_out = c.run(&abort_args);
    assert_ne!(
        code(&abort_out),
        0,
        "malformed L0 annex line must abort batch before store_job"
    );
    assert!(
        !annex_packs[0].exists(),
        "0-byte KLWCA01 pack must be immediately evicted on read"
    );
}

#[test]
fn m2s3_prec_cli_positive_negative_boundaries_and_incremental_cache_zero_diff() {
    let c = Case::new("m2s3_prec");
    let laws_body = concat!(
        r#"{"id":"L1","name":"가시험법","kind":"법률","effective":"20260101","base_date":"20240101","articles":[{"code":1000,"text":"제1조(목적) 목적이다."},{"code":2000,"text":"제2조(위임) 대통령령으로 정한다."}]}"#,
        "\n",
        r#"{"id":"D1","name":"가시험법 시행령","kind":"대통령령","effective":"20260101","base_date":"20240101","articles":[{"code":5000,"text":"제5조(한도) 초과 부담을 부과한다."},{"code":6000,"text":"제6조(절차) 개정 조항이다. <개정 2026. 2. 1.>"}]}"#,
        "\n"
    );
    let laws = c.write("laws_prec.jsonl", laws_body);
    let refs = c.write("refs_prec.jsonl", REF);
    let deleg = c.write("deleg_prec.jsonl", DELEG);
    let jidx = c.write("jidx_prec.txt", "");

    // 1. 인자·경로 경계 검사: 빈 항목 거부, 없는 디렉터리 거부, 출력/캐시 겹침 거부
    let pdir = c.mkdir("prec");
    let mut bad_empty = vec![
        "check".to_string(),
        "--laws".into(),
        laws.clone(),
        "--refs".into(),
        refs.clone(),
        "--deleg".into(),
        deleg.clone(),
        "--junyong-idx".into(),
        jidx.clone(),
        "--prec".into(),
        format!("{pdir},,"),
        "--faults-out".into(),
        c.s("f_bad.jsonl"),
    ];
    let o_empty = Command::new(find_or_build_bin("klaw-check"))
        .args(&bad_empty)
        .output()
        .unwrap();
    assert_eq!(code(&o_empty), 2);
    assert!(stderr(&o_empty).contains("--prec 에 빈 항목"));

    bad_empty[10] = c.s("no_such_prec_dir");
    let o_missing = Command::new(find_or_build_bin("klaw-check"))
        .args(&bad_empty)
        .output()
        .unwrap();
    assert_eq!(code(&o_missing), 2);
    assert!(stderr(&o_missing).contains("--prec"));

    // 출력 파일이 --prec 디렉터리 안이면 거부
    let mut bad_overlap = vec![
        "check".to_string(),
        "--laws".into(),
        laws.clone(),
        "--refs".into(),
        refs.clone(),
        "--deleg".into(),
        deleg.clone(),
        "--junyong-idx".into(),
        jidx.clone(),
        "--prec".into(),
        pdir.clone(),
        "--faults-out".into(),
        Path::new(&pdir)
            .join("out.jsonl")
            .to_str()
            .unwrap()
            .to_string(),
    ];
    let o_ov = Command::new(find_or_build_bin("klaw-check"))
        .args(&bad_overlap)
        .output()
        .unwrap();
    assert_eq!(code(&o_ov), 2);
    assert!(stderr(&o_ov).contains("--prec 디렉터리 안"));
    let _ = &mut bad_overlap;

    // 2. 양성·음성 판례 + 깨진 XML/숨김 파일 통계 + 증분 캐시(KLWCP01) 0-Diff 및 조문 삭제 시 증인 무효화(0-FN)
    let pd = Path::new(&pdir);
    std::fs::write(
        pd.join("p_pos.xml"),
        r#"<PrecService><사건번호>2025두7777</사건번호><선고일자>2025. 8. 15.</선고일자>
        <판결요지>가시험법 시행령 제5조 및 같은 영 제6조 절차 규정은 모법인 가시험법 제2조의 위임범위를 일탈하여 무효이다.</판결요지></PrecService>"#,
    )
    .unwrap();
    std::fs::write(
        pd.join("p_neg.xml"),
        r#"<PrecService><사건번호>2025두8888</사건번호><선고일자>2025. 8. 15.</선고일자>
        <판시사항>[1] 가시험법 시행령 제5조가 위임범위를 벗어나 무효인지 여부(소극)</판시사항>
        <판결요지>가시험법 시행령 제5조가 모법의 위임범위를 벗어나 무효라고 할 수 없다.</판결요지></PrecService>"#,
    )
    .unwrap();
    std::fs::write(pd.join("p_broken.xml"), "<Broken").unwrap();
    std::fs::write(pd.join(".hidden.xml"), "<PrecService/>").unwrap();

    let cache_dir = c.mkdir("prec_cache");
    let run_tag = |tag: &str, laws_path: &str, use_cache: bool| {
        let mut a = vec![
            "check".to_string(),
            "--laws".into(),
            laws_path.to_string(),
            "--refs".into(),
            refs.clone(),
            "--deleg".into(),
            deleg.clone(),
            "--junyong-idx".into(),
            jidx.clone(),
            "--prec".into(),
            format!("{pdir},{pdir}"),
            "--faults-out".into(),
            c.s(&format!("{tag}_faults.jsonl")),
            "--stats-out".into(),
            c.s(&format!("{tag}_stats.json")),
        ];
        if use_cache {
            a.push("--cache-dir".into());
            a.push(cache_dir.clone());
        }
        let out = Command::new(find_or_build_bin("klaw-check"))
            .args(&a)
            .output()
            .unwrap();
        assert_eq!(code(&out), 0, "stderr={}", stderr(&out));
    };

    run_tag("clean1", &laws, false);
    run_tag("warm1", &laws, true);
    run_tag("hit1", &laws, true);
    assert_eq!(c.read("clean1_faults.jsonl"), c.read("hit1_faults.jsonl"));
    assert_eq!(c.read("clean1_stats.json"), c.read("hit1_stats.json"));

    let f1 = c.read("clean1_faults.jsonl");
    assert!(f1.contains("\"ultraViresInForce\""), "{f1}");
    assert!(f1.contains("\"ultraViresAmendedAfter\""), "{f1}");
    let st1 = c.read("clean1_stats.json");
    assert!(st1.contains("\"prec_seen\": 2"), "{st1}");
    assert!(st1.contains("\"prec_faults\": 2"), "{st1}");
    assert!(st1.contains("\"prec_unreadable\": 1"), "{st1}");
    assert!(st1.contains("\"prec_skipped\": 1"), "{st1}");
    assert!(st1.contains("\"prec_dup_dirs\": 1"), "{st1}");

    // 시행령 제5조가 삭제되면 캐시된 PrecWitness 가 즉시 무효화되어 제6조 1건만 남아야 함 (과소 무효화 0-FN)
    let laws_v2 = c.write(
        "laws_prec_v2.jsonl",
        concat!(
            r#"{"id":"L1","name":"가시험법","kind":"법률","effective":"20260101","base_date":"20240101","articles":[{"code":1000,"text":"제1조(목적) 목적이다."},{"code":2000,"text":"제2조(위임) 대통령령으로 정한다."}]}"#,
            "\n",
            r#"{"id":"D1","name":"가시험법 시행령","kind":"대통령령","effective":"20260101","base_date":"20240101","articles":[{"code":5000,"deleted":true,"text":"제5조 삭제"},{"code":6000,"text":"제6조(절차) 개정 조항이다. <개정 2026. 2. 1.>"}]}"#,
            "\n"
        ),
    );
    run_tag("clean2", &laws_v2, false);
    run_tag("inc2", &laws_v2, true);
    assert_eq!(c.read("clean2_faults.jsonl"), c.read("inc2_faults.jsonl"));
    assert_eq!(c.read("clean2_stats.json"), c.read("inc2_stats.json"));
    assert!(c.read("inc2_stats.json").contains("\"prec_faults\": 1"));
}

#[test]
fn m2s4_expc_cli_cross_verify_cache_roundtrip_prom_date_invalidation_and_guards() {
    let c = Case::new("m2s4_expc");

    let mut base_no_expc = c.base();
    arg(&mut base_no_expc, "--refs-out", &c.s("no_expc_refs.jsonl"));
    arg(&mut base_no_expc, "--ok-out", &c.s("no_expc_ok.jsonl"));
    arg(&mut base_no_expc, "--stats-out", &c.s("no_expc_stats.json"));
    let out_no = c.run(&base_no_expc);
    assert_eq!(code(&out_no), 0, "stderr={}", stderr(&out_no));
    let st_no: serde_json::Value =
        serde_json::from_str(c.read("no_expc_stats.json").trim()).unwrap();
    assert_eq!(st_no["expc_seen"], 0);
    assert_eq!(st_no["expc_faults"], 0);
    assert_eq!(st_no["expc_unreadable"], 0);
    assert_eq!(st_no["expc_skipped"], 0);
    assert_eq!(st_no["expc_dup_dirs"], 0);

    let expc_d1 = c.mkdir("expc_d1");
    let expc_d2 = c.mkdir("expc_d2");

    let mut bad_empty = c.base();
    arg(&mut bad_empty, "--expc", &format!("{expc_d1},,{expc_d2}"));
    let r_empty = c.run(&bad_empty);
    assert_ne!(code(&r_empty), 0);
    assert!(stderr(&r_empty).contains("--expc 에 빈 항목이 있다"));

    let mut bad_out_inside = c.base();
    let idx_fo = bad_out_inside
        .iter()
        .position(|x| x == "--faults-out")
        .unwrap();
    bad_out_inside[idx_fo + 1] = format!("{expc_d1}/inside_faults.jsonl");
    arg(&mut bad_out_inside, "--expc", &expc_d1);
    let r_inside = c.run(&bad_out_inside);
    assert_ne!(code(&r_inside), 0);
    assert!(stderr(&r_inside).contains("--expc 디렉터리 안이다"));

    let mut bad_cache_overlap = c.base();
    arg(&mut bad_cache_overlap, "--expc", &expc_d1);
    arg(&mut bad_cache_overlap, "--cache-dir", &expc_d1);
    let r_overlap = c.run(&bad_cache_overlap);
    assert_ne!(code(&r_overlap), 0);
    assert!(stderr(&r_overlap).contains("--cache-dir 가 --expc 디렉터리와 겹친다"));

    let laws_v1 = concat!(
        r#"{"id":"L1","name":"가시험법","kind":"법률","doc":"eflaw","effective":"20260101","articles":[{"code":1000,"text":"제1조(목적) 목적."}]}"#,
        "\n",
        r#"{"id":"A1","name":"가시험 고시","kind":"고시","doc":"admrul","effective":"","prom_date":"20240110","articles":[{"code":5000,"text":"제5조(제한) 법령 위임 없는 제한."}]}"#,
        "\n",
        r#"{"id":"A2","name":"나시험 훈령","kind":"훈령","doc":"admrul","effective":"","prom_date":"20240210","articles":[{"code":3000,"text":"제3조(거부) 내부 지침 거부 사유를 적용한다. <개정 2026. 3. 1.>"}]}"#,
        "\n"
    );
    let laws_p = c.write("laws_expc.jsonl", laws_v1);
    let refs_p = c.write("refs_expc.jsonl", REF_EXTERNAL);
    let deleg_p = c.write("deleg_expc.jsonl", DELEG);
    let jidx_p = c.write("jidx_expc.txt", "");

    let xml_moleg = r#"<ExpcService>
        <안건번호>25-0888</안건번호>
        <해석일자>20250601</해석일자>
        <해석기관명>법제처</해석기관명>
        <회답>「가시험 고시」 제5조는 「가시험법」 제1조의 위임범위를 벗어나 효력이 없습니다.</회답>
    </ExpcService>"#;
    let xml_cgm = r#"<CgmExpcService>
        <법령해석일련번호>500111</법령해석일련번호>
        <회신일자>20250615</회신일자>
        <해석기관명>환경부</해석기관명>
        <질의요지>「가시험법」 제1조가 무효인지?</질의요지>
        <회답>「나시험 훈령」 제3조 중 '내부 지침 거부 사유' 부분은 상위법령에 위반되어 적용할 수 없습니다.</회답>
    </CgmExpcService>"#;
    c.write("expc_d1/01.xml", xml_moleg);
    c.write("expc_d2/01_dup.xml", xml_moleg);
    c.write("expc_d2/02_cgm.xml", xml_cgm);

    let cache_dir = c.mkdir("expc_cache");
    let run_expc = |tag: &str| {
        let mut args = vec![
            "--laws".to_string(),
            laws_p.clone(),
            "--refs".into(),
            refs_p.clone(),
            "--deleg".into(),
            deleg_p.clone(),
            "--junyong-idx".into(),
            jidx_p.clone(),
            "--expc".into(),
            format!("{expc_d1},{expc_d2},{expc_d1}"),
            "--snapshot".into(),
            "20261218".into(),
            "--cache-dir".into(),
            cache_dir.clone(),
            "--faults-out".into(),
            c.s(&format!("{tag}_faults.jsonl")),
            "--stats-out".into(),
            c.s(&format!("{tag}_stats.json")),
        ];
        let o = c.run(&mut args);
        assert_eq!(code(&o), 0, "{tag} failed: {}", stderr(&o));
    };

    run_expc("cold");
    let cold_faults = c.read("cold_faults.jsonl");
    let cold_lines: Vec<serde_json::Value> = cold_faults
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(cold_lines.len(), 2, "cold_faults={cold_faults}");
    assert_eq!(cold_lines[0]["law"], "A1");
    assert_eq!(cold_lines[0]["kind"], "expcConflictInForce");
    assert_eq!(cold_lines[0]["ruling"], "위임범위일탈");
    assert_eq!(cold_lines[1]["law"], "A2");
    assert_eq!(cold_lines[1]["kind"], "expcConflictAmendedAfter");
    assert_eq!(cold_lines[1]["amended"], "20260301");
    assert_eq!(
        cold_lines[1]["phrases_present"],
        serde_json::json!(["내부 지침 거부 사유"])
    );
    assert_eq!(cold_lines[1]["ruling"], "상위법령위반");

    let cold_st: serde_json::Value =
        serde_json::from_str(c.read("cold_stats.json").trim()).unwrap();
    assert_eq!(cold_st["expc_seen"], 3);
    assert_eq!(cold_st["expc_faults"], 2);
    assert_eq!(cold_st["check_faults"], 2);
    assert_eq!(cold_st["expc_dup_dirs"], 1);

    let vdir = std::fs::read_dir(&cache_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.starts_with("check_v_"))
        })
        .expect("check_v_<HASH> dir");
    let expc_packs = collect_packs_under(&vdir.join("expc").join("env1"));
    assert_eq!(expc_packs.len(), 3);
    assert_eq!(&std::fs::read(&expc_packs[0]).unwrap()[..8], b"KLWCX01\0");

    run_expc("warm");
    assert_eq!(c.read("cold_faults.jsonl"), c.read("warm_faults.jsonl"));
    assert_eq!(c.read("cold_stats.json"), c.read("warm_stats.json"));

    let laws_v2 = laws_v1.replace(r#""prom_date":"20240110""#, r#""prom_date":"20260901""#);
    c.write("laws_expc.jsonl", &laws_v2);
    run_expc("mutated_prom");
    let mut_lines: Vec<serde_json::Value> = c
        .read("mutated_prom_faults.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(mut_lines.len(), 2);
    assert_eq!(mut_lines[0]["law"], "A1");
    assert_eq!(mut_lines[0]["kind"], "expcConflictAmendedAfter");
    assert_eq!(mut_lines[0]["amended"], "20260901");
    assert_eq!(mut_lines[1]["law"], "A2");
    assert_eq!(mut_lines[1]["kind"], "expcConflictAmendedAfter");
    assert_eq!(mut_lines[1]["amended"], "20260301");
}

#[test]
fn issue24_addendum_head_owner_law_attribution_end_to_end() {
    // #24: 타법개정 부칙 머리에 `(정부조직법)`이 붙으면 개정규정 인용은 그 개정
    // 법령의 본문 조문이다. 붙어 있는 법령(대상시험법)의 본문에서 찾지 않고,
    // 입력에 있는 주인 법령(정부조직법) 본문과 대조한다.
    let c = Case::new("addendum-owner");
    let laws = c.write(
        "laws.jsonl",
        concat!(
            r#"{"id":"L24TGT","name":"대상시험법","effective":"20260101","addendum_date":"20251001","addendum":"부칙 <법률 제21065호, 2025. 10. 1.> (정부조직법) 제1조(시행일) 이 법은 공포한 날부터 시행한다. 다만, 제19조제4항 및 제23조의 개정규정은 2026년 1월 2일부터 시행한다.","articles":[{"code":1000,"text":"제1조(목적) 목적."}]}"#,
            "\n",
            r#"{"id":"L24GOV","name":"정부조직법","effective":"20260101","articles":[{"code":19000,"text":"제19조(부총리) 부총리."}]}"#,
            "\n"
        ),
    );
    let empty = c.write("jidx.txt", "");
    let refs = c.write("refs_neutral.jsonl", REF_EXTERNAL);
    let deleg = c.write("deleg_neutral.jsonl", DELEG);
    let args = vec![
        "--laws".to_string(),
        laws,
        "--refs".into(),
        refs,
        "--deleg".into(),
        deleg,
        "--junyong-idx".into(),
        empty,
        "--faults-out".into(),
        c.s("faults.jsonl"),
    ];
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let faults = c.read("faults.jsonl");
    let add: Vec<serde_json::Value> = faults
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["kind"] == "addendumDangling")
        .collect();
    assert_eq!(
        add.len(),
        1,
        "주인 법령에 없는 제23조 하나만 결함이어야 함: {faults}"
    );
    assert_eq!(add[0]["grade"], "A");
    assert_eq!(add[0]["law"], "L24TGT");
    assert_eq!(add[0]["dst"], "L24GOV");
    assert_eq!(add[0]["dst_name"], "정부조직법");
    assert_eq!(add[0]["dst_art"], 23000);
    assert_eq!(
        add[0]["msg"],
        "최근 부칙(20251001)이 가리키는 「정부조직법」 제23조의 개정규정이 본문에 없다"
    );
}

#[test]
fn m2s4_expc_cli_cross_dir_dedup_basename_and_decided_distinct_inv03_inv06_inv10() {
    let c = Case::new("m2s4_expc_dedup_r2");
    let d1 = c.mkdir("d1");
    let d2 = c.mkdir("d2");
    let cache_dir = c.mkdir("cache");

    let laws = concat!(
        r#"{"id":"L1","name":"가시험법","kind":"법률","doc":"eflaw","effective":"20260101","articles":[{"code":1000,"text":"제1조(목적) 목적."}]}"#,
        "\n",
        r#"{"id":"A1","name":"가시험 고시","kind":"고시","doc":"admrul","effective":"","prom_date":"20240110","articles":[{"code":6000,"text":"제6조(수수료) 수수료를 부과한다. <개정 2026. 2. 1.>"},{"code":5000,"text":"제5조(제한) 신청을 제한한다."}]}"#,
        "\n"
    );
    let laws_p = c.write("laws.jsonl", laws);
    let refs_p = c.write("refs.jsonl", REF_EXTERNAL);
    let deleg_p = c.write("deleg.jsonl", DELEG);
    let jidx_p = c.write("jidx.txt", "");

    // (1) validNB-3 (P7): 사건번호 태그가 없는 동명 파일(01.xml)의 서로 다른 해석일자(AmendedAfter vs InForce)가 침묵 병합되면 안 된다.
    c.write(
        "d1/01.xml",
        r#"<ExpcService><해석일자>20250601</해석일자><해석기관명>법제처</해석기관명><회답>「가시험 고시」 제6조는 법령의 위임 없이 수수료를 부과하여 효력이 없습니다.</회답></ExpcService>"#,
    );
    c.write(
        "d2/01.xml",
        r#"<ExpcService><해석일자>20261201</해석일자><해석기관명>법제처</해석기관명><회답>「가시험 고시」 제6조는 법령의 위임 없이 수수료를 부과하여 효력이 없습니다.</회답></ExpcService>"#,
    );

    // (2) 사건번호 태그가 없는 동명 파일(02.xml)은 해석일자가 같아도 공식 사건번호가 없으므로 디렉터리 간 병합하지 않는다.
    c.write(
        "d1/02.xml",
        r#"<ExpcService><해석일자>20261201</해석일자><해석기관명>법제처</해석기관명><회답>「가시험 고시」 제5조는 법령의 위임 없이 신청을 제한하여 효력이 없습니다.</회답></ExpcService>"#,
    );
    c.write(
        "d2/02.xml",
        r#"<ExpcService><해석일자>20261201</해석일자><해석기관명>법제처</해석기관명><회답>「가시험 고시」 제5조는 법령의 위임 없이 신청을 제한하여 무효입니다.</회답></ExpcService>"#,
    );

    // (3) 명시적 사건번호·기관·해석일자가 동일한 중복 사본은 1건으로 접되, 기관 또는 해석일자가 다른 별개 안건은 모두 보존한다.
    let same_case = r#"<ExpcService><안건번호>25-0999</안건번호><해석일자>20261201</해석일자><해석기관명>법제처</해석기관명><회답>「가시험 고시」 제5조는 상위법령에 위반되어 적용할 수 없습니다.</회답></ExpcService>"#;
    c.write("d1/03_a.xml", same_case);
    c.write("d2/03_b.xml", same_case);

    c.write(
        "d1/04_env.xml",
        r#"<CgmExpcService><법령해석일련번호>100</법령해석일련번호><회신일자>20261201</회신일자><해석기관명>환경부</해석기관명><회답>「가시험 고시」 제6조는 상위법령에 위반되어 적용할 수 없습니다.</회답></CgmExpcService>"#,
    );
    c.write(
        "d2/04_molit.xml",
        r#"<CgmExpcService><법령해석일련번호>100</법령해석일련번호><회신일자>20261201</회신일자><해석기관명>국토교통부</해석기관명><회답>「가시험 고시」 제6조는 상위법령에 위반되어 적용할 수 없습니다.</회답></CgmExpcService>"#,
    );

    c.write(
        "d1/05_old.xml",
        r#"<ExpcService><안건번호>25-0800</안건번호><해석일자>20250601</해석일자><해석기관명>법제처</해석기관명><회답>「가시험 고시」 제6조는 법령의 위임 없이 수수료를 부과하여 효력이 없습니다.</회답></ExpcService>"#,
    );
    c.write(
        "d2/05_new.xml",
        r#"<ExpcService><안건번호>25-0800</안건번호><해석일자>20261201</해석일자><해석기관명>법제처</해석기관명><회답>「가시험 고시」 제6조는 법령의 위임 없이 수수료를 부과하여 효력이 없습니다.</회답></ExpcService>"#,
    );

    // (4) validNB-3: 명시 사건번호·기관·해석일자가 같아도 부분(`partial=true`) 결함과
    //     전부(`partial=false`) 결함은 서로 다른 결함이라 침묵 병합하면 안 된다 (INV-03).
    c.write(
        "d1/06_partial.xml",
        r#"<ExpcService><안건번호>25-0700</안건번호><해석일자>20261201</해석일자><해석기관명>법제처</해석기관명><회답>「가시험 고시」 제5조 중 신청 제한 부분은 법령의 위임 없이 신청을 제한하여 효력이 없습니다.</회답></ExpcService>"#,
    );
    c.write(
        "d2/06_full.xml",
        r#"<ExpcService><안건번호>25-0700</안건번호><해석일자>20261201</해석일자><해석기관명>법제처</해석기관명><회답>「가시험 고시」 제5조는 법령의 위임 없이 신청을 제한하여 효력이 없습니다.</회답></ExpcService>"#,
    );

    for tag in ["cold", "warm"] {
        let args = vec![
            "--laws".to_string(),
            laws_p.clone(),
            "--refs".into(),
            refs_p.clone(),
            "--deleg".into(),
            deleg_p.clone(),
            "--junyong-idx".into(),
            jidx_p.clone(),
            "--expc".into(),
            format!("{d1},{d2}"),
            "--snapshot".into(),
            "20261218".into(),
            "--cache-dir".into(),
            cache_dir.clone(),
            "--faults-out".into(),
            c.s(&format!("{tag}_faults.jsonl")),
            "--stats-out".into(),
            c.s(&format!("{tag}_stats.json")),
        ];
        let o = c.run(&args);
        assert_eq!(code(&o), 0, "{tag} failed: {}", stderr(&o));
    }

    assert_eq!(c.read("cold_faults.jsonl"), c.read("warm_faults.jsonl"));
    assert_eq!(c.read("cold_stats.json"), c.read("warm_stats.json"));

    let st: serde_json::Value = serde_json::from_str(c.read("cold_stats.json").trim()).unwrap();
    assert_eq!(st["expc_seen"], 12);
    // (1) 2건 + (2) 2건 + (3-same) 1건 + (3-org-distinct) 2건 + (3-decided-distinct) 2건
    // + (4-partial/full-distinct) 2건 = 총 11건
    assert_eq!(
        st["expc_faults"],
        11,
        "faults={}",
        c.read("cold_faults.jsonl")
    );
    // (4) 부분/전부 쌍이 둘 다 살아 있어야 한다 (양성 대조, INV-10).
    let partial_flags: Vec<bool> = c
        .read("cold_faults.jsonl")
        .lines()
        .map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap())
        .filter(|v| v["case"] == "25-0700")
        .map(|v| v["partial"].as_bool().unwrap())
        .collect();
    assert_eq!(
        partial_flags,
        vec![true, false],
        "partial/full 쌍 보존 필수: {}",
        c.read("cold_faults.jsonl")
    );
}

// ------------------------------------------------------------ #24 단일 항 제1항 인용

#[test]
fn issue24_unnumbered_single_para_cited_as_para1_resolves_in_cli() {
    // #24: 항 번호가 매겨지지 않은 단일 항 조문(항 번호 0 하나)을 제1항으로 인용한
    // 인용은 해소되고(refs-out status=ok, 결함 없음), 제2항·없는 호는 종전대로
    // danglingPara·danglingItem 으로 남는다 (INV-10 양·음성 대조).
    let c = Case::new("issue24_dangling_para_cli");
    let laws = c.write(
        "laws.jsonl",
        concat!(
            r#"{"id":"L1","name":"단일항시험법","effective":"20260101","articles":["#,
            r#"{"code":5000,"text":"제5조(번호 없는 단일 항) 용어의 뜻은 다음과 같다.","paras":[{"no":0,"deleted":false,"items":[{"no":1000,"text":"1. 호 하나","subs":[]}]}]},"#,
            r#"{"code":6000,"text":"제6조(두 항) 항 둘.","paras":[{"no":1,"deleted":false,"items":[]},{"no":2,"deleted":false,"items":[]}]}]}"#,
            "\n"
        ),
    );
    let ref_line = |art: i64, para: i64, item: i64, q: &str| -> String {
        format!(
            r#"{{"src":"L1","src_name":"단일항시험법","src_art":5000,"src_para":0,"src_item":0,"dst":"L1","dst_art":{art},"dst_para":{para},"dst_item":{item},"quote":"{q}"}}"#
        )
    };
    let refs = c.write(
        "refs.jsonl",
        &format!(
            "{}\n{}\n{}\n{}\n",
            ref_line(5000, 1, 0, "제5조제1항"),
            ref_line(5000, 1, 1000, "제5조제1항제1호"),
            ref_line(5000, 2, 0, "제5조제2항"),
            ref_line(5000, 1, 2000, "제5조제1항제2호"),
        ),
    );
    let deleg = c.write("deleg.jsonl", DELEG);
    let jidx = c.write("jidx.txt", "");
    let mut args = vec!["--laws".to_string(), laws];
    arg(&mut args, "--refs", &refs);
    arg(&mut args, "--deleg", &deleg);
    arg(&mut args, "--junyong-idx", &jidx);
    arg(&mut args, "--refs-out", &c.s("refs_out.jsonl"));
    arg(&mut args, "--faults-out", &c.s("faults.jsonl"));
    let o = c.run(&args);
    assert_eq!(code(&o), 0, "{}", stderr(&o));

    let refs_out: Vec<serde_json::Value> = c
        .read("refs_out.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let statuses: Vec<&str> = refs_out
        .iter()
        .map(|v| v["status"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        statuses,
        vec!["ok", "ok", "fault", "fault"],
        "refs_out={}",
        c.read("refs_out.jsonl")
    );

    let faults: Vec<serde_json::Value> = c
        .read("faults.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let kinds: Vec<&str> = faults
        .iter()
        .map(|f| f["kind"].as_str().unwrap_or(""))
        .collect();
    assert_eq!(
        kinds,
        vec!["danglingPara", "danglingItem"],
        "faults={}",
        c.read("faults.jsonl")
    );
    assert_eq!(faults[0]["dst_para"], 2);
    assert_eq!(faults[1]["dst_item"], 2000);
}

#[test]
fn prec_expc_seen_false_warm_hit_restores_skip_reasons_and_counts_symmetry_24_248() {
    // #24/#248 후속(대칭 슬라이스, INV-03 / INV-06 / INV-10): `--detc` 의 seen=false 웜 캐시
    // 히트는 #248·#249 가 고정했지만 `--prec`(main.rs:2668-2677)와 `--expc`(main.rs:2802-2812)
    // 의 같은 분기는 미피복이었다. 두 kind 각각에 대해
    // (1) 콜드와 웜 히트의 표준 오류가 바이트까지 같고 세 조기 반환 사유(파싱 실패·비UTF-8·필드 없음)가
    //     모두 보존되며 `(까닭 없음)` 이 없고, prec_unreadable/expc_unreadable 이 콜드와 같으며
    //     faults/stats 산출물이 0-Diff 임을 양성으로,
    // (2) 무관 법령 1건 추가에도 진단·카운트가 변하지 않음(음성 대조, 과잉 무효화 없음),
    // (3) fieldless 1건을 읽을 수 있게 고치면 그 항목만 재검사되고 남은 seen=false 사유는
    //     웜 히트로 그대로 복원됨(양성 대조)을 단언한다.
    // `skip: entry.skip` -> `skip: None` 뮤테이션이면 웜 표준 오류가 `(까닭 없음)` 로 퇴화해 실패한다.
    let run_kind = |label: &str,
                    flag: &str,
                    ok_name: &str,
                    ok_xml: &str,
                    fieldless_name: &str,
                    fieldless_xml: &str,
                    fixed_xml: &str,
                    fieldless_reason: &str,
                    pack_magic: &[u8; 8]| {
        let kind = flag.trim_start_matches("--");
        let c = Case::new(label);
        let data = c.mkdir("data");
        let cache_dir = c.mkdir("cache");
        let d = Path::new(&data);
        std::fs::write(d.join(ok_name), ok_xml).unwrap();
        std::fs::write(d.join("bad_xml.xml"), "<NotXML").unwrap();
        std::fs::write(d.join("binary.xml"), [0xffu8, 0xfeu8, 0x00u8]).unwrap();
        std::fs::write(d.join(fieldless_name), fieldless_xml).unwrap();

        let base_args = c.base();
        let li = base_args.iter().position(|x| x == "--laws").unwrap();
        let laws_path = base_args[li + 1].clone();
        let run_tag = |tag: &str, use_cache: bool| -> Output {
            let mut args = base_args.clone();
            let fi = args.iter().position(|x| x == "--faults-out").unwrap();
            args[fi + 1] = c.s(&format!("faults_{tag}.jsonl"));
            arg(&mut args, "--stats-out", &c.s(&format!("stats_{tag}.json")));
            arg(&mut args, flag, &data);
            if use_cache {
                arg(&mut args, "--cache-dir", &cache_dir);
            }
            let o = c.run(&args);
            assert_eq!(code(&o), 0, "{kind}/{tag}: {}", stderr(&o));
            o
        };
        let counts = |tag: &str| -> (u64, u64) {
            let v: serde_json::Value =
                serde_json::from_str(c.read(&format!("stats_{tag}.json")).trim()).unwrap();
            (
                v[format!("{kind}_seen")].as_u64().unwrap(),
                v[format!("{kind}_unreadable")].as_u64().unwrap(),
            )
        };

        // 콜드 기준선: seen 1 + unreadable 3(비UTF-8 · XML 파싱 실패 · 필드 없음).
        let cold = run_tag("cold", false);
        let cold_err = stderr(&cold);
        assert_eq!(counts("cold"), (1, 3), "{kind}: {cold_err}");
        for needle in [
            "bad_xml.xml (XML 파싱 실패".to_string(),
            "binary.xml (비UTF-8 파일)".to_string(),
            format!("{fieldless_name} ({fieldless_reason})"),
        ] {
            assert!(
                cold_err.contains(&needle),
                "{kind} cold stderr missing {needle:?}: {cold_err}"
            );
        }
        assert!(!cold_err.contains("까닭 없음"), "{kind}: {cold_err}");

        // 1차 웜(캐시 생성): seen=false 3건도 캐시 팩으로 저장되어야 한다.
        let _ = run_tag("warm1", true);
        let vdir = std::fs::read_dir(&cache_dir)
            .unwrap()
            .filter_map(|e| e.ok().map(|x| x.path()))
            .find(|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| s.starts_with("check_v_"))
            })
            .expect("check_v_* 캐시 디렉터리");
        let packs = collect_packs_under(&vdir.join(kind).join("env1"));
        assert_eq!(
            packs.len(),
            4,
            "{kind}: seen=false 3건 포함 4개 캐시 팩: {packs:?}"
        );
        for p in &packs {
            assert_eq!(
                &std::fs::read(p).unwrap()[..8],
                pack_magic,
                "{kind}: {}",
                p.display()
            );
        }

        // 양성: 2차 웜은 전건 히트이되 콜드와 같은 사유·카운트·산출물을 복원해야 한다.
        let warm = run_tag("warm", true);
        let warm_err = stderr(&warm);
        assert_eq!(
            warm_err, cold_err,
            "{kind}: 웜 히트가 콜드의 건너뜀 사유를 그대로 복원해야 한다"
        );
        assert!(!warm_err.contains("까닭 없음"), "{kind}: {warm_err}");
        assert_eq!(
            c.read("stats_cold.json"),
            c.read("stats_warm.json"),
            "{kind}: 웜 히트 stats 가 콜드와 바이트 동일해야 한다"
        );
        assert_eq!(
            c.read("faults_cold.jsonl"),
            c.read("faults_warm.jsonl"),
            "{kind}: 웜 히트 faults 가 콜드와 바이트 동일해야 한다"
        );
        assert_eq!(counts("warm"), (1, 3), "{kind}: {warm_err}");

        // 음성 대조(INV-10): 무관 법령 1건을 추가해도 진단·카운트는 그대로다.
        let law_unrelated = r#"{"id":"L9","name":"무관법","effective":"20260101","articles":[{"code":1000,"text":"제1조(목적) 무관하다."}]}"#;
        std::fs::write(&laws_path, format!("{LAW}{law_unrelated}\n")).unwrap();
        let neg = run_tag("neg", true);
        assert_eq!(
            stderr(&neg),
            cold_err,
            "{kind}: 무관 법령 변경이 건너뜀 사유를 바꾸면 안 된다"
        );
        assert_eq!(counts("neg"), (1, 3), "{kind}");

        // 양성 대조(INV-10): fieldless 1건을 고치면 그 항목만 재검사되고 나머지 두 사유는
        // 캐시 히트로 그대로 복원된다.
        std::fs::write(d.join(fieldless_name), fixed_xml).unwrap();
        let fixed = run_tag("fixed", true);
        let fixed_err = stderr(&fixed);
        assert_eq!(counts("fixed"), (2, 2), "{kind}: {fixed_err}");
        assert!(
            fixed_err.contains("bad_xml.xml (XML 파싱 실패"),
            "{kind}: {fixed_err}"
        );
        assert!(
            fixed_err.contains("binary.xml (비UTF-8 파일)"),
            "{kind}: {fixed_err}"
        );
        assert!(!fixed_err.contains(fieldless_name), "{kind}: {fixed_err}");
        assert!(!fixed_err.contains("까닭 없음"), "{kind}: {fixed_err}");
        let warm2 = run_tag("warm2", true);
        assert_eq!(
            stderr(&warm2),
            fixed_err,
            "{kind}: 부분 무효화 뒤 웜 히트도 남은 사유를 보존해야 한다"
        );
        assert_eq!(counts("warm2"), (2, 2), "{kind}");
    };

    run_kind(
        "prec_warm_skip_reasons",
        "--prec",
        "ok.xml",
        "<PrecService><사건번호>2024다2</사건번호><법원명>대법원</법원명><판결요지>요지를 적는다.</판결요지></PrecService>",
        "fieldless.xml",
        "<PrecService><사건번호>2024다1</사건번호><법원명>대법원</법원명></PrecService>",
        "<PrecService><사건번호>2024다3</사건번호><법원명>대법원</법원명><판결요지>고친 요지를 적는다.</판결요지></PrecService>",
        "주문·판결요지·판시사항·전문·판례내용 없음",
        b"KLWCP01\0",
    );
    run_kind(
        "expc_warm_skip_reasons",
        "--expc",
        "ok.xml",
        "<ExpcService><안건번호>24-0002</안건번호><회답>회답 본문이다.</회답></ExpcService>",
        "fieldless.xml",
        "<ExpcService><안건번호>24-0001</안건번호><질의요지>질의만 있음</질의요지></ExpcService>",
        "<ExpcService><안건번호>24-0003</안건번호><회답>고친 회답 본문이다.</회답></ExpcService>",
        "회답·이유 없음",
        b"KLWCX01\0",
    );
}

#[cfg(unix)]
#[test]
fn cross_dir_symlink_alias_first_keeps_regular_file_representative_and_cache_key_across_orders() {
    // validNB-1' (PR #244 R2 후속, INV-06 / INV-09 / INV-10):
    // 심볼릭 링크 별칭만 담긴 디렉터리가 정규 파일 디렉터리보다 앞에 나열돼도(--detc/--prec/--expc d_alias,d_real),
    // 같은 kind 의 전 디렉터리 후보를 모아 정규 파일 경로를 대표로 선택해야 한다.
    // 따라서 사건·안건번호 태그가 없는 XML 의 basename 폴백(`case`), 다중 파일 출력 순서, 증분 캐시 키가
    // `d_alias,d_real` 과 `d_real,d_alias` 두 순서에서 바이트 단위로 완전히 일치하고 캐시 팩도 중복 생성되지 않는다.

    let find_check_v_dir = |cache_root: &str| -> PathBuf {
        std::fs::read_dir(cache_root)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.starts_with("check_v_"))
            })
            .expect("check_v_<HASH> dir")
    };

    // 1) --detc: 별칭 디렉터리 안의 링크 이름 사전순(00_alias_77 < 99_alias_10)이
    //    정규 파일 사전순(2024헌가10 < 2024헌가77)과 반대여도 두 순서의 결함 바이트와 캐시 키가 동일해야 한다.
    let c_detc = Case::new("cross_dir_alias_detc");
    let d_alias = c_detc.mkdir("d_alias");
    let d_real = c_detc.mkdir("d_real");
    let detc_cache = c_detc.mkdir("detc_cache");
    let real_10 = Path::new(&d_real).join("2024헌가10.xml");
    let real_77 = Path::new(&d_real).join("2024헌가77.xml");
    std::fs::write(
        &real_10,
        "<결정례><종국일자>20250115</종국일자><주문>가시험법 제2조는 헌법에 위반된다.</주문></결정례>",
    )
    .unwrap();
    std::fs::write(
        &real_77,
        "<결정례><종국일자>20250115</종국일자><주문>가시험법 제1조는 헌법에 위반된다.</주문></결정례>",
    )
    .unwrap();
    std::os::unix::fs::symlink(&real_77, Path::new(&d_alias).join("00_alias_77.xml")).unwrap();
    std::os::unix::fs::symlink(&real_10, Path::new(&d_alias).join("99_alias_10.xml")).unwrap();

    for (tag, order) in [
        ("alias_first", format!("{d_alias},{d_real}")),
        ("real_first", format!("{d_real},{d_alias}")),
    ] {
        let mut args = with_stats(c_detc.base(), &c_detc);
        let fi = args.iter().position(|x| x == "--faults-out").unwrap();
        args[fi + 1] = c_detc.s(&format!("faults_{tag}.jsonl"));
        let si = args.iter().position(|x| x == "--stats-out").unwrap();
        args[si + 1] = c_detc.s(&format!("stats_{tag}.json"));
        arg(&mut args, "--detc", &order);
        arg(&mut args, "--snapshot", "20260101");
        arg(&mut args, "--cache-dir", &detc_cache);
        let o = c_detc.run(&args);
        assert_eq!(code(&o), 0, "{tag} ({order}): {}", stderr(&o));
    }
    let f_detc_af = c_detc.read("faults_alias_first.jsonl");
    let f_detc_rf = c_detc.read("faults_real_first.jsonl");
    assert_eq!(
        f_detc_af, f_detc_rf,
        "--detc 디렉터리 순서에 따라 결함 산출물 바이트가 달라지면 안 된다"
    );
    assert_eq!(
        c_detc.read("stats_alias_first.json"),
        c_detc.read("stats_real_first.json")
    );
    let detc_rows: Vec<serde_json::Value> = f_detc_af
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(detc_rows.len(), 2, "{f_detc_af}");
    assert_eq!(detc_rows[0]["case"], "2024헌가10.xml", "{f_detc_af}");
    assert_eq!(detc_rows[1]["case"], "2024헌가77.xml", "{f_detc_af}");
    let detc_st: serde_json::Value =
        serde_json::from_str(c_detc.read("stats_alias_first.json").trim()).unwrap();
    assert_eq!(detc_st["detc_seen"], 2);
    assert_eq!(detc_st["detc_dup_files"], 2);
    assert_eq!(detc_st["detc_faults"], 2);
    let detc_vdir = find_check_v_dir(&detc_cache);
    assert_eq!(
        collect_packs_under(&detc_vdir.join("detc").join("env1")).len(),
        2,
        "두 디렉터리 순서가 같은 정규 basename 캐시 키(2개)를 공유해야 한다"
    );

    // 2) --prec: `<사건번호>` 없는 판례 XML 에 대해 alias-first / real-first 양방향 대칭 및 캐시 키 단일화 검증.
    let c_prec = Case::new("cross_dir_alias_prec");
    let laws_prec = c_prec.write(
        "laws_prec.jsonl",
        concat!(
            r#"{"id":"L1","name":"가시험법","kind":"법률","effective":"20260101","base_date":"20240101","articles":[{"code":1000,"text":"제1조(목적) 목적이다."},{"code":2000,"text":"제2조(위임) 대통령령으로 정한다."}]}"#,
            "\n",
            r#"{"id":"D1","name":"가시험법 시행령","kind":"대통령령","effective":"20260101","base_date":"20240101","articles":[{"code":5000,"text":"제5조(한도) 초과 부담을 부과한다."}]}"#,
            "\n"
        ),
    );
    let p_alias = c_prec.mkdir("p_alias");
    let p_real = c_prec.mkdir("p_real");
    let prec_cache = c_prec.mkdir("prec_cache");
    let prec_real_file = Path::new(&p_real).join("2025두7777.xml");
    std::fs::write(
        &prec_real_file,
        r#"<PrecService><법원명>대법원</법원명><선고일자>2025. 8. 15.</선고일자>
        <판결요지>가시험법 시행령 제5조는 모법인 가시험법 제2조의 위임범위를 일탈하여 무효이다.</판결요지></PrecService>"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(
        &prec_real_file,
        Path::new(&p_alias).join("00_prec_alias.xml"),
    )
    .unwrap();

    for (tag, order) in [
        ("alias_first", format!("{p_alias},{p_real}")),
        ("real_first", format!("{p_real},{p_alias}")),
    ] {
        let mut args = with_stats(c_prec.base(), &c_prec);
        let li = args.iter().position(|x| x == "--laws").unwrap();
        args[li + 1] = laws_prec.clone();
        let fi = args.iter().position(|x| x == "--faults-out").unwrap();
        args[fi + 1] = c_prec.s(&format!("faults_{tag}.jsonl"));
        let si = args.iter().position(|x| x == "--stats-out").unwrap();
        args[si + 1] = c_prec.s(&format!("stats_{tag}.json"));
        arg(&mut args, "--prec", &order);
        arg(&mut args, "--cache-dir", &prec_cache);
        let o = c_prec.run(&args);
        assert_eq!(code(&o), 0, "{tag} ({order}): {}", stderr(&o));
    }
    let f_prec_af = c_prec.read("faults_alias_first.jsonl");
    assert_eq!(f_prec_af, c_prec.read("faults_real_first.jsonl"));
    assert_eq!(
        c_prec.read("stats_alias_first.json"),
        c_prec.read("stats_real_first.json")
    );
    let prec_row: serde_json::Value = serde_json::from_str(f_prec_af.trim()).unwrap();
    assert_eq!(prec_row["case"], "2025두7777.xml", "{f_prec_af}");
    let prec_st: serde_json::Value =
        serde_json::from_str(c_prec.read("stats_alias_first.json").trim()).unwrap();
    assert_eq!(prec_st["prec_seen"], 1);
    assert_eq!(prec_st["prec_dup_files"], 1);
    assert_eq!(prec_st["prec_faults"], 1);
    let prec_vdir = find_check_v_dir(&prec_cache);
    assert_eq!(
        collect_packs_under(&prec_vdir.join("prec").join("env1")).len(),
        1,
        "--prec 두 디렉터리 순서가 같은 정규 basename 캐시 키(1개)를 공유해야 한다"
    );

    // 3) --expc: `<안건번호>` 등 번호 태그 없는 유권해석 XML 에 대해 alias-first / real-first 대칭 및 캐시 키 단일화 검증.
    let c_expc = Case::new("cross_dir_alias_expc");
    let laws_expc = c_expc.write(
        "laws_expc.jsonl",
        concat!(
            r#"{"id":"L1","name":"가시험법","kind":"법률","doc":"eflaw","effective":"20260101","articles":[{"code":1000,"text":"제1조(목적) 목적."}]}"#,
            "\n",
            r#"{"id":"A1","name":"가시험 고시","kind":"고시","doc":"admrul","effective":"","prom_date":"20240110","articles":[{"code":5000,"text":"제5조(제한) 법령 위임 없는 제한."}]}"#,
            "\n"
        ),
    );
    let refs_expc = c_expc.write("refs_expc.jsonl", REF_EXTERNAL);
    let e_alias = c_expc.mkdir("e_alias");
    let e_real = c_expc.mkdir("e_real");
    let expc_cache = c_expc.mkdir("expc_cache");
    let expc_real_file = Path::new(&e_real).join("25-0888.xml");
    std::fs::write(
        &expc_real_file,
        r#"<ExpcService><해석일자>20250601</해석일자><해석기관명>법제처</해석기관명>
        <회답>「가시험 고시」 제5조는 「가시험법」 제1조의 위임범위를 벗어나 효력이 없습니다.</회답></ExpcService>"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(
        &expc_real_file,
        Path::new(&e_alias).join("00_expc_alias.xml"),
    )
    .unwrap();

    for (tag, order) in [
        ("alias_first", format!("{e_alias},{e_real}")),
        ("real_first", format!("{e_real},{e_alias}")),
    ] {
        let mut args = with_stats(c_expc.base(), &c_expc);
        let li = args.iter().position(|x| x == "--laws").unwrap();
        args[li + 1] = laws_expc.clone();
        let ri = args.iter().position(|x| x == "--refs").unwrap();
        args[ri + 1] = refs_expc.clone();
        let fi = args.iter().position(|x| x == "--faults-out").unwrap();
        args[fi + 1] = c_expc.s(&format!("faults_{tag}.jsonl"));
        let si = args.iter().position(|x| x == "--stats-out").unwrap();
        args[si + 1] = c_expc.s(&format!("stats_{tag}.json"));
        arg(&mut args, "--expc", &order);
        arg(&mut args, "--snapshot", "20261218");
        arg(&mut args, "--cache-dir", &expc_cache);
        let o = c_expc.run(&args);
        assert_eq!(code(&o), 0, "{tag} ({order}): {}", stderr(&o));
    }
    let f_expc_af = c_expc.read("faults_alias_first.jsonl");
    assert_eq!(f_expc_af, c_expc.read("faults_real_first.jsonl"));
    assert_eq!(
        c_expc.read("stats_alias_first.json"),
        c_expc.read("stats_real_first.json")
    );
    let expc_row: serde_json::Value = serde_json::from_str(f_expc_af.trim()).unwrap();
    assert_eq!(expc_row["case"], "25-0888.xml", "{f_expc_af}");
    let expc_st: serde_json::Value =
        serde_json::from_str(c_expc.read("stats_alias_first.json").trim()).unwrap();
    assert_eq!(expc_st["expc_seen"], 1);
    assert_eq!(expc_st["expc_dup_files"], 1);
    assert_eq!(expc_st["expc_faults"], 1);
    let expc_vdir = find_check_v_dir(&expc_cache);
    assert_eq!(
        collect_packs_under(&expc_vdir.join("expc").join("env1")).len(),
        1,
        "--expc 두 디렉터리 순서가 같은 정규 basename 캐시 키(1개)를 공유해야 한다"
    );

    // 4) 음성 대조(INV-10): 나열된 입력 디렉터리 집합에 심볼릭 링크만 있고 대상 정규 파일 디렉터리는
    //    입력에 포함되지 않았으면, 나열된 심볼릭 링크 경로 자체를 1건으로 읽고(dup=0) 그 링크 basename 을 쓴다.
    let c_only_sym = Case::new("cross_dir_only_symlink_listed");
    let d_unlisted = c_only_sym.mkdir("unlisted_target");
    let d_listed = c_only_sym.mkdir("listed_only_sym");
    let unlisted_real = Path::new(&d_unlisted).join("2024헌가77.xml");
    std::fs::write(
        &unlisted_real,
        "<결정례><종국일자>20250115</종국일자><주문>가시험법 제1조는 헌법에 위반된다.</주문></결정례>",
    )
    .unwrap();
    std::os::unix::fs::symlink(
        &unlisted_real,
        Path::new(&d_listed).join("00_listed_sym.xml"),
    )
    .unwrap();
    let mut only_args = with_stats(c_only_sym.base(), &c_only_sym);
    arg(&mut only_args, "--detc", &d_listed);
    arg(&mut only_args, "--snapshot", "20260101");
    let o_only = c_only_sym.run(&only_args);
    assert_eq!(code(&o_only), 0, "{}", stderr(&o_only));
    let only_st: serde_json::Value =
        serde_json::from_str(c_only_sym.read("s.json").trim()).unwrap();
    assert_eq!(only_st["detc_seen"], 1);
    assert_eq!(only_st["detc_dup_files"], 0);
    let only_row: serde_json::Value =
        serde_json::from_str(c_only_sym.read("faults.jsonl").trim()).unwrap();
    assert_eq!(only_row["case"], "00_listed_sym.xml");
}

#[cfg(unix)]
#[test]
fn cross_dir_hardlink_only_and_symlink_only_ties_are_order_symmetric() {
    // #246 validNB1 (INV-06, INV-09, INV-10): 신원이 같은 후보가 모두 정규 파일(하드 링크)이거나
    // 모두 심볼릭 링크(대상 정규 파일은 입력 밖)면 정규-우선만으로는 대표가 갈려 디렉터리 나열
    // 순서가 basename 폴백과 캐시 키를 바꿨다. 이제 basename·경로 사전순으로 대표를 고르므로
    // 두 순서의 결함 바이트·캐시 키가 같고, 사전순으로 작은 이름이 대표가 된다.
    let find_check_v_dir = |cache_root: &str| -> PathBuf {
        std::fs::read_dir(cache_root)
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.starts_with("check_v_"))
            })
            .expect("check_v_<HASH> dir")
    };
    let body = "<결정례><종국일자>20250115</종국일자><주문>가시험법 제1조는 헌법에 위반된다.</주문></결정례>";

    // 1) 하드 링크만: d_a/zz_hard.xml 과 d_b/aa_hard.xml 은 같은 inode 이고 사건번호 태그가 없다.
    let c_hard = Case::new("cross_dir_hardlink_only_tie");
    let h_a = c_hard.mkdir("d_a");
    let h_b = c_hard.mkdir("d_b");
    let cache_hard = c_hard.mkdir("cache");
    std::fs::write(Path::new(&h_a).join("zz_hard.xml"), body).unwrap();
    std::fs::hard_link(
        Path::new(&h_a).join("zz_hard.xml"),
        Path::new(&h_b).join("aa_hard.xml"),
    )
    .unwrap();
    for (tag, order) in [
        ("a_first", format!("{h_a},{h_b}")),
        ("b_first", format!("{h_b},{h_a}")),
    ] {
        let mut args = with_stats(c_hard.base(), &c_hard);
        let fi = args.iter().position(|x| x == "--faults-out").unwrap();
        args[fi + 1] = c_hard.s(&format!("faults_{tag}.jsonl"));
        let si = args.iter().position(|x| x == "--stats-out").unwrap();
        args[si + 1] = c_hard.s(&format!("stats_{tag}.json"));
        arg(&mut args, "--detc", &order);
        arg(&mut args, "--snapshot", "20260101");
        arg(&mut args, "--cache-dir", &cache_hard);
        let o = c_hard.run(&args);
        assert_eq!(code(&o), 0, "{tag} ({order}): {}", stderr(&o));
    }
    let f_hard_a = c_hard.read("faults_a_first.jsonl");
    let f_hard_b = c_hard.read("faults_b_first.jsonl");
    assert_eq!(
        f_hard_a, f_hard_b,
        "하드 링크만인 신원의 결함 바이트가 디렉터리 순서에 따라 달라지면 안 된다"
    );
    assert_eq!(
        c_hard.read("stats_a_first.json"),
        c_hard.read("stats_b_first.json")
    );
    let hard_row: serde_json::Value = serde_json::from_str(f_hard_a.trim()).unwrap();
    assert_eq!(
        hard_row["case"], "aa_hard.xml",
        "사전순으로 작은 basename 이 대표여야 한다: {f_hard_a}"
    );
    let hard_st: serde_json::Value =
        serde_json::from_str(c_hard.read("stats_a_first.json").trim()).unwrap();
    assert_eq!(hard_st["detc_seen"], 1);
    assert_eq!(hard_st["detc_dup_files"], 1);
    assert_eq!(hard_st["detc_faults"], 1);
    let hard_vdir = find_check_v_dir(&cache_hard);
    assert_eq!(
        collect_packs_under(&hard_vdir.join("detc").join("env1")).len(),
        1,
        "두 순서가 같은 대표 basename 캐시 키 하나를 공유해야 한다"
    );

    // 2) 심볼릭 링크만: 대상 정규 파일 디렉터리는 입력에 없고 두 디렉터리에 이름만 다른 링크가 있다.
    let c_sym = Case::new("cross_dir_symlink_only_tie");
    let s_a = c_sym.mkdir("d_a");
    let s_b = c_sym.mkdir("d_b");
    let s_target_dir = c_sym.mkdir("unlisted");
    let cache_sym = c_sym.mkdir("cache");
    let target = Path::new(&s_target_dir).join("target.xml");
    std::fs::write(&target, body).unwrap();
    std::os::unix::fs::symlink(&target, Path::new(&s_a).join("zz_sym.xml")).unwrap();
    std::os::unix::fs::symlink(&target, Path::new(&s_b).join("aa_sym.xml")).unwrap();
    for (tag, order) in [
        ("a_first", format!("{s_a},{s_b}")),
        ("b_first", format!("{s_b},{s_a}")),
    ] {
        let mut args = with_stats(c_sym.base(), &c_sym);
        let fi = args.iter().position(|x| x == "--faults-out").unwrap();
        args[fi + 1] = c_sym.s(&format!("faults_{tag}.jsonl"));
        let si = args.iter().position(|x| x == "--stats-out").unwrap();
        args[si + 1] = c_sym.s(&format!("stats_{tag}.json"));
        arg(&mut args, "--detc", &order);
        arg(&mut args, "--snapshot", "20260101");
        arg(&mut args, "--cache-dir", &cache_sym);
        let o = c_sym.run(&args);
        assert_eq!(code(&o), 0, "{tag} ({order}): {}", stderr(&o));
    }
    let f_sym_a = c_sym.read("faults_a_first.jsonl");
    let f_sym_b = c_sym.read("faults_b_first.jsonl");
    assert_eq!(
        f_sym_a, f_sym_b,
        "심볼릭 링크만인 신원의 결함 바이트가 디렉터리 순서에 따라 달라지면 안 된다"
    );
    assert_eq!(
        c_sym.read("stats_a_first.json"),
        c_sym.read("stats_b_first.json")
    );
    let sym_row: serde_json::Value = serde_json::from_str(f_sym_a.trim()).unwrap();
    assert_eq!(
        sym_row["case"], "aa_sym.xml",
        "사전순으로 작은 basename 이 대표여야 한다: {f_sym_a}"
    );
    let sym_st: serde_json::Value =
        serde_json::from_str(c_sym.read("stats_a_first.json").trim()).unwrap();
    assert_eq!(sym_st["detc_seen"], 1);
    assert_eq!(sym_st["detc_dup_files"], 1);
    assert_eq!(sym_st["detc_faults"], 1);
    let sym_vdir = find_check_v_dir(&cache_sym);
    assert_eq!(
        collect_packs_under(&sym_vdir.join("detc").join("env1")).len(),
        1,
        "두 순서가 같은 대표 basename 캐시 키 하나를 공유해야 한다"
    );

    // 3) 음성 대조(INV-10): basename 이 같아도 내용이 달라 신원이 다른 두 파일은 접히지 않는다.
    let c_neg = Case::new("cross_dir_same_basename_distinct_identity");
    let n_a = c_neg.mkdir("d_a");
    let n_b = c_neg.mkdir("d_b");
    std::fs::write(
        Path::new(&n_a).join("same.xml"),
        "<결정례><종국일자>20250115</종국일자><주문>가시험법 제1조는 헌법에 위반된다.</주문></결정례>",
    )
    .unwrap();
    std::fs::write(
        Path::new(&n_b).join("same.xml"),
        "<결정례><종국일자>20250115</종국일자><주문>가시험법 제2조는 헌법에 위반된다.</주문></결정례>",
    )
    .unwrap();
    let mut neg_args = with_stats(c_neg.base(), &c_neg);
    arg(&mut neg_args, "--detc", &format!("{n_a},{n_b}"));
    arg(&mut neg_args, "--snapshot", "20260101");
    let o_neg = c_neg.run(&neg_args);
    assert_eq!(code(&o_neg), 0, "{}", stderr(&o_neg));
    let neg_st: serde_json::Value = serde_json::from_str(c_neg.read("s.json").trim()).unwrap();
    assert_eq!(neg_st["detc_seen"], 2, "{}", neg_st);
    assert_eq!(neg_st["detc_dup_files"], 0, "{}", neg_st);
    assert_eq!(neg_st["detc_faults"], 2, "{}", neg_st);
}

#[test]
fn detc_seen_false_warm_hit_restores_skip_reasons_and_rechecks_on_edit_248() {
    // #248 validNB1 (M-C) 후속: 읽지 못한 결정례(seen=false)의 웜 히트가 건너뛴 까닭
    // (`entry.skip`)을 그대로 복원하는지 실제 바이너리의 표준 오류에서 고정한다.
    //
    // #248 은 in-process `run_check` 로 seen/unreadable 복원만 단언했으므로
    // `main.rs:2536` 의 `skip: entry.skip` -> `skip: None` 뮤테이션이 살아남았다.
    // 웜 히트에서 skip 이 사라지면 경고의 건너뜀 사유가 `(까닭 없음)` 로 퇴화하지만
    // stats.json·faults.jsonl 은 달라지지 않는다. 여기서는 표준 오류로
    // (1) 콜드와 웜 히트의 사유·경로가 바이트까지 같고 세 조기 반환 사유가 모두 보존되며
    //     `(까닭 없음)` 이 없음을 양성으로,
    // (2) 무관 법령 추가에도 진단이 변하지 않고(음성, 과잉 무효화 없음),
    // (3) 한 파일을 읽을 수 있게 고치면 그 파일의 낡은 사유만 사라지고 나머지 사유는
    //     그대로 히트로 복원됨(INV-10 양성 대조)을 단언한다.
    let c = Case::new("detc_warm_skip_reasons");
    let detc = c.mkdir("detc");
    let cache_dir = c.mkdir("cache");
    let laws = c.write("laws.jsonl", LAW);
    let refs = c.write("refs.jsonl", REF);
    let deleg = c.write("deleg.jsonl", DELEG);
    let jidx = c.write("jidx.txt", "");
    let detc_dir = Path::new(&detc);
    std::fs::write(
        detc_dir.join("ok.xml"),
        "<결정례><사건번호>2024헌가_1</사건번호><종국일자>20250115</종국일자><주문>가시험법 제1조는 헌법에 위반된다.</주문></결정례>",
    )
    .unwrap();
    std::fs::write(detc_dir.join("bad_xml.xml"), "<NotXML").unwrap();
    std::fs::write(detc_dir.join("binary.xml"), [0xffu8, 0xfeu8, 0x00u8]).unwrap();
    std::fs::write(
        detc_dir.join("fieldless.xml"),
        "<결정례><사건번호>2024헌바_2</사건번호><종국일자>20250115</종국일자></결정례>",
    )
    .unwrap();

    let run_tag = |tag: &str| -> Output {
        let mut args = vec![
            "--laws".to_string(),
            laws.clone(),
            "--refs".into(),
            refs.clone(),
            "--deleg".into(),
            deleg.clone(),
            "--junyong-idx".into(),
            jidx.clone(),
        ];
        arg(
            &mut args,
            "--faults-out",
            &c.s(&format!("faults_{tag}.jsonl")),
        );
        arg(&mut args, "--stats-out", &c.s(&format!("stats_{tag}.json")));
        arg(&mut args, "--detc", &detc);
        arg(&mut args, "--snapshot", "20260101");
        arg(&mut args, "--cache-dir", &cache_dir);
        let o = c.run(&args);
        assert_eq!(code(&o), 0, "{tag}: {}", stderr(&o));
        o
    };
    let detc_counts = |tag: &str| -> (u64, u64) {
        let v: serde_json::Value =
            serde_json::from_str(c.read(&format!("stats_{tag}.json")).trim()).unwrap();
        (
            v["detc_seen"].as_u64().unwrap(),
            v["detc_unreadable"].as_u64().unwrap(),
        )
    };

    // 콜드 기준선: seen 1 + unreadable 3(비UTF-8 · XML 파싱 실패 · 주문·전문 없음).
    let cold = run_tag("cold");
    let cold_err = stderr(&cold);
    assert_eq!(detc_counts("cold"), (1, 3), "{cold_err}");
    for needle in [
        "bad_xml.xml (XML 파싱 실패",
        "binary.xml (비UTF-8 파일)",
        "fieldless.xml (주문·전문 없음)",
    ] {
        assert!(
            cold_err.contains(needle),
            "cold stderr missing {needle:?}: {cold_err}"
        );
    }
    assert!(!cold_err.contains("까닭 없음"), "{cold_err}");

    // 콜드 실행으로 seen=false 3건도 캐시에 저장되었는지 확인한다(웜 히트의 전제).
    let vdir = std::fs::read_dir(&cache_dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|x| x.path()))
        .find(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.starts_with("check_v_"))
        })
        .expect("check_v_* 캐시 디렉터리");
    let detc_packs = collect_packs_under(&vdir.join("detc").join("env1"));
    assert_eq!(
        detc_packs.len(),
        4,
        "seen=false 3건 포함 4개 detc 팩: {detc_packs:?}"
    );
    for p in &detc_packs {
        assert_eq!(
            &std::fs::read(p).unwrap()[..8],
            b"KLWCD01\0",
            "{}",
            p.display()
        );
    }

    // 양성: 웜 히트는 콜드와 같은 사유·경로를 그대로 복원해야 한다.
    // `skip: entry.skip` -> `skip: None` 뮤테이션이면 여기서 `(까닭 없음)` 로 퇴화해 실패한다.
    let warm = run_tag("warm");
    let warm_err = stderr(&warm);
    assert_eq!(
        warm_err, cold_err,
        "웜 히트가 콜드의 건너뜀 사유를 그대로 복원해야 한다"
    );
    assert!(!warm_err.contains("까닭 없음"), "{warm_err}");
    assert_eq!(c.read("faults_cold.jsonl"), c.read("faults_warm.jsonl"));
    assert_eq!(c.read("stats_cold.json"), c.read("stats_warm.json"));
    assert_eq!(detc_counts("warm"), (1, 3));

    // 음성 대조 (INV-10): 무관 법령 1건을 추가해도 세 사유의 진단은 그대로다.
    let law_unrelated = r#"{"id":"L9","name":"무관법","effective":"20260101","articles":[{"code":1000,"text":"제1조(목적) 무관하다."}]}"#;
    std::fs::write(&laws, format!("{LAW}{law_unrelated}\n")).unwrap();
    let neg = run_tag("neg");
    assert_eq!(
        stderr(&neg),
        cold_err,
        "무관 법령 변경이 건너뜀 사유를 바꾸면 안 된다"
    );
    assert_eq!(detc_counts("neg"), (1, 3));

    // 양성 대조 (INV-10): fieldless.xml 을 읽을 수 있게 고치면 그 파일의 낡은 사유만
    // 사라지고 나머지 두 사유는 캐시 히트로 그대로 복원된다.
    std::fs::write(
        detc_dir.join("fieldless.xml"),
        "<결정례><사건번호>2024헌바_2</사건번호><종국일자>20250115</종국일자><주문>가시험법 제1조는 헌법에 적합하다.</주문></결정례>",
    )
    .unwrap();
    let fixed = run_tag("fixed");
    let fixed_err = stderr(&fixed);
    assert_eq!(detc_counts("fixed"), (2, 2), "{fixed_err}");
    assert!(
        fixed_err.contains("bad_xml.xml (XML 파싱 실패"),
        "{fixed_err}"
    );
    assert!(
        fixed_err.contains("binary.xml (비UTF-8 파일)"),
        "{fixed_err}"
    );
    assert!(!fixed_err.contains("fieldless.xml"), "{fixed_err}");
    assert!(!fixed_err.contains("까닭 없음"), "{fixed_err}");
    // 다시 웜 히트: 남은 두 사유가 그대로 복원되어야 한다.
    let warm2 = run_tag("warm2");
    assert_eq!(
        stderr(&warm2),
        fixed_err,
        "부분 무효화 뒤 웜 히트도 남은 사유를 보존해야 한다"
    );
    assert_eq!(detc_counts("warm2"), (2, 2));
}

/// #264 validNB-1: `--cache-dir` 경로가 64 MiB 입력 크기 상한을 우회하면 안 된다.
///
/// 캐시 미스(첫 실행)는 파일을 통째로 읽고, 캐시 적중(둘째 실행)은 캐시를 쓴다.
/// 두 경로 모두 상한을 같은 기준으로 적용해야 하므로 세 실행의 통계·사유가
/// 완전히 같아야 한다. 캐시 경로만 상한을 잃으면 상한 초과 파일이 통째로 읽혀
/// `detc_unreadable` 이 0으로 무너진다(스킵 사유도 사라져 무성 통과).
#[test]
fn cache_dir_does_not_bypass_xml_input_size_cap() {
    let c = Case::new("cache_cap");
    let dir = c.mkdir("d");
    let d = Path::new(&dir);
    std::fs::write(d.join("ok.xml"), DETC_OK).unwrap();
    // 상한 초과 파일: 스파스로 정확히 MAX+1 바이트만 만든다(디스크 비용 0).
    let big = std::fs::File::create(d.join("big.xml")).unwrap();
    big.set_len(klaw_check::MAX_XML_INPUT_BYTES + 1).unwrap();
    drop(big);
    assert_eq!(
        std::fs::metadata(d.join("big.xml")).unwrap().len(),
        klaw_check::MAX_XML_INPUT_BYTES + 1
    );

    let cache = c.mkdir("cache");
    let run = |tag: &str, use_cache: bool| {
        let mut args = with_stats(c.base(), &c);
        arg(&mut args, "--detc", &dir);
        arg(&mut args, "--snapshot", "20260101");
        if use_cache {
            arg(&mut args, "--cache-dir", &cache);
        }
        let o = c.run(&args);
        let err = stderr(&o);
        assert_eq!(code(&o), 0, "{tag} stderr={err}");
        let st = stats(&c);
        // 크기 상한 스킵은 `detc_unreadable` 로 계상된다(main.rs:2586 `if o.seen {..} else
        // {unreadable += 1}`). `detc_skipped` 는 prepare 단계 중복 카운트(main.rs:2497)라
        // 여기선 0 이어야 한다 — 두 카운트를 뒤바꾸면 이 단정이 실패한다.
        assert!(st.contains("\"detc_seen\": 1, "), "{tag} stats={st}");
        assert!(st.contains("\"detc_unreadable\": 1, "), "{tag} stats={st}");
        assert!(st.contains("\"detc_skipped\": 0, "), "{tag} stats={st}");
        // 사유 문자열에 실제 바이트 수가 박혀 있어야 한다(상한 초과가 아니라 다른 사유로
        // 밀려난 것 구별 = INV-10 양성 대조).
        assert!(
            err.contains(&format!(
                "big.xml (입력 크기 상한 초과: {} bytes > {} bytes)",
                klaw_check::MAX_XML_INPUT_BYTES + 1,
                klaw_check::MAX_XML_INPUT_BYTES
            )),
            "{tag} stderr={err}"
        );
        st
    };

    let no_cache = run("no-cache", false);
    let cache_miss = run("cache-miss", true);
    let cache_hit = run("cache-hit", true);
    assert_eq!(
        no_cache, cache_miss,
        "캐시 미스 통계가 캐시 없음과 달라야 한다"
    );
    assert_eq!(
        no_cache, cache_hit,
        "캐시 적중 통계가 캐시 없음과 달라야 한다"
    );
}

/// #273 validNB: `--cache-dir` 경로의 64 MiB 상한이 `--prec`/`--expc` 에도
/// 대칭으로 적용되어야 하고, 경계(정확히 MAX 바이트) 파일은 읽혀야 한다.
///
/// [`cache_dir_does_not_bypass_xml_input_size_cap`] 은 `--detc` MAX+1 만 실행해
/// prec/expc 캐시 가드(main.rs:2651/2791)와 캐시 분기 `>` 경계를 미피복한다.
/// 이 시험은 prec/expc 대칭 + 경계(MAX 정밀) 파일을 추가해 P6/P7(가드 제거)·
/// P8(`>`→`>=`) 뮤턴트를 각각 죽인다.
#[test]
fn cache_dir_prec_expc_xml_input_size_cap_and_boundary() {
    let cap = klaw_check::MAX_XML_INPUT_BYTES as usize;
    // head + "<!--" + 'a' * n + "-->" + tail 이 정확히 cap 바이트가 되도록 채운다.
    let pad = |head: &str, tail: &str| -> String {
        let fixed = head.len() + tail.len() + 7; // "<!--"(4) + "-->"(3)
        assert!(fixed < cap, "fixture 골격이 상한을 초과: {fixed}");
        format!("{head}<!--{}-->{tail}", "a".repeat(cap - fixed))
    };

    let prec_ok = "<PrecService><사건번호>2024다2</사건번호><법원명>대법원</법원명><판결요지>요지를 적는다.</판결요지></PrecService>";
    let expc_ok =
        "<ExpcService><안건번호>24-0002</안건번호><회답>회답 본문이다.</회답></ExpcService>";
    let prec_bnd_head = "<PrecService><사건번호>2024다2</사건번호><법원명>대법원</법원명><판결요지>민법 제750조는 불법행위의 성립요건으로 고의를 요한다.</판결요지>";
    let expc_bnd_head = "<ExpcService><사건번호>2020다123</사건번호><판결유형>전원합의체</판결유형><이유>법원공시대상회부사건의 기준은 독립적인 판단기준이다.</이유>";

    for (name, flag, ok, bnd_head, bnd_tail, field) in [
        (
            "prec",
            "--prec",
            prec_ok,
            prec_bnd_head,
            "</PrecService>",
            "prec",
        ),
        (
            "expc",
            "--expc",
            expc_ok,
            expc_bnd_head,
            "</ExpcService>",
            "expc",
        ),
    ] {
        let c = Case::new(&format!("cache_cap_{name}"));
        let dir = c.mkdir("d");
        let d = Path::new(&dir);
        std::fs::write(d.join("ok.xml"), ok).unwrap();
        let big = std::fs::File::create(d.join("big.xml")).unwrap();
        big.set_len(klaw_check::MAX_XML_INPUT_BYTES + 1).unwrap();
        drop(big);
        assert_eq!(
            std::fs::metadata(d.join("big.xml")).unwrap().len(),
            klaw_check::MAX_XML_INPUT_BYTES + 1
        );
        let bnd = pad(bnd_head, bnd_tail);
        std::fs::write(d.join("bnd.xml"), bnd.as_bytes()).unwrap();
        assert_eq!(
            std::fs::metadata(d.join("bnd.xml")).unwrap().len() as usize,
            cap
        );

        let cache = c.mkdir("cache");
        let run = |tag: &str, use_cache: bool| {
            let mut args = with_stats(c.base(), &c);
            arg(&mut args, flag, &dir);
            if use_cache {
                arg(&mut args, "--cache-dir", &cache);
            }
            let o = c.run(&args);
            let err = stderr(&o);
            assert_eq!(code(&o), 0, "{tag} stderr={err}");
            let st = stats(&c);
            // ok.xml + bnd.xml 이 읽히고, big.xml 만 크기 상한으로 스킵된다.
            // P8(`>`→`>=`) 뮤턴트는 bnd.xml 을 스킵해 seen 이 1 로 무너진다.
            assert!(
                st.contains(&format!("\"{field}_seen\": 2, ")),
                "{tag} stats={st}"
            );
            assert!(
                st.contains(&format!("\"{field}_unreadable\": 1, ")),
                "{tag} stats={st}"
            );
            assert!(
                st.contains(&format!("\"{field}_skipped\": 0, ")),
                "{tag} stats={st}"
            );
            // P6/P7(가드 제거) 뮤턴트는 big.xml 이 bytes_tracked 로 읽혀 파싱 실패하므로
            // 스킵 사유가 "입력 크기 상한 초과" 가 아니다 → 이 단정이 뮤턴트를 죽인다.
            assert!(
                err.contains(&format!(
                    "big.xml (입력 크기 상한 초과: {} bytes > {} bytes)",
                    klaw_check::MAX_XML_INPUT_BYTES + 1,
                    klaw_check::MAX_XML_INPUT_BYTES
                )),
                "{tag} stderr={err}"
            );
            st
        };

        let no_cache = run("no-cache", false);
        let cache_miss = run("cache-miss", true);
        let cache_hit = run("cache-hit", true);
        assert_eq!(
            no_cache, cache_miss,
            "캐시 미스 통계가 캐시 없음과 달라야 한다"
        );
        assert_eq!(
            no_cache, cache_hit,
            "캐시 적중 통계가 캐시 없음과 달라야 한다"
        );
    }
}
