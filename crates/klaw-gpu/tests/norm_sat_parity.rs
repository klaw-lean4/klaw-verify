//! Track `GPU-C` 통합 시험:
//! - 원자 13~64개 규범 쌍 및 복합 CNF 벤치마크에서 GPU(`wgpu`/Vulkan) 와 CPU(`klaw-norm::cert`) 의
//!   `SatWitness` / `UnsatRes` 인증서가 바이트 단위로 100% 일치하는지 검증
//! - 모든 SAT 증인 유효성(`verify_sat_witness`) 및 UNSAT 선형 Resolution 반박 사슬(`UnsatRes::verify`) 전수 검증
//! - `KNS1` / `KNR1` 와이어 프레임 왕복 및 변조 거부 검증

use klaw_gpu::{
    global_gpu_context, norm_sat_solve_batch, norm_sat_solve_wire_req, BatchNormSatReq,
    BatchNormSatResp, NormSatCert, NormSatProblem,
};
use klaw_norm::cert::solve_norm_sat_batch_cpu;

fn xorshift64(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

fn build_13_to_64_atom_benchmark() -> Vec<NormSatProblem> {
    let mut probs = Vec::new();

    // 1. 원자 13..=64 전 구간: 함의 사슬 UNSAT, 분기형 2-SAT/3-SAT UNSAT, 다중 해 SAT(사전순 최소 증인)
    for n_atoms in 13u32..=64u32 {
        let base = n_atoms * 100;

        // (a) 함의 고리 UNSAT
        let mut chain = Vec::new();
        for i in 0..(n_atoms - 1) {
            chain.push(vec![(base + i, true), (base + i + 1, false)]);
        }
        probs.push(
            NormSatProblem::from_norm_pair(&[(base, false)], &[], &[], &[base + n_atoms - 1], &chain)
                .unwrap(),
        );

        // (b) 8~16 자유 원자 분기형 SAT (GPU 64-lane + upper cube 탐색 구간)
        let free_k = ((n_atoms - 5).min(15)) as u32;
        let forced_n = n_atoms - free_k;
        let mut a_conds = Vec::new();
        for i in 0..forced_n {
            a_conds.push((base + i, i % 2 == 1));
        }
        let mut extra = Vec::new();
        for j in 0..(free_k.saturating_sub(1)) {
            let v0 = base + forced_n + j;
            let v1 = base + forced_n + j + 1;
            extra.push(vec![(v0, false), (v1, false)]);
        }
        probs.push(NormSatProblem::from_norm_pair(&a_conds, &[], &[], &[], &extra).unwrap());

        // (c) 비단위 다중 분기 UNSAT (비둘기집/패리티형 3-SAT 모순 + 주변 자유 원자)
        let p0 = base + 1;
        let p1 = base + 2;
        let p2 = base + 3;
        let mut unsat_3sat = vec![
            vec![(p0, false), (p1, false), (p2, false)],
            vec![(p0, false), (p1, false), (p2, true)],
            vec![(p0, false), (p1, true), (p2, false)],
            vec![(p0, false), (p1, true), (p2, true)],
            vec![(p0, true), (p1, false), (p2, false)],
            vec![(p0, true), (p1, false), (p2, true)],
            vec![(p0, true), (p1, true), (p2, false)],
            vec![(p0, true), (p1, true), (p2, true)],
        ];
        for i in 4..n_atoms {
            unsat_3sat.push(vec![(base + i, false), (base + i - 1, true)]);
        }
        probs.push(NormSatProblem::from_cnf(unsat_3sat).unwrap());
    }

    // 2. 결정적 의사난수 13~64 원자 규범 CNF 200쌍 추가 (SAT/UNSAT 혼합, 18개 초과 자유 원자 DPLL 핸드오프 포함)
    let mut seed = 0x2026_1215_0456_0003u64;
    for _ in 0..200 {
        let n_atoms = 13 + (xorshift64(&mut seed) % 52) as u32; // 13..=64
        let n_clauses = 8 + (xorshift64(&mut seed) % 48) as usize;
        let mut clauses = Vec::with_capacity(n_clauses);
        for _ in 0..n_clauses {
            let k_lits = 1 + (xorshift64(&mut seed) % 3) as usize;
            let mut c = Vec::with_capacity(k_lits);
            for _ in 0..k_lits {
                let atom = 1000 + (xorshift64(&mut seed) % (n_atoms as u64)) as u32;
                let neg = (xorshift64(&mut seed) & 1) != 0;
                c.push((atom, neg));
            }
            clauses.push(c);
        }
        probs.push(NormSatProblem::from_cnf(clauses).unwrap());
    }

    probs
}

fn parse_assert_backend_raw(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn parse_assert_backend() -> Option<String> {
    parse_assert_backend_raw(std::env::var("KLAW_ASSERT_BACKEND").ok().as_deref())
}

fn evaluate_norm_sat_backend(
    gpu_cnt: usize,
    cpu_fallback_cnt: usize,
    assert_backend: Option<&str>,
) -> Result<String, String> {
    if let Some(req_be) = assert_backend {
        if gpu_cnt == 0 {
            return Err(format!(
                "expected active GPU backend {req_be}, but all {cpu_fallback_cnt} norm-SAT problems ran on CPU fallback"
            ));
        }
        if cpu_fallback_cnt > 0 {
            return Err(format!(
                "expected 100% GPU execution on backend {req_be}, but {cpu_fallback_cnt} norm-SAT problems fell back to CPU (gpu={gpu_cnt}, cpu_fallback={cpu_fallback_cnt})"
            ));
        }
    }
    if gpu_cnt == 0 {
        Ok(format!(
            "SKIPPED (GPU 없음): norm_sat_parity ran on CPU fallback only (gpu=0, cpu_fallback={cpu_fallback_cnt}); set KLAW_ASSERT_BACKEND=<cuda|rocm|wgpu> on a GPU runner to enforce"
        ))
    } else {
        Ok(format!(
            "klaw-gpu norm-SAT parity verified on GPU (gpu={gpu_cnt}, cpu_fallback={cpu_fallback_cnt})"
        ))
    }
}

#[test]
fn norm_sat_13_to_64_atoms_gpu_and_cpu_certificates_match_100_percent() {
    let assert_backend = parse_assert_backend();
    if let Some(req_be) = &assert_backend {
        let ctx = global_gpu_context().expect("expected hardware GPU context");
        assert_eq!(ctx.backend_kind().as_str(), req_be);
    }
    let probs = build_13_to_64_atom_benchmark();
    assert!(probs.len() >= 350);

    let cpu_certs = solve_norm_sat_batch_cpu(&probs);
    let gpu_outs = norm_sat_solve_batch(&probs);
    assert_eq!(cpu_certs.len(), gpu_outs.len());

    let mut sat_cnt = 0usize;
    let mut unsat_cnt = 0usize;
    let mut gpu_cnt = 0usize;
    let mut cpu_cnt = 0usize;
    for (idx, ((prob, cpu_c), (gpu_c, backend))) in
        probs.iter().zip(cpu_certs.iter()).zip(gpu_outs.iter()).enumerate()
    {
        if *backend == klaw_gpu::NormSatBackend::Gpu {
            gpu_cnt += 1;
        } else {
            cpu_cnt += 1;
        }
        assert_eq!(
            gpu_c, cpu_c,
            "GPU vs CPU certificate mismatch at problem idx={idx} (atoms={})",
            prob.num_atoms()
        );
        match gpu_c {
            NormSatCert::Sat(w) => {
                sat_cnt += 1;
                assert!(
                    prob.verify_sat_witness(w),
                    "invalid SAT witness at idx={idx}: {w:?}"
                );
            }
            NormSatCert::Unsat(res) => {
                unsat_cnt += 1;
                assert!(
                    res.verify(),
                    "invalid UNSAT resolution chain at idx={idx}: steps={}",
                    res.steps.len()
                );
            }
        }
    }
    assert!(sat_cnt > 50 && unsat_cnt > 100);
    match evaluate_norm_sat_backend(gpu_cnt, cpu_cnt, assert_backend.as_deref()) {
        Ok(msg) => eprintln!("{msg}"),
        Err(err) => panic!("{err}"),
    }
}

#[test]
fn norm_sat_backend_verdict_enforces_zero_cpu_fallback_under_assert_backend() {
    assert_eq!(parse_assert_backend_raw(None), None);
    assert_eq!(parse_assert_backend_raw(Some("   ")), None);
    assert_eq!(parse_assert_backend_raw(Some(" cuda ")).as_deref(), Some("cuda"));

    let ok_gpu = evaluate_norm_sat_backend(356, 0, Some("cuda")).expect("100% GPU must pass");
    assert!(ok_gpu.contains("gpu=356, cpu_fallback=0"));
    let ok_skip = evaluate_norm_sat_backend(0, 356, None).expect("unset env must allow CPU skip");
    assert!(ok_skip.contains("SKIPPED"));

    assert!(evaluate_norm_sat_backend(0, 356, Some("cuda")).is_err());
    assert!(evaluate_norm_sat_backend(300, 56, Some("cuda")).is_err());
}

#[test]
fn norm_sat_wire_protocol_roundtrip_and_tamper_guard() {
    let probs = build_13_to_64_atom_benchmark();
    let subset: Vec<Vec<Vec<(u32, bool)>>> = probs.iter().take(24).map(|p| p.clauses.clone()).collect();
    let req = BatchNormSatReq { problems: subset };
    let req_bytes = req.encode();
    let decoded_req = BatchNormSatReq::decode(&req_bytes).unwrap();
    let resp = norm_sat_solve_wire_req(&decoded_req).unwrap();

    let mut resp_bytes = resp.encode();
    let decoded_resp = BatchNormSatResp::decode(&resp_bytes).unwrap();
    assert_eq!(decoded_resp, resp);

    resp_bytes[12] ^= 0x40;
    assert!(BatchNormSatResp::decode(&resp_bytes).is_err());
}
