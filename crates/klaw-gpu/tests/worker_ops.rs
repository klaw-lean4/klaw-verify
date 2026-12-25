//! Worker op surface after removing the dead CYK (OP 2) and norm SAT (OP 3)
//! GPU paths: retired ops must be rejected, live ops must keep answering.

use std::io::{Read, Write};
use std::process::{Command, Stdio};

fn run_worker(ops: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_klaw-gpu"))
        .arg("worker")
        .env("KLAW_GPU_FORCE_CPU", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn klaw-gpu worker");
    {
        let mut stdin = child.stdin.take().expect("worker stdin");
        for &op in ops {
            let mut hdr = [0u8; 9];
            hdr[0..4].copy_from_slice(b"KGW1");
            hdr[4] = op;
            stdin.write_all(&hdr).expect("write frame header");
        }
        // Dropping stdin closes the pipe so the worker sees EOF and exits.
    }
    let mut out = Vec::new();
    child
        .stdout
        .as_mut()
        .expect("worker stdout")
        .read_to_end(&mut out)
        .expect("read worker stdout");
    assert!(child.wait().expect("wait worker").success());
    let mut resps = Vec::new();
    let mut pos = 0usize;
    while pos < out.len() {
        assert_eq!(&out[pos..pos + 4], b"KGR1");
        let status = out[pos + 4];
        let len =
            u32::from_le_bytes([out[pos + 5], out[pos + 6], out[pos + 7], out[pos + 8]]) as usize;
        resps.push((status, out[pos + 9..pos + 9 + len].to_vec()));
        pos += 9 + len;
    }
    resps
}

#[test]
fn retired_cyk_and_norm_sat_ops_are_rejected_but_release_still_answers() {
    // OP 2 = CYK derivable batch, OP 3 = norm SAT batch (both removed),
    // OP 4 = release (live).
    let resps = run_worker(&[2, 3, 4]);
    assert_eq!(resps.len(), 3);
    for (i, op) in [2u8, 3].iter().enumerate() {
        assert_eq!(resps[i].0, 1, "retired op {op} must fail");
        assert_eq!(
            String::from_utf8_lossy(&resps[i].1),
            format!("unknown op {op}")
        );
    }
    assert_eq!(resps[2].0, 0, "OP_RELEASE must still succeed");
    assert_eq!(resps[2].1.len(), 1);
}
