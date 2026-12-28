//! `--cache-sig` CLI contract integration test (`#38`, `INV-10`).

use std::process::Command;

fn find_or_build_bin(pkg_and_bin: &str) -> std::path::PathBuf {
    let env_key = format!("CARGO_BIN_EXE_{pkg_and_bin}");
    if let Ok(p) = std::env::var(&env_key) {
        return std::path::PathBuf::from(p);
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
    let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ws_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .unwrap_or(&manifest_dir);
    let mut cmd = std::process::Command::new(cargo);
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

#[test]
fn cache_sig_prints_schema1_json_and_rejects_extra_args() {
    let bin = find_or_build_bin("klaw-resolve");
    let ok = Command::new(&bin)
        .arg("--cache-sig")
        .output()
        .expect("run klaw-resolve --cache-sig");
    assert!(
        ok.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let stdout = String::from_utf8(ok.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 1, "must output single-line JSON");
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(v["bin"], "klaw-resolve");
    assert_eq!(v["schema"], 1);
    assert!(v["code_sem_hash"]
        .as_str()
        .unwrap()
        .starts_with("KLW_RESOLVE_ALL_"));
    assert_eq!(v["sub_hashes"].as_object().unwrap().len(), 0);
    assert!(v["data_hashes"].is_object());

    let bad = Command::new(&bin)
        .args(["--cache-sig", "unexpected"])
        .output()
        .expect("run klaw-resolve --cache-sig unexpected");
    assert_eq!(
        bad.status.code(),
        Some(2),
        "extra args after --cache-sig must exit 2"
    );
}
