//! `klaw-gpu` 독립 실행 바이너리: `probe` 및 파이프라인 상주형 `worker` (`stdin`/`stdout` 이진 프레임).

use klaw_gpu::remote;
use klaw_gpu::{
    earley_parse_batch, global_gpu_context, grammar_sha256, release_global_gpu_context,
    BatchEarleyResp, EarleyBackend, EarleyItemResp, GpuBackendKind,
};
use ksem_front::grammar::TABLES;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

const REQ_MAGIC: [u8; 4] = *b"KGW1";
const RESP_MAGIC: [u8; 4] = *b"KGR1";
const OP_EARLEY_LATTICE_BATCH: u8 = 1;
// OP 2 (CYK) and OP 3 (norm SAT) were removed with their dead GPU paths; do not reuse.
const OP_RELEASE: u8 = 4;
const OP_EARLEY_LATTICE_BATCH_COMPACT: u8 = 5;

fn active_backend_code() -> u8 {
    match global_gpu_context().map(|c| c.backend_kind()) {
        Some(GpuBackendKind::Cuda) => 1,
        Some(GpuBackendKind::Rocm) => 2,
        Some(GpuBackendKind::Wgpu) => 3,
        None => 0,
    }
}

fn write_resp(w: &mut impl Write, status: u8, payload: &[u8]) -> io::Result<()> {
    w.write_all(&RESP_MAGIC)?;
    w.write_all(&[status])?;
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

fn handle_earley(payload: &[u8], compact: bool) -> Result<Vec<u8>, String> {
    if payload.len() < 6 {
        return Err("earley payload too short".into());
    }
    let start_sym = payload[0] as usize;
    let prune = payload[1] != 0;
    let count = u32::from_le_bytes([payload[2], payload[3], payload[4], payload[5]]) as usize;
    let mut pos = 6usize;
    let mut lattices: Vec<Vec<Vec<usize>>> = Vec::with_capacity(count.min(65_536));
    for _ in 0..count {
        if pos + 2 > payload.len() {
            return Err("earley truncated sentence len".into());
        }
        let wlen = u16::from_le_bytes([payload[pos], payload[pos + 1]]) as usize;
        pos += 2;
        let mut sent = Vec::with_capacity(wlen);
        for _ in 0..wlen {
            if pos >= payload.len() {
                return Err("earley truncated word tag count".into());
            }
            let tlen = payload[pos] as usize;
            pos += 1;
            if pos + tlen > payload.len() {
                return Err("earley truncated word tags".into());
            }
            let mut tags = Vec::with_capacity(tlen);
            for &b in &payload[pos..pos + tlen] {
                tags.push(b as usize);
            }
            pos += tlen;
            sent.push(tags);
        }
        lattices.push(sent);
    }
    if pos != payload.len() {
        return Err("earley trailing bytes".into());
    }
    let (items, gpu_exec, backend_code) = earley_with_remote(&lattices, start_sym, prune)?;
    let resp = BatchEarleyResp { items };
    let resp_bytes = if compact {
        resp.encode_compact()
    } else {
        resp.encode()
    };
    let mut out = Vec::with_capacity(5 + resp_bytes.len());
    out.extend_from_slice(&gpu_exec.to_le_bytes());
    out.push(backend_code);
    out.extend_from_slice(&resp_bytes);
    Ok(out)
}

fn local_earley(
    lattices: &[Vec<Vec<usize>>],
    start_sym: usize,
    prune: bool,
) -> Result<(Vec<EarleyItemResp>, u32), String> {
    let outs = earley_parse_batch(&TABLES.grammar, lattices, start_sym, prune)
        .map_err(|e| format!("earley_parse_batch: {e:?}"))?;
    let mut gpu_exec = 0u32;
    let mut items = Vec::with_capacity(outs.len());
    for o in outs {
        if o.backend == EarleyBackend::Gpu {
            gpu_exec += 1;
        }
        items.push(EarleyItemResp {
            parsed: o.parsed,
            best_prefix: o.best_prefix as u8,
            dag: o.dag,
        });
    }
    Ok((items, gpu_exec))
}

/// 원격으로 보낼 문장/문제 비율(‰). 양쪽 처리율을 재서 두 경로가 비슷하게 끝나도록 맞춘다.
static EARLEY_REMOTE_SHARE: AtomicU64 = AtomicU64::new(500);
/// 이보다 적으면 원격 왕복 비용이 더 커서 로컬만 쓴다.
const MIN_REMOTE_ITEMS: usize = 32;
/// 로컬에서 이 시간보다 빨리 끝날 배치는 원격 왕복(수백 ms)이 이득이 없어 보내지 않는다.
const MIN_LOCAL_EST_NS: u64 = 400_000_000;
/// 항목당 로컬 처리 시간(ns) 이동평균. 0 은 아직 모름.
static EARLEY_LOCAL_NS: AtomicU64 = AtomicU64::new(0);

fn note_local_rate(slot: &AtomicU64, n: usize, secs: f64) {
    if n == 0 {
        return;
    }
    let ns = ((secs * 1e9) / n as f64).max(1.0) as u64;
    let cur = slot.load(Ordering::Relaxed);
    slot.store(
        if cur == 0 {
            ns
        } else {
            (cur * 7 + ns * 3) / 10
        },
        Ordering::Relaxed,
    );
}

/// 로컬 추정 시간이 충분히 길 때만 원격으로 나눈다(처음엔 한 번 시도해 측정한다).
fn worth_remote(slot: &AtomicU64, n: usize) -> bool {
    let ns = slot.load(Ordering::Relaxed);
    ns == 0 || ns.saturating_mul(n as u64) >= MIN_LOCAL_EST_NS
}

fn remote_take(share: &AtomicU64, n: usize) -> usize {
    let k = (n as u64 * share.load(Ordering::Relaxed) / 1000) as usize;
    if k < MIN_REMOTE_ITEMS {
        0
    } else {
        k
    }
}

fn update_share(share: &AtomicU64, n_r: usize, t_r: f64, n_l: usize, t_l: f64) {
    if n_r == 0 || n_l == 0 {
        return;
    }
    let rate_r = n_r as f64 / t_r.max(1e-3);
    let rate_l = n_l as f64 / t_l.max(1e-3);
    let target = rate_r / (rate_r + rate_l);
    let cur = share.load(Ordering::Relaxed) as f64 / 1000.0;
    let next = (0.7 * cur + 0.3 * target).clamp(0.05, 0.95);
    share.store((next * 1000.0) as u64, Ordering::Relaxed);
}

/// `KLAW_GPU_REMOTE_URL` 이 있으면 배치 일부를 원격 GPU 워커에 보내 로컬과 동시에 처리한다.
/// 원격에 보낼 수 없는 문장·원격 실패분은 로컬에서 처리해 결과는 항상 로컬과 같다.
fn earley_with_remote(
    lattices: &[Vec<Vec<usize>>],
    start_sym: usize,
    prune: bool,
) -> Result<(Vec<EarleyItemResp>, u32, u8), String> {
    let base = remote::remote_url().filter(|_| prune);
    let eligible: Vec<usize> = match &base {
        Some(_) => (0..lattices.len())
            .filter(|&i| remote::remote_eligible(&lattices[i]))
            .collect(),
        None => Vec::new(),
    };
    let k = if worth_remote(&EARLEY_LOCAL_NS, eligible.len()) {
        remote_take(&EARLEY_REMOTE_SHARE, eligible.len())
    } else {
        0
    };
    let Some(base) = base.filter(|_| k > 0) else {
        let t0 = Instant::now();
        let (items, gpu) = local_earley(lattices, start_sym, prune)?;
        note_local_rate(&EARLEY_LOCAL_NS, lattices.len(), t0.elapsed().as_secs_f64());
        return Ok((items, gpu, active_backend_code()));
    };
    // 길이가 고루 섞이도록 등간격으로 고른다.
    let stride = eligible.len() as f64 / k as f64;
    let mut is_remote = vec![false; lattices.len()];
    for j in 0..k {
        is_remote[eligible[((j as f64) * stride) as usize]] = true;
    }
    let r_idx: Vec<usize> = (0..lattices.len()).filter(|&i| is_remote[i]).collect();
    let l_idx: Vec<usize> = (0..lattices.len()).filter(|&i| !is_remote[i]).collect();
    let r_lats: Vec<Vec<Vec<usize>>> = r_idx.iter().map(|&i| lattices[i].clone()).collect();
    let l_lats: Vec<Vec<Vec<usize>>> = l_idx.iter().map(|&i| lattices[i].clone()).collect();

    let (r_res, t_r, l_res, t_l) = std::thread::scope(|sc| {
        let h = sc.spawn(|| {
            let t0 = Instant::now();
            let r = remote::earley_remote(&base, &TABLES.grammar, &r_lats, start_sym, prune);
            (r, t0.elapsed().as_secs_f64())
        });
        let t0 = Instant::now();
        let l = local_earley(&l_lats, start_sym, prune);
        let t_l = t0.elapsed().as_secs_f64();
        let (r, t_r) = h
            .join()
            .unwrap_or_else(|_| (Err("remote thread panicked".into()), 0.0));
        (r, t_r, l, t_l)
    });
    let (l_items, gpu_l) = l_res?;
    note_local_rate(&EARLEY_LOCAL_NS, l_idx.len(), t_l);
    let mut out: Vec<Option<EarleyItemResp>> = vec![None; lattices.len()];
    for (&i, it) in l_idx.iter().zip(l_items) {
        out[i] = Some(it);
    }
    let mut gpu_r = 0u32;
    match r_res {
        Ok((items, g)) if items.iter().all(Option::is_some) => {
            gpu_r = g as u32;
            for (&i, it) in r_idx.iter().zip(items) {
                out[i] = it;
            }
            update_share(&EARLEY_REMOTE_SHARE, r_idx.len(), t_r, l_idx.len(), t_l);
        }
        _ => {
            let (items, _) = local_earley(&r_lats, start_sym, prune)?;
            for (&i, it) in r_idx.iter().zip(items) {
                out[i] = Some(it);
            }
        }
    }
    let items: Vec<EarleyItemResp> = out
        .into_iter()
        .map(|x| x.expect("all sentences filled"))
        .collect();
    let code = if gpu_r > 0 {
        remote::REMOTE_BACKEND_CODE.load(Ordering::Relaxed) as u8
    } else {
        active_backend_code()
    };
    Ok((items, gpu_r + gpu_l, code))
}

fn run_worker() -> ExitCode {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut rd = BufReader::new(stdin.lock());
    let mut wr = BufWriter::new(stdout.lock());

    let mut hdr = [0u8; 9];
    loop {
        match rd.read_exact(&mut hdr) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => {
                eprintln!("klaw-gpu worker read header: {e}");
                return ExitCode::from(1);
            }
        }
        if hdr[0..4] != REQ_MAGIC {
            let _ = write_resp(&mut wr, 1, b"bad magic");
            continue;
        }
        let op = hdr[4];
        let len = u32::from_le_bytes([hdr[5], hdr[6], hdr[7], hdr[8]]) as usize;
        if len > 64 * 1024 * 1024 {
            eprintln!("klaw-gpu worker frame too large: {len}");
            return ExitCode::from(1);
        }
        let mut payload = vec![0u8; len];
        if len > 0 {
            if let Err(e) = rd.read_exact(&mut payload) {
                eprintln!("klaw-gpu worker read payload: {e}");
                return ExitCode::from(1);
            }
        }
        let result = match op {
            OP_EARLEY_LATTICE_BATCH => handle_earley(&payload, false),
            OP_EARLEY_LATTICE_BATCH_COMPACT => handle_earley(&payload, true),
            OP_RELEASE => {
                let released = release_global_gpu_context();
                Ok(vec![u8::from(released)])
            }
            _ => Err(format!("unknown op {op}")),
        };
        let write_res = match result {
            Ok(bytes) => write_resp(&mut wr, 0, &bytes),
            Err(msg) => write_resp(&mut wr, 1, msg.as_bytes()),
        };
        if let Err(e) = write_res {
            eprintln!("klaw-gpu worker write: {e}");
            return ExitCode::from(1);
        }
    }
    let _ = release_global_gpu_context();
    ExitCode::SUCCESS
}

fn cmd_probe(as_json: bool) -> ExitCode {
    let gsha = grammar_sha256(&TABLES.grammar);
    let mut ghex = String::with_capacity(64);
    for b in gsha {
        use std::fmt::Write as _;
        let _ = write!(&mut ghex, "{b:02x}");
    }
    let (backend, device) = match global_gpu_context() {
        Some(ctx) => (
            ctx.backend_kind().as_str().to_string(),
            ctx.device_name().to_string(),
        ),
        None => ("cpu".to_string(), "cpu-fallback".to_string()),
    };
    if as_json {
        println!(
            "{{\"backend\":\"{}\",\"device\":{},\"grammar_sha256\":\"{}\"}}",
            backend,
            serde_json_escape(&device),
            ghex
        );
    } else {
        println!("backend={backend} device={device} grammar_sha256={ghex}");
    }
    let _ = release_global_gpu_context();
    ExitCode::SUCCESS
}

fn serde_json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("worker") => run_worker(),
        Some("probe") => cmd_probe(args.iter().any(|a| a == "--json")),
        _ => {
            eprintln!("usage: klaw-gpu <probe [--json] | worker>");
            ExitCode::from(2)
        }
    }
}
