use std::collections::BTreeSet;

fn match_raw_string(bytes: &[u8], i: usize) -> Option<usize> {
    let mut j = i;
    if bytes[j] == b'b' || bytes[j] == b'c' {
        j += 1;
        if j >= bytes.len() {
            return None;
        }
    }
    if bytes[j] != b'r' {
        return None;
    }
    j += 1;
    let mut hashes = 0usize;
    while j < bytes.len() && bytes[j] == b'#' {
        hashes += 1;
        j += 1;
    }
    if j >= bytes.len() || bytes[j] != b'"' {
        return None;
    }
    j += 1;
    while j < bytes.len() {
        if bytes[j] == b'"' {
            let mut ok = true;
            for k in 0..hashes {
                if j + 1 + k >= bytes.len() || bytes[j + 1 + k] != b'#' {
                    ok = false;
                    break;
                }
            }
            if ok {
                return Some(j + 1 + hashes);
            }
        }
        j += 1;
    }
    Some(bytes.len())
}

fn match_char_literal(bytes: &[u8], i: usize) -> Option<usize> {
    if i + 2 >= bytes.len() || bytes[i] != b'\'' {
        return None;
    }
    if bytes[i + 1] == b'\\' {
        let mut j = i + 2;
        while j < bytes.len() && j <= i + 16 {
            if bytes[j] == b'\'' {
                return Some(j + 1);
            }
            if bytes[j] == b'\n' || bytes[j] == b'\r' {
                return None;
            }
            j += 1;
        }
        None
    } else {
        let s = std::str::from_utf8(&bytes[i + 1..]).ok()?;
        let ch = s.chars().next()?;
        if ch == '\'' || ch == '\n' || ch == '\r' {
            return None;
        }
        let after = i + 1 + ch.len_utf8();
        if after < bytes.len() && bytes[after] == b'\'' {
            Some(after + 1)
        } else {
            None
        }
    }
}

/// `normalize_rust_tokens` 출력에서 문자열·원시 문자열·문자 리터럴 내부 공백을 분리하지 않고
/// 각 리터럴을 단일 토큰 슬라이스로 보존해 분할한다 (`#51` N3).
fn split_norm_rust_tokens(s: &str) -> Vec<&str> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = match s[i..].chars().next() {
            Some(c) => c,
            None => break,
        };
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        let start = i;
        if let Some(end) = match_raw_string(bytes, i) {
            out.push(&s[start..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
            if let Some(end) = match_char_literal(bytes, i + 1) {
                out.push(&s[start..end]);
                i = end;
                continue;
            }
        }
        if bytes[i] == b'"'
            || ((bytes[i] == b'b' || bytes[i] == b'c')
                && i + 1 < bytes.len()
                && bytes[i + 1] == b'"')
        {
            if bytes[i] != b'"' {
                i += 1;
            }
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 1;
                    if i < bytes.len() {
                        if let Some(esc) = s[i..].chars().next() {
                            i += esc.len_utf8();
                        }
                    }
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else if let Some(c) = s[i..].chars().next() {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            out.push(&s[start..i]);
            continue;
        }
        if bytes[i] == b'\'' {
            if let Some(end) = match_char_literal(bytes, i) {
                out.push(&s[start..end]);
                i = end;
                continue;
            }
        }
        while i < bytes.len() {
            if let Some(c) = s[i..].chars().next() {
                if c.is_whitespace() {
                    break;
                }
                i += c.len_utf8();
            } else {
                break;
            }
        }
        out.push(&s[start..i]);
    }
    out
}

/// 정규화된 Rust 토큰 스트림(`#[cfg(test)]`·주석 제거 완료)에서
/// `crate::...` 또는 `super::...` 형태의 직접 서브패스 코드 참조를 추출한다 (`#51`).
///
/// - 직접 경로: `crate :: ktax`, `super :: khours :: run`, `crate :: self :: ktax`
/// - 그룹 임포트: `use crate :: { #[cfg(any(unix, windows))] ktax :: { krw , NUMK } , self :: { kmirror } };`
///   (항목 머리 `#[...]` 속성 건너뜀, 공백 포함 문자열/문자 리터럴 단일 토큰 보존, 괄호/대괄호 내부 쉼표 무시, `self::{...}` 중첩 루트 그룹 추적)
/// - 글로브 임포트: `use crate :: *;` 또는 `use crate :: { * , ... };` 발견 시
///   과소 무효화 방지를 위해 자기 자신을 제외한 모든 서브패스를 보수적으로 의존 집합에 포함한다 (`INV-03`).
pub fn detect_direct_subpass_deps(
    norm_tokens: &str,
    self_mod: &str,
    known_mods: &[&str],
) -> BTreeSet<String> {
    let toks: Vec<&str> = split_norm_rust_tokens(norm_tokens);
    let mut deps = BTreeSet::new();
    let insert_all_siblings = |deps: &mut BTreeSet<String>| {
        for &m in known_mods {
            if m != self_mod {
                deps.insert(m.to_string());
            }
        }
    };

    let mut i = 0usize;
    while i + 2 < toks.len() {
        if (toks[i] == "crate" || toks[i] == "super") && toks[i + 1] == "::" {
            let mut k = i + 2;
            while k + 1 < toks.len()
                && (toks[k] == "self" || toks[k] == "super")
                && toks[k + 1] == "::"
            {
                k += 2;
            }
            if k >= toks.len() {
                break;
            }
            let head = toks[k];
            if head == "*" {
                insert_all_siblings(&mut deps);
                i = k + 1;
                continue;
            } else if head == "{" {
                let mut group_is_root: Vec<bool> = vec![true];
                let mut paren_depth = 0usize;
                let mut bracket_depth = 0usize;
                let mut at_item_head = true;
                let mut j = k + 1;
                while j < toks.len() && !group_is_root.is_empty() {
                    let is_root = *group_is_root.last().unwrap_or(&false);
                    let tok = toks[j];
                    if is_root
                        && paren_depth == 0
                        && bracket_depth == 0
                        && at_item_head
                        && tok == "#"
                    {
                        j += 1;
                        if j < toks.len() && toks[j] == "!" {
                            j += 1;
                        }
                        if j < toks.len() && toks[j] == "[" {
                            let mut attr_b = 1usize;
                            j += 1;
                            while j < toks.len() && attr_b > 0 {
                                match toks[j] {
                                    "[" => attr_b += 1,
                                    "]" => attr_b -= 1,
                                    _ => {}
                                }
                                j += 1;
                            }
                        }
                        // 속성 건너뛴 직후 여전히 항목 머리 유지
                        continue;
                    }
                    match tok {
                        "(" => {
                            paren_depth += 1;
                        }
                        ")" => {
                            paren_depth = paren_depth.saturating_sub(1);
                        }
                        "[" => {
                            bracket_depth += 1;
                        }
                        "]" => {
                            bracket_depth = bracket_depth.saturating_sub(1);
                        }
                        "{" => {
                            group_is_root.push(false);
                            at_item_head = false;
                        }
                        "}" => {
                            group_is_root.pop();
                            at_item_head = false;
                        }
                        "," if is_root && paren_depth == 0 && bracket_depth == 0 => {
                            at_item_head = true;
                        }
                        "*" if is_root
                            && paren_depth == 0
                            && bracket_depth == 0
                            && at_item_head =>
                        {
                            insert_all_siblings(&mut deps);
                            at_item_head = false;
                        }
                        "self"
                            if is_root
                                && paren_depth == 0
                                && bracket_depth == 0
                                && at_item_head =>
                        {
                            if j + 2 < toks.len() && toks[j + 1] == "::" && toks[j + 2] == "{" {
                                group_is_root.push(true);
                                at_item_head = true;
                                j += 3;
                                continue;
                            } else if j + 1 < toks.len() && toks[j + 1] == "::" {
                                j += 2;
                                continue;
                            } else {
                                at_item_head = false;
                            }
                        }
                        cand if is_root
                            && paren_depth == 0
                            && bracket_depth == 0
                            && at_item_head =>
                        {
                            if cand != self_mod && known_mods.contains(&cand) {
                                deps.insert(cand.to_string());
                            }
                            at_item_head = false;
                        }
                        _ => {
                            if is_root && paren_depth == 0 && bracket_depth == 0 {
                                at_item_head = false;
                            }
                        }
                    }
                    j += 1;
                }
                i = j;
                continue;
            } else if head != self_mod && known_mods.contains(&head) {
                deps.insert(head.to_string());
            }
        }
        i += 1;
    }
    deps
}
