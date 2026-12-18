// 결정적 64-원자 비트벡터 규범 SAT 커널 (#456 Track GPU-C).
// - 순수 u32 비트마스크 연산만 사용 (부동소수점 0건).
// - 1 워크그룹(64 스레드) = 1 규범 쌍/CNF 문제:
//   1) 공유 메모리 고정점 단위 전파(Unit Propagation)로 강제 원자를 먼저 축약하고,
//   2) 남은 자유 원자들을 1 스레드당 64개 진리값 배정(vec2<u32> 비트 병렬 연산)으로 평가해
//      사전순 최소 만족 증인(SatWitness)을 결정적으로 추출한다.

struct NormSatParams {
    num_problems: u32,
    max_passes: u32,
    _pad0: u32,
    _pad1: u32,
};

@group(0) @binding(0) var<uniform> params: NormSatParams;
@group(0) @binding(1) var<storage, read> prob_meta: array<u32>;
@group(0) @binding(2) var<storage, read> clause_masks: array<u32>;
@group(0) @binding(3) var<storage, read_write> out_result: array<u32>;

const MAX_WG_CLAUSES: u32 = 256u;

var<workgroup> wg_pos_lo: array<u32, 256>;
var<workgroup> wg_pos_hi: array<u32, 256>;
var<workgroup> wg_neg_lo: array<u32, 256>;
var<workgroup> wg_neg_hi: array<u32, 256>;
var<workgroup> wg_rem_idx: array<u32, 256>;
var<workgroup> wg_free_vars: array<u32, 64>;

var<workgroup> wg_rem_cnt: u32;
var<workgroup> wg_n_free: u32;
var<workgroup> wg_early_status: u32;
var<workgroup> wg_base_val_lo: u32;
var<workgroup> wg_base_val_hi: u32;

var<workgroup> wg_best_tid: atomic<u32>;
var<workgroup> wg_lane_choice: array<u32, 64>;
var<workgroup> wg_found_flag: u32;

fn base_pat_lo(s: u32) -> u32 {
    switch (s) {
        case 0u: { return 0xAAAAAAAAu; }
        case 1u: { return 0xCCCCCCCCu; }
        case 2u: { return 0xF0F0F0F0u; }
        case 3u: { return 0xFF00FF00u; }
        case 4u: { return 0xFFFF0000u; }
        default: { return 0x00000000u; }
    }
}

fn base_pat_hi(s: u32) -> u32 {
    switch (s) {
        case 0u: { return 0xAAAAAAAAu; }
        case 1u: { return 0xCCCCCCCCu; }
        case 2u: { return 0xF0F0F0F0u; }
        case 3u: { return 0xFF00FF00u; }
        case 4u: { return 0xFFFF0000u; }
        default: { return 0xFFFFFFFFu; }
    }
}

fn valid_lane_lo(leaf_n: u32) -> u32 {
    switch (leaf_n) {
        case 1u: { return 0x00000003u; }
        case 2u: { return 0x0000000Fu; }
        case 3u: { return 0x000000FFu; }
        case 4u: { return 0x0000FFFFu; }
        default: { return 0xFFFFFFFFu; }
    }
}

fn valid_lane_hi(leaf_n: u32) -> u32 {
    if (leaf_n >= 6u) {
        return 0xFFFFFFFFu;
    }
    return 0u;
}

fn set_bit64_lo(lo: u32, bit: u32) -> u32 {
    if (bit < 32u) {
        return lo | (1u << bit);
    }
    return lo;
}

fn set_bit64_hi(hi: u32, bit: u32) -> u32 {
    if (bit >= 32u) {
        return hi | (1u << (bit - 32u));
    }
    return hi;
}

fn has_bit64(lo: u32, hi: u32, bit: u32) -> bool {
    if (bit < 32u) {
        return ((lo >> bit) & 1u) != 0u;
    }
    return ((hi >> (bit - 32u)) & 1u) != 0u;
}

@compute @workgroup_size(64, 1, 1)
fn norm_sat_main(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let tid = lid.x;
    let p_idx = wid.x;
    if (p_idx >= params.num_problems) {
        return;
    }

    let m_base = p_idx * 4u;
    let clause_off = prob_meta[m_base];
    let clause_cnt = prob_meta[m_base + 1u];
    let has_empty = prob_meta[m_base + 2u];
    let r_base = p_idx * 4u;

    if (has_empty != 0u) {
        if (tid == 0u) {
            out_result[r_base] = 0u;
            out_result[r_base + 1u] = 0u;
            out_result[r_base + 2u] = 0u;
            out_result[r_base + 3u] = 0u;
        }
        return;
    }
    if (clause_cnt == 0u) {
        if (tid == 0u) {
            out_result[r_base] = 1u;
            out_result[r_base + 1u] = 0u;
            out_result[r_base + 2u] = 0u;
            out_result[r_base + 3u] = 0u;
        }
        return;
    }
    if (clause_cnt > MAX_WG_CLAUSES) {
        if (tid == 0u) {
            out_result[r_base] = 2u;
            out_result[r_base + 1u] = 0u;
            out_result[r_base + 2u] = 0u;
            out_result[r_base + 3u] = 64u;
        }
        return;
    }

    // 1. 절 비트마스크 협동 적재
    for (var i: u32 = tid; i < clause_cnt; i = i + 64u) {
        let cb = (clause_off + i) * 4u;
        wg_pos_lo[i] = clause_masks[cb];
        wg_pos_hi[i] = clause_masks[cb + 1u];
        wg_neg_lo[i] = clause_masks[cb + 2u];
        wg_neg_hi[i] = clause_masks[cb + 3u];
    }
    workgroupBarrier();

    // 2. 공유 메모리 위에서 결정적 고정점 단위 전파(Unit Propagation)
    if (tid == 0u) {
        var f_ass_lo: u32 = 0u;
        var f_ass_hi: u32 = 0u;
        var f_val_lo: u32 = 0u;
        var f_val_hi: u32 = 0u;
        var conflict = false;

        loop {
            var changed = false;
            for (var ci: u32 = 0u; ci < clause_cnt; ci = ci + 1u) {
                let pm_lo = wg_pos_lo[ci];
                let pm_hi = wg_pos_hi[ci];
                let nm_lo = wg_neg_lo[ci];
                let nm_hi = wg_neg_hi[ci];

                let sat = ((pm_lo & f_ass_lo & f_val_lo) != 0u)
                    || ((pm_hi & f_ass_hi & f_val_hi) != 0u)
                    || ((nm_lo & f_ass_lo & (~f_val_lo)) != 0u)
                    || ((nm_hi & f_ass_hi & (~f_val_hi)) != 0u);
                if (sat) {
                    continue;
                }

                let rp_lo = pm_lo & (~f_ass_lo);
                let rp_hi = pm_hi & (~f_ass_hi);
                let rn_lo = nm_lo & (~f_ass_lo);
                let rn_hi = nm_hi & (~f_ass_hi);
                let r_lo = rp_lo | rn_lo;
                let r_hi = rp_hi | rn_hi;

                if (r_lo == 0u && r_hi == 0u) {
                    conflict = true;
                    break;
                }
                let pop = countOneBits(r_lo) + countOneBits(r_hi);
                if (pop == 1u) {
                    if (r_lo != 0u) {
                        let bit = firstTrailingBit(r_lo);
                        let bm = 1u << bit;
                        f_ass_lo = f_ass_lo | bm;
                        if ((rp_lo & bm) != 0u) {
                            f_val_lo = f_val_lo | bm;
                        }
                    } else {
                        let bit = firstTrailingBit(r_hi);
                        let bm = 1u << bit;
                        f_ass_hi = f_ass_hi | bm;
                        if ((rp_hi & bm) != 0u) {
                            f_val_hi = f_val_hi | bm;
                        }
                    }
                    changed = true;
                }
            }
            if (conflict || !changed) {
                break;
            }
        }

        if (conflict) {
            wg_early_status = 0u;
            wg_n_free = 0u;
        } else {
            var rem_cnt: u32 = 0u;
            var act_lo: u32 = 0u;
            var act_hi: u32 = 0u;
            for (var ci: u32 = 0u; ci < clause_cnt; ci = ci + 1u) {
                let pm_lo = wg_pos_lo[ci];
                let pm_hi = wg_pos_hi[ci];
                let nm_lo = wg_neg_lo[ci];
                let nm_hi = wg_neg_hi[ci];
                let sat = ((pm_lo & f_ass_lo & f_val_lo) != 0u)
                    || ((pm_hi & f_ass_hi & f_val_hi) != 0u)
                    || ((nm_lo & f_ass_lo & (~f_val_lo)) != 0u)
                    || ((nm_hi & f_ass_hi & (~f_val_hi)) != 0u);
                if (!sat) {
                    let rp_lo = pm_lo & (~f_ass_lo);
                    let rp_hi = pm_hi & (~f_ass_hi);
                    let rn_lo = nm_lo & (~f_ass_lo);
                    let rn_hi = nm_hi & (~f_ass_hi);
                    wg_pos_lo[rem_cnt] = rp_lo;
                    wg_pos_hi[rem_cnt] = rp_hi;
                    wg_neg_lo[rem_cnt] = rn_lo;
                    wg_neg_hi[rem_cnt] = rn_hi;
                    wg_rem_idx[rem_cnt] = ci;
                    rem_cnt = rem_cnt + 1u;
                    act_lo = act_lo | rp_lo | rn_lo;
                    act_hi = act_hi | rp_hi | rn_hi;
                }
            }
            wg_rem_cnt = rem_cnt;
            wg_base_val_lo = f_val_lo;
            wg_base_val_hi = f_val_hi;

            var nf: u32 = 0u;
            for (var b: u32 = 0u; b < 32u; b = b + 1u) {
                if (((act_lo >> b) & 1u) != 0u) {
                    wg_free_vars[nf] = b;
                    nf = nf + 1u;
                }
            }
            for (var b: u32 = 0u; b < 32u; b = b + 1u) {
                if (((act_hi >> b) & 1u) != 0u) {
                    wg_free_vars[nf] = 32u + b;
                    nf = nf + 1u;
                }
            }
            wg_n_free = nf;
            if (nf == 0u) {
                wg_early_status = 1u;
            } else {
                wg_early_status = 3u;
            }
        }
    }

    let early = workgroupUniformLoad(&wg_early_status);
    if (early == 0u || early == 1u) {
        if (tid == 0u) {
            out_result[r_base] = early;
            out_result[r_base + 1u] = select(0u, wg_base_val_lo, early == 1u);
            out_result[r_base + 2u] = select(0u, wg_base_val_hi, early == 1u);
            out_result[r_base + 3u] = 0u;
        }
        return;
    }

    // 3. 스레드당 64개 진리값 배정 비트-병렬 탐색
    let n_free = workgroupUniformLoad(&wg_n_free);
    let rem_cnt = workgroupUniformLoad(&wg_rem_cnt);
    let leaf_n = min(n_free, 6u);
    let upper_n = n_free - leaf_n;
    let active_upper = min(upper_n, 12u);
    let top_zero = upper_n - active_upper;
    let total_cubes = 1u << active_upper;
    let total_passes = min((total_cubes + 63u) >> 6u, params.max_passes);
    let exhaustive = (upper_n <= 12u) && (((total_cubes + 63u) >> 6u) <= params.max_passes);

    let v_lo = valid_lane_lo(leaf_n);
    let v_hi = valid_lane_hi(leaf_n);

    var found_any = false;
    for (var pass_i: u32 = 0u; pass_i < total_passes; pass_i = pass_i + 1u) {
        if (tid == 0u) {
            atomicStore(&wg_best_tid, 0xFFFFFFFFu);
            wg_found_flag = 0u;
        }
        workgroupBarrier();

        let cube_idx = pass_i * 64u + tid;
        var my_lane: u32 = 0xFFFFFFFFu;
        if (cube_idx < total_cubes) {
            var u_val_lo: u32 = 0u;
            var u_val_hi: u32 = 0u;
            for (var u: u32 = 0u; u < active_upper; u = u + 1u) {
                let bit_val = (cube_idx >> (active_upper - 1u - u)) & 1u;
                if (bit_val != 0u) {
                    let var_bit = wg_free_vars[top_zero + u];
                    u_val_lo = set_bit64_lo(u_val_lo, var_bit);
                    u_val_hi = set_bit64_hi(u_val_hi, var_bit);
                }
            }
            var u_ass_lo: u32 = 0u;
            var u_ass_hi: u32 = 0u;
            for (var z: u32 = 0u; z < upper_n; z = z + 1u) {
                let var_bit = wg_free_vars[z];
                u_ass_lo = set_bit64_lo(u_ass_lo, var_bit);
                u_ass_hi = set_bit64_hi(u_ass_hi, var_bit);
            }

            var sat_lo: u32 = v_lo;
            var sat_hi: u32 = v_hi;
            for (var ci: u32 = 0u; ci < rem_cnt; ci = ci + 1u) {
                let pm_lo = wg_pos_lo[ci];
                let pm_hi = wg_pos_hi[ci];
                let nm_lo = wg_neg_lo[ci];
                let nm_hi = wg_neg_hi[ci];

                let upper_sat = ((pm_lo & u_ass_lo & u_val_lo) != 0u)
                    || ((pm_hi & u_ass_hi & u_val_hi) != 0u)
                    || ((nm_lo & u_ass_lo & (~u_val_lo)) != 0u)
                    || ((nm_hi & u_ass_hi & (~u_val_hi)) != 0u);
                if (upper_sat) {
                    continue;
                }

                var cm_lo: u32 = 0u;
                var cm_hi: u32 = 0u;
                for (var j: u32 = 0u; j < leaf_n; j = j + 1u) {
                    let var_bit = wg_free_vars[upper_n + j];
                    let s = leaf_n - 1u - j;
                    let plo = base_pat_lo(s);
                    let phi = base_pat_hi(s);
                    if (has_bit64(pm_lo, pm_hi, var_bit)) {
                        cm_lo = cm_lo | plo;
                        cm_hi = cm_hi | phi;
                    } else if (has_bit64(nm_lo, nm_hi, var_bit)) {
                        cm_lo = cm_lo | (~plo);
                        cm_hi = cm_hi | (~phi);
                    }
                }
                sat_lo = sat_lo & cm_lo;
                sat_hi = sat_hi & cm_hi;
                if (sat_lo == 0u && sat_hi == 0u) {
                    break;
                }
            }

            if (sat_lo != 0u) {
                my_lane = firstTrailingBit(sat_lo);
            } else if (sat_hi != 0u) {
                my_lane = 32u + firstTrailingBit(sat_hi);
            }
        }

        wg_lane_choice[tid] = my_lane;
        if (my_lane != 0xFFFFFFFFu) {
            atomicMin(&wg_best_tid, tid);
        }
        workgroupBarrier();

        if (tid == 0u) {
            let win_tid = atomicLoad(&wg_best_tid);
            if (win_tid != 0xFFFFFFFFu) {
                let win_cube = pass_i * 64u + win_tid;
                let win_lane = wg_lane_choice[win_tid];
                var w_lo = wg_base_val_lo;
                var w_hi = wg_base_val_hi;
                for (var u: u32 = 0u; u < active_upper; u = u + 1u) {
                    if (((win_cube >> (active_upper - 1u - u)) & 1u) != 0u) {
                        let vb = wg_free_vars[top_zero + u];
                        w_lo = set_bit64_lo(w_lo, vb);
                        w_hi = set_bit64_hi(w_hi, vb);
                    }
                }
                for (var j: u32 = 0u; j < leaf_n; j = j + 1u) {
                    if (((win_lane >> (leaf_n - 1u - j)) & 1u) != 0u) {
                        let vb = wg_free_vars[upper_n + j];
                        w_lo = set_bit64_lo(w_lo, vb);
                        w_hi = set_bit64_hi(w_hi, vb);
                    }
                }
                out_result[r_base] = 1u;
                out_result[r_base + 1u] = w_lo;
                out_result[r_base + 2u] = w_hi;
                out_result[r_base + 3u] = n_free;
                wg_found_flag = 1u;
            }
        }
        if (workgroupUniformLoad(&wg_found_flag) != 0u) {
            found_any = true;
            break;
        }
    }

    if (!found_any && tid == 0u) {
        out_result[r_base] = select(2u, 0u, exhaustive);
        out_result[r_base + 1u] = 0u;
        out_result[r_base + 2u] = 0u;
        out_result[r_base + 3u] = n_free;
    }
}
