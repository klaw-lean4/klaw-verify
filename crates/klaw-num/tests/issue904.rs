//! `#904`: 비UTF-8 인자는 패닉(101)이 아니라 사용법 오류(2)다.
#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::process::{Command, Stdio};

#[test]
fn non_utf8_argument_is_usage_error_904() {
    let out = Command::new(env!("CARGO_BIN_EXE_klaw-num"))
        .arg(OsString::from_vec(vec![b'x', 0xff]))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("UTF-8"), "{err}");
    assert!(!err.contains("panicked"), "{err}");
}
