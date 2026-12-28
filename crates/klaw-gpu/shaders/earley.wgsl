// 결정적 비트-차트 Earley 인식기 커널 (#456 Track GPU-B).
// - 순수 u32 비트마스크 연산만 수행 (부동소수점 0건, 동적 원자적 큐 삽입 0건).
// - 1 워크그룹(64 스레드) = 1 문장, 스레드 tid(0..63)가 원점 org = tid 의 차트 슬라이스(18 x u32 = 576 dots)를 독점 소유.

struct EarleyParams {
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
};

@group(0) @binding(0) var<uniform> params: EarleyParams;
@group(0) @binding(1) var<storage, read> gram_buf: array<u32>;
@group(0) @binding(2) var<storage, read> in_lens: array<u32>;
@group(0) @binding(3) var<storage, read> in_pos: array<u32>;
@group(0) @binding(4) var<storage, read_write> out_meta: array<u32>;
@group(0) @binding(5) var<storage, read_write> out_chart: array<u32>;
@group(0) @binding(6) var<storage, read_write> out_completed: array<u32>;

const WORDS_PER_CELL: u32 = 18u;

var<workgroup> wg_rule_meta0: array<u32, 256>;
var<workgroup> wg_rule_meta1: array<u32, 256>;
var<workgroup> wg_rule_req_lo: array<u32, 256>;
var<workgroup> wg_rule_req_hi: array<u32, 256>;
var<workgroup> wg_lhs_span: array<u32, 64>;
var<workgroup> wg_lhs_rules: array<u32, 256>;

var<workgroup> wg_pos_lo: array<u32, 64>;
var<workgroup> wg_pos_hi: array<u32, 64>;
var<workgroup> wg_suf_lo: array<u32, 65>;
var<workgroup> wg_suf_hi: array<u32, 65>;

var<workgroup> wg_comp_lo: array<u32, 64>;
var<workgroup> wg_comp_hi: array<u32, 64>;
var<workgroup> wg_new_comp_lo: array<u32, 64>;
var<workgroup> wg_new_comp_hi: array<u32, 64>;
var<workgroup> wg_want_lo: array<u32, 64>;
var<workgroup> wg_want_hi: array<u32, 64>;

var<workgroup> wg_chart_k: array<u32, 1152>;

var<workgroup> wg_pred_lo: u32;
var<workgroup> wg_pred_hi: u32;
var<workgroup> wg_best_prefix: u32;
var<workgroup> wg_sent_len: u32;
var<workgroup> wg_any_changed: atomic<u32>;
var<workgroup> wg_continue: u32;

fn mask_has(lo: u32, hi: u32, bit: u32) -> bool {
    if (bit < 32u) {
        return ((lo >> bit) & 1u) != 0u;
    } else {
        return ((hi >> (bit - 32u)) & 1u) != 0u;
    }
}

fn mask_req_ok(req_lo: u32, req_hi: u32, suf_lo: u32, suf_hi: u32) -> bool {
    return ((req_lo & (~suf_lo)) == 0u) && ((req_hi & (~suf_hi)) == 0u);
}

fn tri_cell(k: u32, org: u32) -> u32 {
    return ((k * (k + 1u)) >> 1u) + org;
}

fn chart_has_bit(org: u32, bit: u32) -> bool {
    let w = bit >> 5u;
    let b = bit & 31u;
    return ((wg_chart_k[org * WORDS_PER_CELL + w] >> b) & 1u) != 0u;
}

fn chart_set_bit(org: u32, bit: u32) -> bool {
    let idx = org * WORDS_PER_CELL + (bit >> 5u);
    let m = 1u << (bit & 31u);
    let old = wg_chart_k[idx];
    if ((old & m) == 0u) {
        wg_chart_k[idx] = old | m;
        return true;
    }
    return false;
}

@compute @workgroup_size(64, 1, 1)
fn earley_main(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let tid = lid.x;
    let s_idx = wid.x;
    let active_sent = s_idx < params.num_sentences;

    // 1. 문법 표를 워크그룹 공유 메모리에 협동 적재 (< 4 KB)
    for (var i: u32 = tid; i < 256u; i = i + 64u) {
        wg_rule_meta0[i] = gram_buf[i * 2u];
        wg_rule_meta1[i] = gram_buf[i * 2u + 1u];
        wg_rule_req_lo[i] = gram_buf[512u + i * 2u];
        wg_rule_req_hi[i] = gram_buf[512u + i * 2u + 1u];
        wg_lhs_rules[i] = gram_buf[1088u + i];
    }
    wg_lhs_span[tid] = gram_buf[1024u + tid];

    for (var w: u32 = 0u; w < WORDS_PER_CELL; w = w + 1u) {
        wg_chart_k[tid * WORDS_PER_CELL + w] = 0u;
    }

    if (tid == 0u) {
        if (active_sent) {
            wg_sent_len = in_lens[s_idx];
        } else {
            wg_sent_len = 0u;
        }
        wg_best_prefix = 0u;
    }
    let n = workgroupUniformLoad(&wg_sent_len);
    let max_len = params.bucket_max_len;
    if (active_sent && tid < n) {
        let base = (s_idx * max_len + tid) * 2u;
        wg_pos_lo[tid] = in_pos[base];
        wg_pos_hi[tid] = in_pos[base + 1u];
    } else {
        wg_pos_lo[tid] = 0u;
        wg_pos_hi[tid] = 0u;
    }
    workgroupBarrier();

    // 2. suffix OR 마스크 및 k = 0 시작 기호 초기화
    if (tid == 0u && active_sent) {
        let prune = (params.flags & 1u) != 0u;
        if (prune) {
            wg_suf_lo[n] = 0u;
            wg_suf_hi[n] = 0u;
            var idx = n;
            loop {
                if (idx == 0u) {
                    break;
                }
                idx = idx - 1u;
                wg_suf_lo[idx] = wg_suf_lo[idx + 1u] | wg_pos_lo[idx];
                wg_suf_hi[idx] = wg_suf_hi[idx + 1u] | wg_pos_hi[idx];
            }
        } else {
            for (var i: u32 = 0u; i <= n; i = i + 1u) {
                wg_suf_lo[i] = 0xffffffffu;
                wg_suf_hi[i] = 0xffffffffu;
            }
        }

        let span = wg_lhs_span[params.start_sym];
        let off = span & 0xffffu;
        let cnt = span >> 16u;
        for (var u: u32 = 0u; u < cnt; u = u + 1u) {
            let ri = wg_lhs_rules[off + u];
            if (mask_req_ok(wg_rule_req_lo[ri], wg_rule_req_hi[ri], wg_suf_lo[0u], wg_suf_hi[0u])) {
                let dot_off = wg_rule_meta0[ri] >> 16u;
                let _added = chart_set_bit(0u, dot_off);
            }
        }
    }
    workgroupBarrier();

    let write_chart = (params.flags & 2u) != 0u;
    let sent_cell_base = s_idx * params.cells_per_sent;

    // 3. 위치 k = 0..=n 고정점 비트-차트 전개
    for (var k: u32 = 0u; k <= n; k = k + 1u) {
        wg_comp_lo[tid] = 0u;
        wg_comp_hi[tid] = 0u;
        wg_new_comp_lo[tid] = 0u;
        wg_new_comp_hi[tid] = 0u;
        wg_want_lo[tid] = 0u;
        wg_want_hi[tid] = 0u;
        if (tid == 0u) {
            wg_pred_lo = 0u;
            wg_pred_hi = 0u;
        }
        workgroupBarrier();

        loop {
            if (tid == 0u) {
                atomicStore(&wg_any_changed, 0u);
            }
            workgroupBarrier();

            // Phase A: 현재 wg_chart_k[tid] 에서 비단말 요구 집합과 완성 기호 추출
            var want_lo: u32 = 0u;
            var want_hi: u32 = 0u;
            let old_c_lo = wg_comp_lo[tid];
            let old_c_hi = wg_comp_hi[tid];
            var c_lo = old_c_lo;
            var c_hi = old_c_hi;
            var local_ch = false;

            if (active_sent && tid <= k) {
                for (var ri: u32 = 0u; ri < params.num_rules; ri = ri + 1u) {
                    let m0 = wg_rule_meta0[ri];
                    let lhs = m0 & 0xffu;
                    let rlen = (m0 >> 8u) & 0xffu;
                    let dot_off = m0 >> 16u;
                    let rhs_pack = wg_rule_meta1[ri];

                    for (var dot: u32 = 0u; dot <= rlen; dot = dot + 1u) {
                        if (chart_has_bit(tid, dot_off + dot)) {
                            if (dot < rlen) {
                                let sym = (rhs_pack >> (dot * 6u)) & 63u;
                                if (mask_has(params.nonterm_lo, params.nonterm_hi, sym)) {
                                    if (sym < 32u) {
                                        want_lo = want_lo | (1u << sym);
                                    } else {
                                        want_hi = want_hi | (1u << (sym - 32u));
                                    }
                                }
                            } else {
                                if (lhs < 32u) {
                                    let bit = 1u << lhs;
                                    if ((c_lo & bit) == 0u) {
                                        c_lo = c_lo | bit;
                                        local_ch = true;
                                    }
                                } else {
                                    let bit = 1u << (lhs - 32u);
                                    if ((c_hi & bit) == 0u) {
                                        c_hi = c_hi | bit;
                                        local_ch = true;
                                    }
                                }
                            }
                        }
                    }
                }
                wg_comp_lo[tid] = c_lo;
                wg_comp_hi[tid] = c_hi;
                wg_new_comp_lo[tid] = c_lo & (~old_c_lo);
                wg_new_comp_hi[tid] = c_hi & (~old_c_hi);
            } else {
                wg_new_comp_lo[tid] = 0u;
                wg_new_comp_hi[tid] = 0u;
            }
            wg_want_lo[tid] = want_lo;
            wg_want_hi[tid] = want_hi;
            if (local_ch) {
                atomicStore(&wg_any_changed, 1u);
            }
            workgroupBarrier();

            // Phase B: 예측(tid == k) + 동일 위치 nullable/완성 전진 + 과거 위치(mid < k) 대기 항목 전진
            var local_ch2 = false;
            if (active_sent && tid == k) {
                var all_w_lo: u32 = 0u;
                var all_w_hi: u32 = 0u;
                for (var j: u32 = 0u; j <= k; j = j + 1u) {
                    all_w_lo = all_w_lo | wg_want_lo[j];
                    all_w_hi = all_w_hi | wg_want_hi[j];
                }
                let new_p_lo = all_w_lo & (~wg_pred_lo);
                let new_p_hi = all_w_hi & (~wg_pred_hi);
                if (new_p_lo != 0u || new_p_hi != 0u) {
                    wg_pred_lo = wg_pred_lo | new_p_lo;
                    wg_pred_hi = wg_pred_hi | new_p_hi;
                    let suf_lo = wg_suf_lo[k];
                    let suf_hi = wg_suf_hi[k];
                    for (var sym: u32 = 0u; sym < params.num_syms; sym = sym + 1u) {
                        if (mask_has(new_p_lo, new_p_hi, sym)) {
                            let sp = wg_lhs_span[sym];
                            let off = sp & 0xffffu;
                            let cnt = sp >> 16u;
                            for (var u: u32 = 0u; u < cnt; u = u + 1u) {
                                let rj = wg_lhs_rules[off + u];
                                if (mask_req_ok(wg_rule_req_lo[rj], wg_rule_req_hi[rj], suf_lo, suf_hi)) {
                                    let d0 = wg_rule_meta0[rj] >> 16u;
                                    if (chart_set_bit(k, d0)) {
                                        local_ch2 = true;
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if (active_sent && tid <= k) {
                let avail_k_lo = params.nullable_lo | wg_comp_lo[k];
                let avail_k_hi = params.nullable_hi | wg_comp_hi[k];
                if (avail_k_lo != 0u || avail_k_hi != 0u) {
                    for (var ri: u32 = 0u; ri < params.num_rules; ri = ri + 1u) {
                        let m0 = wg_rule_meta0[ri];
                        let rlen = (m0 >> 8u) & 0xffu;
                        let dot_off = m0 >> 16u;
                        let rhs_pack = wg_rule_meta1[ri];
                        for (var dot: u32 = 0u; dot < rlen; dot = dot + 1u) {
                            if (chart_has_bit(tid, dot_off + dot) && !chart_has_bit(tid, dot_off + dot + 1u)) {
                                let sym = (rhs_pack >> (dot * 6u)) & 63u;
                                if (mask_has(params.nonterm_lo, params.nonterm_hi, sym) && mask_has(avail_k_lo, avail_k_hi, sym)) {
                                    if (chart_set_bit(tid, dot_off + dot + 1u)) {
                                        local_ch2 = true;
                                    }
                                }
                            }
                        }
                    }
                }

                for (var mid: u32 = tid; mid < k; mid = mid + 1u) {
                    let nc_lo = wg_new_comp_lo[mid];
                    let nc_hi = wg_new_comp_hi[mid];
                    if (nc_lo != 0u || nc_hi != 0u) {
                        let hist_base = (sent_cell_base + tri_cell(mid, tid)) * WORDS_PER_CELL;
                        for (var ri: u32 = 0u; ri < params.num_rules; ri = ri + 1u) {
                            let m0 = wg_rule_meta0[ri];
                            let rlen = (m0 >> 8u) & 0xffu;
                            let dot_off = m0 >> 16u;
                            let rhs_pack = wg_rule_meta1[ri];
                            for (var dot: u32 = 0u; dot < rlen; dot = dot + 1u) {
                                let bit = dot_off + dot;
                                let hw = out_chart[hist_base + (bit >> 5u)];
                                if (((hw >> (bit & 31u)) & 1u) != 0u) {
                                    let sym = (rhs_pack >> (dot * 6u)) & 63u;
                                    if (mask_has(nc_lo, nc_hi, sym)) {
                                        if (chart_set_bit(tid, bit + 1u)) {
                                            local_ch2 = true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if (local_ch2) {
                atomicStore(&wg_any_changed, 1u);
            }
            workgroupBarrier();

            if (tid == 0u) {
                wg_continue = atomicLoad(&wg_any_changed);
            }
            if (workgroupUniformLoad(&wg_continue) == 0u) {
                break;
            }
        }

        // 위치 k 차트 슬라이스 확정 기록 및 best_prefix 갱신
        if (active_sent && tid <= k) {
            let cell = sent_cell_base + tri_cell(k, tid);
            let c_base = cell * WORDS_PER_CELL;
            for (var w: u32 = 0u; w < WORDS_PER_CELL; w = w + 1u) {
                out_chart[c_base + w] = wg_chart_k[tid * WORDS_PER_CELL + w];
            }
            if (write_chart) {
                out_completed[cell * 2u] = wg_comp_lo[tid];
                out_completed[cell * 2u + 1u] = wg_comp_hi[tid];
            }
        }
        if (active_sent && tid == 0u) {
            let c0_lo = wg_comp_lo[0u];
            let c0_hi = wg_comp_hi[0u];
            let has_el = (params.elems_sym != 0xffffffffu) && mask_has(c0_lo, c0_hi, params.elems_sym);
            let has_ar = (params.args_sym != 0xffffffffu) && mask_has(c0_lo, c0_hi, params.args_sym);
            if (has_el || has_ar) {
                wg_best_prefix = k;
            }
        }
        workgroupBarrier();

        // 단말 스캔: k -> k + 1
        if (k < n) {
            var next_k: array<u32, 18>;
            for (var w: u32 = 0u; w < WORDS_PER_CELL; w = w + 1u) {
                next_k[w] = 0u;
            }
            if (active_sent && tid <= k) {
                let p_lo = wg_pos_lo[k];
                let p_hi = wg_pos_hi[k];
                for (var ri: u32 = 0u; ri < params.num_rules; ri = ri + 1u) {
                    let m0 = wg_rule_meta0[ri];
                    let rlen = (m0 >> 8u) & 0xffu;
                    let dot_off = m0 >> 16u;
                    let rhs_pack = wg_rule_meta1[ri];
                    for (var dot: u32 = 0u; dot < rlen; dot = dot + 1u) {
                        if (chart_has_bit(tid, dot_off + dot)) {
                            let sym = (rhs_pack >> (dot * 6u)) & 63u;
                            if (!mask_has(params.nonterm_lo, params.nonterm_hi, sym) && mask_has(p_lo, p_hi, sym)) {
                                let nb = dot_off + dot + 1u;
                                next_k[nb >> 5u] = next_k[nb >> 5u] | (1u << (nb & 31u));
                            }
                        }
                    }
                }
            }
            workgroupBarrier();
            for (var w: u32 = 0u; w < WORDS_PER_CELL; w = w + 1u) {
                wg_chart_k[tid * WORDS_PER_CELL + w] = next_k[w];
            }
            workgroupBarrier();
        }
    }

    if (active_sent && tid == 0u) {
        let parsed = select(0u, 1u, mask_has(wg_comp_lo[0u], wg_comp_hi[0u], params.start_sym));
        out_meta[s_idx] = parsed | (wg_best_prefix << 8u);
    }
}
