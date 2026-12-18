// 결정적 명사구(klaw-knp) 15-기호 비트-차트 CYK 커널 (#456 Track GPU-B).
// 기호 번호:
// 0=N, 1=Gen, 2=Cj, 3=V, 4=Vetm, 5=Cv, 6=Case, 7=Adv, 8=Det,
// 9=Np, 10=Rc, 11=G, 12=C, 13=Args, 14=Arg.

struct CykParams {
    num_items: u32,
    bucket_max_len: u32,
    cells_per_item: u32,
    flags: u32,
};

@group(0) @binding(0) var<uniform> params: CykParams;
@group(0) @binding(1) var<storage, read> in_lens: array<u32>;
@group(0) @binding(2) var<storage, read> in_units: array<u32>;
@group(0) @binding(3) var<storage, read_write> out_ok: array<u32>;
@group(0) @binding(4) var<storage, read_write> out_chart: array<u32>;

var<workgroup> wg_cyk: array<u32, 2080>;
var<workgroup> wg_len: u32;

fn tri_cyk(end_m1: u32, start_i: u32) -> u32 {
    return ((end_m1 * (end_m1 + 1u)) >> 1u) + start_i;
}

fn cyk_close(m0: u32) -> u32 {
    var m = m0;
    if ((m & (1u << 0u)) != 0u) { m = m | (1u << 9u); }
    if ((m & (1u << 4u)) != 0u) { m = m | (1u << 10u); }
    if ((m & (1u << 7u)) != 0u) { m = m | (1u << 14u); }
    if ((m & (1u << 14u)) != 0u) { m = m | (1u << 13u); }
    return m;
}

fn cyk_combine(l: u32, r: u32) -> u32 {
    var m = 0u;
    if ((r & (1u << 9u)) != 0u) {
        if ((l & ((1u << 8u) | (1u << 10u) | (1u << 11u) | (1u << 12u))) != 0u) {
            m = m | (1u << 9u);
        }
    }
    if ((l & (1u << 9u)) != 0u) {
        if ((r & (1u << 1u)) != 0u) { m = m | (1u << 11u); }
        if ((r & (1u << 2u)) != 0u) { m = m | (1u << 12u); }
        if ((r & (1u << 6u)) != 0u) { m = m | (1u << 14u); }
    }
    if ((l & (1u << 13u)) != 0u) {
        if ((r & (1u << 4u)) != 0u) { m = m | (1u << 10u); }
        if ((r & (1u << 14u)) != 0u) { m = m | (1u << 13u); }
        if ((r & (1u << 5u)) != 0u) { m = m | (1u << 14u); }
    }
    return m;
}

@compute @workgroup_size(64, 1, 1)
fn cyk_main(
    @builtin(local_invocation_id) lid: vec3<u32>,
    @builtin(workgroup_id) wid: vec3<u32>,
) {
    let tid = lid.x;
    let item_idx = wid.x;
    let active_item = item_idx < params.num_items;

    if (tid == 0u) {
        if (active_item) {
            wg_len = in_lens[item_idx];
        } else {
            wg_len = 0u;
        }
    }
    let n = workgroupUniformLoad(&wg_len);
    for (var c: u32 = tid; c < params.cells_per_item; c = c + 64u) {
        wg_cyk[c] = 0u;
    }
    workgroupBarrier();

    if (active_item && tid < n) {
        let u = in_units[item_idx * params.bucket_max_len + tid];
        wg_cyk[tri_cyk(tid, tid)] = cyk_close(1u << u);
    }
    workgroupBarrier();

    for (var span: u32 = 2u; span <= n; span = span + 1u) {
        if (active_item && tid <= n - span) {
            let i = tid;
            let j = i + span;
            var acc: u32 = 0u;
            for (var m: u32 = i + 1u; m < j; m = m + 1u) {
                let l = wg_cyk[tri_cyk(m - 1u, i)];
                let r = wg_cyk[tri_cyk(j - 1u, m)];
                acc = acc | cyk_combine(l, r);
            }
            wg_cyk[tri_cyk(j - 1u, i)] = cyk_close(acc);
        }
        workgroupBarrier();
    }

    if (active_item && (params.flags & 1u) != 0u) {
        let base = item_idx * params.cells_per_item;
        for (var c: u32 = tid; c < params.cells_per_item; c = c + 64u) {
            out_chart[base + c] = wg_cyk[c];
        }
    }

    if (active_item && tid == 0u) {
        if (n == 0u) {
            out_ok[item_idx] = 0u;
        } else {
            let root = wg_cyk[tri_cyk(n - 1u, 0u)];
            out_ok[item_idx] = select(0u, 1u, (root & (1u << 9u)) != 0u);
        }
    }
}
