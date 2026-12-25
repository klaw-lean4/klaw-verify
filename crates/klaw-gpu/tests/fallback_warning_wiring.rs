//! Wiring guard for the GPU chunk fallback warning (validNB-1 follow-up).
//!
//! `warn_gpu_fallback_once` is only reached when a GPU chunk fails, which the
//! CPU-only CI `check` job never triggers. A mutation that replaced the call
//! in the `Err(err)` arm of `earley.rs` with a no-op therefore survived the
//! whole test suite (M9b). A naive source-text guard can still be fooled by a
//! comment left in place (`// call;` / `/* call; */`), by wrapping the call
//! in a dead branch (`if false { call; }`), or by leaving the call in place
//! while cutting the CPU fallback out of the failure path (an early
//! `continue`/`break`/`return`, or a dead-branch-wrapped fallback loop). So
//! this guard tokenizes the source after stripping Rust comments (line
//! comments and nested block comments) and pins:
//!
//! - the warning call is the first, unconditional statement of the `Err(err)`
//!   arm, and the `Err(err)` arm is a plain, unconditional match arm (no
//!   `#[cfg(...)]` attribute on the arm, no duplicate `Err(err)` arm);
//! - the name `warn_gpu_fallback_once` appears only as the `use` import and
//!   the wired call (no local `fn`/`let`/closure/macro shadowing it);
//! - after the call, no `continue`/`break`/`return` precedes the CPU fallback
//!   `cpu_parse_one(` call at any nesting depth, the fallback call sits
//!   directly inside the `for` fallback loop (not inside `if ... { ... }` or
//!   another block), and the arm ends with that loop followed by a single
//!   `continue;`.
//!
//! Matching is token-based and accepts format-only variants (whitespace,
//! line breaks, and an optional trailing comma in the call). Negative
//! controls (INV-10) mutate the call through token spans, so they hold for
//! any such formatting.

const EARLEY_SRC: &str = include_str!("../src/earley.rs");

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

#[derive(Debug, Clone)]
struct SpannedTok {
    tok: Tok,
    start: usize,
    end: usize,
}

/// Strips Rust comments and tokenizes code, keeping each token's byte span.
/// Comments (`//...`, nested `/* ... */`) never produce tokens; string/char/
/// raw-string literals stay opaque so comment markers or braces inside them
/// are not read as code.
fn tokenize_spans(src: &str) -> Vec<SpannedTok> {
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

        let start = i;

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
                toks.push(SpannedTok {
                    tok: Tok::Lit(src[start..end].to_string()),
                    start,
                    end,
                });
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
            let end = j.min(bytes.len());
            toks.push(SpannedTok {
                tok: Tok::Lit(src[start..end].to_string()),
                start,
                end,
            });
            i = end;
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
                toks.push(SpannedTok {
                    tok: Tok::Lit(src[start..end].to_string()),
                    start,
                    end,
                });
                i = end;
                continue;
            }
            if i + 2 < bytes.len() && bytes[i + 2] == b'\'' {
                toks.push(SpannedTok {
                    tok: Tok::Lit(src[start..i + 3].to_string()),
                    start,
                    end: i + 3,
                });
                i += 3;
                continue;
            }
            toks.push(SpannedTok {
                tok: Tok::Punct('\''),
                start,
                end: i + 1,
            });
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
            toks.push(SpannedTok {
                tok: Tok::Ident(src[start..j].to_string()),
                start,
                end: j,
            });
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
            toks.push(SpannedTok {
                tok: Tok::Lit(src[start..j].to_string()),
                start,
                end: j,
            });
            i = j;
            continue;
        }

        toks.push(SpannedTok {
            tok: Tok::Punct(c),
            start,
            end: i + 1,
        });
        i += 1;
    }
    toks
}

fn tokenize(src: &str) -> Vec<Tok> {
    tokenize_spans(src).into_iter().map(|s| s.tok).collect()
}

/// `static EARLEY_FALLBACK_WARN: Once = Once::new();` starting at `k`.
fn is_site_once_at(toks: &[Tok], k: usize) -> bool {
    toks.len() >= k + 12
        && toks[k].is_ident("static")
        && toks[k + 1].is_ident("EARLEY_FALLBACK_WARN")
        && toks[k + 2].is_punct(':')
        && toks[k + 3].is_ident("Once")
        && toks[k + 4].is_punct('=')
        && toks[k + 5].is_ident("Once")
        && toks[k + 6].is_punct(':')
        && toks[k + 7].is_punct(':')
        && toks[k + 8].is_ident("new")
        && toks[k + 9].is_punct('(')
        && toks[k + 10].is_punct(')')
        && toks[k + 11].is_punct(';')
}

/// Index of the `;` that closes the per-site `Once` guard, if present.
fn site_once_end(toks: &[Tok]) -> Option<usize> {
    (0..toks.len().saturating_sub(11))
        .find(|&k| is_site_once_at(toks, k))
        .map(|k| k + 11)
}

/// Every `Err(err) => {` match arm pattern in the token stream.
fn err_arm_candidates(toks: &[Tok]) -> Vec<usize> {
    (0..toks.len().saturating_sub(6))
        .filter(|&k| {
            toks[k].is_ident("Err")
                && toks[k + 1].is_punct('(')
                && toks[k + 2].is_ident("err")
                && toks[k + 3].is_punct(')')
                && toks[k + 4].is_punct('=')
                && toks[k + 5].is_punct('>')
                && toks[k + 6].is_punct('{')
        })
        .collect()
}

/// A plain match arm starts right after the match's opening `{`, a comma
/// separating the previous arm, or the `}` closing the previous block-bodied
/// arm. An arm-level attribute (`#[cfg(...)]`) leaves `]` in front of the
/// pattern, which is rejected here.
fn is_plain_arm_start(toks: &[Tok], k: usize) -> bool {
    k > 0 && (toks[k - 1].is_punct(',') || toks[k - 1].is_punct('{') || toks[k - 1].is_punct('}'))
}

/// Token range `(body_start, body_end)` of the `{ ... }` body that opens at
/// `open`; `body_end` is the index of the matching `}`.
fn matching_body(toks: &[Tok], open: usize) -> Option<(usize, usize)> {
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
    None
}

/// Length (in tokens) of the wired call
/// `warn_gpu_fallback_once(&EARLEY_FALLBACK_WARN, "earley", &err);` starting
/// at `k`, allowing an optional trailing comma before `)`.
fn warn_call_len_at(toks: &[Tok], k: usize) -> Option<usize> {
    let t = |i: usize| toks.get(k + i);
    if !(t(0)?.is_ident("warn_gpu_fallback_once")
        && t(1)?.is_punct('(')
        && t(2)?.is_punct('&')
        && t(3)?.is_ident("EARLEY_FALLBACK_WARN")
        && t(4)?.is_punct(',')
        && t(5)?.is_lit("\"earley\"")
        && t(6)?.is_punct(',')
        && t(7)?.is_punct('&')
        && t(8)?.is_ident("err"))
    {
        return None;
    }
    let mut i = 9;
    if t(i).is_some_and(|x| x.is_punct(',')) {
        i += 1;
    }
    if !t(i)?.is_punct(')') || !t(i + 1)?.is_punct(';') {
        return None;
    }
    Some(i + 2)
}

/// Index of the wired warning call token in `toks`, if any.
fn first_warn_call_at(toks: &[Tok]) -> Option<usize> {
    (0..toks.len()).find(|&k| warn_call_len_at(toks, k).is_some())
}

/// True when the identifier at `idx` is named directly by a `use ... ;`
/// import statement (`use crate::warn_gpu_fallback_once;`).
fn is_use_import(toks: &[Tok], idx: usize) -> bool {
    let mut j = idx;
    while j > 0 {
        let prev = &toks[j - 1];
        if prev.is_punct(';') || prev.is_punct('{') || prev.is_punct('}') {
            break;
        }
        j -= 1;
    }
    toks.get(j).is_some_and(|t| t.is_ident("use"))
        && toks.get(idx + 1).is_some_and(|t| t.is_punct(';'))
}

/// The helper name may appear only twice: the `use crate::warn_gpu_fallback_once;`
/// import and the wired call. A local `fn`, `let` closure, macro, or second
/// `use` with the same name would shadow the import and turn the call into a
/// no-op while leaving its text unchanged.
fn warn_name_errors(toks: &[Tok], call_at: Option<usize>) -> Vec<String> {
    let mut errs = Vec::new();
    let hits: Vec<usize> = (0..toks.len())
        .filter(|&i| toks[i].is_ident("warn_gpu_fallback_once"))
        .collect();
    let mut imports = 0usize;
    let mut shadows = 0usize;
    for &i in &hits {
        if Some(i) == call_at {
            continue;
        }
        if is_use_import(toks, i) {
            imports += 1;
        } else {
            shadows += 1;
        }
    }
    if shadows > 0 {
        errs.push(format!(
            "`warn_gpu_fallback_once` must not be defined or shadowed outside its `use` import and the wired call (found {shadows} other occurrence(s))"
        ));
    }
    if imports != 1 {
        errs.push(format!(
            "expected exactly one `use ... warn_gpu_fallback_once;` import, found {imports}"
        ));
    }
    errs
}

/// After the warning call, every path must reach the deterministic CPU
/// fallback (`cpu_parse_one(` inside the `for` loop) before the arm's single
/// trailing `continue;`:
///
/// - no `continue` / `break` / `return` token may appear before the fallback
///   call (any nesting depth), so an early escape cannot bypass it;
/// - `break` / `return` may not appear anywhere in the arm body, and the only
///   `continue` must be the arm's final statement;
/// - the fallback call must sit directly inside the `for` loop block: an
///   enclosing `if`, `else`, `while`, `loop`, `match`, or extra block marks it
///   as conditional/dead;
/// - the `for` loop must close right before that trailing `continue;`.
fn cpu_fallback_errors(rest: &[Tok]) -> Vec<String> {
    let mut errs = Vec::new();

    let Some(cpu_at) = rest
        .windows(2)
        .position(|w| w[0].is_ident("cpu_parse_one") && w[1].is_punct('('))
    else {
        errs.push(
            "`Err(err)` arm must call the CPU fallback (`cpu_parse_one(`) after the warning"
                .to_string(),
        );
        return errs;
    };

    let is_escape = |t: &Tok| t.is_ident("continue") || t.is_ident("break") || t.is_ident("return");
    if let Some(before) = rest[..cpu_at].iter().position(is_escape) {
        let name = match &rest[before] {
            Tok::Ident(x) => x.as_str(),
            _ => "?",
        };
        errs.push(format!(
            "early `{name}` before the CPU fallback (`cpu_parse_one(`): the fallback must be reached on every failure path"
        ));
    }

    // Walk the block structure of the arm body: which braces are still open
    // at the fallback call, and what introduced each of them.
    let mut stack: Vec<&'static str> = Vec::new();
    let mut pending: Option<&'static str> = None;
    let mut stack_at_cpu: Option<Vec<&'static str>> = None;
    let mut loop_close_at: Option<usize> = None;
    let mut continuations = 0usize;
    let mut breaks = 0usize;
    let mut returns = 0usize;
    for (i, t) in rest.iter().enumerate() {
        if i == cpu_at {
            stack_at_cpu = Some(stack.clone());
        }
        if t.is_ident("continue") {
            continuations += 1;
        } else if t.is_ident("break") {
            breaks += 1;
        } else if t.is_ident("return") {
            returns += 1;
        } else if t.is_ident("for") {
            pending = Some("for");
        } else if t.is_ident("if") {
            pending = Some("if");
        } else if t.is_ident("else") {
            pending = Some("else");
        } else if t.is_ident("while") {
            pending = Some("while");
        } else if t.is_ident("loop") {
            pending = Some("loop");
        } else if t.is_ident("match") {
            pending = Some("match");
        }

        if t.is_punct('{') {
            stack.push(pending.take().unwrap_or("block"));
        } else if t.is_punct('}') {
            if stack.pop().is_none() {
                errs.push("unbalanced `}` in the `Err(err)` arm body".to_string());
                return errs;
            }
            if stack.is_empty() && stack_at_cpu.is_some() && loop_close_at.is_none() {
                loop_close_at = Some(i);
            }
            pending = None;
        } else if t.is_punct(';') {
            pending = None;
        }
    }

    match stack_at_cpu {
        Some(frames) if frames == ["for"] => {}
        Some(frames) => errs.push(format!(
            "the CPU fallback call must sit directly inside the `for` fallback loop, not inside a conditional/dead branch or nested block (enclosing blocks at the call: {frames:?})"
        )),
        None => {}
    }

    if breaks > 0 {
        errs.push(format!(
            "`break` inside the `Err(err)` arm leaves the chunk's CPU fallback (found {breaks})"
        ));
    }
    if returns > 0 {
        errs.push(format!(
            "`return` inside the `Err(err)` arm skips the CPU fallback (found {returns})"
        ));
    }
    let Some(close) = loop_close_at else {
        errs.push(
            "the `for` fallback loop must close before the arm's trailing `continue;`".to_string(),
        );
        return errs;
    };
    let tail_is_continue = rest.len() == close + 3
        && rest[close + 1].is_ident("continue")
        && rest[close + 2].is_punct(';');
    if !tail_is_continue || continuations != 1 {
        errs.push(format!(
            "the `Err(err)` arm must end with the fallback loop followed by a single `continue;` (found {continuations} `continue` token(s))"
        ));
    }
    errs
}

fn wiring_violations(source: &str) -> Vec<String> {
    let toks = tokenize(source);
    let mut errs = Vec::new();

    if site_once_end(&toks).is_none() {
        errs.push(
            "missing per-site warning guard `static EARLEY_FALLBACK_WARN: Once = Once::new();` in code"
                .to_string(),
        );
    }

    let candidates = err_arm_candidates(&toks);
    if candidates.is_empty() {
        errs.push("earley.rs has no `Err(err) => { ... }` GPU chunk failure arm".to_string());
        return errs;
    }
    if candidates.len() > 1 {
        errs.push(format!(
            "earley.rs must have a single `Err(err) => {{ ... }}` arm (found {}; a `#[cfg(...)]`-gated duplicate arm cannot bypass the warning wiring)",
            candidates.len()
        ));
        return errs;
    }
    let arm = candidates[0];
    if !is_plain_arm_start(&toks, arm) {
        errs.push(
            "the `Err(err)` arm must be a plain, unconditional match arm without an arm-level `#[cfg(...)]` attribute"
                .to_string(),
        );
        return errs;
    }
    let Some((body_start, body_end)) = matching_body(&toks, arm + 6) else {
        errs.push("unbalanced braces in the `Err(err)` arm body".to_string());
        return errs;
    };
    let body = &toks[body_start..body_end];

    // The warning call must be the *first* statement of the arm body: reached
    // unconditionally, not behind `if false` / `if (false)` / a nested block /
    // `#[cfg(...)]`, and not moved after the CPU fallback loop.
    let call_len = warn_call_len_at(body, 0);
    if call_len.is_none() {
        if first_warn_call_at(body).is_some() {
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

    errs.extend(warn_name_errors(&toks, first_warn_call_at(&toks)));

    let rest = &body[call_len.unwrap_or(0)..];
    errs.extend(cpu_fallback_errors(rest));

    errs
}

/// Byte span of the wired warning call (from the `warn_gpu_fallback_once`
/// identifier through the terminating `;`) plus its source text.
fn warn_call_span(src: &str) -> Option<(usize, usize, String)> {
    let spans = tokenize_spans(src);
    let toks: Vec<Tok> = spans.iter().map(|s| s.tok.clone()).collect();
    let k = first_warn_call_at(&toks)?;
    let len = warn_call_len_at(&toks, k)?;
    let start = spans[k].start;
    let end = spans[k + len - 1].end;
    Some((start, end, src[start..end].to_string()))
}

/// Replaces the wired call's source text (including its `;`) with the text
/// returned by `f`. Token-anchored, so it survives any whitespace / line
/// break / trailing-comma reformatting of the call.
fn replace_warn_call(src: &str, f: impl FnOnce(&str) -> String) -> Option<String> {
    let (start, end, call) = warn_call_span(src)?;
    let mut out = String::with_capacity(src.len() + 64);
    out.push_str(&src[..start]);
    out.push_str(&f(&call));
    out.push_str(&src[end..]);
    Some(out)
}

#[test]
fn earley_gpu_fallback_warning_is_wired_at_call_site() {
    assert_eq!(wiring_violations(EARLEY_SRC), Vec::<String>::new());
}

#[test]
fn format_only_warning_call_reformatting_still_passes() {
    let variants: [(&str, &str); 3] = [
        (
            "multiline + trailing comma",
            "warn_gpu_fallback_once(\n                    &EARLEY_FALLBACK_WARN,\n                    \"earley\",\n                    &err,\n                );",
        ),
        (
            "multiline",
            "warn_gpu_fallback_once(\n                    &EARLEY_FALLBACK_WARN,\n                    \"earley\",\n                    &err\n                );",
        ),
        (
            "whitespace between tokens",
            "warn_gpu_fallback_once ( & EARLEY_FALLBACK_WARN , \"earley\" , & err ) ;",
        ),
    ];
    for (label, replacement) in variants {
        // A variant may already be the source's own formatting; in that case
        // the guard still has to accept it unchanged.
        let mutated = replace_warn_call(EARLEY_SRC, |_| replacement.to_string())
            .expect("wired call anchor must exist");
        assert_eq!(
            wiring_violations(&mutated),
            Vec::<String>::new(),
            "{label}: format-only change must still pass the guard"
        );
    }
}

#[test]
fn dropped_fallback_warning_wiring_is_rejected() {
    let mutated = replace_warn_call(EARLEY_SRC, |_| "let _ = &err;".to_string())
        .expect("wired call anchor must exist");
    assert_ne!(mutated, EARLEY_SRC, "mutation must change the source");
    assert!(
        !wiring_violations(&mutated).is_empty(),
        "dropped warning call must be rejected"
    );
}

#[test]
fn commented_out_fallback_warning_wiring_is_rejected() {
    let controls: [(&str, fn(&str) -> String); 3] = [
        ("line comment", |call| format!("// {call}")),
        ("block comment", |call| format!("/* {call} */")),
        ("nested block comment", |call| {
            format!("/* outer /* inner */ {call} */")
        }),
    ];
    for (label, wrap) in controls {
        let mutated =
            replace_warn_call(EARLEY_SRC, |call| wrap(call)).expect("wired call anchor must exist");
        assert_ne!(
            mutated, EARLEY_SRC,
            "{label}: mutation must change the source"
        );
        assert!(
            !wiring_violations(&mutated).is_empty(),
            "{label}: commented-out warning call must be rejected"
        );
    }
}

#[test]
fn dead_branch_wrapped_fallback_warning_wiring_is_rejected() {
    let controls: [(&str, fn(&str) -> String); 4] = [
        ("if false", |call| format!("if false {{ {call} }}")),
        ("if (false)", |call| format!("if (false) {{ {call} }}")),
        ("if false/else", |call| {
            format!("if false {{ {call} }} else {{ let _ = &err; }}")
        }),
        ("bare block", |call| format!("{{ {call} }}")),
    ];
    for (label, wrap) in controls {
        let mutated =
            replace_warn_call(EARLEY_SRC, |call| wrap(call)).expect("wired call anchor must exist");
        assert_ne!(
            mutated, EARLEY_SRC,
            "{label}: mutation must change the source"
        );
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
    let spans = tokenize_spans(EARLEY_SRC);
    let toks: Vec<Tok> = spans.iter().map(|s| s.tok.clone()).collect();
    let k = first_warn_call_at(&toks).expect("wired call must exist");
    let len = warn_call_len_at(&toks, k).expect("wired call must match");
    let call_start = spans[k].start;
    let call_end = spans[k + len - 1].end;
    let call_text = &EARLEY_SRC[call_start..call_end];

    let arm = err_arm_candidates(&toks)[0];
    let (_, body_end) = matching_body(&toks, arm + 6).expect("arm body must balance");
    assert!(
        toks[body_end - 2].is_ident("continue") && toks[body_end - 1].is_punct(';'),
        "arm body must end with `continue;`"
    );
    let cont_start = spans[body_end - 2].start;

    let mut mutated = String::new();
    mutated.push_str(&EARLEY_SRC[..call_start]);
    mutated.push_str(&EARLEY_SRC[call_end..cont_start]);
    mutated.push_str(call_text);
    mutated.push('\n');
    mutated.push_str(&EARLEY_SRC[cont_start..]);

    assert_ne!(mutated, EARLEY_SRC, "mutation must move the call");
    assert!(
        !wiring_violations(&mutated).is_empty(),
        "warning call moved after the CPU fallback must be rejected"
    );
}

#[test]
fn early_exit_after_fallback_warning_is_rejected() {
    let controls: [(&str, fn(&str) -> String); 5] = [
        ("nested block continue", |call| {
            format!("{call} {{ continue; }}")
        }),
        ("if true continue", |call| {
            format!("{call} if true {{ continue; }}")
        }),
        ("if false continue", |call| {
            format!("{call} if false {{ continue; }}")
        }),
        ("break", |call| format!("{call} break;")),
        ("return", |call| format!("{call} return Ok(all_out);")),
    ];
    for (label, mutate) in controls {
        let mutated = replace_warn_call(EARLEY_SRC, |call| mutate(call))
            .expect("wired call anchor must exist");
        assert_ne!(
            mutated, EARLEY_SRC,
            "{label}: mutation must change the source"
        );
        assert!(
            !wiring_violations(&mutated).is_empty(),
            "{label}: early exit between the warning call and the CPU fallback must be rejected"
        );
    }
}

#[test]
fn dead_branch_wrapped_cpu_fallback_loop_is_rejected() {
    // `if false { <for lat in chunk { ... cpu_parse_one(...) ... }> } continue;`
    // leaves the warning call in place but makes the CPU fallback unreachable.
    let spans = tokenize_spans(EARLEY_SRC);
    let toks: Vec<Tok> = spans.iter().map(|s| s.tok.clone()).collect();
    let arm = err_arm_candidates(&toks)[0];
    let (body_start, body_end) = matching_body(&toks, arm + 6).expect("arm body must balance");
    let for_at = (body_start..body_end)
        .find(|&i| toks[i].is_ident("for"))
        .expect("fallback `for` loop must exist in the arm body");
    let mut depth = 0usize;
    let mut close = None;
    for (i, t) in toks.iter().enumerate().skip(for_at) {
        if t.is_punct('{') {
            depth += 1;
        } else if t.is_punct('}') {
            depth -= 1;
            if depth == 0 {
                close = Some(i);
                break;
            }
        }
    }
    let close = close.expect("fallback `for` loop must close");
    let loop_start = spans[for_at].start;
    let loop_end = spans[close].end;

    let mut mutated = String::new();
    mutated.push_str(&EARLEY_SRC[..loop_start]);
    mutated.push_str("if false { ");
    mutated.push_str(&EARLEY_SRC[loop_start..loop_end]);
    mutated.push_str(" }");
    mutated.push_str(&EARLEY_SRC[loop_end..]);

    assert_ne!(mutated, EARLEY_SRC, "mutation must wrap the fallback loop");
    assert!(
        !wiring_violations(&mutated).is_empty(),
        "dead-branch-wrapped CPU fallback loop must be rejected"
    );
}

#[test]
fn arm_attribute_gated_err_branch_is_rejected() {
    let spans = tokenize_spans(EARLEY_SRC);
    let toks: Vec<Tok> = spans.iter().map(|s| s.tok.clone()).collect();
    let arm = err_arm_candidates(&toks)[0];
    let arm_start = spans[arm].start;
    let (_, body_end) = matching_body(&toks, arm + 6).expect("arm body must balance");
    let arm_end = spans[body_end].end;

    // 1) `#[cfg(any())]` directly on the `Err(err)` arm.
    let mut attributed = String::new();
    attributed.push_str(&EARLEY_SRC[..arm_start]);
    attributed.push_str("#[cfg(any())]\n            ");
    attributed.push_str(&EARLEY_SRC[arm_start..]);
    assert!(
        !wiring_violations(&attributed).is_empty(),
        "an arm-level `#[cfg(...)]` attribute on the `Err(err)` arm must be rejected"
    );

    // 2) `#[cfg(any())]` on the warning arm plus a `#[cfg(not(any()))]`
    //    alternative arm that drops the warning.
    let mut duplicated = String::new();
    duplicated.push_str(&EARLEY_SRC[..arm_start]);
    duplicated.push_str("#[cfg(any())]\n            ");
    duplicated.push_str(&EARLEY_SRC[arm_start..arm_end]);
    duplicated.push_str(
        "\n            #[cfg(not(any()))]\n            Err(err) => { let _ = &err; continue; }",
    );
    duplicated.push_str(&EARLEY_SRC[arm_end..]);
    assert!(
        !wiring_violations(&duplicated).is_empty(),
        "a `#[cfg(...)]`-gated duplicate `Err(err)` arm must be rejected"
    );
}

#[test]
fn shadowed_fallback_warning_helper_is_rejected() {
    // A local closure with the same name as the imported helper turns the
    // wired call into a no-op while leaving the call text unchanged.
    let spans = tokenize_spans(EARLEY_SRC);
    let toks: Vec<Tok> = spans.iter().map(|s| s.tok.clone()).collect();
    let site_end = site_once_end(&toks).expect("per-site `Once` guard must exist");
    let pos = spans[site_end].end;
    let mut mutated = String::new();
    mutated.push_str(&EARLEY_SRC[..pos]);
    mutated
        .push_str("\n        let warn_gpu_fallback_once = |_p: &Once, _s: &str, _e: &str| false;");
    mutated.push_str(&EARLEY_SRC[pos..]);
    assert_ne!(
        mutated, EARLEY_SRC,
        "mutation must add the shadowing closure"
    );
    assert!(
        !wiring_violations(&mutated).is_empty(),
        "a local closure shadowing `warn_gpu_fallback_once` must be rejected"
    );
}
