//! `klaw-rec records` 의 실행 경계(#742): 인자, 종료 코드, 산출물을 지우는 순서, 샤드 정리, 건너뛴 입력 보고.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_klaw-rec");

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("klaw_rec_cli_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn law(id: &str) -> Value {
    json!({"id": id, "name": "시험법", "kind": "법률", "org": "", "sha256": "abc",
           "articles": [{"code": 1000, "title": "", "text": "", "deleted": false,
                         "paras": [{"no": 1, "text": "", "items": [], "deleted": false}]}]})
}

fn sem_row() -> Value {
    json!({"law": "L1", "art": 1000, "para": 1, "item": 0, "mok": 0, "sent": 0, "unit": "para", "role": "main",
           "ok": true, "text": "법무부장관은 신고서를 제출해야 한다.", "refs": [], "readings": 1,
           "ir": [{"mod": "OBL", "subj": "법무부장관", "act": "제출", "obj": "신고서", "verb": "제출", "args": [], "conds": [], "excs": []}]})
}

/// `sem/L1.jsonl`(맞는 캐시)을 써 둔다.
fn write_sem(dir: &Path, id: &str, sha: &str, version: &str) {
    std::fs::create_dir_all(dir.join("sem")).unwrap();
    let body = format!(
        "{}\n{}\n",
        serde_json::to_string(&json!({"_meta": true, "sha256": sha, "version": version})).unwrap(),
        serde_json::to_string(&sem_row()).unwrap()
    );
    std::fs::write(dir.join("sem").join(format!("{id}.jsonl")), body).unwrap();
}

/// `laws.jsonl` 을 쓴다. 각 줄은 (법령, 덧붙일 원문 줄) 이다.
fn write_laws(dir: &Path, laws: &[Value]) -> PathBuf {
    let p = dir.join("laws.jsonl");
    let mut s = String::new();
    for l in laws {
        s.push_str(&serde_json::to_string(l).unwrap());
        s.push('\n');
    }
    std::fs::write(&p, s).unwrap();
    p
}

fn run(dir: &Path, laws: &Path, extra: &[&str]) -> Output {
    let mut c = Command::new(BIN);
    c.arg("records")
        .arg("--laws")
        .arg(laws)
        .arg("--sem-dir")
        .arg(dir.join("sem"))
        .arg("--sem-version")
        .arg("v1");
    c.args(extra);
    c.output().unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

fn lines(o: &Output) -> Vec<Value> {
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn missing_laws_file_leaves_outputs_alone() {
    // 입력 경로 오타 하나로 기존 산출물과 샤드를 먼저 지우고 패닉하던 자리
    let d = tmp("missing_laws");
    let out = d.join("recs.jsonl");
    std::fs::write(&out, b"{\"id\":\"OLD\"}\n").unwrap();
    let shards = d.join("shards");
    std::fs::create_dir_all(&shards).unwrap();
    std::fs::write(shards.join("norm-00.jsonl"), b"{\"old\":true}\n").unwrap();
    let o = run(&d, &d.join("no-such-laws.jsonl"), &["--out", out.to_str().unwrap(), "--shards", shards.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    assert_eq!(std::fs::read(&out).unwrap(), b"{\"id\":\"OLD\"}\n");
    assert_eq!(std::fs::read(shards.join("norm-00.jsonl")).unwrap(), b"{\"old\":true}\n");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn unknown_option_and_positional_argument_are_errors() {
    let d = tmp("bad_args");
    let laws = write_laws(&d, &[law("L1")]);
    // `--job 4` 같은 오타는 조용히 무시되던 것
    let o = run(&d, &laws, &["--job", "4"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("알 수 없는 옵션 --job"), "{}", stderr(&o));
    // 대시 없는 `laws FILE` 도 옵션으로 인정되던 것
    let mut c = Command::new(BIN);
    let o = c.args(["records", "laws", laws.to_str().unwrap()]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("알 수 없는 인자"), "{}", stderr(&o));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn every_law_failing_is_a_nonzero_exit() {
    let d = tmp("all_fail");
    write_sem(&d, "L1", "abc", "v1");
    // 캐시가 없는 법령만 있으면 종료 코드 1
    let laws = write_laws(&d, &[law("NOPE")]);
    let o = run(&d, &laws, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    let l = lines(&o);
    assert_eq!(l.len(), 1);
    assert!(l[0]["err"].as_str().unwrap().contains("sem cache"));
    assert!(stderr(&o).contains("laws=1 errors=1"), "{}", stderr(&o));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn partial_failure_stays_zero_and_reports_errors() {
    let d = tmp("partial");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1"), law("NOPE")]);
    let o = run(&d, &laws, &[]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let l = lines(&o);
    assert_eq!(l.len(), 2);
    assert!(l[0]["err"].is_null());
    assert_eq!(l[0]["id"], json!("L1"));
    assert!(l[1]["err"].as_str().unwrap().contains("sem cache"));
    assert!(stderr(&o).contains("laws=2 errors=1"), "{}", stderr(&o));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn duplicate_law_id_is_an_error_line() {
    let d = tmp("dup_id");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1"), law("L1")]);
    let shards = d.join("shards");
    let o = run(&d, &laws, &["--shards", shards.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let l = lines(&o);
    assert_eq!(l.len(), 2);
    assert!(l[0]["err"].is_null());
    assert!(l[1]["err"].as_str().unwrap().contains("중복된 법령 id"), "{}", stderr(&o));
    // 두 번 들어가지 않는다: 샤드 줄은 한 벌만 나온다
    let mut n = 0;
    for e in std::fs::read_dir(&shards).unwrap() {
        let p = e.unwrap().path();
        n += std::fs::read_to_string(p).unwrap().lines().count();
    }
    assert_eq!(n, 1, "샤드 줄 수");
    assert!(stderr(&o).contains("duplicates=1"), "{}", stderr(&o));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn wrapper_error_lines_are_skipped_and_counted() {
    let d = tmp("wrapper_err");
    write_sem(&d, "L1", "abc", "v1");
    let p = d.join("laws.jsonl");
    let body = format!(
        "{}\n{}\n",
        serde_json::to_string(&json!({"file": "bad.xml", "law": null, "err": "boom"})).unwrap(),
        serde_json::to_string(&law("L1")).unwrap()
    );
    std::fs::write(&p, body).unwrap();
    let o = run(&d, &p, &[]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert_eq!(lines(&o).len(), 1);
    assert!(stderr(&o).contains("skipped=1 (err=1, null=0)"), "{}", stderr(&o));
    // 오류 줄만 있으면 처리한 법령이 없으므로 0 이 아니다
    std::fs::write(&p, format!("{}\n", serde_json::to_string(&json!({"file": "bad.xml", "law": null, "err": "boom"})).unwrap())).unwrap();
    let o = run(&d, &p, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn stale_shards_are_cleared_including_uppercase_names() {
    let d = tmp("stale_shards");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1")]);
    let shards = d.join("shards");
    std::fs::create_dir_all(&shards).unwrap();
    std::fs::write(shards.join("norm-00.jsonl"), b"stale\n").unwrap();
    std::fs::write(shards.join("norm-01.JSONL"), b"stale\n").unwrap();
    let o = run(&d, &laws, &["--shards", shards.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(!shards.join("norm-01.JSONL").exists(), "대문자 확장자도 지운다");
    assert!(!shards.join("norm-00.jsonl").exists(), "낡은 파일은 지운다");
    let mut written = 0;
    for e in std::fs::read_dir(&shards).unwrap() {
        let p = e.unwrap().path();
        let body = std::fs::read_to_string(&p).unwrap();
        assert!(!body.contains("stale"), "{} 에 낡은 내용이 남았다", p.display());
        written += body.lines().filter(|l| !l.trim().is_empty()).count();
    }
    assert_eq!(written, 1, "새 샤드 줄");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn shard_name_that_is_a_directory_stops_before_deleting() {
    // 예전에는 일부를 지운 뒤 `remove_file().unwrap()` 으로 패닉했다
    let d = tmp("shard_dir");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1")]);
    let shards = d.join("shards");
    std::fs::create_dir_all(shards.join("def-00.jsonl")).unwrap();
    std::fs::write(shards.join("norm-00.jsonl"), b"keep\n").unwrap();
    let o = run(&d, &laws, &["--shards", shards.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    assert!(stderr(&o).contains("폴더입니다"), "{}", stderr(&o));
    assert!(shards.join("norm-00.jsonl").exists(), "일부만 지우고 멈추지 않는다");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn broken_knp_table_stops_before_touching_outputs() {
    let d = tmp("knp");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1")]);
    let knp = d.join("knp.jsonl");
    std::fs::write(&knp, b"{\"text\":\"t\",\"ok\":\"false\",\"truncated\":false}\n").unwrap();
    let out = d.join("recs.jsonl");
    std::fs::write(&out, b"{\"id\":\"OLD\"}\n").unwrap();
    let o = run(&d, &laws, &["--knp", knp.to_str().unwrap(), "--out", out.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    assert!(stderr(&o).contains("ok"), "{}", stderr(&o));
    assert_eq!(std::fs::read(&out).unwrap(), b"{\"id\":\"OLD\"}\n");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn unreadable_window_is_rejected_before_writing() {
    let d = tmp("window");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1")]);
    let out = d.join("recs.jsonl");
    std::fs::write(&out, b"{\"id\":\"OLD\"}\n").unwrap();
    for w in ["0", "abc", "-1"] {
        let o = run(&d, &laws, &["--window", w, "--out", out.to_str().unwrap()]);
        assert_eq!(o.status.code(), Some(2), "window={w}: {}", stderr(&o));
        assert_eq!(std::fs::read(&out).unwrap(), b"{\"id\":\"OLD\"}\n", "window={w}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn empty_laws_file_is_a_nonzero_exit() {
    // 빈 파일·공백 줄만 있는 입력이 빈 산출물과 함께 성공 종료하던 자리(#751)
    let d = tmp("empty_laws");
    write_sem(&d, "L1", "abc", "v1");
    for body in ["", "\n  \n\n"] {
        let p = d.join("laws.jsonl");
        std::fs::write(&p, body).unwrap();
        let o = run(&d, &p, &[]);
        assert_eq!(o.status.code(), Some(1), "body={body:?}: {}", stderr(&o));
        assert!(lines(&o).is_empty());
        assert!(stderr(&o).contains("laws=0"), "{}", stderr(&o));
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn trailing_output_paths_are_opened_before_writing() {
    // `--knp-templates`·`--knp-collect` 경로 오류가 본 산출물을 쓴 뒤에야 드러나던 자리(#751):
    // 처리 전에 열어 두므로 본 출력은 손대지 않은 채 종료 코드 2 다.
    let d = tmp("trailing_out");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1")]);
    let knp = d.join("knp.jsonl");
    std::fs::write(&knp, b"").unwrap();
    let out = d.join("recs.jsonl");
    let bad = d.join("no-such-dir").join("x.jsonl");
    for extra in [
        vec!["--knp", knp.to_str().unwrap(), "--knp-templates", bad.to_str().unwrap()],
        vec!["--knp-collect", bad.to_str().unwrap()],
    ] {
        std::fs::write(&out, b"{\"id\":\"OLD\"}\n").unwrap();
        let mut args = vec!["--out", out.to_str().unwrap()];
        args.extend(extra);
        let o = run(&d, &laws, &args);
        assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
        assert_eq!(std::fs::read(&out).unwrap(), b"{\"id\":\"OLD\"}\n");
    }
    // 쓸 수 있는 경로면 후행 산출물도 그대로 나온다(옛 내용은 잘린다)
    let collect = d.join("collect.jsonl");
    std::fs::write(&collect, b"STALE-STALE-STALE\n").unwrap();
    let o = run(&d, &laws, &["--knp-collect", collect.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(!std::fs::read_to_string(&collect).unwrap().contains("STALE"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn trailing_output_same_file_as_out_or_laws_is_rejected() {
    // 후행 산출물(`--knp-templates`·`--knp-collect`)이 `--out`·입력 `--laws`와 같은
    // 파일이면 뒤의 자르기가 앞 산출물·입력을 덮어쓰고도 종료 코드 0 이던 자리(#751):
    // 열기 전에 거부하고 기존 파일은 손대지 않는다.
    let d = tmp("trailing_same");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1")]);
    let laws_body = std::fs::read(&laws).unwrap();
    let knp = d.join("knp.jsonl");
    std::fs::write(&knp, b"").unwrap();
    let out = d.join("recs.jsonl");
    for extra in [
        vec!["--out", out.to_str().unwrap(), "--knp-collect", out.to_str().unwrap()],
        vec!["--knp-collect", laws.to_str().unwrap()],
        vec!["--out", out.to_str().unwrap(), "--knp", knp.to_str().unwrap(), "--knp-templates", out.to_str().unwrap()],
        vec!["--knp", knp.to_str().unwrap(), "--knp-templates", laws.to_str().unwrap()],
    ] {
        std::fs::write(&out, b"{\"id\":\"OLD\"}\n").unwrap();
        let o = run(&d, &laws, &extra);
        assert_eq!(o.status.code(), Some(2), "{extra:?}: {}", stderr(&o));
        assert!(stderr(&o).contains("같은 파일"), "{extra:?}: {}", stderr(&o));
        assert_eq!(std::fs::read(&out).unwrap(), b"{\"id\":\"OLD\"}\n", "{extra:?}");
        assert_eq!(std::fs::read(&laws).unwrap(), laws_body, "{extra:?}");
    }
    // 하드링크로 이름만 다른 같은 파일도 거부한다
    #[cfg(unix)]
    {
        std::fs::write(&out, b"{\"id\":\"OLD\"}\n").unwrap();
        let link = d.join("collect-link.jsonl");
        let _ = std::fs::remove_file(&link);
        std::fs::hard_link(&out, &link).unwrap();
        let o = run(&d, &laws, &["--out", out.to_str().unwrap(), "--knp-collect", link.to_str().unwrap()]);
        assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
        assert_eq!(std::fs::read(&out).unwrap(), b"{\"id\":\"OLD\"}\n");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn output_same_file_as_other_inputs_is_rejected() {
    // 산출물이 `--laws` 밖의 파일 입력(`--chains`·`--ord-deleg`·`--rec-ids`·`--knp`)과
    // 같은 파일이면 입력이 산출물로 덮어써지고도 종료 코드 0 이던 자리(#751 재리뷰):
    // 열기 전에 거부하고 입력은 손대지 않는다.
    let d = tmp("output_input_same");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1")]);
    let chains = d.join("chains.json");
    std::fs::write(&chains, b"{}").unwrap();
    let deleg = d.join("deleg.jsonl");
    std::fs::write(&deleg, b"").unwrap();
    let deleg_csv = format!("{},{}", d.join("none.jsonl").display(), deleg.display());
    let ids = d.join("ids.json");
    std::fs::write(&ids, b"[\"L1\"]").unwrap();
    let knp = d.join("knp.jsonl");
    std::fs::write(&knp, b"").unwrap();
    let rec_dir = d.join("rec");
    for (extra, input) in [
        (vec!["--chains", chains.to_str().unwrap(), "--knp-collect", chains.to_str().unwrap()], &chains),
        (vec!["--ord-deleg", deleg_csv.as_str(), "--out", deleg.to_str().unwrap()], &deleg),
        (
            vec![
                "--rec-dir", rec_dir.to_str().unwrap(), "--rec-ver", "{}", "--rec-ids", ids.to_str().unwrap(),
                "--knp-collect", ids.to_str().unwrap(),
            ],
            &ids,
        ),
        (vec!["--knp", knp.to_str().unwrap(), "--knp-collect", knp.to_str().unwrap()], &knp),
        (vec!["--knp", knp.to_str().unwrap(), "--knp-templates", knp.to_str().unwrap()], &knp),
    ] {
        let before = std::fs::read(input).unwrap();
        let o = run(&d, &laws, &extra);
        assert_eq!(o.status.code(), Some(2), "{extra:?}: {}", stderr(&o));
        assert!(stderr(&o).contains("같은 파일"), "{extra:?}: {}", stderr(&o));
        assert_eq!(std::fs::read(input).unwrap(), before, "{extra:?}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn output_inside_input_dirs_is_rejected() {
    // 산출물이 디렉터리 입력(`--shards`·`--sem-dir`·`--rec-dir`) 안에 있으면
    // 샤드 정리가 연 파일을 지우거나 캐시를 자르고도 종료 코드 0 이던 자리
    // (#751 재리뷰): 열기 전에 거부하고 안의 파일은 손대지 않는다.
    let d = tmp("output_inside_dirs");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1")]);
    let cache = d.join("sem").join("L1.jsonl");
    let cache_body = std::fs::read(&cache).unwrap();
    let shards = d.join("shards");
    std::fs::create_dir_all(&shards).unwrap();
    let stale = shards.join("norm-00.jsonl");
    std::fs::write(&stale, b"{\"old\":true}\n").unwrap();
    let in_shards = shards.join("recs.jsonl");
    std::fs::write(&in_shards, b"{\"id\":\"OLD\"}\n").unwrap();
    let rec_dir = d.join("rec");
    let in_rec = rec_dir.join("c.jsonl");
    let shards2 = d.join("shards2");
    let in_shards2 = shards2.join("recs.jsonl");
    for extra in [
        vec!["--shards", shards.to_str().unwrap(), "--out", in_shards.to_str().unwrap()],
        vec!["--out", cache.to_str().unwrap()],
        vec!["--rec-dir", rec_dir.to_str().unwrap(), "--rec-ver", "{}", "--knp-collect", in_rec.to_str().unwrap()],
        // 아직 없는 샤드 폴더 안 산출물도 거부한다(폴더를 만들지 않는다)
        vec!["--shards", shards2.to_str().unwrap(), "--out", in_shards2.to_str().unwrap()],
    ] {
        let o = run(&d, &laws, &extra);
        assert_eq!(o.status.code(), Some(2), "{extra:?}: {}", stderr(&o));
        assert!(stderr(&o).contains("디렉터리 안"), "{extra:?}: {}", stderr(&o));
    }
    assert_eq!(std::fs::read(&in_shards).unwrap(), b"{\"id\":\"OLD\"}\n");
    assert_eq!(std::fs::read(&stale).unwrap(), b"{\"old\":true}\n");
    assert_eq!(std::fs::read(&cache).unwrap(), cache_body);
    assert!(!rec_dir.join("c.jsonl").exists());
    assert!(!d.join("shards2").exists());
    // 심볼릭 링크로 우회해도 거부한다: 밖 링크가 캐시를 가리키거나,
    // 샤드 안 링크 이름이 밖 파일을 가리키는 경우 모두다.
    #[cfg(unix)]
    {
        let link_out = d.join("link-out.jsonl");
        std::os::unix::fs::symlink(&cache, &link_out).unwrap();
        let o = run(&d, &laws, &["--out", link_out.to_str().unwrap()]);
        assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
        let target = d.join("target.jsonl");
        std::fs::write(&target, b"{\"id\":\"OLD\"}\n").unwrap();
        let link_in = shards.join("link.jsonl");
        std::os::unix::fs::symlink(&target, &link_in).unwrap();
        let o = run(&d, &laws, &["--shards", shards.to_str().unwrap(), "--out", link_in.to_str().unwrap()]);
        assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
        assert_eq!(std::fs::read(&target).unwrap(), b"{\"id\":\"OLD\"}\n");
        assert_eq!(std::fs::read(&cache).unwrap(), cache_body);
    }
    // 이름 접두사만 같은 형제 폴더(`sem2`) 안 산출물은 정상이다.
    let sem2 = d.join("sem2");
    std::fs::create_dir_all(&sem2).unwrap();
    let ok_out = sem2.join("recs.jsonl");
    let o = run(&d, &laws, &["--shards", shards.to_str().unwrap(), "--out", ok_out.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(std::fs::read_to_string(&ok_out).unwrap().contains("\"L1\""));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn jobs_and_window_bounds_are_enforced_904() {
    let d = tmp("bounds_904");
    let laws = d.join("no-such-laws.jsonl");
    for (flag, value) in [("--jobs", "1025"), ("--window", "1048577")] {
        let o = run(&d, &laws, &[flag, value]);
        assert_eq!(o.status.code(), Some(2), "{flag} {value}: {}", stderr(&o));
        assert!(stderr(&o).contains("상한"), "{flag} {value}: {}", stderr(&o));
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[cfg(unix)]
#[test]
fn non_utf8_arg_is_usage_error_904() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let o = Command::new(BIN)
        .arg(OsString::from_vec(vec![b'x', 0xff]))
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    assert!(stderr(&o).contains("UTF-8"), "{}", stderr(&o));
    assert!(!stderr(&o).contains("panicked"), "{}", stderr(&o));
}

#[test]
fn mid_run_failure_keeps_old_output_and_removes_temp_904() {
    use std::io::Write;
    let d = tmp("out_atomic_904");
    write_sem(&d, "L1", "abc", "v1");
    let laws_path = d.join("laws.jsonl");
    {
        let mut f = std::fs::File::create(&laws_path).unwrap();
        writeln!(f, "{}", serde_json::to_string(&law("L1")).unwrap()).unwrap();
        writeln!(f, "{{not json").unwrap();
    }
    let out = d.join("recs.jsonl");
    std::fs::write(&out, b"{\"id\":\"OLD\"}\n").unwrap();
    let o = run(&d, &laws_path, &["--out", out.to_str().unwrap(), "--window", "1"]);
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    assert_eq!(
        std::fs::read(&out).unwrap(),
        b"{\"id\":\"OLD\"}\n",
        "중간 실패에 옛 산출물이 사라지면 안 된다"
    );
    let leftovers: Vec<String> = std::fs::read_dir(&d)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp."))
        .collect();
    assert!(leftovers.is_empty(), "임시 파일이 남았다: {leftovers:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn successful_run_commits_output_via_rename_904() {
    let d = tmp("out_commit_904");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1")]);
    let out = d.join("recs.jsonl");
    std::fs::write(&out, b"OLD\n").unwrap();
    let o = run(&d, &laws, &["--out", out.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let body = std::fs::read_to_string(&out).unwrap();
    assert!(body.contains("\"L1\""), "{body}");
    assert!(!body.contains("OLD"), "{body}");
    let leftovers: Vec<String> = std::fs::read_dir(&d)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp."))
        .collect();
    assert!(leftovers.is_empty(), "임시 파일이 남았다: {leftovers:?}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn empty_or_all_failing_laws_and_dir_out_preserve_existing_out_904() {
    let d = tmp("out_preserve_on_exit1_904");
    write_sem(&d, "L1", "abc", "v1");
    let out = d.join("recs.jsonl");
    std::fs::write(&out, b"{\"id\":\"OLD\"}\n").unwrap();

    // 빈 입력·err 래퍼만 있는 입력·전건 실패 입력(exit 1) 모두 옛 `--out` 을 덮어쓰지 않고 임시 파일을 남기지 않는다.
    let empty_laws = d.join("empty.jsonl");
    std::fs::write(&empty_laws, "\n").unwrap();
    let err_laws = d.join("err_only.jsonl");
    std::fs::write(&err_laws, "{\"file\":\"bad.xml\",\"law\":null,\"err\":\"boom\"}\n").unwrap();
    let fail_laws = write_laws(&d, &[law("NOPE")]);

    for p in [&empty_laws, &err_laws, &fail_laws] {
        let o = run(&d, p, &["--out", out.to_str().unwrap()]);
        assert_eq!(o.status.code(), Some(1), "{}: {}", p.display(), stderr(&o));
        assert_eq!(std::fs::read(&out).unwrap(), b"{\"id\":\"OLD\"}\n", "{}", p.display());
        let leftovers: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    // `--out` 이 디렉터리면 법령을 처리하기 전에 즉시 거부한다.
    let out_dir = d.join("out_is_dir");
    std::fs::create_dir_all(&out_dir).unwrap();
    let ok_laws = write_laws(&d, &[law("L1")]);
    let o = run(&d, &ok_laws, &["--out", out_dir.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    let _ = std::fs::remove_dir_all(&d);
}
