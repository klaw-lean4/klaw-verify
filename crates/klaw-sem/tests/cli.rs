//! `klaw-sem` CLI 통합 시험 (#760).
//!
//! 통합 시험은 Cargo 가 `klaw-sem` 실행 파일을 자동으로 빌드하고 `CARGO_BIN_EXE_klaw-sem` 으로
//! 경로를 넘겨주므로, `cargo build` 를 먼저 돌리지 않은 `cargo test` 에서도 늘 실행된다.

use serde_json::{json, Value};
#[cfg(unix)]
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::Command;

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "klaw_sem_cli_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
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
    std::fs::write(&laws, format!("{}\n", json!({"id": "BAD2", "name": "실패법", "kind": "법률", "articles": "not_a_list"}))).unwrap();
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
    assert!(!pen.exists(), "법령 오류로 penalty 를 건너뛰면 옛 산출물을 지워야 함");
    assert!(!stats.exists());
    let _ = std::fs::remove_dir_all(&d);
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
    std::fs::write(out_dir.join("sem").join("BADCLI.jsonl"), "{corrupt_stale_cache\n").unwrap();
    let rec_ver_str = "[\"vtest\",\"rhash\",false]";
    let rec_ver_p = klaw_rec::recpkl::ver_of(rec_ver_str).unwrap();
    let stale_rec_p = klaw_rec::recpkl::rec_path(&out_dir.join("sem").join("_rec"), "BADCLI");
    std::fs::write(&stale_rec_p, b"stale_rec_payload").unwrap();
    let mut stale_idx = klaw_rec::recpkl::Index::load(&out_dir.join("sem").join("_rec_index.pkl"), &rec_ver_p);
    stale_idx.map.insert(
        "BADCLI".into(),
        klaw_rec::recpkl::P::Tuple(vec![
            klaw_rec::recpkl::P::Str("old_sha".into()),
            klaw_rec::recpkl::P::Str("old_cs".into()),
            klaw_rec::recpkl::P::Str("old_sig".into()),
        ]),
    );
    stale_idx.save(&out_dir.join("sem").join("_rec_index.pkl")).unwrap();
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
    assert_eq!(status.code(), Some(1), "법령 오류 발생 시 klaw-sem run 은 종료 코드 1 이어야 함");
    assert!(!out_dir.join("sem").join("BADCLI.jsonl").exists());
    assert!(!stale_rec_p.exists(), "실패 법령의 구버전 _rec 피클이 삭제되어야 함");
    let reloaded_idx = klaw_rec::recpkl::Index::load(&out_dir.join("sem").join("_rec_index.pkl"), &rec_ver_p);
    assert!(!reloaded_idx.map.contains_key("BADCLI"), "실패 법령이 _rec_index.pkl 에 남으면 안 됨");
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
        assert_eq!(status.code(), Some(1), "{tag}: 법령 오류는 종료 코드 1 이어야 함");
        let body = std::fs::read_to_string(out.join("ordinance_delegations.jsonl")).unwrap();
        assert!(body.contains("GOOD1"), "{tag}: 성공한 법령의 행은 써야 함: {body}");

        // 입출력·빈 입력 실패는 여전히 종료 코드 2 로 갈라야 한다.
        let missing = d.join("missing_laws.jsonl");
        let io_status = std::process::Command::new(bin)
            .args(&args)
            .arg(&missing)
            .arg("--out")
            .arg(&out)
            .status()
            .unwrap();
        assert_eq!(io_status.code(), Some(2), "{tag}: 입출력 오류는 종료 코드 2 여야 함");
    }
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
    let rec_cached = klaw_rec::recpkl::rec_path(&out.join("sem").join("_rec"), "ORD_ONLY");
    assert!(sem_cached.exists() && rec_cached.exists(), "사전 캐시가 생성되어야 함");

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
    std::fs::write(&laws, format!("{ctx_bad}\n{ord_only_bad}\n{sem_bad}\n{good_ok}\n")).unwrap();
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
    assert_eq!(status.code(), Some(1), "추출 실패 포함 시 종료 코드 1 이어야 함");
    assert!(!sem_cached.exists(), "추출만 실패한 법령의 옛 sem 캐시도 제거돼야 함");
    assert!(!rec_cached.exists(), "추출만 실패한 법령의 옛 _rec 캐시도 제거돼야 함");
    let rec_ver_p = klaw_rec::recpkl::ver_of(rec_ver_str).unwrap();
    let idx = klaw_rec::recpkl::Index::load(&out.join("sem").join("_rec_index.pkl"), &rec_ver_p);
    assert!(!idx.map.contains_key("ORD_ONLY"), "_rec_index 에 실패 법령이 남으면 안 됨");
    assert!(idx.map.contains_key("GOOD_OK"), "정상 법령은 _rec_index 에 기록돼야 함");
    assert!(!pen.exists() && !pen_stats.exists(), "옛 penalty 산출물이 정리돼야 함");

    let rep_v: Value = serde_json::from_str(&std::fs::read_to_string(&rep).unwrap()).unwrap();
    assert_eq!(rep_v["laws"], json!(3), "비문맥 법령 3건만 laws 로 집계");
    assert_eq!(rep_v["cached"], json!(0), "추출 실패 법령이 캐시 히트로 집계되면 안 됨");
    assert_eq!(rep_v["errors"], json!(3), "CTX_BAD·ORD_ONLY·SEM_BAD 3건 모두 오류 집계");
    assert_eq!(rep_v["typing"], json!(0), "추출 실패 조례의 typing 후보가 섞이면 안 됨");
    assert_eq!(rep_v["units"], json!(1), "정상 법령(GOOD_OK) 1단위만 통계에 반영돼야 함");

    let typ_body = std::fs::read_to_string(&typ).unwrap();
    assert!(typ_body.is_empty(), "실패 법령의 typing 행이 기록되면 안 됨: {typ_body}");
    for e in std::fs::read_dir(out.join("shards")).unwrap() {
        let body = std::fs::read_to_string(e.unwrap().path()).unwrap();
        assert!(!body.contains("ORD_ONLY"), "실패 법령의 샤드 행이 섞이면 안 됨: {body}");
    }

    let cov_raw = std::fs::read_to_string(&cov).unwrap();
    let p_ctx = cov_raw.find("\"CTX_BAD\":").expect("CTX_BAD in law_errors");
    let p_ord = cov_raw.find("\"ORD_ONLY\":").expect("ORD_ONLY in law_errors");
    let p_sem = cov_raw.find("\"SEM_BAD\":").expect("SEM_BAD in law_errors");
    assert!(p_ctx < p_ord && p_ord < p_sem, "law_errors 는 입력 법령 순서를 지켜야 함: {cov_raw}");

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
