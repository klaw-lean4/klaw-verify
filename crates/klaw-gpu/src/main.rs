//! `klaw-gpu` 독립 실행 바이너리: `probe` 및 파이프라인 상주형 `worker` (`stdin`/`stdout` 이진 프레임).

use klaw_gpu::cyk::cyk_derivable_batch;
use klaw_gpu::{
    earley_parse_batch, global_gpu_context, grammar_sha256, norm_sat_solve_batch,
    release_global_gpu_context, BatchEarleyResp, BatchNormSatReq, BatchNormSatResp, CykBackend,
    EarleyBackend, EarleyItemResp, GpuBackendKind, NormSatBackend, NormSatProblem,
};
use ksem_front::grammar::TABLES;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::process::ExitCode;

const REQ_MAGIC: [u8; 4] = *b"KGW1";
const RESP_MAGIC: [u8; 4] = *b"KGR1";
const OP_EARLEY_LATTICE_BATCH: u8 = 1;
const OP_CYK_DERIVABLE_BATCH: u8 = 2;
const OP_NORM_SAT_BATCH: u8 = 3;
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
    let outs = earley_parse_batch(&TABLES.grammar, &lattices, start_sym, prune)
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
    let resp = BatchEarleyResp { items };
    let resp_bytes = if compact { resp.encode_compact() } else { resp.encode() };
    let mut out = Vec::with_capacity(5 + resp_bytes.len());
    out.extend_from_slice(&gpu_exec.to_le_bytes());
    out.push(active_backend_code());
    out.extend_from_slice(&resp_bytes);
    Ok(out)
}

fn handle_cyk(payload: &[u8]) -> Result<Vec<u8>, String> {
    if payload.len() < 4 {
        return Err("cyk payload too short".into());
    }
    let count = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
    let mut pos = 4usize;
    let mut items = Vec::with_capacity(count.min(65_536));
    for _ in 0..count {
        if pos + 2 > payload.len() {
            return Err("cyk truncated item len".into());
        }
        let n = u16::from_le_bytes([payload[pos], payload[pos + 1]]) as usize;
        pos += 2;
        if pos + n > payload.len() {
            return Err("cyk truncated codes".into());
        }
        items.push(payload[pos..pos + n].to_vec());
        pos += n;
    }
    if pos != payload.len() {
        return Err("cyk trailing bytes".into());
    }
    let res = cyk_derivable_batch(&items);
    let mut gpu_exec = 0u32;
    let mut flags = Vec::with_capacity(res.len());
    for (ok, be) in res {
        if be == CykBackend::Gpu {
            gpu_exec += 1;
        }
        flags.push(u8::from(ok));
    }
    let mut out = Vec::with_capacity(5 + flags.len());
    out.extend_from_slice(&gpu_exec.to_le_bytes());
    out.push(active_backend_code());
    out.extend_from_slice(&flags);
    Ok(out)
}

fn handle_norm_sat(payload: &[u8]) -> Result<Vec<u8>, String> {
    let req = BatchNormSatReq::decode(payload).map_err(|e| format!("KNS1 decode: {e:?}"))?;
    let mut probs = Vec::with_capacity(req.problems.len());
    for cl in req.problems {
        probs.push(NormSatProblem::from_cnf(cl).map_err(|e| format!("from_cnf: {e:?}"))?);
    }
    let res = norm_sat_solve_batch(&probs);
    let mut gpu_exec = 0u32;
    let mut certs = Vec::with_capacity(res.len());
    for (c, be) in res {
        if be == NormSatBackend::Gpu {
            gpu_exec += 1;
        }
        certs.push(c);
    }
    let resp_bytes = BatchNormSatResp { certs }.encode();
    let mut out = Vec::with_capacity(5 + resp_bytes.len());
    out.extend_from_slice(&gpu_exec.to_le_bytes());
    out.push(active_backend_code());
    out.extend_from_slice(&resp_bytes);
    Ok(out)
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
            OP_CYK_DERIVABLE_BATCH => handle_cyk(&payload),
            OP_NORM_SAT_BATCH => handle_norm_sat(&payload),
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
        Some(ctx) => (ctx.backend_kind().as_str().to_string(), ctx.device_name().to_string()),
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
