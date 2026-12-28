//! `klaw-sem/build.rs` 서브해시 전이 폐쇄 회귀 테스트 (`#38` validNB-1, `INV-10`).
//!
//! `build.rs` 를 임시 워크스페이스 사본에서 단독 컴파일·실행해 `KLAW_SEM_*` 해시를 얻고,
//! `klaw-rec/src/**`·`unit_cas.rs`·`total.rs`·`manifest.rs` 변이 시 `KLW_SEM_WORKER` 와
//! `KLW_SEM_UNIT_CORE` 가 회전하는지(양성), `junyong`/`chains`/`penalty`·`main.rs` 변이 시
//! 영(0)-델타 자동 파생 대상(`worker`·`unit_core`)이 불변인지(음성)를 실측한다.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const KEYS: [&str; 7] = [
    "KLAW_SEM_CODE_SEM_HASH",
    "KLAW_SEM_SUB_WORKER_HASH",
    "KLAW_SEM_UNIT_CORE_HASH",
    "KLAW_SEM_SUB_REC_HASH",
    "KLAW_SEM_SUB_JUNYONG_HASH",
    "KLAW_SEM_SUB_CHAINS_HASH",
    "KLAW_SEM_SUB_PENALTY_HASH",
];

fn copy_dir(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for ent in fs::read_dir(src).unwrap() {
        let ent = ent.unwrap();
        let to = dst.join(ent.file_name());
        if ent.file_type().unwrap().is_dir() {
            copy_dir(&ent.path(), &to);
        } else {
            fs::copy(ent.path(), &to).unwrap();
        }
    }
}

struct Fixture {
    root: PathBuf,
    script: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let crates = manifest.parent().expect("crates dir");
        let repo = crates.parent().expect("repo root");
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "klaw_sem_buildsig_closure_{}_{}",
            std::process::id(),
            nanos
        ));
        let _ = fs::remove_dir_all(&root);
        let t_crates = root.join("crates");
        fs::create_dir_all(&t_crates).unwrap();
        for f in ["Cargo.toml", "rust-toolchain.toml", "Cargo.lock"] {
            fs::copy(repo.join(f), root.join(f)).unwrap();
        }
        fs::copy(crates.join("buildsig.rs"), t_crates.join("buildsig.rs")).unwrap();
        for c in ["klaw-sem", "klaw-rec"] {
            let dst = t_crates.join(c);
            fs::create_dir_all(&dst).unwrap();
            for f in ["Cargo.toml", "build.rs"] {
                fs::copy(crates.join(c).join(f), dst.join(f)).unwrap();
            }
            copy_dir(&crates.join(c).join("src"), &dst.join("src"));
        }
        let script = root.join("build_script");
        let rustc = std::env::var("RUSTC")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "rustc".into());
        let build_rs = t_crates.join("klaw-sem").join("build.rs");
        let status = Command::new(rustc)
            .arg("--edition")
            .arg("2021")
            .arg(&build_rs)
            .arg("-o")
            .arg(&script)
            .status()
            .expect("compile klaw-sem/build.rs standalone");
        assert!(status.success(), "rustc failed for klaw-sem/build.rs");
        Self { root, script }
    }

    fn hashes(&self) -> BTreeMap<String, String> {
        let out = Command::new(&self.script)
            .env(
                "CARGO_MANIFEST_DIR",
                self.root.join("crates").join("klaw-sem"),
            )
            .output()
            .expect("run klaw-sem build script");
        assert!(
            out.status.success(),
            "klaw-sem build script failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        let mut map = BTreeMap::new();
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("cargo:rustc-env=") {
                if let Some((k, v)) = rest.split_once('=') {
                    map.insert(k.to_string(), v.to_string());
                }
            }
        }
        for k in KEYS {
            assert!(map.contains_key(k), "missing {k} in build script output");
        }
        map
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.root.join("crates").join(rel)).unwrap()
    }

    fn write(&self, rel: &str, content: &str) {
        fs::write(self.root.join("crates").join(rel), content).unwrap();
    }

    fn append(&self, rel: &str, extra: &str) {
        let mut s = self.read(rel);
        s.push_str(extra);
        self.write(rel, &s);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn assert_rotated(after: &BTreeMap<String, String>, base: &BTreeMap<String, String>, key: &str) {
    assert_ne!(
        after[key], base[key],
        "{key} must rotate on a production edit of an included source"
    );
}

fn assert_invariant(after: &BTreeMap<String, String>, base: &BTreeMap<String, String>, key: &str) {
    assert_eq!(
        after[key], base[key],
        "{key} must stay invariant when only excluded sources change"
    );
}

#[test]
fn build_script_worker_and_unit_core_rotate_on_klaw_rec_and_core_module_edits() {
    let fx = Fixture::new();
    let base = fx.hashes();
    assert!(base["KLAW_SEM_SUB_WORKER_HASH"].starts_with("KLW_SEM_WORKER_"));
    assert!(base["KLAW_SEM_UNIT_CORE_HASH"].starts_with("KLW_SEM_UNIT_CORE_"));

    // 양성 1: `klaw-rec/src/util.rs` `truthy` 의미 변경 -> ALL·WORKER·UNIT_CORE·REC 모두 회전.
    let util = fx.read("klaw-rec/src/util.rs");
    let needle = "Some(Value::String(s)) => !s.is_empty(),";
    assert!(util.contains(needle), "truthy arm not found in util.rs");
    fx.write(
        "klaw-rec/src/util.rs",
        &util.replacen(
            needle,
            "Some(Value::String(s)) => !s.is_empty() && s != \"false\",",
            1,
        ),
    );
    let after_util = fx.hashes();
    for key in [
        "KLAW_SEM_CODE_SEM_HASH",
        "KLAW_SEM_SUB_WORKER_HASH",
        "KLAW_SEM_UNIT_CORE_HASH",
        "KLAW_SEM_SUB_REC_HASH",
    ] {
        assert_rotated(&after_util, &base, key);
    }
    fx.write("klaw-rec/src/util.rs", &util);

    // 양성 2: 다른 `klaw-rec/src` 모듈(`rec.rs`) 변경도 WORKER·UNIT_CORE 회전.
    let rec_rs = fx.read("klaw-rec/src/rec.rs");
    fx.append(
        "klaw-rec/src/rec.rs",
        "\npub fn __klaw_probe() -> u32 { 7 }\n",
    );
    let after_rec = fx.hashes();
    assert_rotated(&after_rec, &base, "KLAW_SEM_SUB_WORKER_HASH");
    assert_rotated(&after_rec, &base, "KLAW_SEM_UNIT_CORE_HASH");
    assert_rotated(&after_rec, &base, "KLAW_SEM_SUB_REC_HASH");
    fx.write("klaw-rec/src/rec.rs", &rec_rs);

    // 양성 3: `unit_core` 가 누락하던 코어 모듈(`unit_cas`·`total`·`manifest`) 각각 변경 시 WORKER·UNIT_CORE 회전.
    for rel in [
        "klaw-sem/src/unit_cas.rs",
        "klaw-sem/src/total.rs",
        "klaw-sem/src/manifest.rs",
    ] {
        let orig = fx.read(rel);
        fx.append(rel, "\nconst __KLAW_PROBE: u32 = 1;\n");
        let after = fx.hashes();
        assert_rotated(&after, &base, "KLAW_SEM_SUB_WORKER_HASH");
        assert_rotated(&after, &base, "KLAW_SEM_UNIT_CORE_HASH");
        assert_rotated(&after, &base, "KLAW_SEM_CODE_SEM_HASH");
        fx.write(rel, &orig);
    }

    // 음성 1: `junyong`·`chains`·`penalty` 만 바뀌면 각자 서브해시만 회전, WORKER·UNIT_CORE 불변.
    for (rel, key) in [
        ("klaw-sem/src/junyong.rs", "KLAW_SEM_SUB_JUNYONG_HASH"),
        ("klaw-sem/src/chains.rs", "KLAW_SEM_SUB_CHAINS_HASH"),
        ("klaw-sem/src/penalty.rs", "KLAW_SEM_SUB_PENALTY_HASH"),
    ] {
        let orig = fx.read(rel);
        fx.append(rel, "\nconst __KLAW_PROBE: u32 = 1;\n");
        let after = fx.hashes();
        assert_rotated(&after, &base, key);
        assert_rotated(&after, &base, "KLAW_SEM_CODE_SEM_HASH");
        assert_invariant(&after, &base, "KLAW_SEM_SUB_WORKER_HASH");
        assert_invariant(&after, &base, "KLAW_SEM_UNIT_CORE_HASH");
        fx.write(rel, &orig);
    }

    // 음성 2: `main.rs` 글루 변경은 WORKER 만 회전(UNIT_CORE 불변 = 영(0)-델타 자동 파생 승계 유지).
    let main_rs = fx.read("klaw-sem/src/main.rs");
    fx.append("klaw-sem/src/main.rs", "\nconst __KLAW_PROBE: u32 = 1;\n");
    let after_main = fx.hashes();
    assert_rotated(&after_main, &base, "KLAW_SEM_SUB_WORKER_HASH");
    assert_rotated(&after_main, &base, "KLAW_SEM_CODE_SEM_HASH");
    assert_invariant(&after_main, &base, "KLAW_SEM_UNIT_CORE_HASH");
    fx.write("klaw-sem/src/main.rs", &main_rs);

    // 음성 3: 테스트 전용 `tests.rs` 변경은 어떤 해시도 바꾸지 않는다.
    fx.append("klaw-sem/src/tests.rs", "\nconst __KLAW_PROBE: u32 = 1;\n");
    let after_tests = fx.hashes();
    for key in KEYS {
        assert_invariant(&after_tests, &base, key);
    }
}
