//! Worker op surface after removing the dead CYK (OP 2) and norm SAT (OP 3)
//! GPU paths: retired ops must be rejected, live ops must keep answering.
//!
//! The mixed-stream test sends non-empty retired-op frames followed by live
//! Earley frames (OP 5 compact `KER2`, OP 1 full `KER1`) on one pipe, so a
//! broken compact arm or a framing desync after draining a retired payload
//! fails here instead of surviving on 0-byte frames alone.

use klaw_gpu::BatchEarleyResp;
use ksem_front::grammar::{compute_tags, TABLES};
use std::io::{Read, Write};
use std::process::{Command, Stdio};

fn run_worker(frames: &[(u8, Vec<u8>)]) -> Vec<(u8, Vec<u8>)> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_klaw-gpu"))
        .arg("worker")
        .env("KLAW_GPU_FORCE_CPU", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn klaw-gpu worker");
    {
        let mut stdin = child.stdin.take().expect("worker stdin");
        for (op, payload) in frames {
            let mut hdr = [0u8; 9];
            hdr[0..4].copy_from_slice(b"KGW1");
            hdr[4] = *op;
            hdr[5..9].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            stdin.write_all(&hdr).expect("write frame header");
            stdin.write_all(payload).expect("write frame payload");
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

/// One real sentence lattice in the worker Earley payload layout:
/// `start_sym: u8, prune: u8, count: u32`, then per sentence `wlen: u16`
/// and per word `tlen: u8` + tag symbol ids.
fn earley_payload() -> (Vec<u8>, usize) {
    let words = ["시장은", "허가한다"];
    let mut payload = vec![TABLES.sym_id["S"] as u8, 1];
    payload.extend_from_slice(&1u32.to_le_bytes());
    payload.extend_from_slice(&(words.len() as u16).to_le_bytes());
    for word in words {
        let tags: Vec<u8> = compute_tags(word)
            .into_iter()
            .map(|(tg, _)| TABLES.sym_id[tg] as u8)
            .collect();
        assert!(!tags.is_empty(), "word {word} must carry at least one tag");
        payload.push(tags.len() as u8);
        payload.extend_from_slice(&tags);
    }
    (payload, words.len())
}

#[test]
fn retired_cyk_and_norm_sat_ops_are_rejected_but_release_still_answers() {
    // OP 2 = CYK derivable batch, OP 3 = norm SAT batch (both removed),
    // OP 4 = release (live).
    let resps = run_worker(&[(2, Vec::new()), (3, Vec::new()), (4, Vec::new())]);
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

#[test]
fn nonempty_retired_frames_do_not_desync_live_earley_ops() {
    let (earley, wlen) = earley_payload();
    // Non-empty retired payloads must be drained exactly: the live OP 5 /
    // OP 1 frames after them only parse if framing stays synchronized.
    let resps = run_worker(&[
        (2, vec![0xA5; 32]),
        (5, earley.clone()),
        (3, vec![0x5A; 48]),
        (1, earley),
        (4, Vec::new()),
    ]);
    assert_eq!(resps.len(), 5);

    assert_eq!(resps[0].0, 1, "retired OP 2 must fail");
    assert_eq!(String::from_utf8_lossy(&resps[0].1), "unknown op 2");
    assert_eq!(resps[2].0, 1, "retired OP 3 must fail");
    assert_eq!(String::from_utf8_lossy(&resps[2].1), "unknown op 3");

    // OP 5 = compact Earley: gpu_exec u32 + backend u8 prefix, then KER2.
    // KLAW_GPU_FORCE_CPU=1 pins the CPU fallback, so both prefix fields are 0.
    assert_eq!(
        resps[1].0, 0,
        "OP_EARLEY_LATTICE_BATCH_COMPACT must succeed"
    );
    assert_eq!(&resps[1].1[0..5], &[0, 0, 0, 0, 0]);
    assert_eq!(&resps[1].1[5..9], b"KER2");
    let compact = BatchEarleyResp::decode_compact(&resps[1].1[5..]).expect("KER2 decode");
    assert_eq!(compact.items.len(), 1);
    assert!(compact.items[0].parsed, "live sentence must parse via OP 5");
    assert_eq!(compact.items[0].best_prefix as usize, wlen);
    assert!(
        !compact.items[0].dag.sym_nodes.is_empty(),
        "OP 5 must return a real DAG, not an empty shell"
    );

    // OP 1 = full Earley: same prefix, then KER1, decoding to the same item.
    assert_eq!(resps[3].0, 0, "OP_EARLEY_LATTICE_BATCH must succeed");
    assert_eq!(&resps[3].1[0..5], &[0, 0, 0, 0, 0]);
    assert_eq!(&resps[3].1[5..9], b"KER1");
    let full = BatchEarleyResp::decode(&resps[3].1[5..]).expect("KER1 decode");
    assert_eq!(full.items, compact.items);

    assert_eq!(resps[4].0, 0, "OP_RELEASE must still succeed");
    assert_eq!(resps[4].1.len(), 1);
}
