//! Wiring guard for the GPU chunk fallback warning (validNB-1 follow-up).
//!
//! `warn_gpu_fallback_once` is only reached when a GPU chunk fails, which the
//! CPU-only CI `check` job never triggers. A mutation that replaced the call
//! in the `Err(err)` arm of `earley.rs` with a no-op therefore survived the
//! whole test suite (M9b). A naive source-text guard can still be fooled by a
//! comment left in place (`// call;` / `/* call; */`) or by wrapping the call
//! in a dead branch (`if false { call; }`), so this guard tokenizes the source
//! after stripping Rust comments (line comments and nested block comments) and
//! pins that the warning call is the first, unconditional statement of the
//! `Err(err)` arm, before the deterministic CPU fallback loop. Negative
//! controls (INV-10) cover dropped, commented-out (line / block / nested
//! block), dead-branch-wrapped and reordered calls.

const EARLEY_SRC: &str = include_str!("../src/earley.rs");
const WIRING: &str = "warn_gpu_fallback_once(&EARLEY_FALLBACK_WARN, \"earley\", &err);";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Tok {
    Ident(String),
    /// String/char/raw-string/number literal kept opaque, including delimiters.
    Lit(String),
    Punct(char),
}

impl Tok {
    fn is_ident(&self, name: &str) -> bool {
        matches!(self, Tok::Ident(x) if x == name)
    }
    fn is_punct(&self, want: char) -> bool {
        matches!(self, Tok::Punct(x) if *x == want)
    }
    fn is_lit(&self, want: &str) -> bool {
        matches!(self, Tok::Lit(x) if x == want)
    }
}

/// Strips Rust comments and tokenizes code. Comments (`//...`, nested
/// `/* ... */`) never produce tokens; string/char/raw-string literals stay
/// opaque so comment markers or braces inside them are not read as code.
fn tokenize(src: &str) -> Vec<Tok> {
    let bytes = src.as_bytes();
    let mut toks = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i] as char;

        if c.is_whitespace() {
            i += 1;
            continue;
        }

        // Line comment: `// ...` (also covers `///` and `//!` doc comments).
        if c == '/' && bytes.get(i + 1).copied() == Some(b'/') {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }

        // Block comment, nested as Rust allows: `/* outer /* inner */ still */`.
        if c == '/' && bytes.get(i + 1).copied() == Some(b'*') {
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && bytes.get(i + 1).copied() == Some(b'*') {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && bytes.get(i + 1).copied() == Some(b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        // Raw string literal: r"..." / r#"..."# / br#"..."# (a leading `b` is
        // tokenized as an identifier; the `r` part is handled here).
        if c == 'r' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] == b'#' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'"' {
                let hashes = j - (i + 1);
                let mut k = j + 1;
                let mut end = bytes.len();
                while k < bytes.len() {
                    if bytes[k] == b'"' {
                        let mut m = k + 1;
                        let mut seen = 0usize;
                        while seen < hashes && m < bytes.len() && bytes[m] == b'#' {
                            seen += 1;
                            m += 1;
                        }
                        if seen == hashes {
                            end = m;
                            break;
                        }
                    }
                    k += 1;
                }
                toks.push(Tok::Lit(src[i..end].to_string()));
                i = end;
                continue;
            }
        }

        // Normal string literal (a leading `b` is a separate identifier token).
        if c == '"' {
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j += 2;
                } else if bytes[j] == b'"' {
                    j += 1;
                    break;
                } else {
                    j += 1;
                }
            }
            let j = j.min(bytes.len());
            toks.push(Tok::Lit(src[i..j].to_string()));
            i = j;
            continue;
        }

        // Char literal vs lifetime: `'x'`, `'\n'`, `'\''` are literals, `'a` is a lifetime.
        if c == '\'' {
            if i + 2 < bytes.len() && bytes[i + 1] == b'\\' {
                let mut j = i + 3;
                while j < bytes.len() && bytes[j] != b'\'' {
                    j += 1;
                }
                let end = if j < bytes.len() { j + 1 } else { bytes.len() };
                toks.push(Tok::Lit(src[i..end].to_string()));
                i = end;
                continue;
            }
            if i + 2 < bytes.len() && bytes[i + 2] == b'\'' {
                toks.push(Tok::Lit(src[i..i + 3].to_string()));
                i += 3;
                continue;
            }
            toks.push(Tok::Punct('\''));
            i += 1;
            continue;
        }

        // Identifier (ASCII; non-ASCII bytes are consumed as identifier chars).
        if c.is_ascii_alphabetic() || c == '_' || !c.is_ascii() {
            let mut j = i;
            while j < bytes.len() {
                let ch = bytes[j] as char;
                if ch.is_ascii_alphanumeric() || ch == '_' || !ch.is_ascii() {
                    j += 1;
                } else {
                    break;
                }
            }
            toks.push(Tok::Ident(src[i..j].to_string()));
            i = j;
            continue;
        }

        // Numeric literal.
        if c.is_ascii_digit() {
            let mut j = i;
            while j < bytes.len() {
                let ch = bytes[j] as char;
                if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
                    j += 1;
                } else {
                    break;
                }
            }
            toks.push(Tok::Lit(src[i..j].to_string()));
            i = j;
            continue;
        }

        toks.push(Tok::Punct(c));
        i += 1;
    }
    toks
}

/// `static EARLEY_FALLBACK_WARN: Once = Once::new();`
fn has_site_once(toks: &[Tok]) -> bool {
    toks.windows(12).any(|w| {
        w[0].is_ident("static")
            && w[1].is_ident("EARLEY_FALLBACK_WARN")
            && w[2].is_punct(':')
            && w[3].is_ident("Once")
            && w[4].is_punct('=')
            && w[5].is_ident("Once")
            && w[6].is_punct(':')
            && w[7].is_punct(':')
            && w[8].is_ident("new")
            && w[9].is_punct('(')
            && w[10].is_punct(')')
            && w[11].is_punct(';')
    })
}

/// Locates the `Err(err) => { ... }` arm and returns the token range of its body.
fn find_err_arm(toks: &[Tok]) -> Option<(usize, usize)> {
    let mut k = 0usize;
    while k + 6 < toks.len() {
        if toks[k].is_ident("Err")
            && toks[k + 1].is_punct('(')
            && toks[k + 2].is_ident("err")
            && toks[k + 3].is_punct(')')
            && toks[k + 4].is_punct('=')
            && toks[k + 5].is_punct('>')
            && toks[k + 6].is_punct('{')
        {
            let open = k + 6;
            let mut depth = 0usize;
            for (j, t) in toks.iter().enumerate().skip(open) {
                if t.is_punct('{') {
                    depth += 1;
                } else if t.is_punct('}') {
                    depth -= 1;
                    if depth == 0 {
                        return Some((open + 1, j));
                    }
                }
            }
            return None;
        }
        k += 1;
    }
    None
}

/// `warn_gpu_fallback_once(&EARLEY_FALLBACK_WARN, "earley", &err);`
fn is_warn_call_at(toks: &[Tok], k: usize) -> bool {
    toks.len() >= k + 11
        && toks[k].is_ident("warn_gpu_fallback_once")
        && toks[k + 1].is_punct('(')
        && toks[k + 2].is_punct('&')
        && toks[k + 3].is_ident("EARLEY_FALLBACK_WARN")
        && toks[k + 4].is_punct(',')
        && toks[k + 5].is_lit("\"earley\"")
        && toks[k + 6].is_punct(',')
        && toks[k + 7].is_punct('&')
        && toks[k + 8].is_ident("err")
        && toks[k + 9].is_punct(')')
        && toks[k + 10].is_punct(';')
}

const WARN_CALL_LEN: usize = 11;

fn wiring_violations(source: &str) -> Vec<String> {
    let toks = tokenize(source);
    let mut errs = Vec::new();

    if !has_site_once(&toks) {
        errs.push(
            "missing per-site warning guard `static EARLEY_FALLBACK_WARN: Once = Once::new();` in code"
                .to_string(),
        );
    }

    let Some((body_start, body_end)) = find_err_arm(&toks) else {
        errs.push("earley.rs has no `Err(err) => { ... }` GPU chunk failure arm".to_string());
        return errs;
    };
    let body = &toks[body_start..body_end];

    // The warning call must be the *first* statement of the arm body: reached
    // unconditionally, not behind `if false` / `if (false)` / a nested block /
    // `#[cfg(...)]`, and not moved after the CPU fallback loop.
    let call_first = is_warn_call_at(body, 0);
    if !call_first {
        if (1..body.len()).any(|k| is_warn_call_at(body, k)) {
            errs.push(
                "`warn_gpu_fallback_once(&EARLEY_FALLBACK_WARN, \"earley\", &err);` must be the first unconditional statement of the `Err(err)` arm (not inside a conditional/dead branch or after the CPU fallback)"
                    .to_string(),
            );
        } else {
            errs.push(
                "`Err(err)` arm must call `warn_gpu_fallback_once(&EARLEY_FALLBACK_WARN, \"earley\", &err);` in code (not removed or commented out)"
                    .to_string(),
            );
        }
    }

    // After the warning call, the CPU fallback loop (`cpu_parse_one(`) must be
    // reached before the arm's trailing depth-0 `continue;`.
    let tail = if call_first {
        &body[WARN_CALL_LEN..]
    } else {
        body
    };
    let mut depth = 0usize;
    let mut continue_at = None;
    for (k, t) in tail.iter().enumerate() {
        if t.is_punct('{') {
            depth += 1;
        } else if t.is_punct('}') {
            depth = depth.saturating_sub(1);
        } else if depth == 0
            && t.is_ident("continue")
            && tail.get(k + 1).is_some_and(|n| n.is_punct(';'))
        {
            continue_at = Some(k);
            break;
        }
    }
    let Some(cont) = continue_at else {
        errs.push("`Err(err)` arm must `continue;` after the CPU fallback".to_string());
        return errs;
    };
    let has_cpu_fallback = tail[..cont]
        .windows(2)
        .any(|w| w[0].is_ident("cpu_parse_one") && w[1].is_punct('('));
    if !has_cpu_fallback {
        errs.push(
            "fallback warning must be emitted before the CPU fallback loop (`cpu_parse_one(`)"
                .to_string(),
        );
    }
    errs
}

#[test]
fn earley_gpu_fallback_warning_is_wired_at_call_site() {
    assert_eq!(wiring_violations(EARLEY_SRC), Vec::<String>::new());
}

#[test]
fn dropped_fallback_warning_wiring_is_rejected() {
    let mutated = EARLEY_SRC.replacen(WIRING, "let _ = &err;", 1);
    assert_ne!(mutated, EARLEY_SRC, "mutation must change the source");
    assert!(
        !wiring_violations(&mutated).is_empty(),
        "dropped warning call must be rejected"
    );
}

#[test]
fn commented_out_fallback_warning_wiring_is_rejected() {
    for (label, replacement) in [
        ("line comment", format!("// {WIRING}")),
        ("block comment", format!("/* {WIRING} */")),
        (
            "nested block comment",
            format!("/* outer /* inner */ {WIRING} */"),
        ),
    ] {
        let mutated = EARLEY_SRC.replacen(WIRING, &replacement, 1);
        assert_ne!(mutated, EARLEY_SRC, "{label}: mutation must change source");
        assert!(
            !wiring_violations(&mutated).is_empty(),
            "{label}: commented-out warning call must be rejected"
        );
    }
}

#[test]
fn dead_branch_wrapped_fallback_warning_wiring_is_rejected() {
    for (label, replacement) in [
        ("if false", format!("if false {{ {WIRING} }}")),
        ("if (false)", format!("if (false) {{ {WIRING} }}")),
        (
            "if false/else",
            format!("if false {{ {WIRING} }} else {{ let _ = &err; }}"),
        ),
        ("bare block", format!("{{ {WIRING} }}")),
    ] {
        let mutated = EARLEY_SRC.replacen(WIRING, &replacement, 1);
        assert_ne!(mutated, EARLEY_SRC, "{label}: mutation must change source");
        assert!(
            !wiring_violations(&mutated).is_empty(),
            "{label}: warning call behind a dead branch/block must be rejected"
        );
    }
}

#[test]
fn reordered_fallback_warning_wiring_is_rejected() {
    // Move the warning call from the top of the arm to just before `continue;`
    // (i.e. after the CPU fallback loop).
    let arm_start = EARLEY_SRC
        .find("Err(err) => {")
        .expect("arm anchor must exist");
    let arm = &EARLEY_SRC[arm_start..];
    let without_call = arm.replacen(WIRING, "", 1);
    assert_ne!(without_call, arm, "mutation must remove the original call");
    let moved = without_call.replacen(
        "continue;",
        &format!("{WIRING}\n                continue;"),
        1,
    );
    assert_ne!(moved, without_call, "mutation must reinsert the call");
    let mut mutated = String::from(&EARLEY_SRC[..arm_start]);
    mutated.push_str(&moved);
    assert!(
        !wiring_violations(&mutated).is_empty(),
        "warning call moved after the CPU fallback must be rejected"
    );
}
