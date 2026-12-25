//! `klaw-gpu`: 네이티브 `CUDA` · `ROCm/HIP` 및 범용 `wgpu`/Vulkan 기반 비트-차트 Earley·명사구 CYK·
//! 64-원자 규범 SAT 배치 커널과 정규 순서(canonical replay) 공유 포리스트(`Dag`) 복원기 (`#456`).
//!
//! 비협상 불변식:
//! - GPU 커널 내 부동소수점·순서 비결정적 원자적 큐 삽입 0건 (`u32`/`u64` 비트 연산만 사용).
//! - CPU `ksem-earley`, `klaw-knp`, `klaw-norm::cert` 와 `parsed()`, `best_prefix()`, `extract_dag()`
//!   노드 번호 및 `SatWitness`/`UnsatRes` 인증서가 모든 백엔드(`CUDA`, `ROCm`, `wgpu`)에서 100% 일치.
//! - GPU 어댑터가 없거나 `KLAW_GPU_FORCE_CPU=1` 이면 결정적 CPU 폴백으로 동일 결과를 반환.

pub mod cuda;
pub mod cyk;
pub mod device;
pub mod earley;
pub mod norm_sat;
pub mod remote;
pub mod rocm;
pub mod wire;

pub use cyk::{cyk_parse_batch, CykBackend};
pub use device::{
    global_gpu_context, release_global_gpu_context, GpuBackendKind, GpuContext,
};
pub use earley::{
    earley_parse_batch, earley_parse_wire_req, earley_parse_wire_req_with_backends,
    lattice_to_pos_masks, EarleyBackend, EarleyOutcome,
};
pub use ksem_earley::{Grammar, Limits, Rule};
pub use klaw_norm::cert::{
    BatchNormSatReq, BatchNormSatResp, NormSatCert, NormSatProblem, SatWitness, UnsatRes,
    KNR1_MAGIC, KNS1_MAGIC, MAX_NORM_SAT_ATOMS,
};
pub use norm_sat::{norm_sat_solve_batch, norm_sat_solve_wire_req, NormSatBackend};
pub use wire::{
    decode_earley_job_payload, decode_grammar, encode_grammar, grammar_sha256, BatchEarleyReq,
    BatchEarleyResp, BucketLen, EarleyItemResp, EarleyJobPayload, EarleyPayloadError, WireError,
    KEB1_MAGIC, KEB2_MAGIC, KER1_MAGIC, KGR1_MAGIC,
};

use std::sync::Once;

/// Logs the first GPU chunk error for one call site before the affected chunk is
/// routed to the deterministic CPU fallback. Returns `true` only for the first
/// error at that site so batch loops do not flood stderr.
pub(crate) fn warn_gpu_fallback_once(once: &'static Once, site: &str, err: &str) -> bool {
    let mut logged = false;
    once.call_once(|| {
        eprintln!(
            "klaw-gpu warning: {site} GPU chunk failed ({err}); falling back to deterministic CPU for this chunk (further {site} warnings suppressed)"
        );
        logged = true;
    });
    logged
}

#[cfg(test)]
mod tests {
    use super::warn_gpu_fallback_once;
    use std::sync::Once;

    #[test]
    fn gpu_fallback_warning_is_logged_once_per_site() {
        static ONCE: Once = Once::new();
        assert!(
            warn_gpu_fallback_once(&ONCE, "test_site", "simulated poll failure"),
            "first error at a site must be logged"
        );
        assert!(
            !warn_gpu_fallback_once(&ONCE, "test_site", "simulated poll failure"),
            "repeated errors at the same site must be suppressed"
        );
    }
}
