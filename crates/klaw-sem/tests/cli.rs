//! `klaw-sem` CLI 통합 시험 (#760).
//!
//! 통합 시험은 Cargo 가 `klaw-sem` 실행 파일을 자동으로 빌드하고 `CARGO_BIN_EXE_klaw-sem` 으로
//! 경로를 넘겨주므로, `cargo build` 를 먼저 돌리지 않은 `cargo test` 에서도 늘 실행된다.

use serde_json::{json, Value};
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "klaw_sem_cli_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// #760: 법령 오류로 penalty 단계를 건너뛰면서도 옛 penalty 산출 파일이 남았다.
#[test]
fn issue_760_stale_penalty_outputs_removed_when_step_skipped() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("stale_pen");
    let laws = d.join("laws.jsonl");
    let out = d.join("out");
    let pen = d.join("penalty.jsonl");
    let stats = d.join("penalty-stats.json");
    std::fs::write(
        &laws,
        format!(
            "{}\n",
            json!({"id": "BAD2", "name": "실패법", "kind": "법률", "articles": "not_a_list"})
        ),
    )
    .unwrap();
    std::fs::write(&pen, "{\"stale\":1}\n").unwrap();
    std::fs::write(&stats, "{}").unwrap();
    let status = std::process::Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws.to_string_lossy(),
            "--out",
            &out.to_string_lossy(),
            "--version",
            "vtest",
            "--penalty",
            &pen.to_string_lossy(),
            "--penalty-stats",
            &stats.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
    assert!(
        !pen.exists(),
        "법령 오류로 penalty 를 건너뛰면 옛 산출물을 지워야 함"
    );
    assert!(!stats.exists());
    let _ = std::fs::remove_dir_all(&d);
}

/// #19·#147: 법령 오류 경로(초기 실행 및 segpack 재실행 양쪽)에서 낡은 `junyong_audit.jsonl`·
/// `penalty`·`penalty-stats` 산출물을 모두 제거하고, 삭제 실패 시 보고서를 쓰지 않고 즉시 비정상 종료한다.
#[test]
fn issue_19_cli_law_error_removes_stale_audit_and_penalty_or_fails_loudly() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("stale_audit_e2e");
    let laws = d.join("laws.jsonl");
    let out = d.join("out");
    let pen = d.join("penalty.jsonl");
    let stats = d.join("penalty-stats.json");
    let rep = d.join("report.json");
    let audit = out.join("junyong_audit.jsonl");

    // 1. 비-segpack(`--rec-ver` 미지정) 양성 대조: 정상 실행 산출물을 만들고 잔류 audit(치환 0건)을 제거한다.
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(&audit, "{\"stale_audit\":1}\n").unwrap();
    let ok_law = json!({
        "id": "000001",
        "name": "정상법",
        "kind": "법률",
        "sha256": "abcd",
        "articles": [{"code": 1000, "text": "제1조(목적) 목적을 정한다.", "paras": []}]
    });
    std::fs::write(&laws, format!("{ok_law}\n")).unwrap();
    let ok_out = Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws.to_string_lossy(),
            "--out",
            &out.to_string_lossy(),
            "--version",
            "vtest",
            "--penalty",
            &pen.to_string_lossy(),
            "--penalty-stats",
            &stats.to_string_lossy(),
            "--report",
            &rep.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .output()
        .unwrap();
    assert!(
        ok_out.status.success(),
        "정상 실행 실패: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    assert!(pen.exists() && stats.exists() && rep.exists());
    assert!(
        !audit.exists(),
        "치환 0건 정상 실행에서 옛 junyong_audit.jsonl 은 제거되어야 함"
    );

    // 2. 비-segpack 음성 대조 A(기존 sem 산출물이 있는 상태의 laws 오류 실행): 잔류 audit·penalty·penalty-stats 모두 제거.
    std::fs::write(&audit, "{\"stale_audit_after_warm\":1}\n").unwrap();
    let bad_law = json!({
        "id": "BAD147",
        "name": "실패법",
        "kind": "법률",
        "articles": "not_a_list"
    });
    std::fs::write(&laws, format!("{bad_law}\n")).unwrap();
    let err_out = Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws.to_string_lossy(),
            "--out",
            &out.to_string_lossy(),
            "--version",
            "vtest",
            "--penalty",
            &pen.to_string_lossy(),
            "--penalty-stats",
            &stats.to_string_lossy(),
            "--report",
            &rep.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .output()
        .unwrap();
    assert_eq!(err_out.status.code(), Some(1));
    assert!(
        audit.symlink_metadata().is_err(),
        "laws 오류 시 junyong_audit.jsonl 잔류물이 제거되어야 함"
    );
    assert!(
        !pen.exists() && !stats.exists(),
        "laws 오류 시 penalty 잔류물이 제거되어야 함"
    );

    // 3. 음성 대조 B(초기 빈 out 상태 + 끊어진 심링크 audit 잔류물): 깨진 링크까지 제거.
    let d2 = tmp_dir("stale_audit_fresh");
    let out2 = d2.join("out");
    std::fs::create_dir_all(&out2).unwrap();
    let audit2 = out2.join("junyong_audit.jsonl");
    #[cfg(unix)]
    std::os::unix::fs::symlink(out2.join("missing_target"), &audit2).unwrap();
    #[cfg(not(unix))]
    std::fs::write(&audit2, "stale\n").unwrap();
    let pen2 = d2.join("penalty.jsonl");
    std::fs::write(&pen2, "stale\n").unwrap();
    let st2 = Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws.to_string_lossy(),
            "--out",
            &out2.to_string_lossy(),
            "--version",
            "vtest",
            "--penalty",
            &pen2.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .status()
        .unwrap();
    assert_eq!(st2.code(), Some(1));
    assert!(
        audit2.symlink_metadata().is_err(),
        "끊어진 심링크 junyong_audit.jsonl 도 제거되어야 함"
    );
    assert!(!pen2.exists());

    // 4. 음성 대조 C(삭제 실패 전파): junyong_audit.jsonl 이 디렉터리라 삭제에 실패하면
    // 오류를 삼키고 report.json 까지 진행하지 않고 실패 경로를 밝히며 즉시 비정상 종료한다.
    let rep_fail = d2.join("report_should_not_exist.json");
    std::fs::create_dir_all(&audit2).unwrap();
    let fail_audit = Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws.to_string_lossy(),
            "--out",
            &out2.to_string_lossy(),
            "--version",
            "vtest",
            "--report",
            &rep_fail.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .output()
        .unwrap();
    assert!(!fail_audit.status.success());
    let stderr_audit = String::from_utf8_lossy(&fail_audit.stderr);
    assert!(
        stderr_audit.contains("junyong_audit.jsonl"),
        "audit 삭제 실패 경로가 stderr 에 드러나야 함: {stderr_audit}"
    );
    assert!(
        !rep_fail.exists(),
        "audit 삭제 실패 시 die 로 즉시 중단해 report 를 쓰지 않아야 함"
    );
    std::fs::remove_dir_all(&audit2).unwrap();

    // penalty 삭제 실패도 동일하게 즉시 중단하고 경로를 밝혀야 한다.
    std::fs::create_dir_all(&pen2).unwrap();
    let fail_pen = Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws.to_string_lossy(),
            "--out",
            &out2.to_string_lossy(),
            "--version",
            "vtest",
            "--penalty",
            &pen2.to_string_lossy(),
            "--report",
            &rep_fail.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .output()
        .unwrap();
    assert!(!fail_pen.status.success());
    let stderr_pen = String::from_utf8_lossy(&fail_pen.stderr);
    assert!(
        stderr_pen.contains("penalty.jsonl"),
        "penalty 삭제 실패 경로가 stderr 에 드러나야 함: {stderr_pen}"
    );
    assert!(
        !rep_fail.exists(),
        "penalty 삭제 실패 시 report 를 쓰지 않아야 함"
    );

    // 5. segpack(`--rec-ver` 지정, `use_segpack == true`) 분기 양성·오류 정리·삭제 실패 대조 (#157 nb / M4 고정).
    let rec_ver_str = "[\"vtest\",\"rhash\",false]";
    let ds = tmp_dir("stale_audit_segpack_e2e");
    let laws_s = ds.join("laws.jsonl");
    let out_s = ds.join("out");
    let pen_s = ds.join("penalty.jsonl");
    let stats_s = ds.join("penalty-stats.json");
    let rep_s = ds.join("report.json");
    let audit_s = out_s.join("junyong_audit.jsonl");
    std::fs::create_dir_all(&out_s).unwrap();
    std::fs::write(&audit_s, "{\"stale_seg_init\":1}\n").unwrap();
    std::fs::write(&laws_s, format!("{ok_law}\n")).unwrap();

    // 5a. segpack 정상 실행(양성 대조): segpack 캐시와 penalty·penalty-stats·report 생성 + 잔류 audit 제거.
    let seg_ok = Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws_s.to_string_lossy(),
            "--out",
            &out_s.to_string_lossy(),
            "--version",
            "vtest",
            "--rec-ver",
            rec_ver_str,
            "--penalty",
            &pen_s.to_string_lossy(),
            "--penalty-stats",
            &stats_s.to_string_lossy(),
            "--report",
            &rep_s.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .output()
        .unwrap();
    assert!(
        seg_ok.status.success(),
        "segpack 정상 실행 실패: {}",
        String::from_utf8_lossy(&seg_ok.stderr)
    );
    assert!(pen_s.exists() && stats_s.exists() && rep_s.exists());
    assert!(
        !audit_s.exists(),
        "segpack 치환 0건 정상 실행에서 잔류 audit 제거"
    );

    // 5b. segpack 캐시가 존재하는 상태에서 laws 오류 실행: main.rs segpack 오류 블록에서 audit·penalty·penalty-stats 모두 제거 + rc=1.
    std::fs::write(&audit_s, "{\"stale_seg_warm\":1}\n").unwrap();
    std::fs::write(&laws_s, format!("{bad_law}\n")).unwrap();
    let seg_err = Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws_s.to_string_lossy(),
            "--out",
            &out_s.to_string_lossy(),
            "--version",
            "vtest",
            "--rec-ver",
            rec_ver_str,
            "--penalty",
            &pen_s.to_string_lossy(),
            "--penalty-stats",
            &stats_s.to_string_lossy(),
            "--report",
            &rep_s.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .output()
        .unwrap();
    assert_eq!(seg_err.status.code(), Some(1));
    assert!(
        audit_s.symlink_metadata().is_err(),
        "segpack laws 오류 시 junyong_audit.jsonl 잔류물이 제거되어야 함"
    );
    assert!(
        !pen_s.exists() && !stats_s.exists(),
        "segpack laws 오류 시 penalty·penalty-stats 잔류물이 제거되어야 함"
    );

    // 5c. segpack 분기 삭제 실패 fail-closed: audit 또는 penalty 삭제 실패 시 report 를 쓰지 않고 실패 경로를 stderr 에 남기며 즉시 중단.
    let rep_seg_fail = ds.join("report_seg_should_not_exist.json");
    std::fs::create_dir_all(&audit_s).unwrap();
    let seg_fail_audit = Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws_s.to_string_lossy(),
            "--out",
            &out_s.to_string_lossy(),
            "--version",
            "vtest",
            "--rec-ver",
            rec_ver_str,
            "--report",
            &rep_seg_fail.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .output()
        .unwrap();
    assert!(!seg_fail_audit.status.success());
    let seg_stderr_a = String::from_utf8_lossy(&seg_fail_audit.stderr);
    assert!(
        seg_stderr_a.contains("junyong_audit.jsonl"),
        "segpack audit 삭제 실패 경로가 stderr 에 드러나야 함: {seg_stderr_a}"
    );
    assert!(
        !rep_seg_fail.exists(),
        "segpack audit 삭제 실패 시 report 를 쓰지 않아야 함"
    );
    std::fs::remove_dir_all(&audit_s).unwrap();

    std::fs::create_dir_all(&pen_s).unwrap();
    let seg_fail_pen = Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws_s.to_string_lossy(),
            "--out",
            &out_s.to_string_lossy(),
            "--version",
            "vtest",
            "--rec-ver",
            rec_ver_str,
            "--penalty",
            &pen_s.to_string_lossy(),
            "--report",
            &rep_seg_fail.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .output()
        .unwrap();
    assert!(!seg_fail_pen.status.success());
    let seg_stderr_p = String::from_utf8_lossy(&seg_fail_pen.stderr);
    assert!(
        seg_stderr_p.contains("penalty.jsonl"),
        "segpack penalty 삭제 실패 경로가 stderr 에 드러나야 함: {seg_stderr_p}"
    );
    assert!(
        !rep_seg_fail.exists(),
        "segpack penalty 삭제 실패 시 report 를 쓰지 않아야 함"
    );

    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::remove_dir_all(&d2);
    let _ = std::fs::remove_dir_all(&ds);
}

#[test]
fn test_cli_run_exits_nonzero_on_law_error() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let dir = tmp_dir("cli_fail");
    let laws_p = dir.join("laws.jsonl");
    let out_dir = dir.join("out");
    let pen_p = dir.join("penalty.jsonl");
    let rep_p = dir.join("report.json");
    std::fs::create_dir_all(out_dir.join("sem").join("_rec")).unwrap();
    // 손상된 구버전 sem 캐시 및 구버전 _rec 캐시·색인이 남아 있어도 재분석 실패 시 모두 정리되고 rc=1 로 종료해야 한다.
    std::fs::write(
        out_dir.join("sem").join("BADCLI.jsonl"),
        "{corrupt_stale_cache\n",
    )
    .unwrap();
    let rec_ver_str = "[\"vtest\",\"rhash\",false]";
    let rec_ver_p = klaw_rec::recpkl::ver_of(rec_ver_str).unwrap();
    let stale_rec_p = klaw_rec::recpkl::rec_path(&out_dir.join("sem").join("_rec"), "BADCLI");
    std::fs::write(&stale_rec_p, b"stale_rec_payload").unwrap();
    let mut stale_idx =
        klaw_rec::recpkl::Index::load(&out_dir.join("sem").join("_rec_index.pkl"), &rec_ver_p);
    stale_idx.map.insert(
        "BADCLI".into(),
        klaw_rec::recpkl::P::Tuple(vec![
            klaw_rec::recpkl::P::Str("old_sha".into()),
            klaw_rec::recpkl::P::Str("old_cs".into()),
            klaw_rec::recpkl::P::Str("old_sig".into()),
        ]),
    );
    stale_idx
        .save(&out_dir.join("sem").join("_rec_index.pkl"))
        .unwrap();
    let bad_law = json!({
        "id": "BADCLI",
        "name": "실패법",
        "kind": "법률",
        "sha256": "1234",
        "articles": "not_a_list"
    });
    std::fs::write(&laws_p, format!("{bad_law}\n")).unwrap();
    let status = std::process::Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws_p.to_string_lossy(),
            "--out",
            &out_dir.to_string_lossy(),
            "--version",
            "vtest",
            "--rec-ver",
            rec_ver_str,
            "--penalty",
            &pen_p.to_string_lossy(),
            "--report",
            &rep_p.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .status()
        .unwrap();
    assert_eq!(
        status.code(),
        Some(1),
        "법령 오류 발생 시 klaw-sem run 은 종료 코드 1 이어야 함"
    );
    assert!(!out_dir.join("sem").join("BADCLI.jsonl").exists());
    assert!(
        !stale_rec_p.exists(),
        "실패 법령의 구버전 _rec 피클이 삭제되어야 함"
    );
    let reloaded_idx =
        klaw_rec::recpkl::Index::load(&out_dir.join("sem").join("_rec_index.pkl"), &rec_ver_p);
    assert!(
        !reloaded_idx.map.contains_key("BADCLI"),
        "실패 법령이 _rec_index.pkl 에 남으면 안 됨"
    );
    let rep_v: Value = serde_json::from_str(&std::fs::read_to_string(&rep_p).unwrap()).unwrap();
    assert_eq!(rep_v["errors"], json!(1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// #816: 단독 `ord-deleg`·`run --ord-deleg-only` 도 법령 오류는 종료 코드 1 로 끝난다
/// (사용법·입출력 오류의 2 와 구분). 성공한 법령의 행은 오류가 있어도 쓴다.
#[test]
fn issue_816_ord_deleg_standalone_exits_one_on_law_error() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("ord_standalone");
    let laws = d.join("laws.jsonl");
    let good = json!({"id": "GOOD1", "name": "정상법", "kind": "법률",
        "articles": [{"code": 100, "text": "필요한 사항은 조례로 정한다.", "paras": []}]});
    let bad = json!({"id": "BAD1", "name": "실패법", "kind": "법률", "articles": "not_a_list"});
    std::fs::write(&laws, format!("{good}\n{bad}\n")).unwrap();
    for (tag, args) in [
        ("sub", vec!["ord-deleg", "--laws"]),
        ("only", vec!["run", "--ord-deleg-only", "--laws"]),
    ] {
        let out = d.join(tag);
        let status = std::process::Command::new(bin)
            .args(&args)
            .arg(&laws)
            .arg("--out")
            .arg(&out)
            .status()
            .unwrap();
        assert_eq!(
            status.code(),
            Some(1),
            "{tag}: 법령 오류는 종료 코드 1 이어야 함"
        );
        let body = std::fs::read_to_string(out.join("ordinance_delegations.jsonl")).unwrap();
        assert!(
            body.contains("GOOD1"),
            "{tag}: 성공한 법령의 행은 써야 함: {body}"
        );

        // 입출력·빈 입력 실패는 여전히 종료 코드 2 로 갈라야 한다.
        let missing = d.join("missing_laws.jsonl");
        let io_status = std::process::Command::new(bin)
            .args(&args)
            .arg(&missing)
            .arg("--out")
            .arg(&out)
            .status()
            .unwrap();
        assert_eq!(
            io_status.code(),
            Some(2),
            "{tag}: 입출력 오류는 종료 코드 2 여야 함"
        );
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// #19: `run --ord-deleg-only` 에 다른 run 옵션을 함께 주면 침묵으로 무시하고
/// 조례 위임만 쓰고 성공 종료했다. 전체 실행인 줄 아는 호출자가 낡은 sem 산출물을
/// 그대로 소비하게 되므로, 산출물을 쓰기 전에 종료 코드 2 로 거부해야 한다.
#[test]
fn issue_19_ord_deleg_only_with_run_options_is_rejected_without_output() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("ord_only_extra_opts");
    let laws = d.join("laws.jsonl");
    let good = json!({"id": "GOOD1", "name": "정상법", "kind": "법률",
        "articles": [{"code": 100, "text": "필요한 사항은 조례로 정한다.", "paras": []}]});
    std::fs::write(&laws, format!("{good}\n")).unwrap();

    let out = d.join("rejected");
    let rejected = Command::new(bin)
        .args(["run", "--ord-deleg-only", "--laws"])
        .arg(&laws)
        .arg("--out")
        .arg(&out)
        .args([
            "--version",
            "vtest",
            "--refs",
            "missing-refs.jsonl",
            "--jobs",
            "1",
        ])
        .output()
        .unwrap();
    assert_eq!(
        rejected.status.code(),
        Some(2),
        "무시될 옵션이 있으면 사용법 오류여야 함"
    );
    let stderr = String::from_utf8_lossy(&rejected.stderr);
    assert_eq!(
        stderr.trim(),
        "klaw-sem: --ord-deleg-only 와 함께 쓸 수 없는 옵션: --version, --refs, --jobs",
        "전달된 비허용 옵션만 옵션표 순서로 정확히 밝혀야 함: {stderr}"
    );
    assert!(
        !out.join("ordinance_delegations.jsonl").exists(),
        "거부된 실행은 산출물을 쓰면 안 됨"
    );

    // 인자 순서를 뒤섞어도 동일한 옵션표 순서의 정확한 오류 문구를 내고 산출물을 쓰지 않아야 한다(INV-06).
    let out_scrambled = d.join("rejected_scrambled");
    let scrambled = Command::new(bin)
        .args(["run", "--jobs", "4", "--refs", "missing-refs.jsonl"])
        .arg("--laws")
        .arg(&laws)
        .arg("--ord-deleg-only")
        .arg("--out")
        .arg(&out_scrambled)
        .args(["--version", "vtest"])
        .output()
        .unwrap();
    assert_eq!(scrambled.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&scrambled.stderr).trim(),
        "klaw-sem: --ord-deleg-only 와 함께 쓸 수 없는 옵션: --version, --refs, --jobs"
    );
    assert!(!out_scrambled.exists());

    // 양성 대조: laws/out 만의 단독 추출은 그대로 성공하고 행을 쓴다.
    let ok_out = d.join("ok");
    let ok = Command::new(bin)
        .args(["run", "--ord-deleg-only", "--laws"])
        .arg(&laws)
        .arg("--out")
        .arg(&ok_out)
        .status()
        .unwrap();
    assert_eq!(ok.code(), Some(0));
    let body = std::fs::read_to_string(ok_out.join("ordinance_delegations.jsonl")).unwrap();
    assert!(body.contains("GOOD1"), "단독 추출 행을 써야 함: {body}");
    let _ = std::fs::remove_dir_all(&d);
}

/// #816: 조례 위임 추출만 실패하고 `sem::worker` 는 통과하는 법령(예: 삭제된 호 아래의 비목록 `subs`)이나
/// `--context` 전용 상위 법령의 추출 실패도 옛 `sem`·`_rec` 캐시를 지우고 샤드·typing·통계 오염 없이
/// 입력 법령 순서대로 `law_errors` 에 기록돼야 한다.
#[test]
fn issue_816_ord_deleg_only_failure_isolated_and_ordered() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("ord_only_isolated");
    let laws = d.join("laws.jsonl");
    let out = d.join("out");
    let cov = d.join("coverage.json");
    let typ = d.join("typing.jsonl");
    let rep = d.join("report.json");
    let pen = d.join("penalty.jsonl");
    let pen_stats = d.join("penalty-stats.json");

    // 1단계: ORD_ONLY 가 정상일 때 먼저 돌려 유효한 `sem/ORD_ONLY.jsonl`, `_rec/ORD_ONLY.pkl`, `_rec_index.pkl` 을 만든다.
    let rec_ver_str = "[\"vtest\",\"rhash\",false]";
    let ord_only_ok = json!({
        "id": "ORD_ONLY",
        "name": "추출전용실패시행령",
        "kind": "대통령령",
        "sha256": "sha_ord_only",
        "articles": [{
            "code": 1000,
            "text": "제1조(의무) 주민은 신고하여야 한다.",
            "paras": [{
                "no": 1,
                "text": "① 다음 각 호와 같다.",
                "items": [{"no": 1, "deleted": true, "text": "1. 삭제", "subs": []}]
            }]
        }]
    });
    std::fs::write(&laws, format!("{ord_only_ok}\n")).unwrap();
    let warm = std::process::Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws.to_string_lossy(),
            "--out",
            &out.to_string_lossy(),
            "--version",
            "vtest",
            "--rec-ver",
            rec_ver_str,
            "--jobs",
            "1",
        ])
        .status()
        .unwrap();
    assert_eq!(warm.code(), Some(0));
    let sem_cached = out.join("sem").join("ORD_ONLY.jsonl");
    let (warm_manifest, _) = klaw_rec::segpack::SemRecManifest::try_load_pair(&out.join("sem"))
        .unwrap()
        .expect("1단계 실행 후 _sem_rec_manifest.bin + _rec_blobs.pack 이 생성되어야 함");
    assert!(
        sem_cached.exists() && warm_manifest.laws.iter().any(|e| e.law_id == "ORD_ONLY"),
        "사전 sem 및 세그먼트 Pack 캐시가 생성되어야 함"
    );
    // 구버전 레거시 `_rec/ORD_ONLY.pkl` 잔재가 디스크에 함께 남아 있던 업그레이드 시나리오도 함께 검증한다.
    std::fs::create_dir_all(out.join("sem").join("_rec")).unwrap();
    let rec_cached = klaw_rec::recpkl::rec_path(&out.join("sem").join("_rec"), "ORD_ONLY");
    std::fs::write(&rec_cached, b"legacy_ord_only_rec").unwrap();

    // 2단계: 삭제된 호의 `subs` 가 비목록으로 깨진 ORD_ONLY(추출만 실패, sem_law 는 삭제 호를 건너뛰어 통과),
    // `--context` 상위 법령 추출 실패(CTX_BAD), 문장층 전용 실패(SEM_BAD: sha256 누락), 정상 법령(GOOD_OK)을 순서대로 넣는다.
    let ctx_bad = json!({
        "id": "CTX_BAD",
        "context": true,
        "name": "불량상위법",
        "kind": "법률",
        "articles": "not_a_list"
    });
    let ord_only_bad = json!({
        "id": "ORD_ONLY",
        "name": "추출전용실패시행령",
        "kind": "대통령령",
        "sha256": "sha_ord_only",
        "articles": [{
            "code": 1000,
            "text": "제1조(의무) 주민은 신고하여야 한다.",
            "paras": [{
                "no": 1,
                "text": "① 다음 각 호와 같다.",
                "items": [{"no": 1, "deleted": true, "text": "1. 삭제", "subs": "not_a_list"}]
            }]
        }]
    });
    let sem_bad = json!({
        "id": "SEM_BAD",
        "name": "문장층실패법",
        "kind": "법률",
        "articles": []
    });
    let good_ok = json!({
        "id": "GOOD_OK",
        "name": "정상법",
        "kind": "법률",
        "sha256": "sha_good",
        "articles": [{
            "code": 1000,
            "text": "제1조(목적) 시장은 계획을 수립하여야 한다.",
            "paras": []
        }]
    });
    std::fs::write(
        &laws,
        format!("{ctx_bad}\n{ord_only_bad}\n{sem_bad}\n{good_ok}\n"),
    )
    .unwrap();
    std::fs::write(&pen, "{\"stale\":1}\n").unwrap();
    std::fs::write(&pen_stats, "{}").unwrap();

    let status = std::process::Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws.to_string_lossy(),
            "--out",
            &out.to_string_lossy(),
            "--version",
            "vtest",
            "--rec-ver",
            rec_ver_str,
            "--coverage",
            &cov.to_string_lossy(),
            "--typing",
            &typ.to_string_lossy(),
            "--report",
            &rep.to_string_lossy(),
            "--penalty",
            &pen.to_string_lossy(),
            "--penalty-stats",
            &pen_stats.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .status()
        .unwrap();
    assert_eq!(
        status.code(),
        Some(1),
        "추출 실패 포함 시 종료 코드 1 이어야 함"
    );
    assert!(
        !sem_cached.exists(),
        "추출만 실패한 법령의 옛 sem 캐시도 제거돼야 함"
    );
    assert!(
        !rec_cached.exists(),
        "추출만 실패한 법령의 옛 레거시 _rec 캐시도 제거돼야 함"
    );
    let (after_manifest, _) = klaw_rec::segpack::SemRecManifest::try_load_pair(&out.join("sem"))
        .unwrap()
        .expect("부분 실패 실행에서도 정상 법령 세그먼트 Pack 은 갱신되어야 함");
    assert!(
        !after_manifest.laws.iter().any(|e| e.law_id == "ORD_ONLY"),
        "_sem_rec_manifest.bin 에 실패 법령이 남으면 안 됨"
    );
    assert!(
        after_manifest.laws.iter().any(|e| e.law_id == "GOOD_OK"),
        "정상 법령은 _sem_rec_manifest.bin 에 기록돼야 함"
    );
    assert!(
        !pen.exists() && !pen_stats.exists(),
        "옛 penalty 산출물이 정리돼야 함"
    );

    let rep_v: Value = serde_json::from_str(&std::fs::read_to_string(&rep).unwrap()).unwrap();
    assert_eq!(rep_v["laws"], json!(3), "비문맥 법령 3건만 laws 로 집계");
    assert_eq!(
        rep_v["cached"],
        json!(0),
        "추출 실패 법령이 캐시 히트로 집계되면 안 됨"
    );
    assert_eq!(
        rep_v["errors"],
        json!(3),
        "CTX_BAD·ORD_ONLY·SEM_BAD 3건 모두 오류 집계"
    );
    assert_eq!(
        rep_v["typing"],
        json!(0),
        "추출 실패 조례의 typing 후보가 섞이면 안 됨"
    );
    assert_eq!(
        rep_v["units"],
        json!(1),
        "정상 법령(GOOD_OK) 1단위만 통계에 반영돼야 함"
    );

    let typ_body = std::fs::read_to_string(&typ).unwrap();
    assert!(
        typ_body.is_empty(),
        "실패 법령의 typing 행이 기록되면 안 됨: {typ_body}"
    );
    for e in std::fs::read_dir(out.join("shards")).unwrap() {
        let body = std::fs::read_to_string(e.unwrap().path()).unwrap();
        assert!(
            !body.contains("ORD_ONLY"),
            "실패 법령의 샤드 행이 섞이면 안 됨: {body}"
        );
    }

    let cov_raw = std::fs::read_to_string(&cov).unwrap();
    let p_ctx = cov_raw.find("\"CTX_BAD\":").expect("CTX_BAD in law_errors");
    let p_ord = cov_raw
        .find("\"ORD_ONLY\":")
        .expect("ORD_ONLY in law_errors");
    let p_sem = cov_raw.find("\"SEM_BAD\":").expect("SEM_BAD in law_errors");
    assert!(
        p_ctx < p_ord && p_ord < p_sem,
        "law_errors 는 입력 법령 순서를 지켜야 함: {cov_raw}"
    );

    let _ = std::fs::remove_dir_all(&d);
}

/// #904: 비UTF-8 인자는 패닉(101)이 아니라 사용법 오류(2)다.
#[cfg(unix)]
#[test]
fn non_utf8_argument_is_usage_error_904() {
    let out = Command::new(env!("CARGO_BIN_EXE_klaw-sem"))
        .arg(std::ffi::OsString::from_vec(vec![b'x', 0xff]))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("UTF-8"), "{err}");
    assert!(!err.contains("panicked"), "{err}");
}

/// #54 Round 4 B-B1: 기본 실행으로 `_rec` 가 쌓인 뒤 비바인딩 커스텀 표가 `sem/<id>.jsonl` 을 덮고
/// `_unbound_tbl_<id>.marker` 를 남겨도(혹은 `_rec` 파일이 그대로 남아 있어도), 후속 CLI 기본 실행은
/// `rec_hit` 를 미스로 강제해 법령을 재분석하고 기본 표 바이트 복원 및 마커 제거까지 완결해야 한다.
#[test]
fn inv10_issue54_cli_rec_hit_rejects_unbound_marker_and_cleans_up() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("issue54_rec_unbound_marker");
    let laws = d.join("laws.jsonl");
    let out = d.join("out");
    let rep = d.join("report.json");
    let law_line = serde_json::to_string(&json!({
        "id": "L54CLI",
        "sha256": "sha54cli",
        "name": "상법",
        "kind": "법률",
        "articles": [{
            "code": 1000,
            "no": 1,
            "title": "목적",
            "text": "제1조(목적) 다음 각 호의 사항을 정한다.",
            "paras": [{
                "no": 1,
                "text": "① 회사는 다음 각 호를 따른다.",
                "items": [{"code": 1000,
            "no": 1, "text": "1. 회사의 쪼개거나 또는 변경", "subs": []}]
            }]
        }]
    }))
    .unwrap();
    std::fs::write(&laws, format!("{law_line}\n")).unwrap();

    let run_cli = || {
        let status = Command::new(bin)
            .args([
                "run",
                "--laws",
                &laws.to_string_lossy(),
                "--out",
                &out.to_string_lossy(),
                "--version",
                "v54cli::prv1",
                "--rec-ver",
                "[\"rv54cli\", 1]",
                "--report",
                &rep.to_string_lossy(),
                "--jobs",
                "1",
            ])
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(0));
        serde_json::from_str::<Value>(&std::fs::read_to_string(&rep).unwrap()).unwrap()
    };

    // 1. 첫 기본 표 CLI 실행: sem/L54CLI.jsonl 및 _rec/L54CLI.pkl 생성
    let rep1 = run_cli();
    assert_eq!(rep1["cached"], json!(0));
    let sem_file = out.join("sem").join("L54CLI.jsonl");
    let clean_default_bytes = std::fs::read_to_string(&sem_file).unwrap();

    // 2. 정상 2차 CLI 실행: rec_hit 로 cached == 1 확인
    let rep2 = run_cli();
    assert_eq!(rep2["cached"], json!(1));

    // 3. _rec 와 _rec_index 는 그대로 둔 채 sem/L54CLI.jsonl 을 커스텀 오염 바이트로 덮고 _unbound_tbl_L54CLI.marker 주입
    let marker_file = out.join("sem").join("_unbound_tbl_L54CLI.marker");
    std::fs::write(&sem_file, "{\"_meta\":true,\"polluted\":true}\n").unwrap();
    std::fs::write(&marker_file, b"1").unwrap();

    // 4. 후속 3차 CLI 기본 실행: rec_hit 가 마커를 감지해 미스(cached == 0)로 재분석하고,
    //    기본 표 바이트 복원 + 마커 제거가 이루어져야 하며, 그 다음 4차 실행은 다시 cached == 1 이어야 함
    let rep3 = run_cli();
    assert_eq!(
        rep3["cached"],
        json!(0),
        "비바인딩 마커 존재 시 CLI rec_hit 가 히트하면 안 됨 (B-B1)"
    );
    assert!(
        !marker_file.exists(),
        "기본 표 재분석 완료 후 _unbound_tbl 마커는 제거되어야 함 (B-B1)"
    );
    assert_eq!(
        std::fs::read_to_string(&sem_file).unwrap(),
        clean_default_bytes,
        "기본 표 재분석 후 sem/<id>.jsonl 이 기본 표 결과로 복원되어야 함 (B-B1)"
    );

    let rep4 = run_cli();
    assert_eq!(rep4["cached"], json!(1));

    let _ = std::fs::remove_dir_all(&d);
}

fn snapshot_all_outputs(
    out_dir: &Path,
    cov: &Path,
    typ: &Path,
    pen: &Path,
    pen_stats: &Path,
) -> std::collections::BTreeMap<String, Vec<u8>> {
    let mut map = std::collections::BTreeMap::new();
    let shards_dir = out_dir.join("shards");
    if shards_dir.is_dir() {
        for ent in std::fs::read_dir(&shards_dir).unwrap() {
            let ent = ent.unwrap();
            let name = ent.file_name().to_string_lossy().into_owned();
            if name == ".complete" {
                continue;
            }
            if ent.path().is_file() {
                map.insert(format!("shards/{name}"), std::fs::read(ent.path()).unwrap());
            }
        }
    }
    let sem_manifest = out_dir.join("sem").join("_manifest.jsonl");
    if sem_manifest.is_file() {
        map.insert(
            "sem/_manifest.jsonl".into(),
            std::fs::read(sem_manifest).unwrap(),
        );
    }
    let jy_audit = out_dir.join("junyong_audit.jsonl");
    if jy_audit.is_file() {
        map.insert(
            "junyong_audit.jsonl".into(),
            std::fs::read(jy_audit).unwrap(),
        );
    }
    let ord_p = out_dir.join("ordinance_delegations.jsonl");
    if ord_p.is_file() {
        map.insert(
            "ordinance_delegations.jsonl".into(),
            std::fs::read(ord_p).unwrap(),
        );
    }
    for (label, p) in [
        ("coverage.json", cov),
        ("typing.jsonl", typ),
        ("penalty.jsonl", pen),
        ("penalty-stats.json", pen_stats),
    ] {
        if p.is_file() {
            map.insert(label.into(), std::fs::read(p).unwrap());
        }
    }
    map
}

/// #36 INV-10 양성 시험: 특정 명사구(`특수영업자`)의 KNP 분석 결과가 바뀌었을 때
/// 해당 NP 를 질의한 법령 A 만 `_rec` 재계산(`pack_misses == 1`)하고 무관한 법령 B 는 즉시 Pack 적중(`pack_hits == 1`)하며,
/// 콜드 빌드 대비 모든 산출물이 바이트 `0-Diff` 여야 한다. 또한 미사용 제3 NP 추가 시 전 법령이 적중하고 `sem_file_opens == 0` 이어야 한다.
#[test]
fn inv10_positive_law_knp_sig_recomputes_only_affected_law_with_byte_zero_diff() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("inv10_law_knp_sig");
    let laws_p = d.join("laws.jsonl");
    let knp1_p = d.join("knp1.jsonl");
    let knp2_p = d.join("knp2.jsonl");
    let knp3_p = d.join("knp3.jsonl");

    let law_a = json!({
        "id": "LAW_A",
        "name": "특수영업관리법",
        "kind": "법률",
        "sha256": "sha_law_a",
        "articles": [
            {
                "code": 1000,
                "title": "신고",
                "text": "제1조(신고) 특수영업자는 30일 이내에 시장에게 신고하여야 한다.",
                "paras": []
            },
            {
                "code": 2000,
                "title": "선언",
                "text": "제2조(선언) 특수영업자는 등록 대상이다.",
                "paras": []
            },
            {
                "code": 3000,
                "title": "벌칙",
                "text": "제3조(벌칙) 제2조를 위반한 자는 과태료에 처한다.",
                "paras": []
            }
        ]
    });
    let law_b = json!({
        "id": "LAW_B",
        "name": "서울특별시 주민생활 조례",
        "kind": "조례",
        "org": "서울특별시",
        "sha256": "sha_law_b",
        "articles": [
            {
                "code": 1000,
                "title": "의무",
                "text": "제1조(의무) 일반주민은 10일 이내에 구청장에게 신청하여야 한다.",
                "paras": []
            }
        ]
    });
    std::fs::write(&laws_p, format!("{law_a}\n{law_b}\n")).unwrap();

    // 먼저 --knp-collect 로 두 법령이 실제로 질의하는 모든 NP 문자열을 정확히 수집한다.
    let collect_out = d.join("collect_out");
    let collect_knp_list = d.join("collected_nps.jsonl");
    let st_col = Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws_p.to_string_lossy(),
            "--out",
            &collect_out.to_string_lossy(),
            "--version",
            "v36knp",
            "--knp-collect",
            &collect_knp_list.to_string_lossy(),
            "--jobs",
            "1",
        ])
        .status()
        .unwrap();
    assert_eq!(st_col.code(), Some(0));
    let collected: Vec<String> = std::fs::read_to_string(&collect_knp_list)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<String>(l).unwrap())
        .collect();
    assert!(
        collected.iter().any(|s| s.contains("특수영업자")),
        "LAW_A 주어 NP 가 수집되어야 함: {collected:?}"
    );
    assert!(
        collected.iter().any(|s| s.contains("일반주민")),
        "LAW_B 주어 NP 가 수집되어야 함: {collected:?}"
    );

    let write_knp_table = |path: &Path, mutate_law_a_np: bool, add_unused_np: bool| {
        let mut lines = String::new();
        for np in &collected {
            let (heads, keys) = if mutate_law_a_np && np.contains("특수영업자") {
                (json!([["특수영업자_변경핵"]]), json!(["특수영업자_변경키"]))
            } else {
                (json!([[np]]), json!([np]))
            };
            let row = json!({
                "text": np,
                "ok": true,
                "truncated": false,
                "heads": heads,
                "keys": keys,
            });
            lines.push_str(&serde_json::to_string(&row).unwrap());
            lines.push('\n');
        }
        if add_unused_np {
            let extra = json!({
                "text": "전혀쓰이지않는제3명사구",
                "ok": true,
                "truncated": false,
                "heads": [["제3핵"]],
                "keys": ["제3키"],
            });
            lines.push_str(&serde_json::to_string(&extra).unwrap());
            lines.push('\n');
        }
        std::fs::write(path, lines).unwrap();
    };
    write_knp_table(&knp1_p, false, false);
    write_knp_table(&knp2_p, true, false);
    write_knp_table(&knp3_p, true, true);

    let run_with_knp = |base_dir: &Path,
                        knp_p: &Path|
     -> (
        Value,
        Vec<String>,
        std::collections::BTreeMap<String, Vec<u8>>,
    ) {
        let out_dir = base_dir.join("out");
        let cov = base_dir.join("coverage.json");
        let typ = base_dir.join("typing.jsonl");
        let pen = base_dir.join("penalty.jsonl");
        let pen_st = base_dir.join("penalty-stats.json");
        let rep = base_dir.join("report.json");
        let todo_out = base_dir.join("todo.json");
        let st = Command::new(bin)
            .args([
                "run",
                "--laws",
                &laws_p.to_string_lossy(),
                "--out",
                &out_dir.to_string_lossy(),
                "--version",
                "v36knp",
                "--rec-ver",
                "[\"v36knp\",\"r1\",true]",
                "--rec-todo-out",
                &todo_out.to_string_lossy(),
                "--knp",
                &knp_p.to_string_lossy(),
                "--coverage",
                &cov.to_string_lossy(),
                "--typing",
                &typ.to_string_lossy(),
                "--penalty",
                &pen.to_string_lossy(),
                "--penalty-stats",
                &pen_st.to_string_lossy(),
                "--report",
                &rep.to_string_lossy(),
                "--jobs",
                "2",
            ])
            .status()
            .unwrap();
        assert_eq!(st.code(), Some(0));
        let rep_v: Value = serde_json::from_str(&std::fs::read_to_string(&rep).unwrap()).unwrap();
        let todos: Vec<String> =
            serde_json::from_str(&std::fs::read_to_string(&todo_out).unwrap()).unwrap();
        let snap = snapshot_all_outputs(&out_dir, &cov, &typ, &pen, &pen_st);
        (rep_v, todos, snap)
    };

    let inc_dir = d.join("inc");
    std::fs::create_dir_all(&inc_dir).unwrap();
    // 1. knp1 콜드 실행
    let (rep1, todos1, _) = run_with_knp(&inc_dir, &knp1_p);
    assert_eq!(rep1["io"]["pack_misses"], json!(2));
    assert_eq!(rep1["io"]["laws_file_opens"], json!(1));
    assert_eq!(todos1, vec!["LAW_A".to_string(), "LAW_B".to_string()]);

    // 2. knp2 증분 실행 (`특수영업자` 결과만 변경 -> LAW_A 만 재계산, LAW_B 는 Pack 히트!)
    let (rep2, todos2, inc_snap2) = run_with_knp(&inc_dir, &knp2_p);
    assert_eq!(
        rep2["io"]["pack_hits"],
        json!(1),
        "무관한 LAW_B 는 Pack 히트해야 함: {rep2}"
    );
    assert_eq!(
        rep2["io"]["pack_misses"],
        json!(1),
        "해당 NP 를 포함한 LAW_A 만 재계산해야 함: {rep2}"
    );
    assert_eq!(rep2["io"]["laws_file_opens"], json!(1));
    assert_eq!(todos2, vec!["LAW_A".to_string()]);

    // 3. knp2 클린 콜드 기준 빌드와 전 산출물 바이트 0-Diff 대조
    let cold2_dir = d.join("cold2");
    std::fs::create_dir_all(&cold2_dir).unwrap();
    let (_, _, cold_snap2) = run_with_knp(&cold2_dir, &knp2_p);
    assert_eq!(
        inc_snap2, cold_snap2,
        "law_knp_sig 부분 재계산 산출물은 콜드 빌드와 바이트 0-Diff 여야 함"
    );

    // 4. knp3 실행 (어느 법령도 질의하지 않는 제3 NP 추가 -> knp_env_sig 는 바뀌지만 전 법령 히트 & sem_file_opens == 0!)
    let (rep3, todos3, inc_snap3) = run_with_knp(&inc_dir, &knp3_p);
    assert_eq!(rep3["io"]["pack_hits"], json!(2));
    assert_eq!(rep3["io"]["pack_misses"], json!(0));
    assert_eq!(
        rep3["io"]["sem_file_opens"],
        json!(0),
        "미사용 NP 변경으로 전 법령 law_knp_sig 히트 시 sem/<id>.jsonl 재열람은 0회여야 함"
    );
    assert!(todos3.is_empty());
    assert_eq!(inc_snap3, cold_snap2);

    let _ = std::fs::remove_dir_all(&d);
}

/// #36 INV-10 음성 시험: 100% 캐시 히트 실행(`--junyong` + `--penalty` + `--typing` + `--refs` 포함)에서
/// 개별 `sem/<id>.jsonl` 디스크 재열람 횟수가 정확히 0(`sem_file_opens == 0`)이고 `laws.jsonl` 오픈이 1회이며,
/// 개별 `_rec/*.pkl` 파일 생성 없이 콜드 빌드 대비 전 산출물이 바이트 `0-Diff` 여야 한다.
#[test]
fn inv10_negative_100_percent_hit_zero_sem_reopen_with_junyong_penalty_typing() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("inv10_zero_reopen");
    let laws_p = d.join("laws.jsonl");
    let refs_p = d.join("refs.jsonl");
    let jy_p = d.join("junyong.jsonl");

    let ctx_law = json!({
        "id": "CTX_ACT",
        "context": true,
        "name": "상위기본법",
        "kind": "법률",
        "articles": [{"code": 1000, "text": "제1조(위임) 필요한 사항은 대통령령으로 정한다.", "paras": []}]
    });
    let dst_law = json!({
        "id": "DST_LAW",
        "name": "피준용시행령",
        "kind": "대통령령",
        "sha256": "sha_dst",
        "articles": [{
            "code": 1000,
            "title": "의무",
            "text": "제1조(의무) 사업자는 15일 이내에 장관에게 보고하여야 한다.",
            "paras": []
        }]
    });
    let src_law = json!({
        "id": "SRC_LAW",
        "name": "준용시행령",
        "kind": "대통령령",
        "sha256": "sha_src",
        "articles": [{
            "code": 2000,
            "title": "준용",
            "text": "제2조(준용) 운영자에 관하여는 피준용시행령 제1조를 준용한다.",
            "paras": []
        }]
    });
    let pen_law = json!({
        "id": "PEN_LAW",
        "name": "서울특별시 점검 조례",
        "kind": "조례",
        "org": "서울특별시",
        "sha256": "sha_pen",
        "articles": [
            {"code": 1000, "title": "대상", "text": "제1조(대상) 주민은 점검 대상이다.", "paras": []},
            {"code": 2000, "title": "과태료", "text": "제2조(과태료) 이 조례 제1조를 위반한 자는 과태료에 처한다.", "paras": []}
        ]
    });
    std::fs::write(
        &laws_p,
        format!("{ctx_law}\n{dst_law}\n{src_law}\n{pen_law}\n"),
    )
    .unwrap();
    std::fs::write(
        &refs_p,
        format!(
            "{}\n",
            json!({"src": "DST_LAW", "dst": "CTX_ACT", "status": "ok"})
        ),
    )
    .unwrap();
    std::fs::write(
        &jy_p,
        format!(
            "{}\n",
            json!({
                "src": "SRC_LAW",
                "src_art": 2000,
                "src_para": 0,
                "dst": "DST_LAW",
                "dst_art": 1000,
                "dst_para": 0,
                "subs": [["사업자", "운영자"]]
            })
        ),
    )
    .unwrap();

    let out_dir = d.join("out");
    let cov = d.join("coverage.json");
    let typ = d.join("typing.jsonl");
    let pen = d.join("penalty.jsonl");
    let pen_st = d.join("penalty-stats.json");
    let rep = d.join("report.json");

    let run_once = || -> (Value, std::collections::BTreeMap<String, Vec<u8>>) {
        let st = Command::new(bin)
            .args([
                "run",
                "--laws",
                &laws_p.to_string_lossy(),
                "--out",
                &out_dir.to_string_lossy(),
                "--version",
                "v36zero::rules1",
                "--rec-ver",
                "[\"v36zero\",\"r1\",false]",
                "--refs",
                &refs_p.to_string_lossy(),
                "--junyong",
                &jy_p.to_string_lossy(),
                "--coverage",
                &cov.to_string_lossy(),
                "--typing",
                &typ.to_string_lossy(),
                "--penalty",
                &pen.to_string_lossy(),
                "--penalty-stats",
                &pen_st.to_string_lossy(),
                "--report",
                &rep.to_string_lossy(),
                "--jobs",
                "2",
            ])
            .status()
            .unwrap();
        assert_eq!(st.code(), Some(0));
        let rep_v: Value = serde_json::from_str(&std::fs::read_to_string(&rep).unwrap()).unwrap();
        let snap = snapshot_all_outputs(&out_dir, &cov, &typ, &pen, &pen_st);
        (rep_v, snap)
    };

    // 1차 콜드 실행
    let (rep1, cold_snap) = run_once();
    assert_eq!(rep1["laws"], json!(3));
    assert_eq!(rep1["cached"], json!(0));
    assert!(
        rep1["junyong_moved"].as_u64().unwrap() >= 1,
        "준용 이동 규범이 실제로 발생해야 함: {rep1}"
    );
    assert!(
        rep1["penalty"]["rows"].as_u64().unwrap() >= 1,
        "벌칙 의무없음 후보가 실제로 발생해야 함: {rep1}"
    );
    assert_eq!(rep1["io"]["laws_file_opens"], json!(1));
    assert!(out_dir.join("sem").join("_sem_rec_manifest.bin").is_file());
    assert!(out_dir.join("sem").join("_rec_blobs.pack").is_file());
    assert!(
        !out_dir.join("sem").join("_rec_index.pkl").exists()
            && !out_dir.join("sem").join("_rec").exists(),
        "구버전 개별 _rec/*.pkl 및 _rec_index.pkl 을 새로 생성하면 안 됨"
    );

    // 2차 100% 캐시 히트 실행: sem/<id>.jsonl 재열람 0회 & laws.jsonl 1회 & 전 산출물 바이트 0-Diff!
    let (rep2, warm_snap) = run_once();
    assert_eq!(rep2["cached"], json!(3));
    assert_eq!(rep2["io"]["pack_hits"], json!(3));
    assert_eq!(rep2["io"]["pack_misses"], json!(0));
    assert_eq!(rep2["io"]["laws_file_opens"], json!(1));
    assert_eq!(
        rep2["io"]["sem_file_opens"],
        json!(0),
        "100% 캐시 적중 시 개별 sem/<id>.jsonl 디스크 재열람 횟수는 반드시 0 이어야 함: {rep2}"
    );
    assert_eq!(
        warm_snap, cold_snap,
        "100% Pack 적중 산출물은 콜드 빌드와 바이트 0-Diff 여야 함"
    );

    let _ = std::fs::remove_dir_all(&d);
}

/// #36 INV-10 스트리밍 CoW 병합 및 법령 순서/삭제 시험:
/// 25개 법령(다중 Zstd 청크) 중 1개 법령만 수정(`1/25 = 4% < 10%`)했을 때
/// 클린 청크를 재압축 없이 원시 프레임 CoW 복사(`cow_reused_chunks > 0`)하고 콜드 빌드 대비 전 산출물 바이트 `0-Diff` 를 달성해야 한다.
#[test]
fn inv10_streaming_cow_under_10_percent_delta_reuses_clean_chunks_zero_diff() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("inv10_cow_delta");

    let make_law = |idx: usize, mutated: bool| -> Value {
        let lid = format!("CW{idx:03}");
        let days = if mutated { 60 } else { (idx % 20) + 5 };
        let mut arts = vec![json!({
            "code": 1000,
            "title": "신고",
            "text": format!("제1조(신고) 사업자{idx}는 {days}일 이내에 장관에게 신고하여야 한다."),
            "paras": []
        })];
        if mutated {
            arts.push(json!({
                "code": 2000,
                "title": "대상",
                "text": "제2조(대상) 사업자는 점검 대상이다.",
                "paras": []
            }));
            arts.push(json!({
                "code": 3000,
                "title": "벌칙",
                "text": "제3조(벌칙) 제2조를 위반한 자는 과태료에 처한다.",
                "paras": []
            }));
        }
        json!({
            "id": lid,
            "name": format!("코우시험제{idx}법"),
            "kind": "법률",
            "sha256": format!("sha_{idx}_{mutated}"),
            "articles": arts,
        })
    };

    let write_laws = |path: &Path, laws: &[Value]| {
        let mut s = String::new();
        for l in laws {
            s.push_str(&serde_json::to_string(l).unwrap());
            s.push('\n');
        }
        std::fs::write(path, s).unwrap();
    };

    let laws1_p = d.join("laws1.jsonl");
    let laws2_p = d.join("laws2.jsonl");
    let laws3_p = d.join("laws3.jsonl");
    let v1: Vec<Value> = (0..25).map(|i| make_law(i, false)).collect();
    let v2: Vec<Value> = (0..25).map(|i| make_law(i, i == 12)).collect();
    // v3: L05 삭제 및 역순 재배열 (0% 내용 수정이지만 순서·집합 변경)
    let mut v3: Vec<Value> = v2
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 5)
        .map(|(_, l)| l.clone())
        .collect();
    v3.reverse();

    write_laws(&laws1_p, &v1);
    write_laws(&laws2_p, &v2);
    write_laws(&laws3_p, &v3);

    let run_pack = |base: &Path,
                    lp: &Path|
     -> (Value, std::collections::BTreeMap<String, Vec<u8>>) {
        let out_dir = base.join("out");
        let cov = base.join("coverage.json");
        let typ = base.join("typing.jsonl");
        let pen = base.join("penalty.jsonl");
        let pen_st = base.join("penalty-stats.json");
        let rep = base.join("report.json");
        let st = Command::new(bin)
            .env("KLAW_REC_PACK_CHUNK_BYTES", "128")
            .args([
                "run",
                "--laws",
                &lp.to_string_lossy(),
                "--out",
                &out_dir.to_string_lossy(),
                "--version",
                "v36cow",
                "--rec-ver",
                "[\"v36cow\",\"r1\",false]",
                "--coverage",
                &cov.to_string_lossy(),
                "--typing",
                &typ.to_string_lossy(),
                "--penalty",
                &pen.to_string_lossy(),
                "--penalty-stats",
                &pen_st.to_string_lossy(),
                "--report",
                &rep.to_string_lossy(),
                "--jobs",
                "2",
            ])
            .status()
            .unwrap();
        assert_eq!(st.code(), Some(0));
        let rep_v: Value = serde_json::from_str(&std::fs::read_to_string(&rep).unwrap()).unwrap();
        let snap = snapshot_all_outputs(&out_dir, &cov, &typ, &pen, &pen_st);
        (rep_v, snap)
    };

    let inc_dir = d.join("inc");
    std::fs::create_dir_all(&inc_dir).unwrap();
    let (rep1, _) = run_pack(&inc_dir, &laws1_p);
    assert_eq!(rep1["io"]["pack_misses"], json!(25));

    // 4% (1/25 < 10%) 변경 증분 실행 -> CoW 청크 재사용 작동 및 콜드 빌드 대비 0-Diff!
    let (rep2, inc_snap2) = run_pack(&inc_dir, &laws2_p);
    assert_eq!(rep2["io"]["pack_hits"], json!(24));
    assert_eq!(rep2["io"]["pack_misses"], json!(1));
    assert!(
        rep2["io"]["cow_reused_chunks"].as_u64().unwrap() > 0,
        "<10% 변경 시 클린 Zstd 청크 CoW 재사용이 작동해야 함: {rep2}"
    );

    let cold2_dir = d.join("cold2");
    std::fs::create_dir_all(&cold2_dir).unwrap();
    let (_, cold_snap2) = run_pack(&cold2_dir, &laws2_p);
    assert_eq!(
        inc_snap2, cold_snap2,
        "<10% CoW 병합 결과가 콜드 빌드와 바이트 0-Diff 여야 함"
    );

    // 법령 삭제(`CW005` 제거 및 디스크 스테일 sem 제거) + 순서 역전 실행 -> 워커 재실행 0건(`sem_file_opens == 0`)으로 슬라이스 재조립 & 콜드 대비 0-Diff!
    std::fs::remove_file(inc_dir.join("out").join("sem").join("CW005.jsonl")).unwrap();
    let (rep3, inc_snap3) = run_pack(&inc_dir, &laws3_p);
    assert_eq!(rep3["io"]["pack_hits"], json!(24));
    assert_eq!(rep3["io"]["pack_misses"], json!(0));
    assert_eq!(rep3["io"]["sem_file_opens"], json!(0));

    let cold3_dir = d.join("cold3");
    std::fs::create_dir_all(&cold3_dir).unwrap();
    let (_, cold_snap3) = run_pack(&cold3_dir, &laws3_p);
    assert_eq!(
        inc_snap3, cold_snap3,
        "법령 삭제·재정렬 병합 결과가 콜드 빌드와 바이트 0-Diff 여야 함"
    );

    let _ = std::fs::remove_dir_all(&d);
}

/// #36 INV-03/07 부분 기록·손상·변조 자가 치유 시험:
/// (1) `_rec_blobs.pack` 파일 끝 절단(torn write),
/// (2) `_rec_blobs.pack` 길이는 유지된 채 내부 Zstd 프레임 바이트 1비트 변조(bitflip),
/// (3) 개별 `sem/<id>.jsonl` 외부 변조 시 모두 오염 재사용 없이 자가 치유해 콜드 빌드 대비 바이트 `0-Diff` 를 보장해야 한다.
#[test]
fn inv10_corrupt_truncated_pack_and_tampered_sem_self_heal_zero_diff() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("inv10_pack_self_heal");
    let laws_p = d.join("laws.jsonl");
    let l1 = json!({
        "id": "HEAL1",
        "name": "복구시험제1법",
        "kind": "법률",
        "sha256": "sha_h1",
        "articles": [{"code": 1000, "title": "의무", "text": "제1조(의무) 사업자는 7일 이내에 장관에게 신고하여야 한다.", "paras": []}]
    });
    let l2 = json!({
        "id": "HEAL2",
        "name": "복구시험제2법",
        "kind": "법률",
        "sha256": "sha_h2",
        "articles": [{"code": 1000, "title": "의무", "text": "제1조(의무) 운영자는 14일 이내에 시장에게 보고하여야 한다.", "paras": []}]
    });
    std::fs::write(&laws_p, format!("{l1}\n{l2}\n")).unwrap();

    let out_dir = d.join("out");
    let cov = d.join("coverage.json");
    let typ = d.join("typing.jsonl");
    let pen = d.join("penalty.jsonl");
    let pen_st = d.join("penalty-stats.json");
    let rep = d.join("report.json");

    let run_cmd = || -> (Value, std::collections::BTreeMap<String, Vec<u8>>) {
        let st = Command::new(bin)
            .args([
                "run",
                "--laws",
                &laws_p.to_string_lossy(),
                "--out",
                &out_dir.to_string_lossy(),
                "--version",
                "v36heal",
                "--rec-ver",
                "[\"v36heal\",\"r1\",false]",
                "--coverage",
                &cov.to_string_lossy(),
                "--typing",
                &typ.to_string_lossy(),
                "--penalty",
                &pen.to_string_lossy(),
                "--penalty-stats",
                &pen_st.to_string_lossy(),
                "--report",
                &rep.to_string_lossy(),
                "--jobs",
                "1",
            ])
            .status()
            .unwrap();
        assert_eq!(st.code(), Some(0));
        let rep_v: Value = serde_json::from_str(&std::fs::read_to_string(&rep).unwrap()).unwrap();
        let snap = snapshot_all_outputs(&out_dir, &cov, &typ, &pen, &pen_st);
        (rep_v, snap)
    };

    let (_, cold_snap) = run_cmd();
    let pack_p = out_dir.join("sem").join("_rec_blobs.pack");

    // 1. Torn write (파일 끝 5바이트 절단)
    let orig_len = std::fs::metadata(&pack_p).unwrap().len();
    assert!(orig_len > 64);
    {
        let f = std::fs::OpenOptions::new()
            .write(true)
            .open(&pack_p)
            .unwrap();
        f.set_len(orig_len - 5).unwrap();
    }
    let (rep_torn, snap_torn) = run_cmd();
    assert_eq!(rep_torn["io"]["pack_misses"], json!(2));
    assert_eq!(
        snap_torn, cold_snap,
        "절단된 Pack 복구 결과가 콜드 빌드와 0-Diff 여야 함"
    );

    // 2. 길이 유지 내부 샤드 청크 페이로드 1비트 변조 (Bitrot: 28B Pack 헤더 + 48B 첫 청크 헤더 직후 압축 바이트 변조)
    {
        let mut bytes = std::fs::read(&pack_p).unwrap();
        assert!(bytes.len() > 80);
        bytes[28 + 48] ^= 0x5a;
        std::fs::write(&pack_p, &bytes).unwrap();
    }
    let (rep_bitrot, snap_bitrot) = run_cmd();
    assert_eq!(rep_bitrot["io"]["pack_misses"], json!(2));
    assert_eq!(
        snap_bitrot, cold_snap,
        "비트롯 Pack 자가 치유 결과가 콜드 빌드와 0-Diff 여야 함"
    );

    // 3. 외부에서 sem/HEAL1.jsonl 만 오염 바이트로 덮어쓰기 -> 4축 SemFileStamp 불일치로 HEAL1 만 재분석, HEAL2 는 Pack 히트!
    std::fs::write(
        out_dir.join("sem").join("HEAL1.jsonl"),
        "{\"_meta\":true}\n",
    )
    .unwrap();
    let (rep_tamper, snap_tamper) = run_cmd();
    assert_eq!(rep_tamper["io"]["pack_hits"], json!(1));
    assert_eq!(rep_tamper["io"]["pack_misses"], json!(1));
    assert_eq!(
        snap_tamper, cold_snap,
        "개별 sem 파일 변조 복구 후 콜드 빌드와 0-Diff 여야 함"
    );

    let _ = std::fs::remove_dir_all(&d);
}

/// #36 Round 1 리뷰 B1·N1·N2 INV-10 음성 시험:
/// 1) `line_scan_cache` 파생값(`ord_result`, `law_input_sig`)이 `--version` 또는 `--rec-ver` 변경 시 절대 승계되지 않고 재계산되어야 한다.
/// 2) 동일 `--version`/`--rec-ver` 라도 심볼릭 `rules_ver` 스냅샷(`_rules_snap_<rv>.json`) 손실·재바인딩 시
///    `prepare_sem_dir_for_run` 축출이 `pre_line_cache` 선조회보다 먼저 실행되어 오염된 줄 캐시가 새 매니페스트에 부활하지 않아야 한다.
/// 3) 매니페스트 내 히트 슬라이스 스팬 누락(`N1`) 또는 `frame_len = u32::MAX` 조작(`N2`) 시 패닉·무상한 할당 없이 자가 치유 재구축(`0-Diff`)되어야 한다.
#[test]
fn inv10_negative_line_scan_cache_invalidated_on_version_change_and_rules_rebind() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("inv10_b1_line_cache");
    let laws_p = d.join("laws.jsonl");
    let l1 = json!({
        "id": "B1_LAW",
        "name": "줄캐시검증법",
        "kind": "법률",
        "sha256": "sha_b1_law",
        "articles": [
            {"code": 1000, "title": "위임", "text": "제1조(위임) 필요한 사항은 조례로 정한다.", "paras": []},
            {"code": 2000, "title": "의무", "text": "제2조(의무) 사업자는 10일 이내에 장관에게 신고하여야 한다.", "paras": []}
        ]
    });
    std::fs::write(&laws_p, format!("{l1}\n")).unwrap();

    let run_dir = |base: &Path,
                   ver: &str,
                   rec_ver: &str|
     -> (Value, std::collections::BTreeMap<String, Vec<u8>>, String) {
        let out_dir = base.join("out");
        let cov = base.join("coverage.json");
        let typ = base.join("typing.jsonl");
        let pen = base.join("penalty.jsonl");
        let pen_st = base.join("penalty-stats.json");
        let rep = base.join("report.json");
        let st = Command::new(bin)
            .args([
                "run",
                "--laws",
                &laws_p.to_string_lossy(),
                "--out",
                &out_dir.to_string_lossy(),
                "--version",
                ver,
                "--rec-ver",
                rec_ver,
                "--coverage",
                &cov.to_string_lossy(),
                "--typing",
                &typ.to_string_lossy(),
                "--penalty",
                &pen.to_string_lossy(),
                "--penalty-stats",
                &pen_st.to_string_lossy(),
                "--report",
                &rep.to_string_lossy(),
                "--jobs",
                "1",
            ])
            .status()
            .unwrap();
        assert_eq!(st.code(), Some(0));
        let rep_v: Value = serde_json::from_str(&std::fs::read_to_string(&rep).unwrap()).unwrap();
        let snap = snapshot_all_outputs(&out_dir, &cov, &typ, &pen, &pen_st);
        let ord_body =
            std::fs::read_to_string(out_dir.join("ordinance_delegations.jsonl")).unwrap();
        (rep_v, snap, ord_body)
    };

    let inc = d.join("inc");
    std::fs::create_dir_all(&inc).unwrap();
    let sem_dir = inc.join("out").join("sem");

    // 0. 초기 실행 (v_b1_1::symrv, r1)
    run_dir(&inc, "v_b1_1::symrv", "[\"v_b1_1\",\"r1\",false]");

    let poison_line_cache = |sem_d: &Path| {
        let (mut m, _) = klaw_rec::segpack::SemRecManifest::try_load_pair(sem_d)
            .unwrap()
            .expect("manifest pair exists");
        assert_eq!(m.line_scan_cache.len(), 1);
        m.line_scan_cache[0].law_input_sig = "POISONED_STALE_INPUT_SIG".to_string();
        m.line_scan_cache[0].ord_result = Ok(vec![(
            "POISONED_ORD_LAW".to_string(),
            9999,
            0,
            b"{\"law\":\"POISONED_ORD_LAW\",\"code\":9999}\n".to_vec(),
        )]);
        m.save_manifest_only(sem_d, 1).unwrap();
    };

    // 1. `--version` 변경 시 오염된 `line_scan_cache` 가 무시되고 파생값이 새로 계산되어야 함 (B1)
    poison_line_cache(&sem_dir);
    let (_, snap_v2, ord_v2) = run_dir(&inc, "v_b1_2::symrv", "[\"v_b1_2\",\"r1\",false]");
    assert!(
        !ord_v2.contains("POISONED_ORD_LAW"),
        "--version 변경 시 구버전 line_scan_cache 의 ord_result 가 승계되면 안 됨: {ord_v2}"
    );
    let (m_v2, _) = klaw_rec::segpack::SemRecManifest::try_load_pair(&sem_dir)
        .unwrap()
        .unwrap();
    assert_ne!(
        m_v2.line_scan_cache[0].law_input_sig,
        "POISONED_STALE_INPUT_SIG"
    );
    assert_ne!(m_v2.laws[0].law_input_sig, "POISONED_STALE_INPUT_SIG");

    let cold_v2_dir = d.join("cold_v2");
    std::fs::create_dir_all(&cold_v2_dir).unwrap();
    let (_, cold_snap_v2, cold_ord_v2) =
        run_dir(&cold_v2_dir, "v_b1_2::symrv", "[\"v_b1_2\",\"r1\",false]");
    assert_eq!(ord_v2, cold_ord_v2);
    assert_eq!(snap_v2, cold_snap_v2);

    // 2. `--rec-ver` 만 변경되어도 오염된 `line_scan_cache` 가 무효화되어야 함 (B1)
    poison_line_cache(&sem_dir);
    let (_, snap_rv2, ord_rv2) = run_dir(&inc, "v_b1_2::symrv", "[\"v_b1_2\",\"r2\",false]");
    assert!(
        !ord_rv2.contains("POISONED_ORD_LAW"),
        "--rec-ver 변경 시 구버전 line_scan_cache 가 승계되면 안 됨: {ord_rv2}"
    );
    let (m_rv2, _) = klaw_rec::segpack::SemRecManifest::try_load_pair(&sem_dir)
        .unwrap()
        .unwrap();
    assert_ne!(
        m_rv2.line_scan_cache[0].law_input_sig,
        "POISONED_STALE_INPUT_SIG"
    );

    let cold_rv2_dir = d.join("cold_rv2");
    std::fs::create_dir_all(&cold_rv2_dir).unwrap();
    let (_, cold_snap_rv2, cold_ord_rv2) =
        run_dir(&cold_rv2_dir, "v_b1_2::symrv", "[\"v_b1_2\",\"r2\",false]");
    assert_eq!(ord_rv2, cold_ord_rv2);
    assert_eq!(snap_rv2, cold_snap_rv2);

    // 3. 동일 `--version`·`--rec-ver` 에서 심볼릭 규칙 스냅샷(`_rules_snap_symrv.json`)을 제거해
    //    `#54` 재바인딩 축출을 유발했을 때, `prepare_sem_dir_for_run` 이 `pre_line_cache` 선조회보다 먼저
    //    매니페스트를 축출하여 오염된 줄 캐시가 메모리에 살아남지 않아야 함 (B1 핵심 경합 축!)
    poison_line_cache(&sem_dir);
    let snap_file = sem_dir.join("_rules_snap_symrv.json");
    assert!(snap_file.exists(), "심볼릭 rules_ver 스냅샷이 존재해야 함");
    std::fs::remove_file(&snap_file).unwrap();
    let (rep_rebind, snap_rebind, ord_rebind) =
        run_dir(&inc, "v_b1_2::symrv", "[\"v_b1_2\",\"r2\",false]");
    assert_eq!(rep_rebind["io"]["pack_misses"], json!(1));
    assert!(
        !ord_rebind.contains("POISONED_ORD_LAW"),
        "심볼릭 rules_ver 재바인딩 축출 후 옛 line_scan_cache 가 부활하면 안 됨: {ord_rebind}"
    );
    let (m_rebind, _) = klaw_rec::segpack::SemRecManifest::try_load_pair(&sem_dir)
        .unwrap()
        .unwrap();
    assert_ne!(
        m_rebind.line_scan_cache[0].law_input_sig,
        "POISONED_STALE_INPUT_SIG"
    );
    assert_eq!(ord_rebind, cold_ord_rv2);
    assert_eq!(snap_rebind, cold_snap_rv2);

    // 4. N1(스팬 누락 매니페스트) 및 N2(`frame_len = u32::MAX` 매니페스트) 주입 시 패닉/OOM 없이 자가 치유 0-Diff 복구
    {
        let (mut m_bad_span, _) = klaw_rec::segpack::SemRecManifest::try_load_pair(&sem_dir)
            .unwrap()
            .unwrap();
        m_bad_span.stats_channel.chunks[0].spans.clear();
        let raw_bytes = {
            // encode_compressed 는 스팬 검증 없이 직렬화하므로 디스크에 직접 기록해 decode/load 자가치유 경로 검증
            m_bad_span.encode_compressed(1).unwrap()
        };
        std::fs::write(sem_dir.join("_sem_rec_manifest.bin"), raw_bytes).unwrap();
    }
    let (rep_n1, snap_n1, _) = run_dir(&inc, "v_b1_2::symrv", "[\"v_b1_2\",\"r2\",false]");
    assert_eq!(rep_n1["io"]["pack_misses"], json!(1));
    assert_eq!(snap_n1, cold_snap_rv2);

    {
        let (mut m_huge_frame, _) = klaw_rec::segpack::SemRecManifest::try_load_pair(&sem_dir)
            .unwrap()
            .unwrap();
        m_huge_frame.stats_channel.chunks[0].frame_len = u32::MAX;
        let raw_bytes = m_huge_frame.encode_compressed(1).unwrap();
        std::fs::write(sem_dir.join("_sem_rec_manifest.bin"), raw_bytes).unwrap();
    }
    let (rep_n2, snap_n2, _) = run_dir(&inc, "v_b1_2::symrv", "[\"v_b1_2\",\"r2\",false]");
    assert_eq!(rep_n2["io"]["pack_misses"], json!(1));
    assert_eq!(snap_n2, cold_snap_rv2);

    let _ = std::fs::remove_dir_all(&d);
}

/// #81 validNB3: 비-Pack 경로(`--rec-ver` 미지정) `klaw-sem run` 도 시작 시 24h 지난 임시 파일과
/// 끊긴 작성자 리스 잠금 파일을 정리하고, 24h 미만 파일은 보존해야 한다.
#[test]
fn inv10_non_pack_run_sweeps_stale_tmp_and_leases() {
    let bin = env!("CARGO_BIN_EXE_klaw-sem");
    let d = tmp_dir("nonpack_sweep");
    let laws = d.join("laws.jsonl");
    let out = d.join("out");
    let sem_dir = out.join("sem");
    std::fs::create_dir_all(&sem_dir).unwrap();
    let law = json!({
        "id": "SWEEP01",
        "name": "정리시험법",
        "kind": "법률",
        "sha256": "sha_sweep",
        "articles": [{
            "code": 1000,
            "text": "제1조(목적) 시장은 계획을 수립하여야 한다.",
            "paras": []
        }]
    });
    std::fs::write(&laws, format!("{law}\n")).unwrap();
    let stale_tmp = sem_dir.join("OLD.jsonl.tmp-2147483000-0");
    let fresh_tmp = sem_dir.join("NEW.jsonl.tmp-2147483001-0");
    let stale_lease = sem_dir.join("_sem_writer_2147483000.lock");
    for p in [&stale_tmp, &fresh_tmp, &stale_lease] {
        std::fs::write(p, b"x").unwrap();
    }
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
    let recent = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    for (p, t) in [(&stale_tmp, old), (&stale_lease, old), (&fresh_tmp, recent)] {
        std::fs::OpenOptions::new()
            .write(true)
            .open(p)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(t))
            .unwrap();
    }
    let status = std::process::Command::new(bin)
        .args([
            "run",
            "--laws",
            &laws.to_string_lossy(),
            "--out",
            &out.to_string_lossy(),
            "--version",
            "vtest",
            "--jobs",
            "1",
        ])
        .status()
        .unwrap();
    assert!(status.success(), "비-Pack run 이 성공해야 함: {status}");
    assert!(
        !stale_tmp.exists(),
        "24h 지난 임시 파일은 비-Pack 경로에서도 정리돼야 함"
    );
    assert!(
        !stale_lease.exists(),
        "24h 지난 끊긴 작성자 리스 파일도 정리돼야 함"
    );
    assert!(fresh_tmp.exists(), "24h 미만 임시 파일은 보존돼야 함");
    assert!(sem_dir.join("SWEEP01.jsonl").exists());
    let _ = std::fs::remove_dir_all(&d);
}
