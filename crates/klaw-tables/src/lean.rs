//! klawc 의 Lean 생성 도구 (lean_ident, lean_doc, artlabel, write_if_changed, _prune_stale_lean).
//!
//! 쓰기 경계 (#765): 임시 파일 이름을 고정하지 않고(`create_new`) 쓰고 나서 바꿔 단다. 고정 이름을 쓰면
//! 그 자리에 미리 놓인 링크를 따라가 다른 파일을 덮어쓸 수 있었다. 낡은 모듈 정리는 실패를 삼키지 않고
//! 부르는 쪽에 돌려준다.

use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// 법령 id → Lean 식별자/모듈 이름.
///
/// 순수 영숫자 id 만 그대로 쓰고, 그 밖의 글자가 있으면 정제한 id 뒤에 해시를 붙인다.
/// 32비트 해시만 붙이던 예전 방식은 `a-b` → `La_b_hd44362d6` 와, 해시를 이미 붙인 무해한 id
/// `a_b_hd44362d6` → `La_b_hd44362d6` 가 같은 이름이 됐다 (#822). 이제 `_` 도 정제 대상이라
/// 해시가 붙은 이름과 그대로 쓰인 이름은 서로의 꼴을 만들 수 없고, 해시도 64비트다.
pub fn lean_ident(id: &str) -> String {
    let mut s = String::from("L");
    let mut sanitized = false;
    for c in id.chars() {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else {
            s.push('_');
            sanitized = true;
        }
    }
    if sanitized || id.is_empty() {
        let digest = Sha256::digest(id.as_bytes());
        s.push_str("_h");
        for b in &digest[..8] {
            s.push_str(&format!("{b:02x}"));
        }
    }
    s
}

pub fn lean_doc(t: &str) -> String {
    t.replace("/-", "/ -").replace("-/", "- /")
}

pub fn artlabel(code: i64) -> String {
    let (n, b) = (code.div_euclid(1000), code.rem_euclid(1000));
    if b != 0 {
        format!("제{n}조의{b}")
    } else {
        format!("제{n}조")
    }
}

/// 같은 디렉터리에 다른 이름으로 임시 파일을 새로 만든다(`create_new` 는 이미 있는 이름·링크를 거부한다).
fn create_unique_tmp(path: &Path) -> (std::fs::File, PathBuf) {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    for n in 0..10_000u32 {
        let tmp = dir.join(format!(".{name}.{}.{n}.tmp", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(f) => return (f, tmp),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => crate::die_msg(&format!("{} 를 쓰지 못했습니다: {e}", tmp.display())),
        }
    }
    crate::die_msg(&format!(
        "{} 의 임시 파일 이름을 만들지 못했습니다",
        path.display()
    ))
}

/// 내용이 같으면 건드리지 않는다. 다르면 임시 파일에 쓰고 바꿔 단다.
pub fn write_if_changed(path: &Path, text: &str) -> bool {
    if let Ok(old) = fs::read(path) {
        // 파이썬 open(..., encoding="utf-8").read() 는 보편 줄바꿈(\r\n, \r → \n)으로 읽는다
        if let Ok(old) = String::from_utf8(old) {
            let old = if old.contains('\r') {
                old.replace("\r\n", "\n").replace('\r', "\n")
            } else {
                old
            };
            if old == text {
                return false;
            }
        }
    }
    if let Some(d) = path.parent() {
        if let Err(e) = fs::create_dir_all(d) {
            crate::die_msg(&format!("{} 를 만들지 못했습니다: {e}", d.display()));
        }
    }
    let (mut f, tmp) = create_unique_tmp(path);
    if let Err(e) = f.write_all(text.as_bytes()).and_then(|_| f.flush()) {
        let _ = fs::remove_file(&tmp);
        crate::die_msg(&format!("{} 를 쓰지 못했습니다: {e}", path.display()));
    }
    drop(f);
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        crate::die_msg(&format!("{} 를 바꿔 달지 못했습니다: {e}", path.display()));
    }
    true
}

/// `keep` 에 없는 낡은 `.lean` 을 지운다. 지우지 못한 경로를 돌려준다(예전에는 삼켰다).
pub fn prune_stale_lean(dir: &Path, keep: &HashSet<String>) -> Vec<PathBuf> {
    let mut failed = Vec::new();
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return failed,
        Err(e) => {
            failed.push(dir.to_path_buf());
            eprintln!(
                "경고: {}/ 를 읽지 못해 낡은 모듈을 지우지 못했습니다: {e}",
                dir.display()
            );
            return failed;
        }
    };
    for e in rd {
        let e = match e {
            Ok(e) => e,
            Err(err) => {
                eprintln!("경고: {}/ 항목을 읽지 못했습니다: {err}", dir.display());
                failed.push(dir.to_path_buf());
                continue;
            }
        };
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(".lean") && !keep.contains(&name) {
            if let Err(err) = fs::remove_file(e.path()) {
                eprintln!(
                    "경고: 낡은 Lean 모듈을 지우지 못했습니다: {}: {err}",
                    e.path().display()
                );
                failed.push(e.path());
            }
        }
    }
    failed
}

/// `prune_stale_lean` 실패를 삼키지 않는다 (#822). 예전에는 `ktax::emit`·`kequiv::emit` 이 반환값을
/// 버려서, 낡은 모듈이 남았는지 부르는 쪽이 알 수 없었다(경고만 찍히고 종료 코드는 0).
pub fn prune_stale_lean_checked(dir: &Path, keep: &HashSet<String>) {
    let failed = prune_stale_lean(dir, keep);
    if failed.is_empty() {
        return;
    }
    let list: Vec<String> = failed.iter().map(|p| p.display().to_string()).collect();
    crate::die_msg(&format!(
        "낡은 Lean 모듈 {}개를 지우지 못했습니다: {}",
        list.len(),
        list.join(", ")
    ));
}

/// 단일 Lean 모듈 파일이 이번 실행에서 생성되지 않았을 때 낡은 파일을 지운다.
/// 원래 없으면 넘어가고, 지우지 못하면 삼키지 않고 멈춘다 (#822).
pub fn remove_stale_lean_file_checked(path: &Path) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            eprintln!(
                "경고: 낡은 Lean 모듈을 지우지 못했습니다: {}: {e}",
                path.display()
            );
            crate::die_msg(&format!(
                "낡은 Lean 모듈 1개를 지우지 못했습니다: {}",
                path.display()
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("klaw-tables-lean-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn lean_ident_keeps_ascii_and_separates_non_ascii_collisions() {
        assert_eq!(lean_ident("001234"), "L001234");
        let a = lean_ident("법률:001234");
        let b = lean_ident("훈령:001234");
        assert_ne!(a, b);
        assert!(a.starts_with("L___001234_h"));
        // 정제된 id 와, 해시를 이미 붙인 무해한 id 가 같은 이름이 되지 않는다 (#822).
        let dashed = lean_ident("a-b");
        let harmless = lean_ident(&format!("a_b_{}", &dashed[3..]));
        assert_ne!(dashed, harmless, "{dashed} / {harmless}");
        // 빈 id 도 다른 id 와 겹치지 않는 이름을 갖는다.
        assert_ne!(lean_ident(""), lean_ident("L"));
        assert!(lean_ident("").starts_with("L_h"));
    }

    #[test]
    fn write_if_changed_does_not_follow_a_symlink_at_the_temp_name() {
        let d = tmpdir("symlink");
        let victim = d.join("victim.txt");
        fs::write(&victim, "원본").unwrap();
        let target = d.join("out.lean");
        // 예전 고정 이름(`out.lean.tmp`)에 다른 파일로 가는 링크를 미리 놓아 둔다.
        let legacy_tmp = d.join("out.lean.tmp");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&victim, &legacy_tmp).unwrap();
        assert!(write_if_changed(&target, "새 내용"));
        assert_eq!(fs::read_to_string(&target).unwrap(), "새 내용");
        assert_eq!(
            fs::read_to_string(&victim).unwrap(),
            "원본",
            "링크를 따라 다른 파일을 덮어씀"
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn prune_stale_lean_removes_unlisted_and_keeps_listed() {
        let d = tmpdir("prune");
        fs::write(d.join("L1.lean"), "a").unwrap();
        fs::write(d.join("L2.lean"), "b").unwrap();
        let keep: HashSet<String> = ["L1.lean".to_string()].into_iter().collect();
        assert!(prune_stale_lean(&d, &keep).is_empty());
        assert!(d.join("L1.lean").exists());
        assert!(!d.join("L2.lean").exists());
        let _ = fs::remove_dir_all(&d);
    }
}
