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

/// `sem/L1.jsonl`(맞는 캐시)을 써 둔다. `_meta.rows`·`_meta.ast` 는 생산자(klaw-sem)와 같은 기준을 싣는다(#22).
fn write_sem(dir: &Path, id: &str, sha: &str, version: &str) {
    std::fs::create_dir_all(dir.join("sem")).unwrap();
    let mut l = law(id);
    l["sha256"] = json!(sha);
    let row_line = format!("{}\n", serde_json::to_string(&sem_row()).unwrap());
    let body = format!(
        "{}\n{}",
        serde_json::to_string(&json!({"_meta": true, "sha256": sha, "version": version,
                "ast": klaw_rec::util::law_input_sig(&l), "rows": 1,
                "rows_sha256": klaw_rec::util::sem_rows_sha256([row_line.as_bytes()])}))
        .unwrap(),
        row_line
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
    let o = run(
        &d,
        &d.join("no-such-laws.jsonl"),
        &[
            "--out",
            out.to_str().unwrap(),
            "--shards",
            shards.to_str().unwrap(),
        ],
    );
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    assert_eq!(std::fs::read(&out).unwrap(), b"{\"id\":\"OLD\"}\n");
    assert_eq!(
        std::fs::read(shards.join("norm-00.jsonl")).unwrap(),
        b"{\"old\":true}\n"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn unknown_option_and_positional_argument_are_errors() {
    let d = tmp("bad_args");
    let laws = write_laws(&d, &[law("L1")]);
    // `--job 4` 같은 오타는 조용히 무시되던 것
    let o = run(&d, &laws, &["--job", "4"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(
        stderr(&o).contains("알 수 없는 옵션 --job"),
        "{}",
        stderr(&o)
    );
    // 대시 없는 `laws FILE` 도 옵션으로 인정되던 것
    let mut c = Command::new(BIN);
    let o = c
        .args(["records", "laws", laws.to_str().unwrap()])
        .output()
        .unwrap();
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

/// #22: 부분 실패(일부 법령 오류)는 종료 코드 1 이고, 오류 행은 `recs: null` 로 정상 0건 법령과 구분된다.
#[test]
fn partial_failure_is_nonzero_and_marks_error_rows() {
    let d = tmp("partial");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1"), law("NOPE")]);
    let o = run(&d, &laws, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    let l = lines(&o);
    assert_eq!(l.len(), 2);
    assert!(l[0]["err"].is_null());
    assert_eq!(l[0]["id"], json!("L1"));
    assert!(l[0]["recs"].is_array(), "정상 법령은 recs 배열: {}", l[0]);
    assert!(
        l[0]["qty_dropped"].is_number(),
        "qty_dropped 를 줄에도 싣는다: {}",
        l[0]
    );
    assert!(
        l[0]["local_reserve"].is_object(),
        "local_reserve 를 줄에도 싣는다: {}",
        l[0]
    );
    assert!(l[1]["err"].as_str().unwrap().contains("sem cache"));
    assert!(l[1]["recs"].is_null(), "오류 행은 recs 가 null: {}", l[1]);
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
    // 중복 줄은 오류 행이므로 부분 실패(종료 코드 1)이고, 샤드는 바꾸지 않는다.
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    let l = lines(&o);
    assert_eq!(l.len(), 2);
    assert!(l[0]["err"].is_null());
    assert!(
        l[1]["err"].as_str().unwrap().contains("중복된 법령 id"),
        "{}",
        stderr(&o)
    );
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
    // #22: 건너뛴 줄도 출력에 행으로 남기고, 건너뛴 것이 있으면 부분 실패(종료 코드 1)다.
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    let l = lines(&o);
    assert_eq!(l.len(), 2, "입력 줄 수만큼 행이 나온다: {l:?}");
    assert!(l[0]["id"].is_null());
    assert!(l[0]["err"].as_str().unwrap().contains("건너뛰"), "{}", l[0]);
    assert!(l[0]["recs"].is_null());
    assert_eq!(l[1]["id"], json!("L1"));
    assert!(l[1]["err"].is_null());
    assert!(
        stderr(&o).contains("skipped=1 (err=1, null=0)"),
        "{}",
        stderr(&o)
    );
    // 오류 줄만 있으면 처리한 법령이 없으므로 0 이 아니다
    std::fs::write(
        &p,
        format!(
            "{}\n",
            serde_json::to_string(&json!({"file": "bad.xml", "law": null, "err": "boom"})).unwrap()
        ),
    )
    .unwrap();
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
    assert!(
        !shards.join("norm-01.JSONL").exists(),
        "대문자 확장자도 지운다"
    );
    assert!(!shards.join("norm-00.jsonl").exists(), "낡은 파일은 지운다");
    let mut written = 0;
    for e in std::fs::read_dir(&shards).unwrap() {
        let p = e.unwrap().path();
        let body = std::fs::read_to_string(&p).unwrap();
        assert!(
            !body.contains("stale"),
            "{} 에 낡은 내용이 남았다",
            p.display()
        );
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
    assert!(
        shards.join("norm-00.jsonl").exists(),
        "일부만 지우고 멈추지 않는다"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn broken_knp_table_stops_before_touching_outputs() {
    let d = tmp("knp");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1")]);
    let knp = d.join("knp.jsonl");
    std::fs::write(
        &knp,
        b"{\"text\":\"t\",\"ok\":\"false\",\"truncated\":false}\n",
    )
    .unwrap();
    let out = d.join("recs.jsonl");
    std::fs::write(&out, b"{\"id\":\"OLD\"}\n").unwrap();
    let o = run(
        &d,
        &laws,
        &[
            "--knp",
            knp.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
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
        assert_eq!(
            std::fs::read(&out).unwrap(),
            b"{\"id\":\"OLD\"}\n",
            "window={w}"
        );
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
        vec![
            "--knp",
            knp.to_str().unwrap(),
            "--knp-templates",
            bad.to_str().unwrap(),
        ],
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
        vec![
            "--out",
            out.to_str().unwrap(),
            "--knp-collect",
            out.to_str().unwrap(),
        ],
        vec!["--knp-collect", laws.to_str().unwrap()],
        vec![
            "--out",
            out.to_str().unwrap(),
            "--knp",
            knp.to_str().unwrap(),
            "--knp-templates",
            out.to_str().unwrap(),
        ],
        vec![
            "--knp",
            knp.to_str().unwrap(),
            "--knp-templates",
            laws.to_str().unwrap(),
        ],
    ] {
        std::fs::write(&out, b"{\"id\":\"OLD\"}\n").unwrap();
        let o = run(&d, &laws, &extra);
        assert_eq!(o.status.code(), Some(2), "{extra:?}: {}", stderr(&o));
        assert!(
            stderr(&o).contains("같은 파일"),
            "{extra:?}: {}",
            stderr(&o)
        );
        assert_eq!(
            std::fs::read(&out).unwrap(),
            b"{\"id\":\"OLD\"}\n",
            "{extra:?}"
        );
        assert_eq!(std::fs::read(&laws).unwrap(), laws_body, "{extra:?}");
    }
    // 하드링크로 이름만 다른 같은 파일도 거부한다
    #[cfg(unix)]
    {
        std::fs::write(&out, b"{\"id\":\"OLD\"}\n").unwrap();
        let link = d.join("collect-link.jsonl");
        let _ = std::fs::remove_file(&link);
        std::fs::hard_link(&out, &link).unwrap();
        let o = run(
            &d,
            &laws,
            &[
                "--out",
                out.to_str().unwrap(),
                "--knp-collect",
                link.to_str().unwrap(),
            ],
        );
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
    let deleg_csv = format!("{}", deleg.display());
    let ids = d.join("ids.json");
    std::fs::write(&ids, b"[\"L1\"]").unwrap();
    let knp = d.join("knp.jsonl");
    std::fs::write(&knp, b"").unwrap();
    let rec_dir = d.join("rec");
    for (extra, input) in [
        (
            vec![
                "--chains",
                chains.to_str().unwrap(),
                "--knp-collect",
                chains.to_str().unwrap(),
            ],
            &chains,
        ),
        (
            vec![
                "--ord-deleg",
                deleg_csv.as_str(),
                "--out",
                deleg.to_str().unwrap(),
            ],
            &deleg,
        ),
        (
            vec![
                "--rec-dir",
                rec_dir.to_str().unwrap(),
                "--rec-ver",
                "{}",
                "--rec-ids",
                ids.to_str().unwrap(),
                "--knp-collect",
                ids.to_str().unwrap(),
            ],
            &ids,
        ),
        (
            vec![
                "--knp",
                knp.to_str().unwrap(),
                "--knp-collect",
                knp.to_str().unwrap(),
            ],
            &knp,
        ),
        (
            vec![
                "--knp",
                knp.to_str().unwrap(),
                "--knp-templates",
                knp.to_str().unwrap(),
            ],
            &knp,
        ),
    ] {
        let before = std::fs::read(input).unwrap();
        let o = run(&d, &laws, &extra);
        assert_eq!(o.status.code(), Some(2), "{extra:?}: {}", stderr(&o));
        assert!(
            stderr(&o).contains("같은 파일"),
            "{extra:?}: {}",
            stderr(&o)
        );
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
        vec![
            "--shards",
            shards.to_str().unwrap(),
            "--out",
            in_shards.to_str().unwrap(),
        ],
        vec!["--out", cache.to_str().unwrap()],
        vec![
            "--rec-dir",
            rec_dir.to_str().unwrap(),
            "--rec-ver",
            "{}",
            "--knp-collect",
            in_rec.to_str().unwrap(),
        ],
        // 아직 없는 샤드 폴더 안 산출물도 거부한다(폴더를 만들지 않는다)
        vec![
            "--shards",
            shards2.to_str().unwrap(),
            "--out",
            in_shards2.to_str().unwrap(),
        ],
    ] {
        let o = run(&d, &laws, &extra);
        assert_eq!(o.status.code(), Some(2), "{extra:?}: {}", stderr(&o));
        assert!(
            stderr(&o).contains("디렉터리 안"),
            "{extra:?}: {}",
            stderr(&o)
        );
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
        let o = run(
            &d,
            &laws,
            &[
                "--shards",
                shards.to_str().unwrap(),
                "--out",
                link_in.to_str().unwrap(),
            ],
        );
        assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
        assert_eq!(std::fs::read(&target).unwrap(), b"{\"id\":\"OLD\"}\n");
        assert_eq!(std::fs::read(&cache).unwrap(), cache_body);
    }
    // 이름 접두사만 같은 형제 폴더(`sem2`) 안 산출물은 정상이다.
    let sem2 = d.join("sem2");
    std::fs::create_dir_all(&sem2).unwrap();
    let ok_out = sem2.join("recs.jsonl");
    let o = run(
        &d,
        &laws,
        &[
            "--shards",
            shards.to_str().unwrap(),
            "--out",
            ok_out.to_str().unwrap(),
        ],
    );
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
        assert!(
            stderr(&o).contains("상한"),
            "{flag} {value}: {}",
            stderr(&o)
        );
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
    let o = run(
        &d,
        &laws_path,
        &["--out", out.to_str().unwrap(), "--window", "1"],
    );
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
    std::fs::write(
        &err_laws,
        "{\"file\":\"bad.xml\",\"law\":null,\"err\":\"boom\"}\n",
    )
    .unwrap();
    let fail_laws = write_laws(&d, &[law("NOPE")]);

    for p in [&empty_laws, &err_laws, &fail_laws] {
        let o = run(&d, p, &["--out", out.to_str().unwrap()]);
        assert_eq!(o.status.code(), Some(1), "{}: {}", p.display(), stderr(&o));
        assert_eq!(
            std::fs::read(&out).unwrap(),
            b"{\"id\":\"OLD\"}\n",
            "{}",
            p.display()
        );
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

/// `sem/<id>.jsonl` 을 주어진 법령과 맞는 `_meta`(ast·rows 포함)로 쓴다.
fn write_sem_for(dir: &Path, l: &Value, version: &str) {
    std::fs::create_dir_all(dir.join("sem")).unwrap();
    let id = l["id"].as_str().unwrap();
    let rows: Vec<String> = vec![format!("{}\n", serde_json::to_string(&sem_row()).unwrap())];
    let body = format!(
        "{}\n{}",
        serde_json::to_string(
            &json!({"_meta": true, "sha256": l["sha256"], "version": version,
                "ast": klaw_rec::util::law_input_sig(l), "rows": rows.len(),
                "rows_sha256": klaw_rec::util::sem_rows_sha256(rows.iter().map(|r| r.as_bytes()))})
        )
        .unwrap(),
        rows.concat()
    );
    std::fs::write(dir.join("sem").join(format!("{id}.jsonl")), body).unwrap();
}

/// #22: 부분 오류에서 기존 샤드(완전한 이전 결과)를 부분 결과로 덮지 않고, 오류 행은 `--out` 에 남긴다.
#[test]
fn partial_failure_keeps_old_shards_and_commits_error_rows() {
    let d = tmp("partial_shards");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1"), law("NOPE")]);
    let shards = d.join("shards");
    std::fs::create_dir_all(&shards).unwrap();
    std::fs::write(shards.join("norm-00.jsonl"), b"OLD-SHARD\n").unwrap();
    let out = d.join("recs.jsonl");
    let o = run(
        &d,
        &laws,
        &[
            "--shards",
            shards.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert_eq!(
        std::fs::read(shards.join("norm-00.jsonl")).unwrap(),
        b"OLD-SHARD\n",
        "부분 결과가 완전한 샤드를 덮으면 안 된다"
    );
    let body = std::fs::read_to_string(&out).unwrap();
    let rows: Vec<Value> = body
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 2, "{body}");
    assert!(rows[0]["err"].is_null());
    assert!(rows[1]["err"].as_str().unwrap().contains("sem cache"));
    assert!(rows[1]["recs"].is_null());
    // 임시 샤드 폴더가 남지 않는다
    let leftovers: Vec<String> = std::fs::read_dir(&shards)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains("klaw-rec-tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    // 양성 대조: 오류가 없으면 새 샤드가 바뀌어 들어간다
    let ok_laws = write_laws(&d, &[law("L1")]);
    let o = run(&d, &ok_laws, &["--shards", shards.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(
        !shards.join("norm-00.jsonl").exists()
            || std::fs::read(shards.join("norm-00.jsonl")).unwrap() != b"OLD-SHARD\n"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #22: `--rec-dir` 단독 실행이 `_rec_index.pkl` 까지 갱신해 본 경로(klaw-sem) 계약 `(sha, cs, sig)` 와 맞춘다.
#[test]
fn rec_dir_writes_index_with_klaw_sem_signature() {
    use klaw_rec::recpkl::{self, P};
    let d = tmp("rec_index");
    let l = law("L1");
    write_sem_for(&d, &l, "v1");
    let laws = write_laws(&d, &[l.clone()]);
    let rec_dir = d.join("sem").join("_rec");
    let rec_ver_json = r#"["V1","REC1",true]"#;
    let o = run(
        &d,
        &laws,
        &[
            "--rec-dir",
            rec_dir.to_str().unwrap(),
            "--rec-ver",
            rec_ver_json,
        ],
    );
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(rec_dir.join("L1.pkl").exists(), "레코드 캐시 파일");
    let ver = recpkl::ver_of(rec_ver_json).unwrap();
    let idx = recpkl::Index::try_load(&d.join("sem").join("_rec_index.pkl"), &ver).expect("index");
    let opt = recpkl::opt_sig("v1", None, None, None, false, None, None).unwrap();
    let cs = recpkl::ctx_sig(&l, None, None).unwrap();
    let sig = P::Str(format!("{}|opt:{}", klaw_rec::util::law_input_sig(&l), opt));
    assert_eq!(
        idx.map.get("L1"),
        Some(&P::Tuple(vec![P::Str("abc".into()), cs, sig])),
        "klaw-sem rec_hit 와 같은 항목"
    );
    // 색인 갱신은 klaw-sem 과 같은 잠금 파일 아래에서 한다 (#22 리뷰)
    assert!(
        d.join("sem").join("_rec_index.lock").exists(),
        "색인 잠금 파일"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// #22: 손상된 색인은 빈 색인과 구분해 경고하고 새로 쓴다. 양성: 깨진 색인이 없으면 경고가 없다.
#[test]
fn corrupt_rec_index_is_reported_and_rebuilt() {
    let d = tmp("rec_index_corrupt");
    write_sem(&d, "L1", "abc", "v1");
    let laws = write_laws(&d, &[law("L1")]);
    let rec_dir = d.join("sem").join("_rec");
    let rec_ver_json = r#"["V1","REC1",true]"#;
    let idx_path = d.join("sem").join("_rec_index.pkl");
    std::fs::write(&idx_path, b"not a pickle").unwrap();
    let o = run(
        &d,
        &laws,
        &[
            "--rec-dir",
            rec_dir.to_str().unwrap(),
            "--rec-ver",
            rec_ver_json,
        ],
    );
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(stderr(&o).contains("rec index 경고"), "{}", stderr(&o));
    let ver = klaw_rec::recpkl::ver_of(rec_ver_json).unwrap();
    let idx = klaw_rec::recpkl::Index::try_load(&idx_path, &ver).expect("rebuilt index parses");
    assert!(idx.map.contains_key("L1"), "색인이 새로 쓰여야 한다");
    // 양성: 이제 색인이 정상이므로 경고가 없다
    let o = run(
        &d,
        &laws,
        &[
            "--rec-dir",
            rec_dir.to_str().unwrap(),
            "--rec-ver",
            rec_ver_json,
        ],
    );
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(!stderr(&o).contains("rec index 경고"), "{}", stderr(&o));
    let _ = std::fs::remove_dir_all(&d);
}

/// #22: 시행 전(future) 조문이 있는 volatile 법령은 레코드 캐시·색인에 쓰지 않는다.
#[test]
fn volatile_law_is_not_written_to_rec_cache_or_index() {
    let d = tmp("rec_index_volatile");
    let mut l = law("L1");
    l["articles"][0]["future"] = json!(true);
    write_sem_for(&d, &l, "v1");
    let laws = write_laws(&d, &[l]);
    let rec_dir = d.join("sem").join("_rec");
    let rec_ver_json = r#"["V1","REC1",true]"#;
    let o = run(
        &d,
        &laws,
        &[
            "--rec-dir",
            rec_dir.to_str().unwrap(),
            "--rec-ver",
            rec_ver_json,
        ],
    );
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(
        !rec_dir.join("L1.pkl").exists(),
        "volatile 법령은 레코드 캐시를 쓰지 않는다"
    );
    let ver = klaw_rec::recpkl::ver_of(rec_ver_json).unwrap();
    let idx = klaw_rec::recpkl::Index::try_load(&d.join("sem").join("_rec_index.pkl"), &ver)
        .unwrap_or_else(|_| klaw_rec::recpkl::Index {
            ver: ver.clone(),
            map: Default::default(),
        });
    assert!(!idx.map.contains_key("L1"));
    let _ = std::fs::remove_dir_all(&d);
}

/// #19 후속(M9): 조 단위 `future` 없이 항·호·목 중 하나만 `future`인 법령도
/// volatile로 판정되어 레코드 캐시·색인에 쓰이지 않아야 하고, 거짓 표기(`"false"` 등)만
/// 있는 현행 법령은 정상 기록되어야 한다.
#[test]
fn subunit_future_law_is_not_written_to_rec_cache_or_index() {
    let d = tmp("rec_index_subunit_volatile");
    let mut l_para = law("L_PARA");
    l_para["articles"][0]["paras"][0]["future"] = json!(true);

    let mut l_item = law("L_ITEM");
    l_item["articles"][0]["paras"][0]["items"] = json!([
        {"no": 1, "future": true, "text": "1. 미래 호", "subs": []}
    ]);

    let mut l_sub = law("L_SUB");
    l_sub["articles"][0]["paras"][0]["items"] = json!([
        {"no": 1, "text": "1. 현행 호", "subs": [
            {"no": 1, "future": "true", "text": "가. 미래 목"}
        ]}
    ]);

    let mut l_cur = law("L_CUR");
    l_cur["articles"][0]["future"] = json!("false");
    l_cur["articles"][0]["paras"][0]["future"] = json!("0");
    l_cur["articles"][0]["paras"][0]["items"] = json!([
        {"no": 1, "future": "no", "text": "1. 현행 호", "subs": [
            {"no": 1, "future": "false", "text": "가. 현행 목"}
        ]}
    ]);

    for l in [&l_para, &l_item, &l_sub, &l_cur] {
        write_sem_for(&d, l, "v1");
    }
    let laws = write_laws(&d, &[l_para, l_item, l_sub, l_cur]);
    let rec_dir = d.join("sem").join("_rec");
    let rec_ver_json = r#"["V1","REC1",true]"#;
    let o = run(
        &d,
        &laws,
        &[
            "--rec-dir",
            rec_dir.to_str().unwrap(),
            "--rec-ver",
            rec_ver_json,
        ],
    );
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));

    for vid in ["L_PARA", "L_ITEM", "L_SUB"] {
        assert!(
            !rec_dir.join(format!("{vid}.pkl")).exists(),
            "하위 단위 future 법령({vid})은 레코드 캐시를 쓰지 않아야 함"
        );
    }
    assert!(
        rec_dir.join("L_CUR.pkl").exists(),
        "거짓 표기만 있는 현행 법령(L_CUR)은 레코드 캐시가 기록되어야 함"
    );
    let ver = klaw_rec::recpkl::ver_of(rec_ver_json).unwrap();
    let idx = klaw_rec::recpkl::Index::try_load(&d.join("sem").join("_rec_index.pkl"), &ver)
        .expect("index written for L_CUR");
    for vid in ["L_PARA", "L_ITEM", "L_SUB"] {
        assert!(
            !idx.map.contains_key(vid),
            "{vid} must not be in _rec_index.pkl"
        );
    }
    assert!(idx.map.contains_key("L_CUR"));
    let _ = std::fs::remove_dir_all(&d);
}

/// #22: sem 캐시의 rows·ast 가 어긋나면 단독 경로는 부분 결과를 내지 않고 법령 오류로 끝난다.
#[test]
fn stale_sem_meta_rows_or_ast_is_an_error() {
    let d = tmp("sem_stale_meta");
    let l = law("L1");
    let sem = d.join("sem");
    std::fs::create_dir_all(&sem).unwrap();
    let write = |meta: Value| {
        let body = format!(
            "{}\n{}\n",
            serde_json::to_string(&meta).unwrap(),
            serde_json::to_string(&sem_row()).unwrap()
        );
        std::fs::write(sem.join("L1.jsonl"), body).unwrap();
    };
    let laws = write_laws(&d, &[l.clone()]);
    let sig = klaw_rec::util::law_input_sig(&l);
    // 음성: rows 가 실제 줄 수와 다르다
    write(json!({"_meta": true, "sha256": "abc", "version": "v1", "ast": sig, "rows": 5}));
    let o = run(&d, &laws, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(
        lines(&o)[0]["err"].as_str().unwrap().contains("행 수"),
        "{}",
        lines(&o)[0]
    );
    // 음성: ast 가 다른 입력의 서명이다
    write(
        json!({"_meta": true, "sha256": "abc", "version": "v1", "ast": "0000000000000000", "rows": 1}),
    );
    let o = run(&d, &laws, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(
        lines(&o)[0]["err"].as_str().unwrap().contains("ast"),
        "{}",
        lines(&o)[0]
    );
    // 음성 (#19): rows·ast 가 맞아도 행 내용 해시가 없으면 거부한다
    write(json!({"_meta": true, "sha256": "abc", "version": "v1", "ast": sig, "rows": 1}));
    let o = run(&d, &laws, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(
        lines(&o)[0]["err"]
            .as_str()
            .unwrap()
            .contains("rows_sha256"),
        "{}",
        lines(&o)[0]
    );
    // 양성: rows·ast·rows_sha256 이 맞으면 처리한다
    let row_line = format!("{}\n", serde_json::to_string(&sem_row()).unwrap());
    write(
        json!({"_meta": true, "sha256": "abc", "version": "v1", "ast": sig, "rows": 1,
        "rows_sha256": klaw_rec::util::sem_rows_sha256([row_line.as_bytes()])}),
    );
    let o = run(&d, &laws, &[]);
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    assert!(lines(&o)[0]["err"].is_null());
    let _ = std::fs::remove_dir_all(&d);
}
