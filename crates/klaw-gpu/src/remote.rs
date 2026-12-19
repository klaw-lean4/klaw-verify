//! Remote GPU dispatch over the `klaw-serve` worker queue (`/v1/workers/jobs`).
//!
//! Enabled only when `KLAW_GPU_REMOTE_URL` is set (e.g. `http://127.0.0.1:18088`).
//! Every remote result is checked locally before it is used:
//! - `gpu_norm_sat_batch`: every certificate is verified (SAT witness satisfies the CNF,
//!   UNSAT resolution chain derives the empty clause from the exact input clauses).
//! - `gpu_earley_batch`: only lattices that round-trip losslessly through `u64` POS masks
//!   (strictly ascending, tags `< 64`, length `6..=63`) are sent; one sampled sentence per
//!   job is re-parsed on the CPU and must match bit-for-bit.
//! Any transport error, timeout, or verification mismatch returns `Err`, and callers fall back
//! to local execution. A mismatch also disables remote dispatch for the rest of the process.

use crate::earley::{cpu_parse_one_pub, is_canonical_mask_lattice, lattice_to_pos_masks, EarleyBackend};
use crate::wire::{BatchEarleyReq, BatchEarleyResp, BucketLen, EarleyItemResp, EarleyJobPayload};
use klaw_norm::cert::{BatchNormSatReq, BatchNormSatResp, NormSatCert, NormSatProblem};
use ksem_earley::Grammar;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Raw `KNS1` bytes per remote job (base64 + JSON stays far below the 16 MiB job body cap,
/// and the worker's 4 MiB claim-response read limit).
const NORM_SAT_JOB_BYTES: usize = 1024 * 1024;
/// Sentences per `gpu_earley_batch` job.
const EARLEY_JOB_SENTENCES: usize = 1024;
const JOB_TIMEOUT: Duration = Duration::from_secs(180);
const COOLDOWN_SECS: u64 = 60;
const MAX_HTTP_RESP_BYTES: u64 = 256 * 1024 * 1024;

static DISABLED: AtomicBool = AtomicBool::new(false);
/// Backend code (`1=cuda`, `2=rocm`, `3=wgpu`) of the last online remote GPU worker seen.
pub static REMOTE_BACKEND_CODE: AtomicU64 = AtomicU64::new(0);
static COOLDOWN_UNTIL: AtomicU64 = AtomicU64::new(0);

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Remote base URL if remote dispatch is configured and currently allowed.
pub fn remote_url() -> Option<String> {
    if DISABLED.load(Ordering::Relaxed) || now_secs() < COOLDOWN_UNTIL.load(Ordering::Relaxed) {
        return None;
    }
    std::env::var("KLAW_GPU_REMOTE_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| s.starts_with("http://"))
}

fn note_transport_failure(msg: &str) {
    eprintln!("klaw-gpu remote: {msg}; local fallback for {COOLDOWN_SECS}s");
    COOLDOWN_UNTIL.store(now_secs() + COOLDOWN_SECS, Ordering::Relaxed);
}

fn note_mismatch(msg: &str) {
    eprintln!("klaw-gpu remote: verification mismatch ({msg}); remote dispatch disabled");
    DISABLED.store(true, Ordering::Relaxed);
}

// ----------------------------------------------------------------------------- HTTP

fn http(base: &str, method: &str, path: &str, body: Option<&[u8]>) -> Result<(u16, Vec<u8>), String> {
    let rest = base.strip_prefix("http://").ok_or("only http:// is supported")?;
    let (hostport, prefix) = match rest.split_once('/') {
        Some((hp, p)) => (hp, format!("/{}", p.trim_end_matches('/'))),
        None => (rest, String::new()),
    };
    let addr = hostport
        .to_socket_addrs()
        .or_else(|_| format!("{hostport}:80").to_socket_addrs())
        .map_err(|e| format!("resolve {hostport}: {e}"))?
        .next()
        .ok_or_else(|| format!("no address for {hostport}"))?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(|e| format!("connect: {e}"))?;
    let _ = s.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = s.set_write_timeout(Some(Duration::from_secs(60)));
    let body = body.unwrap_or(&[]);
    let hdr = format!(
        "{method} {prefix}{path} HTTP/1.1\r\nHost: {hostport}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(hdr.as_bytes()).and_then(|_| s.write_all(body)).and_then(|_| s.flush())
        .map_err(|e| format!("write: {e}"))?;
    let mut resp = Vec::new();
    (&mut s).take(MAX_HTTP_RESP_BYTES).read_to_end(&mut resp).map_err(|e| format!("read: {e}"))?;
    let end = resp.windows(4).position(|w| w == b"\r\n\r\n").ok_or("bad http response")?;
    let head = String::from_utf8_lossy(&resp[..end]).to_string();
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or("bad http status")?;
    let chunked = head.lines().any(|l| {
        l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked")
    });
    let raw = &resp[end + 4..];
    let body = if chunked { dechunk(raw)? } else { raw.to_vec() };
    Ok((status, body))
}

fn dechunk(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    loop {
        let rel = raw[pos..].windows(2).position(|w| w == b"\r\n").ok_or("bad chunk")?;
        let size_txt = String::from_utf8_lossy(&raw[pos..pos + rel]).to_string();
        let size = usize::from_str_radix(size_txt.split(';').next().unwrap_or("").trim(), 16)
            .map_err(|e| format!("chunk size: {e}"))?;
        pos += rel + 2;
        if size == 0 {
            return Ok(out);
        }
        if pos + size > raw.len() {
            return Err("truncated chunk".into());
        }
        out.extend_from_slice(&raw[pos..pos + size]);
        pos += size + 2;
    }
}

fn get_json(base: &str, path: &str) -> Result<serde_json::Value, String> {
    let (st, body) = http(base, "GET", path, None)?;
    if st >= 400 {
        return Err(format!("GET {path} HTTP {st}"));
    }
    serde_json::from_slice(&body).map_err(|e| format!("GET {path} json: {e}"))
}

// ----------------------------------------------------------------------------- base64

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}

fn b64_decode(text: &str) -> Result<Vec<u8>, String> {
    let mut lut = [255u8; 256];
    for (i, &c) in B64.iter().enumerate() {
        lut[c as usize] = i as u8;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0u32);
    for &ch in text.as_bytes() {
        if ch == b'=' {
            break;
        }
        let v = lut[ch as usize];
        if v == 255 {
            return Err(format!("bad base64 byte {ch}"));
        }
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Ok(out)
}

// ----------------------------------------------------------------------------- jobs

fn ensure_online_gpu(base: &str) -> Result<(), String> {
    let w = get_json(base, "/v1/workers")?;
    let node = w["nodes"].as_array().and_then(|ns| {
        ns.iter().find(|n| n["online"].as_bool() == Some(true) && n["gpu"].as_bool() == Some(true))
    });
    let Some(node) = node else {
        return Err("no online GPU worker".into());
    };
    let code = match node["gpu_backend"].as_str().unwrap_or("") {
        "cuda" => 1,
        "rocm" | "hip" => 2,
        _ => 3,
    };
    REMOTE_BACKEND_CODE.store(code, Ordering::Relaxed);
    Ok(())
}

fn submit(base: &str, kind: &str, payload: &[u8]) -> Result<String, String> {
    let body = serde_json::json!({
        "kind": kind,
        "shard_id": "klaw-gpu",
        "req_gpu": true,
        "req_vram_mb": 1024,
        "payload_b64": b64_encode(payload),
    });
    let bytes = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
    let (st, resp) = http(base, "POST", "/v1/workers/jobs", Some(&bytes))?;
    if st >= 400 {
        return Err(format!("enqueue HTTP {st}"));
    }
    let v: serde_json::Value = serde_json::from_slice(&resp).map_err(|e| e.to_string())?;
    v["job_id"].as_str().map(str::to_string).ok_or_else(|| "enqueue: missing job_id".into())
}

/// Waits for a job to finish; returns `(result_bytes, ran_on_gpu)`.
fn wait(base: &str, job_id: &str, started: Instant) -> Result<(Vec<u8>, bool), String> {
    let mut sleep_ms = 10u64;
    loop {
        let j = get_json(base, &format!("/v1/workers/jobs/{job_id}"))?;
        match j["status"].as_str().unwrap_or("") {
            "completed" => {
                let r = j["result_b64"].as_str().ok_or("completed job without result_b64")?;
                let gpu = j["backend"].as_str().is_some_and(|b| b.starts_with("gpu"));
                return Ok((b64_decode(r)?, gpu));
            }
            "failed" | "cancelled" => {
                return Err(format!("job {job_id}: {}", j["summary"].as_str().unwrap_or("failed")));
            }
            _ => {}
        }
        if started.elapsed() > JOB_TIMEOUT {
            let _ = http(base, "POST", &format!("/v1/workers/jobs/{job_id}/cancel"), Some(b"{}"));
            return Err(format!("job {job_id} timed out"));
        }
        std::thread::sleep(Duration::from_millis(sleep_ms));
        sleep_ms = (sleep_ms * 2).min(100);
    }
}

fn run_jobs(base: &str, kind: &str, payloads: &[Vec<u8>]) -> Result<Vec<(Vec<u8>, bool)>, String> {
    ensure_online_gpu(base)?;
    let started = Instant::now();
    let ids: Vec<String> = payloads.iter().map(|p| submit(base, kind, p)).collect::<Result<_, _>>()?;
    let mut out = Vec::with_capacity(ids.len());
    for (i, id) in ids.iter().enumerate() {
        match wait(base, id, started) {
            Ok(r) => out.push(r),
            Err(e) => {
                for rest in &ids[i + 1..] {
                    let _ = http(base, "POST", &format!("/v1/workers/jobs/{rest}/cancel"), Some(b"{}"));
                }
                return Err(e);
            }
        }
    }
    Ok(out)
}

// ----------------------------------------------------------------------------- norm SAT

fn verify_cert(p: &NormSatProblem, c: &NormSatCert) -> bool {
    match c {
        NormSatCert::Sat(w) => p.verify_sat_witness(w),
        NormSatCert::Unsat(res) => res.clauses == p.clauses && res.verify(),
    }
}

/// Solves `probs` on the remote GPU worker. Returns `(certs, gpu_executed)`.
pub fn norm_sat_remote(base: &str, probs: &[NormSatProblem]) -> Result<(Vec<NormSatCert>, usize), String> {
    let mut payloads = Vec::new();
    let mut ranges = Vec::new();
    let mut start = 0usize;
    while start < probs.len() {
        let mut end = start;
        let mut bytes = 72usize;
        while end < probs.len() {
            let sz: usize = 4 + probs[end].clauses.iter().map(|c| 4 + c.len() * 5).sum::<usize>();
            if end > start && bytes + sz > NORM_SAT_JOB_BYTES {
                break;
            }
            bytes += sz;
            end += 1;
        }
        let req = BatchNormSatReq { problems: probs[start..end].iter().map(|p| p.clauses.clone()).collect() };
        payloads.push(req.encode());
        ranges.push(start..end);
        start = end;
    }
    let results = run_jobs(base, "gpu_norm_sat_batch", &payloads).map_err(|e| {
        note_transport_failure(&e);
        e
    })?;
    let mut certs = Vec::with_capacity(probs.len());
    let mut gpu = 0usize;
    for ((bytes, on_gpu), range) in results.into_iter().zip(ranges) {
        let resp = BatchNormSatResp::decode(&bytes).map_err(|e| format!("KNR1 decode: {e:?}"))?;
        if resp.certs.len() != range.len() {
            note_mismatch("norm_sat certificate count");
            return Err("certificate count mismatch".into());
        }
        for (p, c) in probs[range.clone()].iter().zip(&resp.certs) {
            if !verify_cert(p, c) {
                note_mismatch("norm_sat certificate failed local verification");
                return Err("certificate verification failed".into());
            }
        }
        if on_gpu {
            gpu += range.len();
        }
        certs.extend(resp.certs);
    }
    Ok((certs, gpu))
}

// ----------------------------------------------------------------------------- Earley

/// Lattices that survive the `u64` mask wire format unchanged.
pub fn remote_eligible(lat: &[Vec<usize>]) -> bool {
    BucketLen::for_len(lat.len()).is_some()
        && is_canonical_mask_lattice(lat)
        && lat.iter().all(|cell| cell.iter().all(|&t| t < 64))
}

/// Parses eligible lattices remotely. Returns per-input `Some(item)` for remotely parsed
/// sentences (ineligible ones stay `None` for local parsing) and the GPU-executed count.
pub fn earley_remote(
    base: &str,
    g: &Grammar,
    lattices: &[Vec<Vec<usize>>],
    start: usize,
    prune: bool,
) -> Result<(Vec<Option<EarleyItemResp>>, usize), String> {
    if !prune || start > u8::MAX as usize {
        return Err("remote Earley requires prune=true".into());
    }
    let gsha = crate::wire::grammar_sha256(g);
    let mut groups: Vec<(BucketLen, Vec<usize>)> = Vec::new();
    for bucket in [BucketLen::B16, BucketLen::B32, BucketLen::B63] {
        let idx: Vec<usize> = (0..lattices.len())
            .filter(|&i| remote_eligible(&lattices[i]) && BucketLen::for_len(lattices[i].len()) == Some(bucket))
            .collect();
        for chunk in idx.chunks(EARLEY_JOB_SENTENCES) {
            groups.push((bucket, chunk.to_vec()));
        }
    }
    let mut out: Vec<Option<EarleyItemResp>> = vec![None; lattices.len()];
    if groups.is_empty() {
        return Ok((out, 0));
    }
    let mut payloads = Vec::with_capacity(groups.len());
    for (bucket, idx) in &groups {
        let req = BatchEarleyReq {
            bucket_max_len: *bucket as u8,
            start_sym: start as u8,
            grammar_sha256: gsha,
            sentences: idx.iter().map(|&i| lattice_to_pos_masks(&lattices[i])).collect(),
        };
        let job = EarleyJobPayload { grammar: g.clone(), request: req };
        payloads.push(job.encode().map_err(|e| format!("KEB2 encode: {e:?}"))?);
    }
    let results = run_jobs(base, "gpu_earley_batch", &payloads).map_err(|e| {
        note_transport_failure(&e);
        e
    })?;
    let mut gpu = 0usize;
    for ((bytes, on_gpu), (_, idx)) in results.into_iter().zip(&groups) {
        let resp = BatchEarleyResp::decode(&bytes).map_err(|e| format!("KER1 decode: {e:?}"))?;
        if resp.items.len() != idx.len() {
            note_mismatch("earley item count");
            return Err("earley item count mismatch".into());
        }
        // Deterministic sample: one sentence per job, chosen by job size.
        let probe = idx.len() / 2;
        let local = cpu_parse_one_pub(g, &lattices[idx[probe]], start, prune, EarleyBackend::CpuFallback)
            .map_err(|e| format!("local audit parse: {e:?}"))?;
        let r = &resp.items[probe];
        if r.parsed != local.parsed || r.best_prefix as usize != local.best_prefix || r.dag != local.dag {
            note_mismatch("earley audit sentence differs from CPU");
            return Err("earley audit mismatch".into());
        }
        if on_gpu {
            gpu += idx.len();
        }
        for (&i, item) in idx.iter().zip(resp.items) {
            out[i] = Some(item);
        }
    }
    Ok((out, gpu))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b64_roundtrip() {
        for raw in [&b""[..], b"a", b"ab", b"abc", b"abcd", &[0u8, 255, 128, 7, 9]] {
            assert_eq!(b64_decode(&b64_encode(raw)).unwrap(), raw);
        }
    }

    #[test]
    fn eligibility_rules() {
        let ok: Vec<Vec<usize>> = (0..6).map(|i| vec![i, i + 1]).collect();
        assert!(remote_eligible(&ok));
        let mut unsorted = ok.clone();
        unsorted[0] = vec![3, 1];
        assert!(!remote_eligible(&unsorted));
        let mut dup = ok.clone();
        dup[1] = vec![2, 2];
        assert!(!remote_eligible(&dup));
        assert!(!remote_eligible(&ok[..5]));
        let mut big = ok.clone();
        big[2] = vec![64];
        assert!(!remote_eligible(&big));
    }

    #[test]
    fn disabled_without_env() {
        std::env::remove_var("KLAW_GPU_REMOTE_URL");
        assert!(remote_url().is_none());
    }
}
