//! 64-원자 비트벡터 규범 SAT GPU 배치 디스패처 및 결정적 Resolution 반박 인증서 합성기 (`#456` Track `GPU-C`).
//!
//! - SAT 시: GPU 64-진리값 비트 병렬 평가가 반환한 사전순 최소 배정(`u64`)을 `SatWitness(Vec<u32>)` 로 변환한다.
//! - UNSAT 시: GPU 단위 전파/전수 탐색으로 불만족을 판정한 뒤 고정 변수 순서 결정적 DPLL 반박 합성기로
//!   `UnsatRes { clauses, steps }` 선형 Resolution 사슬을 추출한다.
//! - GPU 미존재 또는 `KLAW_GPU_FORCE_CPU=1` 시: 동일 결정적 알고리즘의 CPU 폴백으로 100% 동일한 인증서를 반환한다.

use crate::device::{global_gpu_context, GpuContext, GpuEngine, WgpuEngine};
use crate::warn_gpu_fallback_once;
use bytemuck::{Pod, Zeroable};
use klaw_norm::cert::{
    solve_norm_sat_cpu, synthesize_unsat_res, BatchNormSatReq, BatchNormSatResp, CertError,
    NormSatCert, NormSatProblem,
};
use std::sync::Once;
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct NormSatParamsGpu {
    num_problems: u32,
    max_passes: u32,
    _pad0: u32,
    _pad1: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NormSatBackend {
    Gpu,
    CpuFallback,
}

const DEFAULT_MAX_PASSES: u32 = 64; // 64 passes * 64 threads * 64 lanes = 262,144 assignments/problem
const MAX_PROBLEMS_PER_DISPATCH: usize = 32_768;
const MAX_CLAUSES_PER_DISPATCH: usize = 1_048_576;

fn run_norm_sat_wgpu_chunk(
    wctx: &WgpuEngine,
    params_bytes: &[u8],
    prob_meta: &[u32],
    clause_masks: &[u32],
    count: usize,
) -> Result<Vec<u32>, String> {
    let param_buf = wctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("norm-sat-params"),
            contents: params_bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
    let meta_buf = wctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("norm-sat-meta"),
            contents: bytemuck::cast_slice(prob_meta),
            usage: wgpu::BufferUsages::STORAGE,
        });
    let clause_buf = wctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("norm-sat-clauses"),
            contents: bytemuck::cast_slice(clause_masks),
            usage: wgpu::BufferUsages::STORAGE,
        });

    let out_bytes = (count * 4 * 4) as u64;
    let out_buf = wctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("norm-sat-out"),
        size: out_bytes,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let stage_buf = wctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("norm-sat-stage"),
        size: out_bytes,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let bg = wctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("norm-sat-bg"),
        layout: &wctx.norm_sat_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: param_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: meta_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: clause_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: out_buf.as_entire_binding(),
            },
        ],
    });

    let mut enc = wctx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("norm-sat-enc"),
        });
    {
        let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("norm-sat-cpass"),
            timestamp_writes: None,
        });
        cpass.set_pipeline(&wctx.norm_sat_pipeline);
        cpass.set_bind_group(0, &bg, &[]);
        cpass.dispatch_workgroups(count as u32, 1, 1);
    }
    enc.copy_buffer_to_buffer(&out_buf, 0, &stage_buf, 0, out_bytes);
    wctx.queue.submit(Some(enc.finish()));

    let slice = stage_buf.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    // Poll/map failures propagate to the caller, which routes this chunk to
    // the deterministic CPU fallback (same as CUDA/ROCm) instead of panic.
    wctx.device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| format!("wgpu device poll failed: {e}"))?;

    let mapped = slice
        .get_mapped_range()
        .map_err(|e| format!("wgpu staging buffer map failed: {e}"))?;
    let out_vec = bytemuck::cast_slice::<u8, u32>(&mapped).to_vec();
    drop(mapped);
    stage_buf.unmap();
    Ok(out_vec)
}

fn dispatch_norm_sat_chunk(
    ctx: &GpuContext,
    chunk: &[NormSatProblem],
) -> Vec<(NormSatCert, NormSatBackend)> {
    let count = chunk.len();
    let mut prob_meta = Vec::with_capacity(count * 4);
    let total_clauses: usize = chunk.iter().map(|p| p.active_pos_masks.len()).sum();
    let mut clause_masks = Vec::with_capacity((total_clauses * 4).max(4));
    let mut cursor = 0u32;

    for p in chunk {
        let c_len = p.active_pos_masks.len() as u32;
        prob_meta.push(cursor);
        prob_meta.push(c_len);
        prob_meta.push(u32::from(p.empty_clause_idx.is_some()));
        prob_meta.push(p.num_atoms() as u32);
        for (&pm, &nm) in p.active_pos_masks.iter().zip(p.active_neg_masks.iter()) {
            clause_masks.push(pm as u32);
            clause_masks.push((pm >> 32) as u32);
            clause_masks.push(nm as u32);
            clause_masks.push((nm >> 32) as u32);
        }
        cursor += c_len;
    }
    if clause_masks.is_empty() {
        clause_masks.extend_from_slice(&[0, 0, 0, 0]);
    }

    let params = NormSatParamsGpu {
        num_problems: count as u32,
        max_passes: DEFAULT_MAX_PASSES,
        _pad0: 0,
        _pad1: 0,
    };
    let params_bytes = bytemuck::bytes_of(&params);

    let kernel_res = match &ctx.engine {
        GpuEngine::Cuda(cuda) => {
            cuda.run_norm_sat(params_bytes, &prob_meta, &clause_masks, count as u32)
        }
        GpuEngine::Rocm(rocm) => {
            rocm.run_norm_sat(params_bytes, &prob_meta, &clause_masks, count as u32)
        }
        GpuEngine::Wgpu(wctx) => run_norm_sat_wgpu_chunk(
            wctx,
            params_bytes,
            &prob_meta,
            &clause_masks,
            count,
        ),
    };

    static NORM_SAT_FALLBACK_WARN: Once = Once::new();
    if let Err(err) = &kernel_res {
        warn_gpu_fallback_once(&NORM_SAT_FALLBACK_WARN, "norm_sat", err);
    }
    let Ok(res_u32) = kernel_res else {
        return chunk
            .iter()
            .map(|p| (solve_norm_sat_cpu(p), NormSatBackend::CpuFallback))
            .collect();
    };

    let mut out = Vec::with_capacity(count);
    for (i, prob) in chunk.iter().enumerate() {
        let base = i * 4;
        let status = res_u32[base];
        let wit_lo = res_u32[base + 1] as u64;
        let wit_hi = res_u32[base + 2] as u64;
        let mask = wit_lo | (wit_hi << 32);

        let cert = match status {
            1 => NormSatCert::Sat(prob.mask_to_witness(mask)),
            0 => match synthesize_unsat_res(prob) {
                Some(unsat) => NormSatCert::Unsat(unsat),
                None => solve_norm_sat_cpu(prob),
            },
            _ => solve_norm_sat_cpu(prob),
        };
        out.push((cert, NormSatBackend::Gpu));
    }
    out
}

/// 64-원자 규범 SAT 문제 배치를 GPU 비트 병렬 커널(또는 무-GPU 시 결정적 CPU 폴백)로 풀어 인증서 목록을 반환한다.
pub fn norm_sat_solve_batch(probs: &[NormSatProblem]) -> Vec<(NormSatCert, NormSatBackend)> {
    if probs.is_empty() {
        return Vec::new();
    }
    let Some(ctx) = global_gpu_context() else {
        return probs
            .iter()
            .map(|p| (solve_norm_sat_cpu(p), NormSatBackend::CpuFallback))
            .collect();
    };

    // 절 수 순 정렬 및 문제/절 수 상한 기반 타이트 패킹으로 워프 점유율 향상 및 왕복 최소화
    let mut order: Vec<usize> = (0..probs.len()).collect();
    order.sort_by_key(|&i| probs[i].active_pos_masks.len());

    let mut out: Vec<Option<(NormSatCert, NormSatBackend)>> = vec![None; probs.len()];
    let mut chunk_indices: Vec<usize> = Vec::new();
    let mut chunk_probs: Vec<NormSatProblem> = Vec::new();
    let mut chunk_clauses: usize = 0;

    for idx in order {
        let p_clauses = probs[idx].active_pos_masks.len();
        if !chunk_probs.is_empty()
            && (chunk_probs.len() >= MAX_PROBLEMS_PER_DISPATCH
                || chunk_clauses + p_clauses > MAX_CLAUSES_PER_DISPATCH)
        {
            let res = dispatch_norm_sat_chunk(&ctx, &chunk_probs);
            for (orig_i, r) in chunk_indices.drain(..).zip(res) {
                out[orig_i] = Some(r);
            }
            chunk_probs.clear();
            chunk_clauses = 0;
        }
        chunk_indices.push(idx);
        chunk_probs.push(probs[idx].clone());
        chunk_clauses += p_clauses;
    }

    if !chunk_probs.is_empty() {
        let res = dispatch_norm_sat_chunk(&ctx, &chunk_probs);
        for (orig_i, r) in chunk_indices.into_iter().zip(res) {
            out[orig_i] = Some(r);
        }
    }

    out.into_iter().map(|x| x.expect("모든 SAT 문제 결과 채워짐")).collect()
}

/// 원격/로컬 고정 프레임(`KNS1` `BatchNormSatReq`)을 실행해 `KNR1` `BatchNormSatResp` 를 반환한다 (`GPU-E` 직결).
pub fn norm_sat_solve_wire_req(req: &BatchNormSatReq) -> Result<BatchNormSatResp, CertError> {
    let mut probs = Vec::with_capacity(req.problems.len());
    for clauses in &req.problems {
        probs.push(NormSatProblem::from_cnf(clauses.clone())?);
    }
    let certs = norm_sat_solve_batch(&probs)
        .into_iter()
        .map(|(c, _)| c)
        .collect();
    Ok(BatchNormSatResp { certs })
}
