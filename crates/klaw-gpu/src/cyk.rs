//! 명사구(`klaw-knp`) 15-기호 비트-차트 CYK GPU 배치 커널 및 CPU `gram_only` 100% 동치 실행기.

use crate::device::{global_gpu_context, GpuContext, GpuEngine, WgpuEngine};
use crate::warn_gpu_fallback_once;
use bytemuck::{Pod, Zeroable};
use klaw_knp::np::{gram_only, K, Res};
use std::sync::Once;
use wgpu::util::DeviceExt;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CykParamsGpu {
    num_items: u32,
    bucket_max_len: u32,
    cells_per_item: u32,
    flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CykBackend {
    Gpu,
    CpuFastPath,
    CpuFallback,
}

fn unit_code(k: K) -> u32 {
    match k {
        K::N => 0,
        K::Gen => 1,
        K::Cj => 2,
        K::V => 3,
        K::Vetm => 4,
        K::Cv => 5,
        K::Case => 6,
        K::Adv => 7,
        K::Det => 8,
    }
}

fn code_to_k(code: u8) -> K {
    match code {
        0 => K::N,
        1 => K::Gen,
        2 => K::Cj,
        3 => K::V,
        4 => K::Vetm,
        5 => K::Cv,
        6 => K::Case,
        7 => K::Adv,
        _ => K::Det,
    }
}

fn cyk_derivable_cpu(codes: &[u8]) -> bool {
    let us: Vec<(K, String)> = codes.iter().map(|&c| (code_to_k(c), String::new())).collect();
    gram_only(&us).ok
}

fn dispatch_cyk_derivable_bucket(
    ctx: &GpuContext,
    bmax: usize,
    batch: &[&[u8]],
) -> Vec<(bool, CykBackend)> {
    let cells_per_item = (bmax * (bmax + 1)) / 2;
    let max_sub_batch = (ctx.max_dispatch_bytes / (cells_per_item * 4).max(1)).clamp(1, 32_768);
    let mut out = Vec::with_capacity(batch.len());
    static CYK_DERIVABLE_FALLBACK_WARN: Once = Once::new();

    for chunk in batch.chunks(max_sub_batch) {
        let count = chunk.len();
        let mut lens = vec![0u32; count];
        let mut units = vec![0u32; (count * bmax).max(1)];
        for (ii, codes) in chunk.iter().enumerate() {
            lens[ii] = codes.len() as u32;
            for (ui, &code) in codes.iter().enumerate() {
                units[ii * bmax + ui] = (code as u32) & 31;
            }
        }
        let params = CykParamsGpu {
            num_items: count as u32,
            bucket_max_len: bmax as u32,
            cells_per_item: cells_per_item as u32,
            flags: 0,
        };
        let params_bytes = bytemuck::bytes_of(&params);
        let ok_res = match &ctx.engine {
            GpuEngine::Cuda(cuda) => cuda.run_cyk(params_bytes, &lens, &units, count as u32),
            GpuEngine::Rocm(rocm) => rocm.run_cyk(params_bytes, &lens, &units, count as u32),
            GpuEngine::Wgpu(wctx) => run_cyk_wgpu_chunk(wctx, params_bytes, &lens, &units, count),
        };
        if let Err(err) = &ok_res {
            warn_gpu_fallback_once(&CYK_DERIVABLE_FALLBACK_WARN, "cyk_derivable", err);
        }
        let Ok(ok_flags) = ok_res else {
            for codes in chunk {
                out.push((cyk_derivable_cpu(codes), CykBackend::CpuFallback));
            }
            continue;
        };
        for (ii, codes) in chunk.iter().enumerate() {
            if ok_flags[ii] == u32::MAX {
                out.push((cyk_derivable_cpu(codes), CykBackend::CpuFallback));
            } else {
                out.push((ok_flags[ii] != 0, CykBackend::Gpu));
            }
        }
    }
    out
}

/// 명사구 형태소 단위 코드(`0..=8`) 배치의 `Np` 유도 가능 여부만 GPU 비트-차트 CYK 로 일괄 판정한다.
pub fn cyk_derivable_batch(items: &[Vec<u8>]) -> Vec<(bool, CykBackend)> {
    if items.is_empty() {
        return Vec::new();
    }
    let Some(ctx) = global_gpu_context() else {
        return items
            .iter()
            .map(|codes| (cyk_derivable_cpu(codes), CykBackend::CpuFallback))
            .collect();
    };
    let mut out: Vec<Option<(bool, CykBackend)>> = vec![None; items.len()];
    let mut b16 = Vec::new();
    let mut b32 = Vec::new();
    let mut b64 = Vec::new();
    for (idx, codes) in items.iter().enumerate() {
        match cyk_bucket_max_len(codes.len()) {
            Some(16) => b16.push(idx),
            Some(32) => b32.push(idx),
            Some(64) => b64.push(idx),
            _ => out[idx] = Some((cyk_derivable_cpu(codes), CykBackend::CpuFastPath)),
        }
    }
    for (bmax, indices) in [(16usize, b16), (32, b32), (64, b64)] {
        if indices.is_empty() {
            continue;
        }
        let refs: Vec<&[u8]> = indices.iter().map(|&i| items[i].as_slice()).collect();
        let res = dispatch_cyk_derivable_bucket(&ctx, bmax, &refs);
        for (i, r) in indices.into_iter().zip(res) {
            out[i] = Some(r);
        }
    }
    out.into_iter().map(|x| x.expect("모든 CYK 항목 채워짐")).collect()
}

fn cyk_bucket_max_len(n: usize) -> Option<usize> {
    match n {
        4..=16 => Some(16),
        17..=32 => Some(32),
        33..=64 => Some(64),
        _ => None,
    }
}

fn run_cyk_wgpu_chunk(
    wctx: &WgpuEngine,
    params_bytes: &[u8],
    lens: &[u32],
    units: &[u32],
    count: usize,
) -> Result<Vec<u32>, String> {
    let param_buf = wctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("cyk-params"),
            contents: params_bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
    let lens_buf = wctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("cyk-lens"),
            contents: bytemuck::cast_slice(lens),
            usage: wgpu::BufferUsages::STORAGE,
        });
    let units_buf = wctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("cyk-units"),
            contents: bytemuck::cast_slice(units),
            usage: wgpu::BufferUsages::STORAGE,
        });

    let ok_size = (count * 4) as u64;
    let out_ok_buf = wctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("cyk-out-ok"),
        size: ok_size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let dummy_chart_buf = wctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("cyk-dummy-chart"),
        size: 16,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    });
    let stage_ok = wctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("cyk-stage-ok"),
        size: ok_size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let bg = wctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("cyk-bg"),
        layout: &wctx.cyk_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: param_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: lens_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: units_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: out_ok_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: dummy_chart_buf.as_entire_binding(),
            },
        ],
    });

    let mut enc = wctx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("cyk-enc"),
        });
    {
        let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("cyk-cpass"),
            timestamp_writes: None,
        });
        cpass.set_pipeline(&wctx.cyk_pipeline);
        cpass.set_bind_group(0, &bg, &[]);
        cpass.dispatch_workgroups(count as u32, 1, 1);
    }
    enc.copy_buffer_to_buffer(&out_ok_buf, 0, &stage_ok, 0, ok_size);
    wctx.queue.submit(Some(enc.finish()));

    let slice = stage_ok.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    // Poll/map failures are transient runtime errors: propagate them so the
    // caller routes this chunk to the deterministic CPU fallback (same as
    // the CUDA/ROCm engines) instead of panicking the whole process.
    wctx.device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| format!("wgpu device poll failed: {e}"))?;
    let mapped = slice
        .get_mapped_range()
        .map_err(|e| format!("wgpu staging buffer map failed: {e}"))?;
    let ok_flags = bytemuck::cast_slice::<u8, u32>(&mapped).to_vec();
    drop(mapped);
    stage_ok.unmap();
    Ok(ok_flags)
}

fn dispatch_cyk_bucket(
    ctx: &GpuContext,
    bmax: usize,
    batch: &[&[(K, String)]],
) -> Vec<(Res, CykBackend)> {
    let cells_per_item = (bmax * (bmax + 1)) / 2;
    let max_sub_batch = (ctx.max_dispatch_bytes / (cells_per_item * 4).max(1)).clamp(1, 32_768);
    let mut out = Vec::with_capacity(batch.len());
    static CYK_FALLBACK_WARN: Once = Once::new();

    for chunk in batch.chunks(max_sub_batch) {
        let count = chunk.len();
        let mut lens = vec![0u32; count];
        let mut units = vec![0u32; (count * bmax).max(1)];
        for (ii, us) in chunk.iter().enumerate() {
            lens[ii] = us.len() as u32;
            for (ui, (k, _)) in us.iter().enumerate() {
                units[ii * bmax + ui] = unit_code(*k);
            }
        }

        let params = CykParamsGpu {
            num_items: count as u32,
            bucket_max_len: bmax as u32,
            cells_per_item: cells_per_item as u32,
            flags: 0,
        };
        let params_bytes = bytemuck::bytes_of(&params);

        let ok_res = match &ctx.engine {
            GpuEngine::Cuda(cuda) => cuda.run_cyk(params_bytes, &lens, &units, count as u32),
            GpuEngine::Rocm(rocm) => rocm.run_cyk(params_bytes, &lens, &units, count as u32),
            GpuEngine::Wgpu(wctx) => run_cyk_wgpu_chunk(wctx, params_bytes, &lens, &units, count),
        };
        if let Err(err) = &ok_res {
            warn_gpu_fallback_once(&CYK_FALLBACK_WARN, "cyk", err);
        }

        let Ok(ok_flags) = ok_res else {
            for us in chunk {
                out.push((gram_only(us), CykBackend::CpuFallback));
            }
            continue;
        };

        for (ii, us) in chunk.iter().enumerate() {
            if ok_flags[ii] == u32::MAX {
                out.push((gram_only(us), CykBackend::CpuFallback));
            } else if ok_flags[ii] == 0 {
                // GPU 비트-차트 CYK 가 Np 유도 불가를 증명한 항목은 트리 할당 없이 즉시 반환
                out.push((
                    Res {
                        ok: false,
                        why: Some("grammar"),
                        readings: vec![],
                        heads: vec![],
                        truncated: false,
                    },
                    CykBackend::Gpu,
                ));
            } else {
                out.push((gram_only(us), CykBackend::Gpu));
            }
        }
    }
    out
}

/// 명사구 형태소 단위 배치를 GPU 비트-차트 CYK 및 정규 트리 복원으로 평가한다 (`klaw_knp::np::gram_only` 와 100% 동치).
pub fn cyk_parse_batch(items: &[Vec<(K, String)>]) -> Vec<(Res, CykBackend)> {
    if items.is_empty() {
        return Vec::new();
    }
    let Some(ctx) = global_gpu_context() else {
        return items
            .iter()
            .map(|us| (gram_only(us), CykBackend::CpuFallback))
            .collect();
    };

    let mut out: Vec<Option<(Res, CykBackend)>> = vec![None; items.len()];
    let mut b16 = Vec::new();
    let mut b32 = Vec::new();
    let mut b64 = Vec::new();

    for (idx, us) in items.iter().enumerate() {
        match cyk_bucket_max_len(us.len()) {
            Some(16) => b16.push(idx),
            Some(32) => b32.push(idx),
            Some(64) => b64.push(idx),
            _ => out[idx] = Some((gram_only(us), CykBackend::CpuFastPath)),
        }
    }

    for (bmax, indices) in [(16usize, b16), (32, b32), (64, b64)] {
        if indices.is_empty() {
            continue;
        }
        let refs: Vec<&[(K, String)]> = indices.iter().map(|&i| items[i].as_slice()).collect();
        let res = dispatch_cyk_bucket(&ctx, bmax, &refs);
        for (i, r) in indices.into_iter().zip(res) {
            out[i] = Some(r);
        }
    }

    out.into_iter().map(|x| x.expect("CYK 배치 결과 채워짐")).collect()
}
