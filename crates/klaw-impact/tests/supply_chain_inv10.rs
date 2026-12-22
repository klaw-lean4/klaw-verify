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

fn unquote_yaml_scalar(raw: &str) -> String {
    let v = strip_yaml_node_props(raw.trim()).trim();
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let mut out = String::with_capacity(v.len() - 2);
        let mut chars = v[1..v.len() - 1].chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if let Some(nxt) = chars.next() {
                    out.push(nxt);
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

#[derive(Default, Debug)]
struct DepUpdateEntry {
    ecosystem: Option<String>,
    directory: Option<String>,
    target_branch: Option<String>,
    schedule_interval: Option<String>,
    open_pr_limit: Option<String>,
    commit_prefix: Option<String>,
    groups: BTreeMap<String, Vec<String>>,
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
                            *current_group = Some(gname);
                            *patterns_indent = None;
                        }
                        _ => errs.push(format!(
                            "dependabot.yml:{line_no}: malformed group header `{trimmed}`"
                        )),
                    }
                } else if let Some(gname) = current_group.clone() {
                    if patterns_indent.is_none() {
                        match split_yaml_kv(&trimmed) {
                            Some((k, v)) if k == "patterns" && v.is_empty() => {
                                *patterns_indent = Some(indent);
                            }
                            _ => errs.push(format!(
                                "dependabot.yml:{line_no}: expected `patterns:` under group `{gname}` (got `{trimmed}`)"
                            )),
                        }
                    } else if indent >= patterns_indent.unwrap() && trimmed.starts_with("- ") {
                        let pat = unquote_yaml_scalar(trimmed[2..].trim());
                        if !pat.is_empty() {
                            upd.groups.entry(gname).or_default().push(pat);
                        }
                    } else {
                        errs.push(format!(
                            "dependabot.yml:{line_no}: unexpected group pattern entry `{trimmed}`"
                        ));
                    }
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

#[derive(Debug)]
struct PendingCheckout {
    step_indent: usize,
    line_no: usize,
    saw_persist_false: bool,
}

fn finalize_checkout(name: &str, pending: &mut Option<PendingCheckout>, errs: &mut Vec<String>) {
    if let Some(pc) = pending.take().filter(|pc| !pc.saw_persist_false) {
        errs.push(format!(
            "{name}:{}: `actions/checkout` step missing `persist-credentials: false`",
            pc.line_no
        ));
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
    let mut in_block_scalar: Option<usize> = None;
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        if raw.contains('\t') {
            errs.push(format!("{rel}:{line_no}: tab indentation is forbidden"));
            continue;
        }
        let indent = raw.len() - raw.trim_start_matches(' ').len();
        if let Some(b_indent) = in_block_scalar {
            if raw.trim().is_empty() || indent > b_indent {
                continue;
            }
            in_block_scalar = None;
        }
        let clean = strip_yaml_comment(raw).trim_end();
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            continue;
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
        let mut line_kvs = Vec::new();
        let mut starts_block = false;
        if cur.starts_with('{') {
            collect_yaml_flow_kvs(cur, &rel, line_no, &mut line_kvs, errs);
        } else if let Some((k, v)) = split_yaml_kv(cur) {
            if v.starts_with('{') {
                collect_yaml_flow_kvs(&v, &rel, line_no, &mut line_kvs, errs);
            } else if k != "uses" && k != "image" && (v.starts_with('|') || v.starts_with('>')) {
                starts_block = true;
            }
            line_kvs.insert(0, (k, v));
        }
        for (k, v) in line_kvs {
            if k == "uses" {
                verify_uses_target(root, &rel, line_no, &v, visited, errs);
            } else if k == "image" {
                let img = unquote_yaml_scalar(&v);
                if img != "docker" && !img.starts_with("Dockerfile") && !is_digest_pinned_image(&v)
                {
                    errs.push(format!(
                        "{rel}:{line_no}: unpinned container/service image `{img}` (expected `@sha256:<64-hex>`)"
                    ));
                }
            }
        }
        if starts_block {
            in_block_scalar = Some(indent);
        }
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
    let target = unquote_yaml_scalar(raw_val);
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
        let local_path = root.join(target.trim_start_matches("./"));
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
        Some((act, sha)) if act.contains('/') && is_lower_hex_40(sha) => act == "actions/checkout",
        _ => {
            errs.push(format!(
                "{name}:{line_no}: unpinned action `{target}` (expected 40-char lowercase SHA)"
            ));
            act_is_checkout(&target)
        }
    }
}

fn act_is_checkout(target: &str) -> bool {
    target == "actions/checkout" || target.starts_with("actions/checkout@")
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
fn has_secrets_context_ref(clean_line: &str) -> bool {
    let bytes = clean_line.as_bytes();
    let mut i = 0usize;
    while i + 8 <= bytes.len() {
        if &bytes[i..i + 7] == b"secrets" {
            let prev_ok = i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'_' | b'-'));
            if prev_ok {
                let mut j = i + 7;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && matches!(bytes[j], b'.' | b'[') {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn split_shell_commands(clean_line: &str) -> Result<Vec<(Vec<String>, bool)>, String> {
    let trimmed = clean_line.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    if trimmed.ends_with('\\') {
        return Err("backslash line continuation in shell command is not allowed".into());
    }
    let mut cmds: Vec<(Vec<String>, bool)> = Vec::new();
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
                    cmds.push((std::mem::take(&mut cur_toks), false));
                }
            }
            '&' => {
                if chars.peek() == Some(&'&') {
                    let _ = chars.next();
                }
                if in_tok {
                    cur_toks.push(std::mem::take(&mut cur_tok));
                    in_tok = false;
                }
                if !cur_toks.is_empty() {
                    cmds.push((std::mem::take(&mut cur_toks), false));
                }
            }
            '|' => {
                let is_or = if chars.peek() == Some(&'|') {
                    let _ = chars.next();
                    true
                } else {
                    false
                };
                if in_tok {
                    cur_toks.push(std::mem::take(&mut cur_tok));
                    in_tok = false;
                }
                if !cur_toks.is_empty() {
                    cmds.push((std::mem::take(&mut cur_toks), is_or));
                }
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
        cmds.push((cur_toks, false));
    }
    Ok(cmds)
}

fn audit_ci_run_script_line(
    name: &str,
    line_no: usize,
    raw_line: &str,
    saw_klaw_gov_rev: &mut bool,
    saw_klaw_gov_supply_chain: &mut bool,
    errs: &mut Vec<String>,
) {
    let clean = strip_yaml_comment(raw_line).trim();
    if clean.is_empty() {
        return;
    }
    let cmds = match split_shell_commands(clean) {
        Ok(c) => c,
        Err(msg) => {
            if clean.contains("klaw-gov") {
                errs.push(format!(
                    "{name}:{line_no}: malformed `klaw-gov` shell line: {msg}"
                ));
            }
            return;
        }
    };
    for (raw_words, followed_by_or) in cmds {
        let mut idx = 0usize;
        while idx < raw_words.len() {
            let w = raw_words[idx].as_str();
            if matches!(w, "then" | "else" | "do")
                || (w.contains('=') && !w.starts_with('-') && w != "=")
            {
                idx += 1;
            } else {
                break;
            }
        }
        let words = &raw_words[idx..];
        if words.is_empty() {
            continue;
        }
        if words[0] == "cargo"
            && words.get(1).map(String::as_str) == Some("install")
            && words.iter().any(|w| w == "klaw-gov")
        {
            let has_locked = words.iter().any(|w| w == "--locked");
            let has_mutable_ref = words.iter().any(|w| {
                w == "--tag"
                    || w == "--branch"
                    || w.starts_with("--tag=")
                    || w.starts_with("--branch=")
            });
            let git_ok = words.windows(2).any(|pair| {
                pair[0] == "--git"
                    && matches!(
                        pair[1].as_str(),
                        "https://github.com/klaw-lean4/klaw-spec"
                            | "https://github.com/klaw-lean4/klaw-spec.git"
                    )
            });
            let rev_ok = words
                .windows(2)
                .any(|pair| pair[0] == "--rev" && is_lower_hex_40(&pair[1]));
            if has_locked && !has_mutable_ref && git_ok && rev_ok && !followed_by_or {
                *saw_klaw_gov_rev = true;
            } else {
                errs.push(format!(
                    "{name}:{line_no}: `cargo install ... klaw-gov` must pin `--locked --git https://github.com/klaw-lean4/klaw-spec --rev <40-hex>` without `--tag`/`--branch`/`||`"
                ));
            }
        } else if words[0] == "klaw-gov"
            && words.get(1).map(String::as_str) == Some("supply-chain-check")
        {
            let root_ok = words
                .windows(2)
                .any(|pair| pair[0] == "--root" && pair[1] == ".");
            if root_ok && !followed_by_or {
                *saw_klaw_gov_supply_chain = true;
            } else {
                errs.push(format!(
                    "{name}:{line_no}: `klaw-gov supply-chain-check` must pass `--root .` without `||` fallback"
                ));
            }
        }
    }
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

fn audit_supply_chain(root: &Path) -> Vec<String> {
    let mut errs = Vec::new();
    let mut visited_local_actions = BTreeSet::new();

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
        let text = fs::read_to_string(wf).unwrap_or_default();
        let mut saw_top_perm = false;
        let mut in_top_perm = false;
        let mut top_contents_read = false;
        let mut in_on_block = false;
        let mut saw_pr_trigger = false;
        let mut saw_self_hosted = false;
        let mut saw_dynamic_runs_on = false;
        let mut in_block_scalar: Option<(usize, bool)> = None;
        let mut container_or_services_indent: Option<usize> = None;
        let mut pending_checkout: Option<PendingCheckout> = None;
        let mut uses_count = 0usize;
        let mut saw_klaw_gov_rev = false;
        let mut saw_klaw_gov_supply_chain = false;

        for (idx, raw) in text.lines().enumerate() {
            let line_no = idx + 1;
            if raw.contains('\t') {
                errs.push(format!("{name}:{line_no}: tab indentation is forbidden"));
                continue;
            }
            let indent = raw.len() - raw.trim_start_matches(' ').len();
            if let Some((b_indent, is_run_block)) = in_block_scalar {
                if raw.trim().is_empty() || indent > b_indent {
                    let clean_bs = strip_yaml_comment(raw).trim();
                    if has_secrets_context_ref(clean_bs) {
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
                            &mut saw_klaw_gov_supply_chain,
                            &mut errs,
                        );
                    }
                    continue;
                }
                in_block_scalar = None;
            }
            let clean = strip_yaml_comment(raw).trim_end();
            let trimmed = clean.trim();
            if trimmed.is_empty() {
                continue;
            }
            if has_secrets_context_ref(trimmed) {
                errs.push(format!(
                    "{name}:{line_no}: `secrets.*` reference is forbidden in workflows"
                ));
            }
            if trimmed.to_ascii_lowercase().contains("self-hosted") {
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
            if let Some(pc) = &pending_checkout {
                if indent < pc.step_indent
                    || (indent == pc.step_indent && (trimmed == "-" || trimmed.starts_with("- ")))
                {
                    finalize_checkout(&name, &mut pending_checkout, &mut errs);
                }
            }

            if indent == 0 {
                in_on_block = false;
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
            if cur.starts_with('{') {
                if is_step_dash {
                    errs.push(format!(
                        "{name}:{line_no}: flow-mapping step `{cur}` is not allowed in workflows"
                    ));
                }
                collect_yaml_flow_kvs(cur, &name, line_no, &mut line_kvs, &mut errs);
            } else if let Some((k, v)) = split_yaml_kv(cur) {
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
                    collect_yaml_flow_kvs(&v, &name, line_no, &mut line_kvs, &mut errs);
                } else if k != "permissions"
                    && k != "uses"
                    && k != "container"
                    && k != "image"
                    && (v.starts_with('|') || v.starts_with('>'))
                {
                    if k == "run" && v.starts_with('>') {
                        errs.push(format!(
                            "{name}:{line_no}: folded block-scalar `run: {v}` is forbidden"
                        ));
                    }
                    starts_block_scalar = Some(k == "run");
                }
                line_kvs.insert(0, (k, v));
            } else if in_on_block && cur == "pull_request_target" {
                saw_pr_trigger = true;
                errs.push(format!(
                    "{name}:{line_no}: `pull_request_target` trigger is forbidden"
                ));
            } else if in_on_block && cur == "pull_request" {
                saw_pr_trigger = true;
            }

            for (k, v) in line_kvs {
                if indent == 0 && k == "on" {
                    in_on_block = true;
                    if v.contains("pull_request_target") {
                        saw_pr_trigger = true;
                        errs.push(format!(
                            "{name}:{line_no}: `pull_request_target` trigger is forbidden"
                        ));
                    } else if v.contains("pull_request") {
                        saw_pr_trigger = true;
                    }
                } else if in_on_block && k == "pull_request_target" {
                    saw_pr_trigger = true;
                    errs.push(format!(
                        "{name}:{line_no}: `pull_request_target` trigger is forbidden"
                    ));
                } else if in_on_block && k == "pull_request" {
                    saw_pr_trigger = true;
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

                if k == "runs-on" {
                    if v.to_ascii_lowercase().contains("self-hosted") {
                        saw_self_hosted = true;
                    }
                    if v.contains("${{") {
                        saw_dynamic_runs_on = true;
                    }
                }
                if k == "run" && !v.is_empty() && !v.starts_with('|') && !v.starts_with('>') {
                    let u_run = unquote_yaml_scalar(&v);
                    audit_ci_run_script_line(
                        &name,
                        line_no,
                        &u_run,
                        &mut saw_klaw_gov_rev,
                        &mut saw_klaw_gov_supply_chain,
                        &mut errs,
                    );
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
                    let is_checkout = verify_uses_target(
                        root,
                        &name,
                        line_no,
                        &v,
                        &mut visited_local_actions,
                        &mut errs,
                    );
                    if is_checkout {
                        finalize_checkout(&name, &mut pending_checkout, &mut errs);
                        pending_checkout = Some(PendingCheckout {
                            step_indent: indent,
                            line_no,
                            saw_persist_false: false,
                        });
                    }
                } else if k == "persist-credentials" {
                    if let Some(pc) = &mut pending_checkout {
                        if v.trim() == "false" {
                            pc.saw_persist_false = true;
                        } else {
                            errs.push(format!(
                                "{name}:{line_no}: `actions/checkout` must set boolean `persist-credentials: false` (got `{v}`)"
                            ));
                        }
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

            if let Some(is_run) = starts_block_scalar {
                in_block_scalar = Some((indent, is_run));
            }
        }

        finalize_checkout(&name, &mut pending_checkout, &mut errs);

        if !saw_top_perm || !top_contents_read {
            errs.push(format!(
                "{name}: missing top-level `permissions: contents: read`"
            ));
        }
        if uses_count == 0 {
            errs.push(format!("{name}: zero `uses:` steps"));
        }
        if (name == "gpu-parity.yml" || saw_self_hosted || saw_dynamic_runs_on) && saw_pr_trigger {
            errs.push(format!(
                "{name}: self-hosted or dynamic-runner workflow must never define `pull_request` or `pull_request_target` triggers"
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
            "--rev 662aeca7c09b88cadb21157d9b7e4ab3e4783b8c",
            "--tag v0.1.0",
            1,
        )
        .replacen(
            "klaw-gov supply-chain-check --root .",
            "echo \"klaw-gov supply-chain-check\" # klaw-gov --rev 662aeca7c09b88cadb21157d9b7e4ab3e4783b8c --locked",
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
    let dep_limit_3 = dep.replace("open-pull-requests-limit: 5", "open-pull-requests-limit: 3");
    assert_ne!(dep_limit_3, dep);
    fs::write(p3.join(".github/dependabot.yml"), &dep_limit_3).unwrap();
    let e_limit_ok = audit_supply_chain(&p3);
    assert!(
        e_limit_ok.is_empty(),
        "allowed open-pull-requests-limit 3 must pass audit: {e_limit_ok:#?}"
    );

    // POS 4: 루트 `[patch]`/`[replace]`, `.cargo/config.toml` source replacement, 가변 git `branch`,
    //        와일드카드 버전, `[profile.release]` 산술 검사 약화 차단
    let p4 = tmp_base.join("pos_root_and_cargo_config");
    copy_fixture(&real_root, &p4);
    let root_orig = fs::read_to_string(p4.join("Cargo.toml")).unwrap();
    for bad_root in [
        format!("{root_orig}\n[patch.crates-io]\nserde = {{ path = \"../evil-serde\" }}\n"),
        format!("{root_orig}\n[\"patch\".\"crates-io\"]\nserde = {{ path = \"../evil-serde\" }}\n"),
        format!("{root_orig}\n[replace]\n\"serde:1.0.0\" = {{ git = \"https://example.com/serde\", tag = \"v1\" }}\n"),
        root_orig.replacen("tag = \"v0.1.1\"", "branch = \"develop\"", 1),
        root_orig.replacen("tag = \"v0.1.1\"", "version = \"0.1\"", 1),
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
