//! 64-원자 비트벡터 규범 SAT · 결정적 선형 Resolution 반박 인증서 합성기 (`#456` Track `GPU-C`).
//!
//! 리터럴 극성 규약 (`KLawC.Deontic.lit` 과 100% 동일):
//! - `(atom, false)`: 양의 리터럴 (`v(atom) == true` 일 때 참, `Norm.conds` 의 `(x, false)`).
//! - `(atom, true)`: 음의 리터럴 (`v(atom) == false` 일 때 참, `Norm.conds` 의 `(x, true)` 및 `Norm.excs` 의 `x`).
//!
//! 출력 규약 (`#456` 4.3절 `GPU-C` ↔ `GPU-D` 고정 계약):
//! - 만족 가능(SAT): `SatWitness(Vec<u32>)` — 참으로 배정할 전역 원자 번호 오름차순 목록 (`Deontic.ofList` 호환).
//!   원자 오름차순 진리값 벡터 `(v(a_0), ..., v(a_{k-1})) ∈ {false < true}^k` 기준 사전순 최소 해를 보장한다.
//! - 불만족(UNSAT): `UnsatRes { clauses, steps }` — 초기 CNF 절 목록과 `(left_idx, right_idx, pivot_atom)`
//!   선형 Resolution 반박 사슬(마지막 유도 절이 빈 절 `[]`).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};

pub const MAX_NORM_SAT_ATOMS: usize = 64;
pub const KNS1_MAGIC: [u8; 4] = *b"KNS1";
pub const KNR1_MAGIC: [u8; 4] = *b"KNR1";

/// 만족 가능(SAT) 시 참으로 배정할 원자 번호의 엄격 오름차순 목록 (`Deontic.ofList` 호환).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SatWitness(pub Vec<u32>);

/// 불만족(UNSAT) 시 초기 CNF 절과 `(left_idx, right_idx, pivot_atom)` 선형 Resolution 반박 사슬.
///
/// 각 단계 `(l, r, pivot)` 은 앞선 절 `C_l` 에서 `(pivot, false)` 를 제거하고
/// `C_r` 에서 `(pivot, true)` 를 제거해 병합·정렬·중복 제거한 새 절을 테이블 끝에 추가하며,
/// 마지막 유도 절이 빈 절(`[]`)이면 모든 진리값 배정에서 초기 CNF 가 거짓임이 증명된다.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsatRes {
    pub clauses: Vec<Vec<(u32, bool)>>,
    pub steps: Vec<(u32, u32, u32)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NormSatCert {
    Sat(SatWitness),
    Unsat(UnsatRes),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CertError {
    TooManyAtoms(usize),
    TooShort,
    BadMagic,
    ChecksumMismatch,
    TruncatedPayload,
    TrailingBytes,
    InvalidTag(u8),
}

/// 절 내부 리터럴을 `(atom, neg)` 오름차순으로 정규화(중복 제거)한다.
pub fn canonicalize_clause(raw: &[(u32, bool)]) -> Vec<(u32, bool)> {
    let mut c = raw.to_vec();
    c.sort_unstable();
    c.dedup();
    c
}

/// 정규화된 절이 `(x, false)` 와 `(x, true)` 를 동시에 포함하는 항진절(tautology)인지 판정한다.
pub fn is_tautology_clause(canon: &[(u32, bool)]) -> bool {
    canon.windows(2).any(|w| w[0].0 == w[1].0 && w[0].1 != w[1].1)
}

/// Lean `ResolutionCert.resolveClause` 와 100% 동일한 단일 피벗 Resolution 연산:
/// `left` 에서 `(pivot, false)` 를, `right` 에서 `(pivot, true)` 를 각각 제거하고 정규 병합한다.
pub fn resolve_clause(
    left: &[(u32, bool)],
    right: &[(u32, bool)],
    pivot: u32,
) -> Vec<(u32, bool)> {
    let mut out = Vec::with_capacity(left.len() + right.len());
    for &(a, neg) in left {
        if !(a == pivot && !neg) {
            out.push((a, neg));
        }
    }
    for &(a, neg) in right {
        if !(a == pivot && neg) {
            out.push((a, neg));
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

impl UnsatRes {
    /// 반박 사슬이 초기 `clauses` 로부터 유효한 선형 Resolution 만으로 빈 절 `[]` 을 유도하는지 검증한다.
    pub fn verify(&self) -> bool {
        let mut table: Vec<Vec<(u32, bool)>> = self
            .clauses
            .iter()
            .map(|c| canonicalize_clause(c))
            .collect();
        if table.iter().any(|c| c.is_empty()) && self.steps.is_empty() {
            return true;
        }
        if self.steps.is_empty() {
            return false;
        }
        for &(l, r, pivot) in &self.steps {
            let (li, ri) = (l as usize, r as usize);
            if li >= table.len() || ri >= table.len() {
                return false;
            }
            let next = resolve_clause(&table[li], &table[ri], pivot);
            table.push(next);
        }
        table.last().is_some_and(|c| c.is_empty())
    }
}

/// 최대 64개 고유 원자를 갖는 평탄화 비트마스크 규범 SAT 문제.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormSatProblem {
    /// 로컬 비트 인덱스(`0..k`, `k <= 64`) → 전역 원자 ID(엄격 오름차순).
    pub atom_ids: Vec<u32>,
    /// 전역 원자 ID 로 표현된 초기 CNF 절 목록 (`UnsatRes.clauses` 에 그대로 기록됨).
    pub clauses: Vec<Vec<(u32, bool)>>,
    /// 항진절을 제외한 활성 절들의 로컬 양(`neg=false`) 비트마스크.
    pub active_pos_masks: Vec<u64>,
    /// 항진절을 제외한 활성 절들의 로컬 음(`neg=true`) 비트마스크.
    pub active_neg_masks: Vec<u64>,
    /// `active_*_masks[idx]` 가 원본 `clauses` 에서 차지하는 절 인덱스.
    pub active_orig_idx: Vec<u32>,
    /// 원본 `clauses` 중 처음부터 빈 절(`[]`)이 있으면 그 인덱스.
    pub empty_clause_idx: Option<u32>,
}

impl NormSatProblem {
    /// 임의의 전역 원자 ID 를 사용하는 CNF 절 목록으로부터 64-원자 비트마스크 문제를 생성한다.
    pub fn from_cnf(clauses: Vec<Vec<(u32, bool)>>) -> Result<Self, CertError> {
        let mut atom_set = BTreeSet::new();
        for c in &clauses {
            for &(a, _) in c {
                atom_set.insert(a);
            }
        }
        if atom_set.len() > MAX_NORM_SAT_ATOMS {
            return Err(CertError::TooManyAtoms(atom_set.len()));
        }
        let atom_ids: Vec<u32> = atom_set.into_iter().collect();
        let mut active_pos_masks = Vec::with_capacity(clauses.len());
        let mut active_neg_masks = Vec::with_capacity(clauses.len());
        let mut active_orig_idx = Vec::with_capacity(clauses.len());
        let mut empty_clause_idx = None;

        for (ci, raw_c) in clauses.iter().enumerate() {
            let canon = canonicalize_clause(raw_c);
            if canon.is_empty() {
                if empty_clause_idx.is_none() {
                    empty_clause_idx = Some(ci as u32);
                }
                continue;
            }
            if is_tautology_clause(&canon) {
                continue;
            }
            let mut pm = 0u64;
            let mut nm = 0u64;
            for &(a, neg) in &canon {
                let bit = atom_ids
                    .binary_search(&a)
                    .expect("atom_ids 에 모든 원자가 등록됨");
                if neg {
                    nm |= 1u64 << bit;
                } else {
                    pm |= 1u64 << bit;
                }
            }
            active_pos_masks.push(pm);
            active_neg_masks.push(nm);
            active_orig_idx.push(ci as u32);
        }

        Ok(Self {
            atom_ids,
            clauses,
            active_pos_masks,
            active_neg_masks,
            active_orig_idx,
            empty_clause_idx,
        })
    }

    /// 두 `Deontic.Norm` (`a_conds`, `a_excs`, `b_conds`, `b_excs`) 과 추가 도메인/다중 읽기 CNF 절로부터
    /// `a.applies v && b.applies v && extra_cnf(v)` 만족성 문제를 구성한다.
    pub fn from_norm_pair(
        a_conds: &[(u32, bool)],
        a_excs: &[u32],
        b_conds: &[(u32, bool)],
        b_excs: &[u32],
        extra_clauses: &[Vec<(u32, bool)>],
    ) -> Result<Self, CertError> {
        let mut clauses = Vec::with_capacity(
            a_conds.len() + a_excs.len() + b_conds.len() + b_excs.len() + extra_clauses.len(),
        );
        for &c in a_conds {
            clauses.push(vec![c]);
        }
        for &e in a_excs {
            clauses.push(vec![(e, true)]);
        }
        for &c in b_conds {
            clauses.push(vec![c]);
        }
        for &e in b_excs {
            clauses.push(vec![(e, true)]);
        }
        for ec in extra_clauses {
            clauses.push(ec.clone());
        }
        Self::from_cnf(clauses)
    }

    pub fn num_atoms(&self) -> usize {
        self.atom_ids.len()
    }

    /// 로컬 비트마스크 배정 `mask` 를 전역 원자 ID 오름차순 `SatWitness` 로 변환한다.
    pub fn mask_to_witness(&self, mask: u64) -> SatWitness {
        let mut out = Vec::with_capacity(mask.count_ones() as usize);
        let mut cur = mask;
        while cur != 0 {
            let b = cur.trailing_zeros() as usize;
            if b < self.atom_ids.len() {
                out.push(self.atom_ids[b]);
            }
            cur &= cur - 1;
        }
        SatWitness(out)
    }

    /// 주어진 `SatWitness` 가 엄격 오름차순이고 초기 CNF 의 모든 절을 만족하는지 검증한다.
    pub fn verify_sat_witness(&self, w: &SatWitness) -> bool {
        if !w.0.windows(2).all(|p| p[0] < p[1]) {
            return false;
        }
        let true_set: BTreeSet<u32> = w.0.iter().copied().collect();
        self.clauses.iter().all(|c| {
            c.iter().any(|&(atom, neg)| {
                let val = true_set.contains(&atom);
                if neg { !val } else { val }
            })
        })
    }
}

#[derive(Clone)]
struct ProofNode {
    id: u32,
    /// 현재 부분 배정 아래에서 모두 `false` 인 로컬 리터럴 비트마스크 (`pos_mask`: `(b, false)`, `neg_mask`: `(b, true)`).
    pos_mask: u64,
    neg_mask: u64,
}

struct ProofBuilder<'a> {
    prob: &'a NormSatProblem,
    next_id: u32,
    steps: Vec<(u32, u32, u32)>,
    memo: HashMap<(u64, u64), u32>,
}

impl<'a> ProofBuilder<'a> {
    fn new(prob: &'a NormSatProblem) -> Self {
        let mut memo = HashMap::with_capacity(prob.clauses.len() * 2);
        for (idx, (&pm, &nm)) in prob
            .active_pos_masks
            .iter()
            .zip(prob.active_neg_masks.iter())
            .enumerate()
        {
            let orig_id = prob.active_orig_idx[idx];
            memo.entry((pm, nm)).or_insert(orig_id);
        }
        Self {
            prob,
            next_id: prob.clauses.len() as u32,
            steps: Vec::new(),
            memo,
        }
    }

    /// `left` 는 로컬 원자 `bit` 의 양 리터럴 `(bit, false)` 를,
    /// `right` 는 음 리터럴 `(bit, true)` 를 각각 포함하는 절이다.
    fn emit_resolve(&mut self, left: &ProofNode, right: &ProofNode, bit: usize) -> ProofNode {
        let pmask = 1u64 << bit;
        debug_assert!((left.pos_mask & pmask) != 0);
        debug_assert!((right.neg_mask & pmask) != 0);
        let res_pos = (left.pos_mask & !pmask) | right.pos_mask;
        let res_neg = left.neg_mask | (right.neg_mask & !pmask);
        if let Some(&existing_id) = self.memo.get(&(res_pos, res_neg)) {
            return ProofNode {
                id: existing_id,
                pos_mask: res_pos,
                neg_mask: res_neg,
            };
        }
        let id = self.next_id;
        self.next_id += 1;
        let global_pivot = self.prob.atom_ids[bit];
        self.steps.push((left.id, right.id, global_pivot));
        self.memo.insert((res_pos, res_neg), id);
        ProofNode {
            id,
            pos_mask: res_pos,
            neg_mask: res_neg,
        }
    }

    /// 마지막 빈 절 `root_id` 에 도달하는 데 실제로 쓰인 단계만 위상 순서대로 압축한다.
    fn compact_into_unsat_res(self, root_id: u32) -> UnsatRes {
        let base = self.prob.clauses.len() as u32;
        if root_id < base {
            return UnsatRes {
                clauses: self.prob.clauses.clone(),
                steps: Vec::new(),
            };
        }
        let total = self.next_id as usize;
        let mut needed = vec![false; total];
        needed[root_id as usize] = true;
        for sid in (base..=root_id).rev() {
            if !needed[sid as usize] {
                continue;
            }
            let (l, r, _) = self.steps[(sid - base) as usize];
            needed[l as usize] = true;
            needed[r as usize] = true;
        }
        let mut remap = vec![0u32; total];
        for i in 0..(base as usize) {
            remap[i] = i as u32;
        }
        let mut compact_steps = Vec::with_capacity(self.steps.len());
        let mut cur_id = base;
        for (offset, &(l, r, pivot)) in self.steps.iter().enumerate() {
            let old_id = base + offset as u32;
            if old_id > root_id || !needed[old_id as usize] {
                continue;
            }
            compact_steps.push((remap[l as usize], remap[r as usize], pivot));
            remap[old_id as usize] = cur_id;
            cur_id += 1;
        }
        UnsatRes {
            clauses: self.prob.clauses.clone(),
            steps: compact_steps,
        }
    }
}

enum DpllOut {
    Sat(u64),
    Unsat(ProofNode),
}

fn dpll_rec(
    prob: &NormSatProblem,
    pb: &mut ProofBuilder<'_>,
    assigned: u64,
    values: u64,
) -> DpllOut {
    let mut first_unit: Option<(usize, bool, ProofNode)> = None;
    let mut active_unassigned_vars = 0u64;

    for (idx, (&pm, &nm)) in prob
        .active_pos_masks
        .iter()
        .zip(prob.active_neg_masks.iter())
        .enumerate()
    {
        // 이미 만족된 절인가? (양 리터럴 중 true 배정 또는 음 리터럴 중 false 배정)
        let sat_pos = pm & assigned & values;
        let sat_neg = nm & assigned & !values;
        if (sat_pos | sat_neg) != 0 {
            continue;
        }
        let rem_pos = pm & !assigned;
        let rem_neg = nm & !assigned;
        let rem_all = rem_pos | rem_neg;
        if rem_all == 0 {
            // 모든 리터럴이 현재 배정 아래에서 거짓 -> 즉시 거짓 절 반환
            return DpllOut::Unsat(ProofNode {
                id: prob.active_orig_idx[idx],
                pos_mask: pm,
                neg_mask: nm,
            });
        }
        active_unassigned_vars |= rem_all;
        if rem_all.is_power_of_two() {
            let bit = rem_all.trailing_zeros() as usize;
            let force_val = rem_pos != 0; // 양 리터럴이면 true 강제, 음 리터럴이면 false 강제
            let cand_key = bit;
            let replace = match &first_unit {
                None => true,
                Some((prev_bit, _, _)) => cand_key < *prev_bit,
            };
            if replace {
                first_unit = Some((
                    bit,
                    force_val,
                    ProofNode {
                        id: prob.active_orig_idx[idx],
                        pos_mask: pm,
                        neg_mask: nm,
                    },
                ));
            }
        }
    }

    if active_unassigned_vars == 0 {
        // 모든 활성 절이 만족됨: 미배정(don't-care) 원자는 모두 0(false)으로 두어 사전순 최소 해 보장
        return DpllOut::Sat(values & assigned);
    }

    // 1. 단위 전파(Unit Propagation): 강제된 원자가 있으면 즉시 전파하고 UNSAT 복귀 시 해당 단위 절과 해소
    if let Some((bit, force_val, unit_node)) = first_unit {
        let bmask = 1u64 << bit;
        let next_assigned = assigned | bmask;
        let next_values = if force_val { values | bmask } else { values & !bmask };
        return match dpll_rec(prob, pb, next_assigned, next_values) {
            DpllOut::Sat(w) => DpllOut::Sat(w),
            DpllOut::Unsat(sub) => {
                if force_val {
                    // next_values 에서 bit = true 였으므로 sub 이 bit 에 의존한다면 (bit, true)[음 리터럴]만 가질 수 있다.
                    if (sub.neg_mask & bmask) == 0 {
                        DpllOut::Unsat(sub)
                    } else {
                        // unit_node 는 (bit, false)[양], sub 는 (bit, true)[음]
                        DpllOut::Unsat(pb.emit_resolve(&unit_node, &sub, bit))
                    }
                } else {
                    // next_values 에서 bit = false 였으므로 sub 이 bit 에 의존한다면 (bit, false)[양 리터럴]만 가질 수 있다.
                    if (sub.pos_mask & bmask) == 0 {
                        DpllOut::Unsat(sub)
                    } else {
                        // sub 는 (bit, false)[양], unit_node 는 (bit, true)[음]
                        DpllOut::Unsat(pb.emit_resolve(&sub, &unit_node, bit))
                    }
                }
            }
        };
    }

    // 2. 가장 작은 미배정 활성 원자 `bit` 에 대해 `false` 먼저, `true` 나중에 분기 (사전순 최소 보장)
    let bit = active_unassigned_vars.trailing_zeros() as usize;
    let bmask = 1u64 << bit;
    let next_assigned = assigned | bmask;

    let false_node = match dpll_rec(prob, pb, next_assigned, values & !bmask) {
        DpllOut::Sat(w) => return DpllOut::Sat(w),
        DpllOut::Unsat(d_false) => {
            // d_false 가 (bit, false) 를 포함하지 않으면 bit 분기 없이 이미 모순(비연대기적 백점프)
            if (d_false.pos_mask & bmask) == 0 {
                return DpllOut::Unsat(d_false);
            }
            d_false
        }
    };

    let true_node = match dpll_rec(prob, pb, next_assigned, values | bmask) {
        DpllOut::Sat(w) => return DpllOut::Sat(w),
        DpllOut::Unsat(d_true) => {
            if (d_true.neg_mask & bmask) == 0 {
                return DpllOut::Unsat(d_true);
            }
            d_true
        }
    };

    DpllOut::Unsat(pb.emit_resolve(&false_node, &true_node, bit))
}

/// 단일 64-원자 규범 SAT 문제를 결정적 CPU 알고리즘으로 풀어 `SatWitness` 또는 `UnsatRes` 를 반환한다.
pub fn solve_norm_sat_cpu(prob: &NormSatProblem) -> NormSatCert {
    if let Some(empty_id) = prob.empty_clause_idx {
        let _ = empty_id;
        return NormSatCert::Unsat(UnsatRes {
            clauses: prob.clauses.clone(),
            steps: Vec::new(),
        });
    }
    if prob.active_pos_masks.is_empty() {
        return NormSatCert::Sat(SatWitness(Vec::new()));
    }
    let mut pb = ProofBuilder::new(prob);
    match dpll_rec(prob, &mut pb, 0, 0) {
        DpllOut::Sat(mask) => NormSatCert::Sat(prob.mask_to_witness(mask)),
        DpllOut::Unsat(root) => {
            debug_assert_eq!(root.pos_mask, 0);
            debug_assert_eq!(root.neg_mask, 0);
            NormSatCert::Unsat(pb.compact_into_unsat_res(root.id))
        }
    }
}

/// GPU 가 이미 불만족(UNSAT)으로 판정한 문제에 대해 결정적 선형 Resolution 반박 인증서를 합성한다.
pub fn synthesize_unsat_res(prob: &NormSatProblem) -> Option<UnsatRes> {
    match solve_norm_sat_cpu(prob) {
        NormSatCert::Unsat(res) => Some(res),
        NormSatCert::Sat(_) => None,
    }
}

/// 64-원자 규범 SAT 배치를 결정적 CPU 폴백으로 일괄 실행한다.
pub fn solve_norm_sat_batch_cpu(probs: &[NormSatProblem]) -> Vec<NormSatCert> {
    probs.iter().map(solve_norm_sat_cpu).collect()
}

fn norm_sat_gpu_active() -> bool {
    let g = std::env::var("KLAW_GPU").unwrap_or_default().trim().to_ascii_lowercase();
    let b = std::env::var("KLAW_GPU_BACKEND").unwrap_or_default().trim().to_ascii_lowercase();
    let force_cpu = std::env::var("KLAW_GPU_FORCE_CPU").ok().as_deref() == Some("1");
    if force_cpu {
        return false;
    }
    let chosen = if !b.is_empty() { b.as_str() } else { g.as_str() };
    !chosen.is_empty() && !matches!(chosen, "off" | "0" | "false" | "cpu")
}

fn find_klaw_gpu_bin() -> Option<std::path::PathBuf> {
    if let Ok(ov) = std::env::var("KLAW_GPU_BIN") {
        let p = std::path::PathBuf::from(ov.trim());
        if p.is_file() {
            return Some(p);
        }
    }
    let exe = format!("klaw-gpu{}", std::env::consts::EXE_SUFFIX);
    if let Ok(cur) = std::env::current_exe() {
        if let Some(dir) = cur.parent() {
            let sib = dir.join(&exe);
            if sib.is_file() {
                return Some(sib);
            }
        }
        for anc in cur.ancestors().take(6) {
            for prof in ["release", "debug"] {
                let c1 = anc.join("klaw-gpu").join("target").join(prof).join(&exe);
                if c1.is_file() {
                    return Some(c1);
                }
                let c2 = anc.join("rust").join("klaw-gpu").join("target").join(prof).join(&exe);
                if c2.is_file() {
                    return Some(c2);
                }
            }
        }
    }
    None
}

fn backend_name(code: u8) -> &'static str {
    match code {
        1 => "cuda",
        2 => "rocm",
        3 => "wgpu",
        _ => "cpu",
    }
}

/// 64-원자 규범 SAT 배치를 `KLAW_GPU` 활성 시 `klaw-gpu worker` 로 일괄 실행하고,
/// 미설치/비활성/오류 시 결정적 CPU 폴백(`solve_norm_sat_batch_cpu`)으로 100% 동일 인증서를 반환한다.
pub fn solve_norm_sat_batch_auto(probs: &[NormSatProblem]) -> (Vec<NormSatCert>, usize, &'static str) {
    if probs.is_empty() {
        return (Vec::new(), 0, "off");
    }
    if !norm_sat_gpu_active() {
        return (solve_norm_sat_batch_cpu(probs), 0, "off");
    }
    let Some(bin) = find_klaw_gpu_bin() else {
        return (solve_norm_sat_batch_cpu(probs), 0, "cpu-fallback");
    };
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    let Ok(mut child) = Command::new(&bin)
        .arg("worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return (solve_norm_sat_batch_cpu(probs), 0, "cpu-fallback");
    };

    let mut all_certs = Vec::with_capacity(probs.len());
    let mut gpu_total = 0usize;
    let mut be_name: &'static str = "cpu";
    let mut ok = true;

    if let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) {
        for chunk in probs.chunks(32_768) {
            let req = BatchNormSatReq {
                problems: chunk.iter().map(|p| p.clauses.clone()).collect(),
            };
            let payload = req.encode();
            let mut hdr = [0u8; 9];
            hdr[0..4].copy_from_slice(b"KGW1");
            hdr[4] = 3; // OP_NORM_SAT_BATCH
            hdr[5..9].copy_from_slice(&(payload.len() as u32).to_le_bytes());
            if stdin.write_all(&hdr).is_err()
                || stdin.write_all(&payload).is_err()
                || stdin.flush().is_err()
            {
                ok = false;
                break;
            }
            let mut rhdr = [0u8; 9];
            if stdout.read_exact(&mut rhdr).is_err() || &rhdr[0..4] != b"KGR1" || rhdr[4] != 0 {
                ok = false;
                break;
            }
            let rlen = u32::from_le_bytes([rhdr[5], rhdr[6], rhdr[7], rhdr[8]]) as usize;
            let mut rbuf = vec![0u8; rlen];
            if stdout.read_exact(&mut rbuf).is_err() || rbuf.len() < 5 {
                ok = false;
                break;
            }
            let gcnt = u32::from_le_bytes([rbuf[0], rbuf[1], rbuf[2], rbuf[3]]) as usize;
            be_name = backend_name(rbuf[4]);
            match BatchNormSatResp::decode(&rbuf[5..]) {
                Ok(resp) if resp.certs.len() == chunk.len() => {
                    gpu_total += gcnt;
                    all_certs.extend(resp.certs);
                }
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        drop(stdin);
    } else {
        ok = false;
    }
    let _ = child.wait();
    if ok && all_certs.len() == probs.len() {
        (all_certs, gpu_total, be_name)
    } else {
        (solve_norm_sat_batch_cpu(probs), 0, "cpu-fallback")
    }
}

// -----------------------------------------------------------------------------
// 트랙 간 원격/로컬 배치 이진 프레임 (`KNS1` / `KNR1`, SHA-256 무결성 검증 포함)
// -----------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchNormSatReq {
    pub problems: Vec<Vec<Vec<(u32, bool)>>>,
}

impl BatchNormSatReq {
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(48 + self.problems.len() * 64);
        buf.extend_from_slice(&KNS1_MAGIC);
        buf.extend_from_slice(&(self.problems.len() as u32).to_le_bytes());
        for clauses in &self.problems {
            buf.extend_from_slice(&(clauses.len() as u32).to_le_bytes());
            for c in clauses {
                buf.extend_from_slice(&(c.len() as u32).to_le_bytes());
                for &(atom, neg) in c {
                    buf.extend_from_slice(&atom.to_le_bytes());
                    buf.push(u8::from(neg));
                }
            }
        }
        let digest: [u8; 32] = Sha256::digest(&buf).into();
        buf.extend_from_slice(&digest);
        buf
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CertError> {
        if bytes.len() < 8 + 32 {
            return Err(CertError::TooShort);
        }
        let (body, tail) = bytes.split_at(bytes.len() - 32);
        let expected: [u8; 32] = Sha256::digest(body).into();
        if expected != tail {
            return Err(CertError::ChecksumMismatch);
        }
        if body[0..4] != KNS1_MAGIC {
            return Err(CertError::BadMagic);
        }
        let mut pos = 4usize;
        let n_probs = read_u32(body, &mut pos)? as usize;
        let mut problems = Vec::with_capacity(n_probs.min((body.len() - pos) / 4 + 1));
        for _ in 0..n_probs {
            let n_clauses = read_u32(body, &mut pos)? as usize;
            let mut clauses = Vec::with_capacity(n_clauses.min((body.len() - pos) / 4 + 1));
            for _ in 0..n_clauses {
                let n_lits = read_u32(body, &mut pos)? as usize;
                let mut lits = Vec::with_capacity(n_lits.min((body.len() - pos) / 5 + 1));
                for _ in 0..n_lits {
                    let atom = read_u32(body, &mut pos)?;
                    let nb = read_u8(body, &mut pos)?;
                    let neg = match nb {
                        0 => false,
                        1 => true,
                        v => return Err(CertError::InvalidTag(v)),
                    };
                    lits.push((atom, neg));
                }
                clauses.push(lits);
            }
            problems.push(clauses);
        }
        if pos != body.len() {
            return Err(CertError::TrailingBytes);
        }
        Ok(Self { problems })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchNormSatResp {
    pub certs: Vec<NormSatCert>,
}

impl BatchNormSatResp {
    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(48 + self.certs.len() * 64);
        buf.extend_from_slice(&KNR1_MAGIC);
        buf.extend_from_slice(&(self.certs.len() as u32).to_le_bytes());
        for cert in &self.certs {
            match cert {
                NormSatCert::Sat(SatWitness(atoms)) => {
                    buf.push(1u8);
                    buf.extend_from_slice(&(atoms.len() as u32).to_le_bytes());
                    for &a in atoms {
                        buf.extend_from_slice(&a.to_le_bytes());
                    }
                }
                NormSatCert::Unsat(res) => {
                    buf.push(0u8);
                    buf.extend_from_slice(&(res.clauses.len() as u32).to_le_bytes());
                    for c in &res.clauses {
                        buf.extend_from_slice(&(c.len() as u32).to_le_bytes());
                        for &(atom, neg) in c {
                            buf.extend_from_slice(&atom.to_le_bytes());
                            buf.push(u8::from(neg));
                        }
                    }
                    buf.extend_from_slice(&(res.steps.len() as u32).to_le_bytes());
                    for &(l, r, p) in &res.steps {
                        buf.extend_from_slice(&l.to_le_bytes());
                        buf.extend_from_slice(&r.to_le_bytes());
                        buf.extend_from_slice(&p.to_le_bytes());
                    }
                }
            }
        }
        let digest: [u8; 32] = Sha256::digest(&buf).into();
        buf.extend_from_slice(&digest);
        buf
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, CertError> {
        if bytes.len() < 8 + 32 {
            return Err(CertError::TooShort);
        }
        let (body, tail) = bytes.split_at(bytes.len() - 32);
        let expected: [u8; 32] = Sha256::digest(body).into();
        if expected != tail {
            return Err(CertError::ChecksumMismatch);
        }
        if body[0..4] != KNR1_MAGIC {
            return Err(CertError::BadMagic);
        }
        let mut pos = 4usize;
        let count = read_u32(body, &mut pos)? as usize;
        let mut certs = Vec::with_capacity(count.min((body.len() - pos) / 5 + 1));
        for _ in 0..count {
            let tag = read_u8(body, &mut pos)?;
            match tag {
                1 => {
                    let n = read_u32(body, &mut pos)? as usize;
                    let mut atoms = Vec::with_capacity(n.min((body.len() - pos) / 4 + 1));
                    for _ in 0..n {
                        atoms.push(read_u32(body, &mut pos)?);
                    }
                    certs.push(NormSatCert::Sat(SatWitness(atoms)));
                }
                0 => {
                    let nc = read_u32(body, &mut pos)? as usize;
                    let mut clauses = Vec::with_capacity(nc.min((body.len() - pos) / 4 + 1));
                    for _ in 0..nc {
                        let nl = read_u32(body, &mut pos)? as usize;
                        let mut c = Vec::with_capacity(nl.min((body.len() - pos) / 5 + 1));
                        for _ in 0..nl {
                            let atom = read_u32(body, &mut pos)?;
                            let nb = read_u8(body, &mut pos)?;
                            let neg = match nb {
                                0 => false,
                                1 => true,
                                v => return Err(CertError::InvalidTag(v)),
                            };
                            c.push((atom, neg));
                        }
                        clauses.push(c);
                    }
                    let ns = read_u32(body, &mut pos)? as usize;
                    let mut steps = Vec::with_capacity(ns.min((body.len() - pos) / 12 + 1));
                    for _ in 0..ns {
                        let l = read_u32(body, &mut pos)?;
                        let r = read_u32(body, &mut pos)?;
                        let p = read_u32(body, &mut pos)?;
                        steps.push((l, r, p));
                    }
                    certs.push(NormSatCert::Unsat(UnsatRes { clauses, steps }));
                }
                v => return Err(CertError::InvalidTag(v)),
            }
        }
        if pos != body.len() {
            return Err(CertError::TrailingBytes);
        }
        Ok(Self { certs })
    }
}

fn read_u8(body: &[u8], pos: &mut usize) -> Result<u8, CertError> {
    if *pos >= body.len() {
        return Err(CertError::TruncatedPayload);
    }
    let v = body[*pos];
    *pos += 1;
    Ok(v)
}

fn read_u32(body: &[u8], pos: &mut usize) -> Result<u32, CertError> {
    if *pos + 4 > body.len() {
        return Err(CertError::TruncatedPayload);
    }
    let v = u32::from_le_bytes([body[*pos], body[*pos + 1], body[*pos + 2], body[*pos + 3]]);
    *pos += 4;
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_pair_13_to_64_atoms_sat_and_unsat_resolution_certificates_verify() {
        for n_atoms in [13u32, 16, 24, 32, 48, 64] {
            // 1) 13~64개 원자 함의 고리 UNSAT: x_0 ∧ (¬x_0 ∨ x_1) ∧ ... ∧ (¬x_{n-2} ∨ x_{n-1}) ∧ ¬x_{n-1}
            let mut extra = Vec::new();
            for i in 0..(n_atoms - 1) {
                extra.push(vec![(100 + i, true), (100 + i + 1, false)]);
            }
            let prob_unsat = NormSatProblem::from_norm_pair(
                &[(100, false)],
                &[],
                &[],
                &[100 + n_atoms - 1],
                &extra,
            )
            .unwrap();
            assert_eq!(prob_unsat.num_atoms(), n_atoms as usize);
            match solve_norm_sat_cpu(&prob_unsat) {
                NormSatCert::Unsat(res) => {
                    assert!(res.verify(), "UNSAT refutation failed for n_atoms={n_atoms}");
                    assert!(res.steps.len() <= n_atoms as usize + 2);
                }
                NormSatCert::Sat(w) => panic!("expected UNSAT for {n_atoms}, got {w:?}"),
            }

            // 2) 13~64개 원자 다중 갈래 분기 UNSAT (비단위 절 2-SAT 다이아몬드 모순)
            let mut diamond = vec![
                vec![(10, false), (11, false)], // x10 ∨ x11
                vec![(10, true), (12, false)],  // ¬x10 ∨ x12
                vec![(11, true), (12, false)],  // ¬x11 ∨ x12
                vec![(12, true), (13, false)],  // ¬x12 ∨ x13
                vec![(12, true), (13, true)],   // ¬x12 ∨ ¬x13
            ];
            for k in 14..(10 + n_atoms) {
                diamond.push(vec![(k, false), (k, true)]); // 항진절 섞임
            }
            // 추가 자유 원자 제약
            diamond.push(vec![(10 + n_atoms - 1, false), (10 + n_atoms - 2, true)]);
            let prob_dia = NormSatProblem::from_cnf(diamond).unwrap();
            match solve_norm_sat_cpu(&prob_dia) {
                NormSatCert::Unsat(res) => assert!(res.verify()),
                NormSatCert::Sat(w) => panic!("expected UNSAT diamond, got {w:?}"),
            }

            // 3) 13~64개 원자 SAT 사전순 최소 증인 검증
            // (x_0 ∨ x_1) 에서 사전순 최소 해는 (x_0=false, x_1=true) -> [x_1] 이어야 한다.
            let mut sat_clauses = vec![vec![(500, false), (501, false)]];
            for i in 2..n_atoms {
                // (¬x_i ∨ x_{i-1}) 등 x_i=false 로 두면 모두 만족되는 절
                sat_clauses.push(vec![(500 + i, true), (500 + 1, false)]);
            }
            let prob_sat = NormSatProblem::from_cnf(sat_clauses).unwrap();
            match solve_norm_sat_cpu(&prob_sat) {
                NormSatCert::Sat(w) => {
                    assert!(prob_sat.verify_sat_witness(&w));
                    assert_eq!(w, SatWitness(vec![501]));
                }
                NormSatCert::Unsat(_) => panic!("expected SAT for n_atoms={n_atoms}"),
            }
        }
    }

    #[test]
    fn wire_kns1_knr1_roundtrip_and_tamper_rejection() {
        let p1 = vec![vec![(1, false), (2, false)], vec![(1, true)]];
        let p2 = vec![vec![(5, false)], vec![(5, true)]];
        let req = BatchNormSatReq {
            problems: vec![p1.clone(), p2.clone()],
        };
        let mut req_bytes = req.encode();
        assert_eq!(&req_bytes[0..4], b"KNS1");
        assert_eq!(BatchNormSatReq::decode(&req_bytes).unwrap(), req);
        req_bytes[9] ^= 1;
        assert!(BatchNormSatReq::decode(&req_bytes).is_err());

        let probs: Vec<NormSatProblem> = req
            .problems
            .iter()
            .cloned()
            .map(|c| NormSatProblem::from_cnf(c).unwrap())
            .collect();
        let certs = solve_norm_sat_batch_cpu(&probs);
        let resp = BatchNormSatResp { certs };
        let mut resp_bytes = resp.encode();
        assert_eq!(&resp_bytes[0..4], b"KNR1");
        assert_eq!(BatchNormSatResp::decode(&resp_bytes).unwrap(), resp);
        resp_bytes[10] ^= 1;
        assert!(BatchNormSatResp::decode(&resp_bytes).is_err());
    }

    #[test]
    fn solve_norm_sat_batch_auto_matches_cpu_100_percent() {
        let mut probs = Vec::new();
        for n_atoms in [13u32, 24, 48, 64] {
            let mut extra = Vec::new();
            for i in 0..(n_atoms - 1) {
                extra.push(vec![(200 + i, true), (200 + i + 1, false)]);
            }
            probs.push(
                NormSatProblem::from_norm_pair(&[(200, false)], &[], &[], &[200 + n_atoms - 1], &extra)
                    .unwrap(),
            );
            probs.push(NormSatProblem::from_cnf(vec![vec![(300, false), (301, false)]]).unwrap());
        }
        let cpu_certs = solve_norm_sat_batch_cpu(&probs);
        let (auto_certs, _gpu_n, _be) = solve_norm_sat_batch_auto(&probs);
        assert_eq!(auto_certs, cpu_certs);
    }
}
