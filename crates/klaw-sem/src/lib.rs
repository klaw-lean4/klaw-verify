//! klaw-sem: 문장층 단계(`klawc.stage_sem`)의 이음을 Rust 로 옮긴 것 (#180).
//!
//! `ksemcheck.sem_law`(단위를 ksem 에 보내는 순서와 IR 줄 만들기), `_worker` 의 `sem/<id>.jsonl` 캐시,
//! `run_sem.absorb`(통계 합치기·샤드 쓰기), `coverage`, `delegation_chains`, `propagate_junyong`,
//! 그리고 `klawc.penalty_targets`. 문장 분석은 `ksem-front`, 레코드 추출은 `klaw-rec` 를 그대로 쓴다.
pub mod chains;
pub mod junyong;
pub mod manifest;
pub mod penalty;
pub mod pyjson;
pub mod sem;
pub mod total;

use sha2::{Digest, Sha256};

/// `ksemcheck.VERSION`: sha256(ksem.py + _ksem_fast.c(있으면) + SEM_FORMAT) 앞 16자리
pub const SEM_FORMAT: &[u8] = b"sem-format-3";

/// 법령 id 는 출력 디렉터리의 파일 이름(`sem/<id>.jsonl`, `sem/_rec/<id>.pkl`)이 된다.
/// 경로를 벗어나는 id 는 오류로 막는다 (#760).
pub fn check_law_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("법령 id 가 비어 있습니다".into());
    }
    if id == "." || id == ".." {
        return Err(format!("법령 id 가 경로로 쓰일 수 없습니다: {id:?}"));
    }
    for c in id.chars() {
        if c == '/' || c == '\\' || c == '\0' || c.is_control() {
            return Err(format!("법령 id 에 경로 구분자나 제어 문자가 있습니다: {id:?}"));
        }
    }
    Ok(())
}

pub fn version_from_dir(ksem_dir: &std::path::Path) -> std::io::Result<String> {
    let mut h = Sha256::new();
    h.update(std::fs::read(ksem_dir.join("ksem.py"))?);
    // 없는 것(NotFound)과 읽지 못하는 것(권한 등)을 구분한다: 뒤엣것은 캐시 버전을 조용히 바꾼다 (#760).
    match std::fs::read(ksem_dir.join("_ksem_fast.c")) {
        Ok(b) => h.update(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    h.update(SEM_FORMAT);
    // 지식베이스 용어 표가 비어 있으면 해시를 바꾸지 않아 Python↔Rust 캐시 동치를 유지한다(#368).
    if let Some(kb) = ksem_front::kterm::active_rules_bytes() {
        h.update(b":kb-term:");
        h.update(kb);
    }
    let d = h.finalize();
    Ok(d.iter().map(|b| format!("{b:02x}")).collect::<String>()[..16].to_string())
}
