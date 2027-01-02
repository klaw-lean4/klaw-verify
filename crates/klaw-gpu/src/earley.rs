//! 배치 비트-차트 Earley GPU 디스패처(`6..=16`, `17..=32`, `33..=63` 길이 버킷) 및
//! CPU `ksem-earley` 와 노드 번호까지 100% 일치하는 정규 순서(canonical replay) `Dag` 복원기.

use crate::device::{global_gpu_context, GpuContext, GpuEngine, WgpuEngine};
use crate::warn_gpu_fallback_once;
use crate::wire::{grammar_sha256, BatchEarleyReq, BatchEarleyResp, BucketLen, EarleyItemResp};
use bytemuck::{Pod, Zeroable};
use ksem_earley::{extract_dag, recognize_with, Child, Dag, Error, Grammar};
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::Once;
use wgpu::util::DeviceExt;

const WORDS_PER_CELL: usize = 18;
const GRAM_BUF_WORDS: usize = 1344;
const MAX_GPU_RULES: usize = 256;
const MAX_GPU_DOTS: usize = WORDS_PER_CELL * 32; // 576 >= 527

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct EarleyParamsGpu {
    num_sentences: u32,
    bucket_max_len: u32,
    cells_per_sent: u32,
    words_per_cell: u32,
    num_syms: u32,
    num_rules: u32,
    start_sym: u32,
    elems_sym: u32,
    args_sym: u32,
    flags: u32,
    nonterm_lo: u32,
    nonterm_hi: u32,
    nullable_lo: u32,
    nullable_hi: u32,
    _pad0: u32,
    _pad1: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EarleyBackend {
    Gpu,
    CpuFastPath,
    CpuFallback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarleyOutcome {
    pub parsed: bool,
    pub best_prefix: usize,
    pub dag: Dag,
    pub backend: EarleyBackend,
}

/// 어절별 기호 번호 격자를 `u64` 비트마스크 배열로 변환한다.
pub fn lattice_to_pos_masks(lattice: &[Vec<usize>]) -> Vec<u64> {
    lattice
        .iter()
        .map(|cell| cell.iter().fold(0u64, |acc, &sym| acc | (1u64 << sym)))
        .collect()
}

/// `lattice[m]` 의 기호 번호가 엄격 오름차순(중복 없음)인지 확인한다 (`ksem-front` 격자는 항상 `true`).
#[inline]
pub fn is_canonical_mask_lattice(lattice: &[Vec<usize>]) -> bool {
    lattice
        .iter()
        .all(|cell| cell.windows(2).all(|w| w[0] < w[1]))
}

/// `u64` 품사 마스크로부터 엄격 오름차순 기호 격자를 복원한다.
pub fn pos_masks_to_lattice(masks: &[u64]) -> Vec<Vec<usize>> {
    masks
        .iter()
        .map(|&m| {
            let mut v = Vec::with_capacity(m.count_ones() as usize);
            let mut cur = m;
            while cur != 0 {
                let b = cur.trailing_zeros() as usize;
                v.push(b);
                cur &= cur - 1;
            }
            v
        })
        .collect()
}

struct PackedGrammar {
    words: [u32; GRAM_BUF_WORDS],
    dot_off: Vec<usize>,
    total_dots: usize,
}

fn pack_grammar(g: &Grammar) -> Option<PackedGrammar> {
    if g.num_syms > 64 || g.rules.len() > MAX_GPU_RULES || g.rules.iter().any(|r| r.rhs.len() > 5) {
        return None;
    }
    let mut words = [0u32; GRAM_BUF_WORDS];
    let mut dot_off = Vec::with_capacity(g.rules.len());
    let mut dots = 0usize;
    for (ri, r) in g.rules.iter().enumerate() {
        dot_off.push(dots);
        let rlen = r.rhs.len();
        if dots + rlen + 1 > MAX_GPU_DOTS {
            return None;
        }
        words[ri * 2] = (r.lhs as u32) | ((rlen as u32) << 8) | ((dots as u32) << 16);
        let mut rhs_pack = 0u32;
        for (d, &sym) in r.rhs.iter().enumerate() {
            rhs_pack |= ((sym as u32) & 63) << (d * 6);
        }
        words[ri * 2 + 1] = rhs_pack;
        words[512 + ri * 2] = r.req as u32;
        words[512 + ri * 2 + 1] = (r.req >> 32) as u32;
        dots += rlen + 1;
    }
    let mut cursor = 0usize;
    for sym in 0..g.num_syms {
        let list = &g.by_lhs[sym];
        if cursor + list.len() > MAX_GPU_RULES {
            return None;
        }
        words[1024 + sym] = (cursor as u32) | ((list.len() as u32) << 16);
        for (u, &ri) in list.iter().enumerate() {
            words[1088 + cursor + u] = ri as u32;
        }
        cursor += list.len();
    }
    Some(PackedGrammar {
        words,
        dot_off,
        total_dots: dots,
    })
}

#[inline]
fn tri_cell(k: usize, org: usize) -> usize {
    ((k * (k + 1)) >> 1) + org
}

#[inline]
fn chart_bit(chart_slice: &[u32], k: usize, org: usize, bit: usize) -> bool {
    let base = tri_cell(k, org) * WORDS_PER_CELL;
    ((chart_slice[base + (bit >> 5)] >> (bit & 31)) & 1) != 0
}

#[inline]
fn comp_has(comp_slice: &[u32], k: usize, org: usize, sym: usize) -> bool {
    let base = tri_cell(k, org) * 2;
    if sym < 32 {
        ((comp_slice[base] >> sym) & 1) != 0
    } else {
        ((comp_slice[base + 1] >> (sym - 32)) & 1) != 0
    }
}

/// 모든 도달 가능 비단말 항목의 분할점 `m` 이 유일(무모호)하면 GPU 비트-차트에서 직접 `O(|T|)` 로 `Dag` 를 추출한다.
/// 지역 모호성(분할점 `m` 2개 이상)이 하나라도 감지되면 `None` 을 돌려주어 정규 순서 리플레이로 넘긴다.
fn try_extract_unambiguous_dag_from_bitchart(
    g: &Grammar,
    dot_off: &[usize],
    lattice: &[Vec<usize>],
    start: usize,
    chart_slice: &[u32],
    comp_slice: &[u32],
) -> Option<Dag> {
    let n = lattice.len();
    let mut sym_map: HashMap<(usize, usize, usize), usize> = HashMap::new();
    let mut item_map: HashMap<(usize, usize, usize, usize), usize> = HashMap::new();
    let mut sym_q: Vec<(usize, usize, usize)> = vec![(start, 0, n)];
    sym_map.insert((start, 0, n), 0);
    let mut item_q: Vec<(usize, usize, usize, usize)> = Vec::new();
    let mut dag = Dag::default();
    let (mut si, mut ii) = (0usize, 0usize);

    let get_item_id = |slot: (usize, usize, usize, usize),
                       imap: &mut HashMap<(usize, usize, usize, usize), usize>,
                       iq: &mut Vec<(usize, usize, usize, usize)>|
     -> usize {
        if let Some(&id) = imap.get(&slot) {
            id
        } else {
            iq.push(slot);
            let id = iq.len() - 1;
            imap.insert(slot, id);
            id
        }
    };

    while si < sym_q.len() || ii < item_q.len() {
        while si < sym_q.len() {
            let (sym, i, j) = sym_q[si];
            si += 1;
            let mut rl = Vec::new();
            for &ri in &g.by_lhs[sym] {
                let rlen = g.rules[ri].rhs.len();
                if !chart_bit(chart_slice, j, i, dot_off[ri] + rlen) {
                    continue;
                }
                let iid = if rlen > 0 {
                    Some(get_item_id((j, ri, rlen, i), &mut item_map, &mut item_q))
                } else {
                    None
                };
                rl.push((ri, iid));
            }
            dag.sym_nodes.push(rl);
        }
        while ii < item_q.len() {
            let (k, ri, dot, org) = item_q[ii];
            ii += 1;
            let sym = g.rules[ri].rhs[dot - 1];
            let is_nt = ((g.nonterm >> sym) & 1) == 1;
            let mut bl = Vec::new();
            if !is_nt {
                if k == 0
                    || k - 1 < org
                    || !chart_bit(chart_slice, k - 1, org, dot_off[ri] + dot - 1)
                {
                    return None;
                }
                let m = k - 1;
                for (j, &t) in lattice[m].iter().enumerate() {
                    if t == sym {
                        let prev = if dot >= 2 {
                            Some(get_item_id(
                                (m, ri, dot - 1, org),
                                &mut item_map,
                                &mut item_q,
                            ))
                        } else {
                            None
                        };
                        bl.push((prev, Child::Term { m, stem: j }));
                    }
                }
            } else {
                let mut found_m: Option<usize> = None;
                for m in org..=k {
                    if !chart_bit(chart_slice, m, org, dot_off[ri] + dot - 1) {
                        continue;
                    }
                    let sym_ok = (m == k && ((g.nullable >> sym) & 1) == 1)
                        || comp_has(comp_slice, k, m, sym);
                    if sym_ok {
                        if found_m.is_some() {
                            // 분할점 m 이 2개 이상이면 역포인터 순서가 FIFO 의제 순서에 의존하므로 정규 리플레이로 전환
                            return None;
                        }
                        found_m = Some(m);
                    }
                }
                let m = found_m?;
                let prev = if dot >= 2 {
                    Some(get_item_id(
                        (m, ri, dot - 1, org),
                        &mut item_map,
                        &mut item_q,
                    ))
                } else {
                    None
                };
                let sid = if let Some(&id) = sym_map.get(&(sym, m, k)) {
                    id
                } else {
                    sym_q.push((sym, m, k));
                    let id = sym_q.len() - 1;
                    sym_map.insert((sym, m, k), id);
                    id
                };
                bl.push((prev, Child::Sym(sid)));
            }
            dag.item_nodes.push(bl);
        }
    }
    Some(dag)
}

/// CPU 단일 문장 파싱 (원격 결과 표본 감사용, `remote` 모듈).
pub(crate) fn cpu_parse_one_pub(
    g: &Grammar,
    lattice: &[Vec<usize>],
    start: usize,
    prune: bool,
    backend: EarleyBackend,
) -> Result<EarleyOutcome, Error> {
    cpu_parse_one(g, lattice, start, prune, backend)
}

fn cpu_parse_one(
    g: &Grammar,
    lattice: &[Vec<usize>],
    start: usize,
    prune: bool,
    backend: EarleyBackend,
) -> Result<EarleyOutcome, Error> {
    let chart = recognize_with(g, lattice, start, prune)?;
    if !chart.parsed(start) {
        return Ok(EarleyOutcome {
            parsed: false,
            best_prefix: chart.best_prefix(),
            dag: Dag::default(),
            backend,
        });
    }
    let dag = extract_dag(&chart, start);
    Ok(EarleyOutcome {
        parsed: true,
        best_prefix: chart.best_prefix(),
        dag,
        backend,
    })
}

fn run_earley_wgpu_chunk(
    wctx: &WgpuEngine,
    gram_buffer: &wgpu::Buffer,
    params_bytes: &[u8],
    lens: &[u32],
    pos_words: &[u32],
    count: usize,
    chart_words: usize,
    comp_words: usize,
) -> Result<(Vec<u32>, Vec<u32>, Vec<u32>), String> {
    let param_buf = wctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("earley-params"),
            contents: params_bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
    let lens_buf = wctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("earley-lens"),
            contents: bytemuck::cast_slice(lens),
            usage: wgpu::BufferUsages::STORAGE,
        });
    let pos_buf = wctx
        .device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("earley-pos"),
            contents: bytemuck::cast_slice(pos_words),
            usage: wgpu::BufferUsages::STORAGE,
        });

    let meta_size = (count * 4) as u64;
    let chart_size = (chart_words * 4) as u64;
    let comp_size = (comp_words * 4) as u64;

    let out_meta_buf = wctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("earley-out-meta"),
        size: meta_size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let out_chart_buf = wctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("earley-out-chart"),
        size: chart_size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let out_comp_buf = wctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("earley-out-comp"),
        size: comp_size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });

    let stage_meta = wctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("earley-stage-meta"),
        size: meta_size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let stage_chart = wctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("earley-stage-chart"),
        size: chart_size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let stage_comp = wctx.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("earley-stage-comp"),
        size: comp_size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let bg = wctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("earley-bg"),
        layout: &wctx.earley_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: param_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: gram_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: lens_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: pos_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: out_meta_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: out_chart_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: out_comp_buf.as_entire_binding(),
            },
        ],
    });

    let mut enc = wctx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("earley-enc"),
        });
    {
        let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("earley-cpass"),
            timestamp_writes: None,
        });
        cpass.set_pipeline(&wctx.earley_pipeline);
        cpass.set_bind_group(0, &bg, &[]);
        cpass.dispatch_workgroups(count as u32, 1, 1);
    }
    enc.copy_buffer_to_buffer(&out_meta_buf, 0, &stage_meta, 0, meta_size);
    enc.copy_buffer_to_buffer(&out_chart_buf, 0, &stage_chart, 0, chart_size);
    enc.copy_buffer_to_buffer(&out_comp_buf, 0, &stage_comp, 0, comp_size);
    wctx.queue.submit(Some(enc.finish()));

    let s_meta = stage_meta.slice(..);
    let s_chart = stage_chart.slice(..);
    let s_comp = stage_comp.slice(..);
    s_meta.map_async(wgpu::MapMode::Read, |_| {});
    s_chart.map_async(wgpu::MapMode::Read, |_| {});
    s_comp.map_async(wgpu::MapMode::Read, |_| {});
    // Poll/map failures propagate to the caller, which routes this chunk to
    // the deterministic CPU fallback (same as CUDA/ROCm) instead of panic.
    wctx.device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| format!("wgpu device poll failed: {e}"))?;

    let meta_bytes = s_meta
        .get_mapped_range()
        .map_err(|e| format!("wgpu meta staging buffer map failed: {e}"))?;
    let chart_bytes = s_chart
        .get_mapped_range()
        .map_err(|e| format!("wgpu chart staging buffer map failed: {e}"))?;
    let comp_bytes = s_comp
        .get_mapped_range()
        .map_err(|e| format!("wgpu comp staging buffer map failed: {e}"))?;
    let meta_vec = bytemuck::cast_slice::<u8, u32>(&meta_bytes).to_vec();
    let chart_vec = bytemuck::cast_slice::<u8, u32>(&chart_bytes).to_vec();
    let comp_vec = bytemuck::cast_slice::<u8, u32>(&comp_bytes).to_vec();
    drop(meta_bytes);
    drop(chart_bytes);
    drop(comp_bytes);
    stage_meta.unmap();
    stage_chart.unmap();
    stage_comp.unmap();
    Ok((meta_vec, chart_vec, comp_vec))
}

fn dispatch_gpu_bucket(
    ctx: &GpuContext,
    g: &Grammar,
    packed: &PackedGrammar,
    bucket: BucketLen,
    lattices: &[&[Vec<usize>]],
    start: usize,
    prune: bool,
) -> Result<Vec<EarleyOutcome>, Error> {
    let _ = packed.total_dots;
    let bmax = bucket.max_len();
    let cells_per_sent = bucket.cells_per_sentence();
    let bytes_per_sent_chart = cells_per_sent * WORDS_PER_CELL * 4;
    let max_sub_batch = (ctx.max_dispatch_bytes / bytes_per_sent_chart.max(1)).clamp(1, 32_768);

    let wgpu_gram_buffer = match &ctx.engine {
        GpuEngine::Wgpu(wctx) => Some(wctx.device.create_buffer_init(
            &wgpu::util::BufferInitDescriptor {
                label: Some("earley-gram-buf"),
                contents: bytemuck::cast_slice(&packed.words),
                usage: wgpu::BufferUsages::STORAGE,
            },
        )),
        _ => None,
    };

    let mut all_out = Vec::with_capacity(lattices.len());
    for chunk in lattices.chunks(max_sub_batch) {
        let count = chunk.len();
        let mut lens = vec![0u32; count];
        let mut pos_words = vec![0u32; (count * bmax * 2).max(2)];
        for (si, lat) in chunk.iter().enumerate() {
            if lat.len() > g.limits.max_len {
                return Err(Error::LatticeLen(lat.len()));
            }
            lens[si] = lat.len() as u32;
            for (wi, cell) in lat.iter().enumerate() {
                let mut m = 0u64;
                for &t in cell {
                    if t >= g.num_syms {
                        return Err(Error::TagId(wi));
                    }
                    m |= 1u64 << t;
                }
                let base = (si * bmax + wi) * 2;
                pos_words[base] = m as u32;
                pos_words[base + 1] = (m >> 32) as u32;
            }
        }

        let params = EarleyParamsGpu {
            num_sentences: count as u32,
            bucket_max_len: bmax as u32,
            cells_per_sent: cells_per_sent as u32,
            words_per_cell: WORDS_PER_CELL as u32,
            num_syms: g.num_syms as u32,
            num_rules: g.rules.len() as u32,
            start_sym: start as u32,
            elems_sym: g.elems_sym.map(|x| x as u32).unwrap_or(u32::MAX),
            args_sym: g.args_sym.map(|x| x as u32).unwrap_or(u32::MAX),
            flags: u32::from(prune) | 2u32,
            nonterm_lo: g.nonterm as u32,
            nonterm_hi: (g.nonterm >> 32) as u32,
            nullable_lo: g.nullable as u32,
            nullable_hi: (g.nullable >> 32) as u32,
            _pad0: 0,
            _pad1: 0,
        };
        let params_bytes = bytemuck::bytes_of(&params);
        let chart_words = count * cells_per_sent * WORDS_PER_CELL;
        let comp_words = count * cells_per_sent * 2;

        let kernel_out = match &ctx.engine {
            GpuEngine::Cuda(cuda) => cuda.run_earley(
                params_bytes,
                &packed.words,
                &lens,
                &pos_words,
                count as u32,
                chart_words,
                comp_words,
            ),
            GpuEngine::Rocm(rocm) => rocm.run_earley(
                params_bytes,
                &packed.words,
                &lens,
                &pos_words,
                count as u32,
                chart_words,
                comp_words,
            ),
            GpuEngine::Wgpu(wctx) => run_earley_wgpu_chunk(
                wctx,
                wgpu_gram_buffer.as_ref().unwrap(),
                params_bytes,
                &lens,
                &pos_words,
                count,
                chart_words,
                comp_words,
            ),
        };

        static EARLEY_FALLBACK_WARN: Once = Once::new();
        let (meta_u32, chart_u32, comp_u32) = match kernel_out {
            Ok(triple) => triple,
            Err(err) => {
                warn_gpu_fallback_once(&EARLEY_FALLBACK_WARN, "earley", &err);
                for lat in chunk {
                    all_out.push(cpu_parse_one(
                        g,
                        lat,
                        start,
                        prune,
                        EarleyBackend::CpuFallback,
                    )?);
                }
                continue;
            }
        };

        let chunk_out: Vec<EarleyOutcome> = (0..chunk.len())
            .into_par_iter()
            .map(|si| -> Result<EarleyOutcome, Error> {
                let lat = chunk[si];
                let m = meta_u32[si];
                if m == u32::MAX {
                    return cpu_parse_one(g, lat, start, prune, EarleyBackend::CpuFallback);
                }
                let parsed = (m & 1) != 0;
                let best_prefix = ((m >> 8) & 0xff) as usize;
                if !parsed {
                    return Ok(EarleyOutcome {
                        parsed: false,
                        best_prefix,
                        dag: Dag::default(),
                        backend: EarleyBackend::Gpu,
                    });
                }
                let c_start = si * cells_per_sent * WORDS_PER_CELL;
                let c_end = c_start + cells_per_sent * WORDS_PER_CELL;
                let comp_start = si * cells_per_sent * 2;
                let comp_end = comp_start + cells_per_sent * 2;
                let dag = match try_extract_unambiguous_dag_from_bitchart(
                    g,
                    &packed.dot_off,
                    lat,
                    start,
                    &chart_u32[c_start..c_end],
                    &comp_u32[comp_start..comp_end],
                ) {
                    Some(d) => d,
                    None => {
                        // 다중 분할 모호 포리스트는 정규 FIFO 의제 순서 리플레이로 노드 번호 100% 동치 보장
                        let ch = recognize_with(g, lat, start, prune)?;
                        extract_dag(&ch, start)
                    }
                };
                Ok(EarleyOutcome {
                    parsed: true,
                    best_prefix,
                    dag,
                    backend: EarleyBackend::Gpu,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        all_out.extend(chunk_out);
    }
    Ok(all_out)
}

/// 문장 품사 격자 배치를 길이 버킷(`6..=16`, `17..=32`, `33..=63`)별로 묶어 GPU 에서 실행하고,
/// `n <= 5` 및 `n > 63` 은 CPU 패스트패스로 처리한 뒤 원래 입력 순서대로 반환한다.
/// GPU 미존재 시에는 전량 결정적 CPU 폴백으로 동일한 결과를 돌려준다.
pub fn earley_parse_batch(
    g: &Grammar,
    lattices: &[Vec<Vec<usize>>],
    start: usize,
    prune: bool,
) -> Result<Vec<EarleyOutcome>, Error> {
    if start >= g.num_syms {
        return Err(Error::StartSym);
    }
    for lat in lattices {
        if lat.len() > g.limits.max_len {
            return Err(Error::LatticeLen(lat.len()));
        }
        for (wi, cell) in lat.iter().enumerate() {
            if cell.iter().any(|&t| t >= g.num_syms) {
                return Err(Error::TagId(wi));
            }
        }
    }
    if lattices.is_empty() {
        return Ok(Vec::new());
    }

    let gpu_ready = global_gpu_context().and_then(|ctx| pack_grammar(g).map(|pg| (ctx, pg)));
    let Some((ctx, packed)) = gpu_ready else {
        return lattices
            .par_iter()
            .map(|lat| cpu_parse_one(g, lat, start, prune, EarleyBackend::CpuFallback))
            .collect();
    };

    let mut out: Vec<Option<EarleyOutcome>> = vec![None; lattices.len()];
    let mut b16_idx = Vec::new();
    let mut b32_idx = Vec::new();
    let mut b63_idx = Vec::new();

    for (idx, lat) in lattices.iter().enumerate() {
        match BucketLen::for_len(lat.len()) {
            Some(BucketLen::B16) => b16_idx.push(idx),
            Some(BucketLen::B32) => b32_idx.push(idx),
            Some(BucketLen::B63) => b63_idx.push(idx),
            None => {
                out[idx] = Some(cpu_parse_one(
                    g,
                    lat,
                    start,
                    prune,
                    EarleyBackend::CpuFastPath,
                )?);
            }
        }
    }

    for (bucket, mut indices) in [
        (BucketLen::B16, b16_idx),
        (BucketLen::B32, b32_idx),
        (BucketLen::B63, b63_idx),
    ] {
        if indices.is_empty() {
            continue;
        }
        // 버킷 내 문장 길이 순 정렬로 워프/서브배치 내 분기 및 패딩 편차를 줄인다.
        indices.sort_by_key(|&i| lattices[i].len());
        let refs: Vec<&[Vec<usize>]> = indices.iter().map(|&i| lattices[i].as_slice()).collect();
        let res = dispatch_gpu_bucket(&ctx, g, &packed, bucket, &refs, start, prune)?;
        for (i, item) in indices.into_iter().zip(res) {
            out[i] = Some(item);
        }
    }

    Ok(out
        .into_iter()
        .map(|x| x.expect("모든 문장 결과 채워짐"))
        .collect())
}

/// 원격/로컬 고정 프레임(`KEB1` `BatchEarleyReq`)을 받아 `BatchEarleyResp` 로 실행한다 (`GPU-E`/`GPU-F` 직결).
pub fn earley_parse_wire_req(g: &Grammar, req: &BatchEarleyReq) -> Result<BatchEarleyResp, String> {
    earley_parse_wire_req_with_backends(g, req).map(|(resp, _)| resp)
}

/// `KEB1` 요청을 실행하고 문장별 결과와 실제 실행 백엔드 목록을 함께 돌려준다 (#899).
/// 검증·실행 경로는 `earley_parse_wire_req`와 같으며, 원격 워커가 보고 라벨(`gpu`/`cpu-fallback` 등)을
/// 계산할 수 있도록 문장별 `EarleyBackend`를 노출한다.
pub fn earley_parse_wire_req_with_backends(
    g: &Grammar,
    req: &BatchEarleyReq,
) -> Result<(BatchEarleyResp, Vec<EarleyBackend>), String> {
    if grammar_sha256(g) != req.grammar_sha256 {
        return Err("grammar_sha256 mismatch".into());
    }
    let Some(_bucket) = BucketLen::from_u8(req.bucket_max_len) else {
        return Err(format!("invalid bucket_max_len: {}", req.bucket_max_len));
    };
    let lattices: Vec<Vec<Vec<usize>>> = req
        .sentences
        .iter()
        .map(|masks| pos_masks_to_lattice(masks))
        .collect();
    let outs = earley_parse_batch(g, &lattices, req.start_sym as usize, true)
        .map_err(|e| format!("earley error: {e:?}"))?;
    let backends: Vec<EarleyBackend> = outs.iter().map(|o| o.backend).collect();
    let items = outs
        .into_iter()
        .map(|o| EarleyItemResp {
            parsed: o.parsed,
            best_prefix: o.best_prefix as u8,
            dag: o.dag,
        })
        .collect();
    Ok((BatchEarleyResp { items }, backends))
}
