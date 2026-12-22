//! `--cache-sig` CLI contract integration test (`#38`, `INV-10`).

use std::process::Command;

#[test]
fn cache_sig_prints_schema1_json_and_rejects_extra_args() {
    let bin = env!("CARGO_BIN_EXE_klaw-num");
    let ok = Command::new(bin)
        .arg("--cache-sig")
        .output()
        .expect("run klaw-num --cache-sig");
    assert!(
        ok.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let stdout = String::from_utf8(ok.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "must output single-line JSON");
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(v["bin"], "klaw-num");
    assert_eq!(v["schema"], 1);
    assert!(v["code_sem_hash"]
        .as_str()
        .unwrap()
        .starts_with("KLW_NUM_ALL_"));
    assert!(v["sub_hashes"]["fines"]
        .as_str()
        .unwrap()
        .starts_with("KLW_NUM_FINES_"));
    assert!(v["data_hashes"].is_object());

    let bad = Command::new(bin)
        .args(["--cache-sig", "unexpected"])
        .output()
        .expect("run klaw-num --cache-sig unexpected");
    assert_eq!(
        bad.status.code(),
        Some(2),
        "extra args after --cache-sig must exit 2"
    );
}
