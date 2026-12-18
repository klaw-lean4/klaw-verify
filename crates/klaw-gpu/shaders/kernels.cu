// 결정적 비트-차트 Earley · 명사구 CYK · 64-원자 규범 SAT 통합 CUDA/ROCm(HIP) 커널 (#456).
// - 외부 헤더 의존 0건: NVRTC 및 HIPRTC 런타임 JIT 컴파일러에서 단독 컴파일 가능.
// - 부동소수점 연산 0건, 비결정적 동적 큐 삽입 0건 (순수 32-bit 부호 없는 정수 비트마스크 연산만 사용).
// - WGSL 커널(earley.wgsl, cyk.wgsl, norm_sat.wgsl) 및 PTX 커널(kernels.ptx)과 비트 단위로 100% 동치.

typedef unsigned int u32;
static_assert(sizeof(u32) == 4, "u32 must be 32-bit");

#define EARLEY_WORDS_PER_CELL 18u
#define NORM_SAT_MAX_WG_CLAUSES 256u

__device__ __forceinline__ u32 klaw_popc32(u32 x) {
    return (u32)__popc(x);
}

__device__ __forceinline__ u32 klaw_ctz32_nonzero(u32 x) {
    return (u32)(__ffs((int)x) - 1);
}

__device__ __forceinline__ bool mask_has64(u32 lo, u32 hi, u32 bit) {
    if (bit < 32u) {
        return ((lo >> bit) & 1u) != 0u;
    } else {
        return ((hi >> ((bit - 32u) & 31u)) & 1u) != 0u;
    }
}

__device__ __forceinline__ bool mask_req_ok(u32 req_lo, u32 req_hi, u32 suf_lo, u32 suf_hi) {
    return ((req_lo & (~suf_lo)) == 0u) && ((req_hi & (~suf_hi)) == 0u);
}

__device__ __forceinline__ u32 tri_cell(u32 k, u32 org) {
    return ((k * (k + 1u)) >> 1u) + org;
}

__device__ __forceinline__ bool chart_has_bit(const u32* wg_chart_k, u32 org, u32 bit) {
    u32 w = bit >> 5u;
    u32 b = bit & 31u;
    return ((wg_chart_k[org * EARLEY_WORDS_PER_CELL + w] >> b) & 1u) != 0u;
}

__device__ __forceinline__ bool chart_set_bit(u32* wg_chart_k, u32 org, u32 bit) {
    u32 idx = org * EARLEY_WORDS_PER_CELL + (bit >> 5u);
    u32 m = 1u << (bit & 31u);
    u32 old = wg_chart_k[idx];
    if ((old & m) == 0u) {
        wg_chart_k[idx] = old | m;
        return true;
    }
    return false;
}

// ============================================================================
// 1. 배치 비트-차트 Earley 커널 (1 블록 = 64 스레드 = 1 문장, 18 x u32 = 576 dots/cell)
// ============================================================================
extern "C" __global__ void earley_main(
    const u32* __restrict__ params,
    const u32* __restrict__ gram_buf,
    const u32* __restrict__ in_lens,
    const u32* __restrict__ in_pos,
    u32* __restrict__ out_meta,
    u32* __restrict__ out_chart,
    u32* __restrict__ out_completed
) {
    __shared__ u32 wg_rule_meta0[256];
    __shared__ u32 wg_rule_meta1[256];
    __shared__ u32 wg_rule_req_lo[256];
    __shared__ u32 wg_rule_req_hi[256];
    __shared__ u32 wg_lhs_span[64];
    __shared__ u32 wg_lhs_rules[256];

    __shared__ u32 wg_pos_lo[64];
    __shared__ u32 wg_pos_hi[64];
    __shared__ u32 wg_suf_lo[65];
    __shared__ u32 wg_suf_hi[65];

    __shared__ u32 wg_comp_lo[64];
    __shared__ u32 wg_comp_hi[64];
    __shared__ u32 wg_new_comp_lo[64];
    __shared__ u32 wg_new_comp_hi[64];
    __shared__ u32 wg_want_lo[64];
    __shared__ u32 wg_want_hi[64];

    __shared__ u32 wg_chart_k[1152];

    __shared__ u32 wg_pred_lo;
    __shared__ u32 wg_pred_hi;
    __shared__ u32 wg_best_prefix;
    __shared__ u32 wg_sent_len;
    __shared__ u32 wg_any_changed;
    __shared__ u32 wg_continue;

    const u32 tid = (u32)threadIdx.x;
    const u32 s_idx = (u32)blockIdx.x;

    const u32 p_num_sentences = params[0];
    const u32 p_bucket_max_len = params[1];
    const u32 p_cells_per_sent = params[2];
    const u32 p_num_syms = params[4];
    const u32 p_num_rules = params[5];
    const u32 p_start_sym = params[6];
    const u32 p_elems_sym = params[7];
    const u32 p_args_sym = params[8];
    const u32 p_flags = params[9];
    const u32 p_nonterm_lo = params[10];
    const u32 p_nonterm_hi = params[11];
    const u32 p_nullable_lo = params[12];
    const u32 p_nullable_hi = params[13];

    const bool active_sent = s_idx < p_num_sentences;

    if (p_num_syms > 64u || p_num_rules > 256u || p_bucket_max_len > 63u) {
        if (active_sent && tid == 0u) {
            out_meta[s_idx] = 0xFFFFFFFFu;
        }
        return;
    }

    for (u32 i = tid; i < 256u; i += 64u) {
        wg_rule_meta0[i] = gram_buf[i * 2u];
        wg_rule_meta1[i] = gram_buf[i * 2u + 1u];
        wg_rule_req_lo[i] = gram_buf[512u + i * 2u];
        wg_rule_req_hi[i] = gram_buf[512u + i * 2u + 1u];
        wg_lhs_rules[i] = gram_buf[1088u + i];
    }
    wg_lhs_span[tid] = gram_buf[1024u + tid];

    for (u32 w = 0u; w < EARLEY_WORDS_PER_CELL; ++w) {
        wg_chart_k[tid * EARLEY_WORDS_PER_CELL + w] = 0u;
    }

    if (tid == 0u) {
        wg_sent_len = active_sent ? in_lens[s_idx] : 0u;
        wg_best_prefix = 0u;
    }
    __syncthreads();

    const u32 n = wg_sent_len;
    if (active_sent && tid < n) {
        u32 base = (s_idx * p_bucket_max_len + tid) * 2u;
        wg_pos_lo[tid] = in_pos[base];
        wg_pos_hi[tid] = in_pos[base + 1u];
    } else {
        wg_pos_lo[tid] = 0u;
        wg_pos_hi[tid] = 0u;
    }
    __syncthreads();

    if (tid == 0u && active_sent) {
        const bool prune = (p_flags & 1u) != 0u;
        if (prune) {
            wg_suf_lo[n] = 0u;
            wg_suf_hi[n] = 0u;
            u32 idx = n;
            while (idx > 0u) {
                --idx;
                wg_suf_lo[idx] = wg_suf_lo[idx + 1u] | wg_pos_lo[idx];
                wg_suf_hi[idx] = wg_suf_hi[idx + 1u] | wg_pos_hi[idx];
            }
        } else {
            for (u32 i = 0u; i <= n; ++i) {
                wg_suf_lo[i] = 0xFFFFFFFFu;
                wg_suf_hi[i] = 0xFFFFFFFFu;
            }
        }

        u32 span = wg_lhs_span[p_start_sym];
        u32 off = span & 0xFFFFu;
        u32 cnt = span >> 16u;
        for (u32 u = 0u; u < cnt; ++u) {
            u32 ri = wg_lhs_rules[off + u];
            if (mask_req_ok(wg_rule_req_lo[ri], wg_rule_req_hi[ri], wg_suf_lo[0u], wg_suf_hi[0u])) {
                u32 dot_off = wg_rule_meta0[ri] >> 16u;
                (void)chart_set_bit(wg_chart_k, 0u, dot_off);
            }
        }
    }
    __syncthreads();

    const bool write_chart = (p_flags & 2u) != 0u;
    const u32 sent_cell_base = s_idx * p_cells_per_sent;

    for (u32 k = 0u; k <= n; ++k) {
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
        __syncthreads();

        for (;;) {
            if (tid == 0u) {
                wg_any_changed = 0u;
            }
            __syncthreads();

            u32 want_lo = 0u;
            u32 want_hi = 0u;
            u32 old_c_lo = wg_comp_lo[tid];
            u32 old_c_hi = wg_comp_hi[tid];
            u32 c_lo = old_c_lo;
            u32 c_hi = old_c_hi;
            bool local_ch = false;

            if (active_sent && tid <= k) {
                for (u32 ri = 0u; ri < p_num_rules; ++ri) {
                    u32 m0 = wg_rule_meta0[ri];
                    u32 lhs = m0 & 0xFFu;
                    u32 rlen = (m0 >> 8u) & 0xFFu;
                    u32 dot_off = m0 >> 16u;
                    u32 rhs_pack = wg_rule_meta1[ri];

                    for (u32 dot = 0u; dot <= rlen; ++dot) {
                        if (chart_has_bit(wg_chart_k, tid, dot_off + dot)) {
                            if (dot < rlen) {
                                u32 sym = (rhs_pack >> (dot * 6u)) & 63u;
                                if (mask_has64(p_nonterm_lo, p_nonterm_hi, sym)) {
                                    if (sym < 32u) {
                                        want_lo |= (1u << sym);
                                    } else {
                                        want_hi |= (1u << ((sym - 32u) & 31u));
                                    }
                                }
                            } else {
                                if (lhs < 32u) {
                                    u32 bit = 1u << lhs;
                                    if ((c_lo & bit) == 0u) {
                                        c_lo |= bit;
                                        local_ch = true;
                                    }
                                } else {
                                    u32 bit = 1u << ((lhs - 32u) & 31u);
                                    if ((c_hi & bit) == 0u) {
                                        c_hi |= bit;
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
                atomicExch(&wg_any_changed, 1u);
            }
            __syncthreads();

            bool local_ch2 = false;
            if (active_sent && tid == k) {
                u32 all_w_lo = 0u;
                u32 all_w_hi = 0u;
                for (u32 j = 0u; j <= k; ++j) {
                    all_w_lo |= wg_want_lo[j];
                    all_w_hi |= wg_want_hi[j];
                }
                u32 new_p_lo = all_w_lo & (~wg_pred_lo);
                u32 new_p_hi = all_w_hi & (~wg_pred_hi);
                if (new_p_lo != 0u || new_p_hi != 0u) {
                    wg_pred_lo |= new_p_lo;
                    wg_pred_hi |= new_p_hi;
                    u32 suf_lo = wg_suf_lo[k];
                    u32 suf_hi = wg_suf_hi[k];
                    for (u32 sym = 0u; sym < p_num_syms; ++sym) {
                        if (mask_has64(new_p_lo, new_p_hi, sym)) {
                            u32 sp = wg_lhs_span[sym];
                            u32 off = sp & 0xFFFFu;
                            u32 cnt = sp >> 16u;
                            for (u32 u = 0u; u < cnt; ++u) {
                                u32 rj = wg_lhs_rules[off + u];
                                if (mask_req_ok(wg_rule_req_lo[rj], wg_rule_req_hi[rj], suf_lo, suf_hi)) {
                                    u32 d0 = wg_rule_meta0[rj] >> 16u;
                                    if (chart_set_bit(wg_chart_k, k, d0)) {
                                        local_ch2 = true;
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if (active_sent && tid <= k) {
                u32 avail_k_lo = p_nullable_lo | wg_comp_lo[k];
                u32 avail_k_hi = p_nullable_hi | wg_comp_hi[k];
                if (avail_k_lo != 0u || avail_k_hi != 0u) {
                    for (u32 ri = 0u; ri < p_num_rules; ++ri) {
                        u32 m0 = wg_rule_meta0[ri];
                        u32 rlen = (m0 >> 8u) & 0xFFu;
                        u32 dot_off = m0 >> 16u;
                        u32 rhs_pack = wg_rule_meta1[ri];
                        for (u32 dot = 0u; dot < rlen; ++dot) {
                            if (chart_has_bit(wg_chart_k, tid, dot_off + dot) && !chart_has_bit(wg_chart_k, tid, dot_off + dot + 1u)) {
                                u32 sym = (rhs_pack >> (dot * 6u)) & 63u;
                                if (mask_has64(p_nonterm_lo, p_nonterm_hi, sym) && mask_has64(avail_k_lo, avail_k_hi, sym)) {
                                    if (chart_set_bit(wg_chart_k, tid, dot_off + dot + 1u)) {
                                        local_ch2 = true;
                                    }
                                }
                            }
                        }
                    }
                }

                for (u32 mid = tid; mid < k; ++mid) {
                    u32 nc_lo = wg_new_comp_lo[mid];
                    u32 nc_hi = wg_new_comp_hi[mid];
                    if (nc_lo != 0u || nc_hi != 0u) {
                        u32 hist_base = (sent_cell_base + tri_cell(mid, tid)) * EARLEY_WORDS_PER_CELL;
                        for (u32 ri = 0u; ri < p_num_rules; ++ri) {
                            u32 m0 = wg_rule_meta0[ri];
                            u32 rlen = (m0 >> 8u) & 0xFFu;
                            u32 dot_off = m0 >> 16u;
                            u32 rhs_pack = wg_rule_meta1[ri];
                            for (u32 dot = 0u; dot < rlen; ++dot) {
                                u32 bit = dot_off + dot;
                                u32 hw = out_chart[hist_base + (bit >> 5u)];
                                if (((hw >> (bit & 31u)) & 1u) != 0u) {
                                    u32 sym = (rhs_pack >> (dot * 6u)) & 63u;
                                    if (mask_has64(nc_lo, nc_hi, sym)) {
                                        if (chart_set_bit(wg_chart_k, tid, bit + 1u)) {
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
                atomicExch(&wg_any_changed, 1u);
            }
            __syncthreads();

            if (tid == 0u) {
                wg_continue = wg_any_changed;
            }
            __syncthreads();
            u32 cont = wg_continue;
            __syncthreads();
            if (cont == 0u) {
                break;
            }
        }

        if (active_sent && tid <= k) {
            u32 cell = sent_cell_base + tri_cell(k, tid);
            u32 c_base = cell * EARLEY_WORDS_PER_CELL;
            for (u32 w = 0u; w < EARLEY_WORDS_PER_CELL; ++w) {
                out_chart[c_base + w] = wg_chart_k[tid * EARLEY_WORDS_PER_CELL + w];
            }
            if (write_chart) {
                out_completed[cell * 2u] = wg_comp_lo[tid];
                out_completed[cell * 2u + 1u] = wg_comp_hi[tid];
            }
        }
        if (active_sent && tid == 0u) {
            u32 c0_lo = wg_comp_lo[0u];
            u32 c0_hi = wg_comp_hi[0u];
            bool has_el = (p_elems_sym != 0xFFFFFFFFu) && mask_has64(c0_lo, c0_hi, p_elems_sym);
            bool has_ar = (p_args_sym != 0xFFFFFFFFu) && mask_has64(c0_lo, c0_hi, p_args_sym);
            if (has_el || has_ar) {
                wg_best_prefix = k;
            }
        }
        __syncthreads();

        if (k < n) {
            u32 next_k[EARLEY_WORDS_PER_CELL];
            for (u32 w = 0u; w < EARLEY_WORDS_PER_CELL; ++w) {
                next_k[w] = 0u;
            }
            if (active_sent && tid <= k) {
                u32 p_lo = wg_pos_lo[k];
                u32 p_hi = wg_pos_hi[k];
                for (u32 ri = 0u; ri < p_num_rules; ++ri) {
                    u32 m0 = wg_rule_meta0[ri];
                    u32 rlen = (m0 >> 8u) & 0xFFu;
                    u32 dot_off = m0 >> 16u;
                    u32 rhs_pack = wg_rule_meta1[ri];
                    for (u32 dot = 0u; dot < rlen; ++dot) {
                        if (chart_has_bit(wg_chart_k, tid, dot_off + dot)) {
                            u32 sym = (rhs_pack >> (dot * 6u)) & 63u;
                            if (!mask_has64(p_nonterm_lo, p_nonterm_hi, sym) && mask_has64(p_lo, p_hi, sym)) {
                                u32 nb = dot_off + dot + 1u;
                                next_k[nb >> 5u] |= (1u << (nb & 31u));
                            }
                        }
                    }
                }
            }
            __syncthreads();
            for (u32 w = 0u; w < EARLEY_WORDS_PER_CELL; ++w) {
                wg_chart_k[tid * EARLEY_WORDS_PER_CELL + w] = next_k[w];
            }
            __syncthreads();
        }
    }

    if (active_sent && tid == 0u) {
        u32 parsed = mask_has64(wg_comp_lo[0u], wg_comp_hi[0u], p_start_sym) ? 1u : 0u;
        out_meta[s_idx] = parsed | (wg_best_prefix << 8u);
    }
}

// ============================================================================
// 2. 명사구(klaw-knp) 15-기호 비트-차트 CYK 커널 (1 블록 = 64 스레드 = 1 명사구)
// ============================================================================
__device__ __forceinline__ u32 cyk_close(u32 m0) {
    u32 m = m0;
    if ((m & (1u << 0u)) != 0u) { m |= (1u << 9u); }
    if ((m & (1u << 4u)) != 0u) { m |= (1u << 10u); }
    if ((m & (1u << 7u)) != 0u) { m |= (1u << 14u); }
    if ((m & (1u << 14u)) != 0u) { m |= (1u << 13u); }
    return m;
}

__device__ __forceinline__ u32 cyk_combine(u32 l, u32 r) {
    u32 m = 0u;
    if ((r & (1u << 9u)) != 0u) {
        if ((l & ((1u << 8u) | (1u << 10u) | (1u << 11u) | (1u << 12u))) != 0u) {
            m |= (1u << 9u);
        }
    }
    if ((l & (1u << 9u)) != 0u) {
        if ((r & (1u << 1u)) != 0u) { m |= (1u << 11u); }
        if ((r & (1u << 2u)) != 0u) { m |= (1u << 12u); }
        if ((r & (1u << 6u)) != 0u) { m |= (1u << 14u); }
    }
    if ((l & (1u << 13u)) != 0u) {
        if ((r & (1u << 4u)) != 0u) { m |= (1u << 10u); }
        if ((r & (1u << 14u)) != 0u) { m |= (1u << 13u); }
        if ((r & (1u << 5u)) != 0u) { m |= (1u << 14u); }
    }
    return m;
}

extern "C" __global__ void cyk_main(
    const u32* __restrict__ params,
    const u32* __restrict__ in_lens,
    const u32* __restrict__ in_units,
    u32* __restrict__ out_ok,
    u32* __restrict__ out_chart
) {
    __shared__ u32 wg_cyk[2080];
    __shared__ u32 wg_len;

    const u32 tid = (u32)threadIdx.x;
    const u32 item_idx = (u32)blockIdx.x;

    const u32 p_num_items = params[0];
    const u32 p_bucket_max_len = params[1];
    const u32 p_cells_per_item = params[2];
    const u32 p_flags = params[3];

    const bool active_item = item_idx < p_num_items;

    if (p_bucket_max_len > 64u || p_cells_per_item > 2080u) {
        if (active_item && tid == 0u) {
            out_ok[item_idx] = 0xFFFFFFFFu;
        }
        return;
    }

    if (tid == 0u) {
        wg_len = active_item ? in_lens[item_idx] : 0u;
    }
    __syncthreads();

    const u32 n = wg_len;
    for (u32 c = tid; c < p_cells_per_item; c += 64u) {
        wg_cyk[c] = 0u;
    }
    __syncthreads();

    if (active_item && tid < n) {
        u32 u = in_units[item_idx * p_bucket_max_len + tid] & 31u;
        wg_cyk[tri_cell(tid, tid)] = cyk_close(1u << u);
    }
    __syncthreads();

    for (u32 span = 2u; span <= n; ++span) {
        if (active_item && tid <= n - span) {
            u32 i = tid;
            u32 j = i + span;
            u32 acc = 0u;
            for (u32 m = i + 1u; m < j; ++m) {
                u32 l = wg_cyk[tri_cell(m - 1u, i)];
                u32 r = wg_cyk[tri_cell(j - 1u, m)];
                acc |= cyk_combine(l, r);
            }
            wg_cyk[tri_cell(j - 1u, i)] = cyk_close(acc);
        }
        __syncthreads();
    }

    if (active_item && (p_flags & 1u) != 0u) {
        u32 base = item_idx * p_cells_per_item;
        for (u32 c = tid; c < p_cells_per_item; c += 64u) {
            out_chart[base + c] = wg_cyk[c];
        }
    }

    if (active_item && tid == 0u) {
        if (n == 0u) {
            out_ok[item_idx] = 0u;
        } else {
            u32 root = wg_cyk[tri_cell(n - 1u, 0u)];
            out_ok[item_idx] = ((root & (1u << 9u)) != 0u) ? 1u : 0u;
        }
    }
}

// ============================================================================
// 3. 64-원자 비트벡터 규범 SAT 커널 (1 블록 = 64 스레드 = 1 규범 쌍 CNF 문제)
// ============================================================================
__device__ __forceinline__ u32 base_pat_lo(u32 s) {
    switch (s) {
        case 0u: return 0xAAAAAAAAu;
        case 1u: return 0xCCCCCCCCu;
        case 2u: return 0xF0F0F0F0u;
        case 3u: return 0xFF00FF00u;
        case 4u: return 0xFFFF0000u;
        default: return 0x00000000u;
    }
}

__device__ __forceinline__ u32 base_pat_hi(u32 s) {
    switch (s) {
        case 0u: return 0xAAAAAAAAu;
        case 1u: return 0xCCCCCCCCu;
        case 2u: return 0xF0F0F0F0u;
        case 3u: return 0xFF00FF00u;
        case 4u: return 0xFFFF0000u;
        default: return 0xFFFFFFFFu;
    }
}

__device__ __forceinline__ u32 valid_lane_lo(u32 leaf_n) {
    switch (leaf_n) {
        case 1u: return 0x00000003u;
        case 2u: return 0x0000000Fu;
        case 3u: return 0x000000FFu;
        case 4u: return 0x0000FFFFu;
        default: return 0xFFFFFFFFu;
    }
}

__device__ __forceinline__ u32 valid_lane_hi(u32 leaf_n) {
    return (leaf_n >= 6u) ? 0xFFFFFFFFu : 0u;
}

__device__ __forceinline__ u32 set_bit64_lo(u32 lo, u32 bit) {
    return (bit < 32u) ? (lo | (1u << bit)) : lo;
}

__device__ __forceinline__ u32 set_bit64_hi(u32 hi, u32 bit) {
    return (bit >= 32u) ? (hi | (1u << ((bit - 32u) & 31u))) : hi;
}

extern "C" __global__ void norm_sat_main(
    const u32* __restrict__ params,
    const u32* __restrict__ prob_meta,
    const u32* __restrict__ clause_masks,
    u32* __restrict__ out_result
) {
    __shared__ u32 wg_pos_lo[256];
    __shared__ u32 wg_pos_hi[256];
    __shared__ u32 wg_neg_lo[256];
    __shared__ u32 wg_neg_hi[256];
    __shared__ u32 wg_free_vars[64];

    __shared__ u32 wg_rem_cnt;
    __shared__ u32 wg_n_free;
    __shared__ u32 wg_early_status;
    __shared__ u32 wg_base_val_lo;
    __shared__ u32 wg_base_val_hi;

    __shared__ u32 wg_best_tid;
    __shared__ u32 wg_lane_choice[64];
    __shared__ u32 wg_found_flag;

    const u32 tid = (u32)threadIdx.x;
    const u32 p_idx = (u32)blockIdx.x;

    const u32 p_num_problems = params[0];
    const u32 p_max_passes = params[1];

    if (p_idx >= p_num_problems) {
        return;
    }

    const u32 m_base = p_idx * 4u;
    const u32 clause_off = prob_meta[m_base];
    const u32 clause_cnt = prob_meta[m_base + 1u];
    const u32 has_empty = prob_meta[m_base + 2u];
    const u32 r_base = p_idx * 4u;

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
    if (clause_cnt > NORM_SAT_MAX_WG_CLAUSES) {
        if (tid == 0u) {
            out_result[r_base] = 2u;
            out_result[r_base + 1u] = 0u;
            out_result[r_base + 2u] = 0u;
            out_result[r_base + 3u] = 64u;
        }
        return;
    }

    for (u32 i = tid; i < clause_cnt; i += 64u) {
        u32 cb = (clause_off + i) * 4u;
        wg_pos_lo[i] = clause_masks[cb];
        wg_pos_hi[i] = clause_masks[cb + 1u];
        wg_neg_lo[i] = clause_masks[cb + 2u];
        wg_neg_hi[i] = clause_masks[cb + 3u];
    }
    __syncthreads();

    if (tid == 0u) {
        u32 f_ass_lo = 0u;
        u32 f_ass_hi = 0u;
        u32 f_val_lo = 0u;
        u32 f_val_hi = 0u;
        bool conflict = false;

        for (;;) {
            bool changed = false;
            for (u32 ci = 0u; ci < clause_cnt; ++ci) {
                u32 pm_lo = wg_pos_lo[ci];
                u32 pm_hi = wg_pos_hi[ci];
                u32 nm_lo = wg_neg_lo[ci];
                u32 nm_hi = wg_neg_hi[ci];

                bool sat = ((pm_lo & f_ass_lo & f_val_lo) != 0u)
                    || ((pm_hi & f_ass_hi & f_val_hi) != 0u)
                    || ((nm_lo & f_ass_lo & (~f_val_lo)) != 0u)
                    || ((nm_hi & f_ass_hi & (~f_val_hi)) != 0u);
                if (sat) {
                    continue;
                }

                u32 rp_lo = pm_lo & (~f_ass_lo);
                u32 rp_hi = pm_hi & (~f_ass_hi);
                u32 rn_lo = nm_lo & (~f_ass_lo);
                u32 rn_hi = nm_hi & (~f_ass_hi);
                u32 r_lo = rp_lo | rn_lo;
                u32 r_hi = rp_hi | rn_hi;

                if (r_lo == 0u && r_hi == 0u) {
                    conflict = true;
                    break;
                }
                u32 pop = klaw_popc32(r_lo) + klaw_popc32(r_hi);
                if (pop == 1u) {
                    if (r_lo != 0u) {
                        u32 bit = klaw_ctz32_nonzero(r_lo);
                        u32 bm = 1u << bit;
                        f_ass_lo |= bm;
                        if ((rp_lo & bm) != 0u) {
                            f_val_lo |= bm;
                        }
                    } else {
                        u32 bit = klaw_ctz32_nonzero(r_hi);
                        u32 bm = 1u << bit;
                        f_ass_hi |= bm;
                        if ((rp_hi & bm) != 0u) {
                            f_val_hi |= bm;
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
            u32 rem_cnt = 0u;
            u32 act_lo = 0u;
            u32 act_hi = 0u;
            for (u32 ci = 0u; ci < clause_cnt; ++ci) {
                u32 pm_lo = wg_pos_lo[ci];
                u32 pm_hi = wg_pos_hi[ci];
                u32 nm_lo = wg_neg_lo[ci];
                u32 nm_hi = wg_neg_hi[ci];
                bool sat = ((pm_lo & f_ass_lo & f_val_lo) != 0u)
                    || ((pm_hi & f_ass_hi & f_val_hi) != 0u)
                    || ((nm_lo & f_ass_lo & (~f_val_lo)) != 0u)
                    || ((nm_hi & f_ass_hi & (~f_val_hi)) != 0u);
                if (!sat) {
                    u32 rp_lo = pm_lo & (~f_ass_lo);
                    u32 rp_hi = pm_hi & (~f_ass_hi);
                    u32 rn_lo = nm_lo & (~f_ass_lo);
                    u32 rn_hi = nm_hi & (~f_ass_hi);
                    wg_pos_lo[rem_cnt] = rp_lo;
                    wg_pos_hi[rem_cnt] = rp_hi;
                    wg_neg_lo[rem_cnt] = rn_lo;
                    wg_neg_hi[rem_cnt] = rn_hi;
                    ++rem_cnt;
                    act_lo |= rp_lo | rn_lo;
                    act_hi |= rp_hi | rn_hi;
                }
            }
            wg_rem_cnt = rem_cnt;
            wg_base_val_lo = f_val_lo;
            wg_base_val_hi = f_val_hi;

            u32 nf = 0u;
            for (u32 b = 0u; b < 32u; ++b) {
                if (((act_lo >> b) & 1u) != 0u) {
                    wg_free_vars[nf++] = b;
                }
            }
            for (u32 b = 0u; b < 32u; ++b) {
                if (((act_hi >> b) & 1u) != 0u) {
                    wg_free_vars[nf++] = 32u + b;
                }
            }
            wg_n_free = nf;
            wg_early_status = (nf == 0u) ? 1u : 3u;
        }
    }
    __syncthreads();

    const u32 early = wg_early_status;
    if (early == 0u || early == 1u) {
        if (tid == 0u) {
            out_result[r_base] = early;
            out_result[r_base + 1u] = (early == 1u) ? wg_base_val_lo : 0u;
            out_result[r_base + 2u] = (early == 1u) ? wg_base_val_hi : 0u;
            out_result[r_base + 3u] = 0u;
        }
        return;
    }

    const u32 n_free = wg_n_free;
    const u32 rem_cnt = wg_rem_cnt;
    const u32 leaf_n = (n_free < 6u) ? n_free : 6u;
    const u32 upper_n = n_free - leaf_n;
    const u32 active_upper = (upper_n < 12u) ? upper_n : 12u;
    const u32 top_zero = upper_n - active_upper;
    const u32 total_cubes = 1u << active_upper;
    const u32 needed_passes = (total_cubes + 63u) >> 6u;
    const u32 total_passes = (needed_passes < p_max_passes) ? needed_passes : p_max_passes;
    const bool exhaustive = (upper_n <= 12u) && (needed_passes <= p_max_passes);

    const u32 v_lo = valid_lane_lo(leaf_n);
    const u32 v_hi = valid_lane_hi(leaf_n);

    bool found_any = false;
    for (u32 pass_i = 0u; pass_i < total_passes; ++pass_i) {
        if (tid == 0u) {
            wg_best_tid = 0xFFFFFFFFu;
            wg_found_flag = 0u;
        }
        __syncthreads();

        const u32 cube_idx = pass_i * 64u + tid;
        u32 my_lane = 0xFFFFFFFFu;
        if (cube_idx < total_cubes) {
            u32 u_val_lo = 0u;
            u32 u_val_hi = 0u;
            for (u32 u = 0u; u < active_upper; ++u) {
                u32 bit_val = (cube_idx >> (active_upper - 1u - u)) & 1u;
                if (bit_val != 0u) {
                    u32 var_bit = wg_free_vars[top_zero + u];
                    u_val_lo = set_bit64_lo(u_val_lo, var_bit);
                    u_val_hi = set_bit64_hi(u_val_hi, var_bit);
                }
            }
            u32 u_ass_lo = 0u;
            u32 u_ass_hi = 0u;
            for (u32 z = 0u; z < upper_n; ++z) {
                u32 var_bit = wg_free_vars[z];
                u_ass_lo = set_bit64_lo(u_ass_lo, var_bit);
                u_ass_hi = set_bit64_hi(u_ass_hi, var_bit);
            }

            u32 sat_lo = v_lo;
            u32 sat_hi = v_hi;
            for (u32 ci = 0u; ci < rem_cnt; ++ci) {
                u32 pm_lo = wg_pos_lo[ci];
                u32 pm_hi = wg_pos_hi[ci];
                u32 nm_lo = wg_neg_lo[ci];
                u32 nm_hi = wg_neg_hi[ci];

                bool upper_sat = ((pm_lo & u_ass_lo & u_val_lo) != 0u)
                    || ((pm_hi & u_ass_hi & u_val_hi) != 0u)
                    || ((nm_lo & u_ass_lo & (~u_val_lo)) != 0u)
                    || ((nm_hi & u_ass_hi & (~u_val_hi)) != 0u);
                if (upper_sat) {
                    continue;
                }

                u32 cm_lo = 0u;
                u32 cm_hi = 0u;
                for (u32 j = 0u; j < leaf_n; ++j) {
                    u32 var_bit = wg_free_vars[upper_n + j];
                    u32 s = leaf_n - 1u - j;
                    u32 plo = base_pat_lo(s);
                    u32 phi = base_pat_hi(s);
                    if (mask_has64(pm_lo, pm_hi, var_bit)) {
                        cm_lo |= plo;
                        cm_hi |= phi;
                    } else if (mask_has64(nm_lo, nm_hi, var_bit)) {
                        cm_lo |= (~plo);
                        cm_hi |= (~phi);
                    }
                }
                sat_lo &= cm_lo;
                sat_hi &= cm_hi;
                if (sat_lo == 0u && sat_hi == 0u) {
                    break;
                }
            }

            if (sat_lo != 0u) {
                my_lane = klaw_ctz32_nonzero(sat_lo);
            } else if (sat_hi != 0u) {
                my_lane = 32u + klaw_ctz32_nonzero(sat_hi);
            }
        }

        wg_lane_choice[tid] = my_lane;
        if (my_lane != 0xFFFFFFFFu) {
            atomicMin(&wg_best_tid, tid);
        }
        __syncthreads();

        if (tid == 0u) {
            u32 win_tid = wg_best_tid;
            if (win_tid != 0xFFFFFFFFu) {
                u32 win_cube = pass_i * 64u + win_tid;
                u32 win_lane = wg_lane_choice[win_tid];
                u32 w_lo = wg_base_val_lo;
                u32 w_hi = wg_base_val_hi;
                for (u32 u = 0u; u < active_upper; ++u) {
                    if (((win_cube >> (active_upper - 1u - u)) & 1u) != 0u) {
                        u32 vb = wg_free_vars[top_zero + u];
                        w_lo = set_bit64_lo(w_lo, vb);
                        w_hi = set_bit64_hi(w_hi, vb);
                    }
                }
                for (u32 j = 0u; j < leaf_n; ++j) {
                    if (((win_lane >> (leaf_n - 1u - j)) & 1u) != 0u) {
                        u32 vb = wg_free_vars[upper_n + j];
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
        __syncthreads();
        u32 found = wg_found_flag;
        __syncthreads();
        if (found != 0u) {
            found_any = true;
            break;
        }
    }

    if (!found_any && tid == 0u) {
        out_result[r_base] = exhaustive ? 0u : 2u;
        out_result[r_base + 1u] = 0u;
        out_result[r_base + 2u] = 0u;
        out_result[r_base + 3u] = n_free;
    }
}
