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
pub mod unit_cas;

use sha2::{Digest, Sha256};

/// 버전 해시 형식 표지. #103(no_sem_paras 게이트)과 #19(파일 경계 프레이밍,
/// `_meta.rows_sha256`)가 모두 들어가 형식을 올렸다: 옛 캐시는 버전 불일치로
/// 전면 무효화된다(과잉 무효화 허용).
pub const SEM_FORMAT: &[u8] = b"sem-format-5";

/// 법령 id 는 출력 디렉터리의 파일 이름(`sem/<id>.jsonl`, `sem/_rec/<id>.pkl`)이 된다.
/// 경로를 벗어나는 id 는 오류로 막는다 (#760).
/// Windows 파일명 경계도 막는다 (#19): 예약 이름·금지 문자·끝점·앞뒤 공백은
/// Windows 가 거부하거나 잘라내 다른 id 의 파일과 충돌하고, 긴 id 는
/// `<id>.jsonl` 이 파일명 255바이트 상한을 넘어 쓰기가 실패한다.
/// 대소문자 무시 파일시스템에서 `ABC`/`abc` 가 충돌하는 것은 id 집합 수준
/// 검사가 필요해 여기서 막지 못한다 (잔여).
pub fn check_law_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("법령 id 가 비어 있습니다".into());
    }
    if id == "." || id == ".." {
        return Err(format!("법령 id 가 경로로 쓰일 수 없습니다: {id:?}"));
    }
    if id != id.trim() || id.ends_with('.') {
        return Err(format!("법령 id 에 앞뒤 공백이나 끝점이 있습니다: {id:?}"));
    }
    // `<id>.jsonl`(확장자 6바이트)이 파일명 255바이트 상한을 넘지 않게 한다.
    if id.len() > 249 {
        return Err(format!(
            "법령 id 가 너무 깁니다 ({}바이트, 상한 249바이트): {id:?}",
            id.len()
        ));
    }
    for c in id.chars() {
        if c == '/' || c == '\\' || c == '\0' || c.is_control() {
            return Err(format!(
                "법령 id 에 경로 구분자나 제어 문자가 있습니다: {id:?}"
            ));
        }
        if matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
            return Err(format!("법령 id 에 파일명 금지 문자가 있습니다: {id:?}"));
        }
    }
    // Windows 예약 이름은 확장자가 붙어도(`con.txt`) 예약으로 취급된다.
    let stem = id.split('.').next().unwrap_or(id);
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.len() == 4
            && upper.as_bytes()[3].is_ascii_digit()
            && upper.as_bytes()[3] != b'0');
    if reserved {
        return Err(format!("법령 id 가 Windows 예약 이름입니다: {id:?}"));
    }
    Ok(())
}

/// `(code_ver, rules_ver)` 2축 버전 문자열(`"code::rules"`)을 검증해 조립한다 (`#37`).
/// 빈 축이나 구분자(`::`)가 포함된 축은 거부한다.
pub fn two_axis_version(code_ver: &str, rules_ver: &str) -> Result<String, String> {
    if code_ver.is_empty() || rules_ver.is_empty() {
        return Err("2축 버전의 code_ver 와 rules_ver 는 비어 있을 수 없습니다".into());
    }
    if code_ver.contains("::") || rules_ver.contains("::") {
        return Err("2축 버전의 각 축에는 '::' 구분자를 포함할 수 없습니다".into());
    }
    Ok(format!("{code_ver}::{rules_ver}"))
}

/// 길이 프레임으로 한 칸을 해시에 넣는다: 경계 없는 이어붙임은 바이트를
/// 칸 사이로 옮겨도 같은 해시가 되는 과소 무효화다 (#19).
fn framed(h: &mut Sha256, tag: &[u8], bytes: &[u8]) {
    h.update((tag.len() as u64).to_le_bytes());
    h.update(tag);
    h.update((bytes.len() as u64).to_le_bytes());
    h.update(bytes);
}

pub fn version_from_dir(ksem_dir: &std::path::Path) -> std::io::Result<String> {
    let mut h = Sha256::new();
    framed(
        &mut h,
        b"ksem.py",
        &std::fs::read(ksem_dir.join("ksem.py"))?,
    );
    // 없는 것(NotFound)과 읽지 못하는 것(권한 등)을 구분한다: 뒤엣것은 캐시 버전을 조용히 바꾼다 (#760).
    // 부재와 빈 파일도 구분한다: 둘 다 아무것도 넣지 않으면 같은 버전이 된다 (#19).
    match std::fs::read(ksem_dir.join("_ksem_fast.c")) {
        Ok(b) => framed(&mut h, b"_ksem_fast.c:present", &b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // 깨진 심볼릭 링크는 부재가 아니라 설정 오류다 (PR #114 nb-2).
            if std::fs::symlink_metadata(ksem_dir.join("_ksem_fast.c")).is_ok() {
                return Err(e);
            }
            framed(&mut h, b"_ksem_fast.c:absent", &[])
        }
        Err(e) => return Err(e),
    }
    framed(&mut h, b"sem-format", SEM_FORMAT);
    let code_hex = h
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()[..16]
        .to_string();
    // 지식베이스 용어 표가 비어 있으면 단일 16자리 해시를 유지해 Python↔Rust 캐시 동치를 보존하고(#368),
    // 활성 규칙 바이트가 있을 때는 `code_ver::rules_ver` 2축 버전을 방출한다(#37).
    if let Some(kb) = ksem_front::kterm::active_rules_bytes() {
        let rules_hex = rules_ver_from_kb_bytes(&kb);
        return Ok(format!("{code_hex}::{rules_hex}"));
    }
    Ok(code_hex)
}

/// 활성 지식베이스 용어 규칙 바이트(`kb_term_rules.json`)에서 결정적 16자 `rules_ver` 해시를 계산한다 (#37).
pub fn rules_ver_from_kb_bytes(kb: &[u8]) -> String {
    let mut rh = Sha256::new();
    rh.update(b":kb-term:");
    rh.update(kb);
    rh.finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>()[..16]
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::check_law_id;

    #[test]
    fn check_law_id_rejects_windows_filename_boundaries() {
        // Windows 예약 이름 (대소문자 무시, 확장자 붙은 형태 포함)
        for id in [
            "CON", "con.txt", "PRN", "AUX", "NUL", "COM1", "com9.log", "LPT1", "lpt9",
        ] {
            assert!(
                check_law_id(id).is_err(),
                "reserved name must be rejected: {id:?}"
            );
        }
        // Windows 금지 문자
        for id in ["a<b", "a>b", "a:b", "a\"b", "a|b", "a?b", "a*b"] {
            assert!(
                check_law_id(id).is_err(),
                "forbidden char must be rejected: {id:?}"
            );
        }
        // 끝점·앞뒤 공백 (Windows가 잘라내 다른 파일과 충돌)
        for id in ["abc.", " abc", "abc "] {
            assert!(
                check_law_id(id).is_err(),
                "trailing dot/space must be rejected: {id:?}"
            );
        }
        // 길이 상한: <id>.jsonl 이 파일명 255바이트를 넘으면 거부 (id 250바이트)
        assert!(check_law_id(&"a".repeat(250)).is_err());
        // 기존 거부 유지
        for id in ["", ".", "..", "a/b", "a\\b"] {
            assert!(check_law_id(id).is_err(), "must stay rejected: {id:?}");
        }
    }

    #[test]
    fn check_law_id_accepts_real_and_boundary_ids() {
        for id in ["000001", "B1_LAW", "abc.def", "CONSOLE", "com10", "a b"] {
            assert!(check_law_id(id).is_ok(), "must be accepted: {id:?}");
        }
        // 경계: id 249바이트 + ".jsonl"(6) = 255바이트까지 허용
        assert!(check_law_id(&"a".repeat(249)).is_ok());
    }

    // -- #231 validNB③: 생존 뮤테이션 4종을 테스트로 고정한다. ----------------
    // 아래 각 테스트는 해당 뮤테이션을 하나만 되돌렸을 때 반드시 실패해야 한다.

    // M08 `|| c.is_control()` 제거 — 제어 문자 음성이 사라진다.
    // 제어 문자는 id 중간에 넣는다(앞뒤 공백은 `id != id.trim()` 가 먼저 잡지만
    // U+0001·U+0007 같은 제어 문자는 trim 대상이 아니다).
    #[test]
    fn check_law_id_rejects_interior_control_chars() {
        for id in [
            "a\u{0}b", "a\u{1}b", "a\u{7}b", "a\u{1f}b", "a\u{7f}b", "a\u{85}b",
        ] {
            let e = check_law_id(id).expect_err("제어 문자가 있는 id 는 거부해야 한다");
            assert!(e.contains("제어 문자"), "{id:?}: {e}");
        }
    }

    // M11 `!= b'0'` 제거 — COM0·LPT0 까지 예약 이름으로 오인해 거부한다.
    #[test]
    fn check_law_id_allows_com0_and_lpt0() {
        for id in ["COM0", "com0", "LPT0", "lpt0", "CoM0"] {
            check_law_id(id).unwrap_or_else(|e| panic!("{id:?} 는 허용이어야 한다: {e}"));
        }
    }

    // M12 `is_ascii_digit()` -> true — COMx·LPTx (4바이트) 까지 거부한다.
    #[test]
    fn check_law_id_allows_com_lpt_with_non_digit_tail() {
        for id in ["COMP", "comp", "LPTX", "COM_", "LPT-"] {
            check_law_id(id).unwrap_or_else(|e| panic!("{id:?} 는 허용이어야 한다: {e}"));
        }
    }

    // M15 `len()` -> `chars().count()` — 바이트 상한이 문자 수 상한으로 바뀌어도
    // ASCII 경계 테스트(249/250)는 모두 통과한다. 비ASCII 경계로 고정한다.
    #[test]
    fn check_law_id_length_limit_counts_bytes_not_chars() {
        // "가" 는 3바이트: 83자 = 249바이트(허용), 84자 = 252바이트(거부).
        let at_limit = "가".repeat(83);
        assert_eq!(at_limit.len(), 249);
        check_law_id(&at_limit).unwrap_or_else(|e| panic!("249바이트는 허용이어야 한다: {e}"));
        let over = "가".repeat(84);
        assert_eq!(over.len(), 252);
        let e = check_law_id(&over).expect_err("252바이트는 249바이트 상한을 넘는다");
        assert!(e.contains("249바이트"), "{e}");
        // 이모지(4바이트)로 다른 코드포인트 폭에서도 같은 경계를 확인한다.
        check_law_id(&"😀".repeat(62)).unwrap_or_else(|e| panic!("248바이트는 허용: {e}"));
        check_law_id(&"😀".repeat(63)).expect_err("252바이트는 거부해야 한다");
    }
}
