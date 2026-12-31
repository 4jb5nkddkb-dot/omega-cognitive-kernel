//! Structured compiler/test diagnostics & workspace-confined symbol reference lookup (`v7.1` Track C).
//!
//! Gives Omega's controlled ReAct loop IDE-grade diagnostic precision with zero external
//! dependencies and zero long-lived LSP daemons:
//! - [`parse_compiler_diagnostics`]: extracts structured `{file, line, column, severity, code, message}`
//!   items from Rust (`cargo`/`rustc` JSON & human output), Python (`pytest`/`unittest` tracebacks),
//!   and JavaScript/TypeScript (`tsc`/`node --test` diagnostics).
//! - [`run_structured_diagnostics`]: executes an allowlisted check/test command via
//!   [`GitRepoHandler::run_allowed_command`] and returns a compact [`DiagnosticsReport`].
//! - [`find_symbol_references`]: performs identifier-bounded cross-file lookup ranked with
//!   definitions (`DEF`) ahead of usage references (`REF`).

use crate::repo_config::truncate_utf8_boundary;
use crate::repo_fix::GitRepoHandler;
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// Maximum structured diagnostic entries emitted per invocation.
pub const MAX_STRUCTURED_DIAGNOSTICS: usize = 32;
/// Maximum raw tail bytes attached alongside parsed diagnostics (`2 KiB`).
pub const MAX_DIAGNOSTIC_TAIL_BYTES: usize = 2048;

/// Normalized severity level for a parsed compiler or test diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    /// Fatal compilation or test assertion error.
    Error,
    /// Compiler or linter warning.
    Warning,
    /// Informational note or hint.
    Info,
}

/// Single normalized compiler/test diagnostic pinpointing file, line, and message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuredDiagnostic {
    /// Repository-relative or reported file path.
    pub file: String,
    /// 1-indexed line number (0 if unavailable).
    pub line: usize,
    /// Optional 1-indexed column number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<usize>,
    /// Normalized severity.
    pub severity: DiagnosticSeverity,
    /// Optional error/lint code (e.g., `"E0308"`, `"TS2322"`, `"AssertionError"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Concise diagnostic message.
    pub message: String,
}

/// Complete structured diagnostics report returned by [`run_structured_diagnostics`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticsReport {
    /// Allowlisted command executed.
    pub command: Vec<String>,
    /// Whether the command exited with code 0.
    pub passed: bool,
    /// Extracted structured diagnostics (capped at [`MAX_STRUCTURED_DIAGNOSTICS`]).
    pub diagnostics: Vec<StructuredDiagnostic>,
    /// Total diagnostics discovered before truncation.
    pub total_parsed: usize,
    /// Bounded raw output tail for quick fallback context.
    pub raw_tail: String,
}

/// Single cross-file symbol definition or reference match returned by [`find_symbol_references`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolReferenceHit {
    /// Repository-relative path.
    pub relative_path: String,
    /// 1-indexed line number.
    pub line_number: usize,
    /// `true` when the line appears to declare/define the symbol (`fn`/`struct`/`def`/`class`/etc.).
    pub is_definition: bool,
    /// Trimmed source line snippet.
    pub line: String,
}

/// Runs an allowlisted command via [`GitRepoHandler`] and parses structured diagnostics.
pub fn run_structured_diagnostics(
    handler: &GitRepoHandler,
    argv: &[String],
) -> Result<DiagnosticsReport> {
    if argv.is_empty() {
        return Err(OmegaError::Config(
            "run_diagnostics requires a non-empty allowlisted argv".into(),
        ));
    }
    let (passed, raw_output) = handler.run_allowed_command(argv)?;
    let parsed = parse_compiler_diagnostics(&raw_output);
    let total_parsed = parsed.len();
    let diagnostics = parsed
        .into_iter()
        .take(MAX_STRUCTURED_DIAGNOSTICS)
        .collect();
    let raw_tail = tail_utf8_bytes(&raw_output, MAX_DIAGNOSTIC_TAIL_BYTES);
    Ok(DiagnosticsReport {
        command: argv.to_vec(),
        passed,
        diagnostics,
        total_parsed,
        raw_tail,
    })
}

/// Parses Rust (JSON + human), Python (`pytest`/`unittest`), and JS/TS (`tsc`/`node`) diagnostics.
pub fn parse_compiler_diagnostics(raw_output: &str) -> Vec<StructuredDiagnostic> {
    let mut out: Vec<StructuredDiagnostic> = Vec::new();
    let mut seen: BTreeSet<(String, usize, String)> = BTreeSet::new();

    let lines: Vec<&str> = raw_output.lines().collect();

    // 1. Cargo `--message-format=json` lines.
    for line in &lines {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') || !trimmed.contains("\"compiler-message\"") {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
            if val.get("reason").and_then(Value::as_str) == Some("compiler-message") {
                if let Some(diag) = parse_cargo_json_message(&val["message"]) {
                    push_unique(&mut out, &mut seen, diag);
                }
            }
        }
    }

    // 2. Human Rust (`error[E0308]: msg` + `  --> path:line:col`).
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some((sev, code, msg)) = parse_rust_header(trimmed) {
            if let Some(loc_line) = lines.get(idx + 1).map(|l| l.trim()) {
                if let Some((file, line_no, col)) = parse_rust_arrow_location(loc_line) {
                    push_unique(
                        &mut out,
                        &mut seen,
                        StructuredDiagnostic {
                            file,
                            line: line_no,
                            column: col,
                            severity: sev,
                            code,
                            message: msg,
                        },
                    );
                }
            }
        }
    }

    // 3. Python tracebacks (`File "foo.py", line 12, in bar`) + final exception line.
    let py_exception = lines.iter().rev().find_map(|l| {
        let t = l.trim();
        let (exc, msg) = t.split_once(':')?;
        if exc.ends_with("Error") || exc.ends_with("Exception") {
            Some((exc.trim().to_string(), msg.trim().to_string()))
        } else {
            None
        }
    });
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some((file, line_no)) = parse_python_traceback_file_line(trimmed) {
            let detail = lines
                .get(idx + 1)
                .map(|l| l.trim())
                .filter(|s| !s.is_empty() && !s.starts_with("File \""))
                .unwrap_or("");
            let (code, msg) = match &py_exception {
                Some((exc, emsg)) if !emsg.is_empty() => {
                    (Some(exc.clone()), format!("{exc}: {emsg} ({detail})"))
                }
                Some((exc, _)) => (Some(exc.clone()), format!("{exc}: {detail}")),
                None => (None, detail.to_string()),
            };
            push_unique(
                &mut out,
                &mut seen,
                StructuredDiagnostic {
                    file,
                    line: line_no,
                    column: None,
                    severity: DiagnosticSeverity::Error,
                    code,
                    message: msg.trim().to_string(),
                },
            );
        }
    }

    // 4. TypeScript (`src/app.ts(12,5): error TS2322: ...`) & pytest compact (`test_a.py:12: AssertionError`).
    for line in &lines {
        let trimmed = line.trim();
        if let Some(diag) = parse_tsc_diagnostic(trimmed) {
            push_unique(&mut out, &mut seen, diag);
        } else if let Some(diag) = parse_compact_colon_diagnostic(trimmed) {
            push_unique(&mut out, &mut seen, diag);
        }
    }

    out
}

/// Finds identifier-bounded definitions and cross-file references for `symbol` inside the repo.
pub fn find_symbol_references(
    handler: &GitRepoHandler,
    symbol: &str,
    subdir: Option<&str>,
    max_hits: usize,
) -> Result<Vec<SymbolReferenceHit>> {
    let sym = symbol.trim();
    if sym.is_empty()
        || sym.len() > 128
        || !sym.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(OmegaError::Config(format!(
            "symbol_refs requires a valid identifier [A-Za-z0-9_]{{1,128}} (got '{sym}')"
        )));
    }
    let cap = max_hits.clamp(1, 64);
    let raw_hits = handler.search_repo(sym, subdir, cap.saturating_mul(3).min(120), false)?;
    let mut defs = Vec::new();
    let mut refs = Vec::new();
    for hit in raw_hits {
        if !contains_whole_identifier(&hit.line, sym) {
            continue;
        }
        let is_def = looks_like_symbol_definition(&hit.line, sym);
        let item = SymbolReferenceHit {
            relative_path: hit.relative_path,
            line_number: hit.line_number,
            is_definition: is_def,
            line: truncate_utf8_boundary(hit.line.trim(), 200).to_string(),
        };
        if is_def {
            defs.push(item);
        } else {
            refs.push(item);
        }
    }
    defs.extend(refs);
    defs.truncate(cap);
    Ok(defs)
}

fn push_unique(
    out: &mut Vec<StructuredDiagnostic>,
    seen: &mut BTreeSet<(String, usize, String)>,
    diag: StructuredDiagnostic,
) {
    let key = (diag.file.clone(), diag.line, diag.message.clone());
    if seen.insert(key) {
        out.push(diag);
    }
}

fn parse_cargo_json_message(msg: &Value) -> Option<StructuredDiagnostic> {
    let level = msg.get("level").and_then(Value::as_str)?;
    let severity = match level {
        "error" => DiagnosticSeverity::Error,
        "warning" => DiagnosticSeverity::Warning,
        _ => DiagnosticSeverity::Info,
    };
    let text = msg
        .get("message")
        .and_then(Value::as_str)?
        .trim()
        .to_string();
    let code = msg
        .get("code")
        .and_then(|c| c.get("code"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let spans = msg.get("spans").and_then(Value::as_array)?;
    let primary = spans
        .iter()
        .find(|s| s.get("is_primary").and_then(Value::as_bool) == Some(true))
        .or_else(|| spans.first())?;
    let file = primary
        .get("file_name")
        .and_then(Value::as_str)?
        .to_string();
    let line = primary.get("line_start").and_then(Value::as_u64)? as usize;
    let column = primary
        .get("column_start")
        .and_then(Value::as_u64)
        .map(|c| c as usize);
    Some(StructuredDiagnostic {
        file,
        line,
        column,
        severity,
        code,
        message: text,
    })
}

fn parse_rust_header(line: &str) -> Option<(DiagnosticSeverity, Option<String>, String)> {
    let (sev, rest) = if let Some(r) = line.strip_prefix("error") {
        (DiagnosticSeverity::Error, r)
    } else {
        (DiagnosticSeverity::Warning, line.strip_prefix("warning")?)
    };
    if let Some(after_open) = rest.strip_prefix('[') {
        let (code, after_close) = after_open.split_once("]:")?;
        return Some((
            sev,
            Some(code.trim().to_string()),
            after_close.trim().to_string(),
        ));
    }
    let msg = rest.strip_prefix(":")?.trim();
    if msg.is_empty() {
        return None;
    }
    Some((sev, None, msg.to_string()))
}

fn parse_rust_arrow_location(line: &str) -> Option<(String, usize, Option<usize>)> {
    let loc = line.strip_prefix("-->")?.trim();
    let mut parts = loc.rsplitn(3, ':');
    let col = parts.next()?.parse::<usize>().ok()?;
    let line_no = parts.next()?.parse::<usize>().ok()?;
    let file = parts.next()?.trim().to_string();
    if file.is_empty() {
        return None;
    }
    Some((file, line_no, Some(col)))
}

fn parse_python_traceback_file_line(line: &str) -> Option<(String, usize)> {
    let rest = line.strip_prefix("File \"")?;
    let (file, after_quote) = rest.split_once("\", line ")?;
    let line_digits: String = after_quote
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let line_no = line_digits.parse::<usize>().ok()?;
    Some((file.to_string(), line_no))
}

fn parse_tsc_diagnostic(line: &str) -> Option<StructuredDiagnostic> {
    // Format: `src/app.ts(12,5): error TS2322: Type 'string' is not assignable...`
    let (file, rest) = line.split_once('(')?;
    let (coords, after_paren) = rest.split_once("):")?;
    let (line_s, col_s) = coords.split_once(',')?;
    let line_no = line_s.trim().parse::<usize>().ok()?;
    let col = col_s.trim().parse::<usize>().ok();
    let body = after_paren.trim();
    let (sev, tail) = if let Some(t) = body.strip_prefix("error ") {
        (DiagnosticSeverity::Error, t)
    } else {
        (DiagnosticSeverity::Warning, body.strip_prefix("warning ")?)
    };
    let (code, msg) = tail.split_once(':')?;
    Some(StructuredDiagnostic {
        file: file.trim().to_string(),
        line: line_no,
        column: col,
        severity: sev,
        code: Some(code.trim().to_string()),
        message: msg.trim().to_string(),
    })
}

fn parse_compact_colon_diagnostic(line: &str) -> Option<StructuredDiagnostic> {
    // Format: `tests/test_app.py:42: AssertionError: expected 5`
    if line.starts_with("-->") || line.starts_with("File ") {
        return None;
    }
    let (file, rest) = line.split_once(':')?;
    if file.is_empty()
        || file.contains(' ')
        || !(file.ends_with(".py")
            || file.ends_with(".rs")
            || file.ends_with(".ts")
            || file.ends_with(".js")
            || file.ends_with(".mjs")
            || file.ends_with(".go"))
    {
        return None;
    }
    let (line_s, msg_part) = rest.split_once(':')?;
    let line_no = line_s.trim().parse::<usize>().ok()?;
    let msg = msg_part.trim();
    if msg.is_empty() {
        return None;
    }
    Some(StructuredDiagnostic {
        file: file.to_string(),
        line: line_no,
        column: None,
        severity: DiagnosticSeverity::Error,
        code: None,
        message: msg.to_string(),
    })
}

fn contains_whole_identifier(line: &str, sym: &str) -> bool {
    let bytes = line.as_bytes();
    let sym_len = sym.len();
    let mut start = 0usize;
    while let Some(pos) = line[start..].find(sym) {
        let abs = start + pos;
        let before_ok = abs == 0 || !is_ident_byte(bytes[abs - 1]);
        let after_idx = abs + sym_len;
        let after_ok = after_idx >= bytes.len() || !is_ident_byte(bytes[after_idx]);
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn looks_like_symbol_definition(line: &str, sym: &str) -> bool {
    let trimmed = line.trim();
    for kw in [
        "fn ",
        "struct ",
        "enum ",
        "trait ",
        "type ",
        "const ",
        "def ",
        "class ",
        "function ",
        "async function ",
        "export function ",
        "export const ",
        "export class ",
    ] {
        if let Some(idx) = trimmed.find(kw) {
            let after = trimmed[idx + kw.len()..].trim_start();
            if after.starts_with(sym)
                && after
                    .as_bytes()
                    .get(sym.len())
                    .is_none_or(|b| !is_ident_byte(*b))
            {
                return true;
            }
        }
    }
    false
}

fn tail_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut start = s.len().saturating_sub(max_bytes);
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rust_json_human_python_and_tsc_diagnostics() {
        let sample = concat!(
            "{\"reason\":\"compiler-message\",\"message\":{\"level\":\"error\",\"code\":{\"code\":\"E0308\"},\"message\":\"mismatched types\",\"spans\":[{\"file_name\":\"src/lib.rs\",\"line_start\":14,\"column_start\":9,\"is_primary\":true}]}}\n",
            "error[E0425]: cannot find value `foo` in this scope\n",
            "  --> src/calc.rs:22:13\n",
            "Traceback (most recent call last):\n",
            "  File \"pricing/tax.py\", line 7, in compute_tax\n",
            "    assert compute_tax(100) == 10\n",
            "AssertionError: expected 10\n",
            "web/app.ts(45,12): error TS2322: Type 'number' is not assignable to type 'string'.\n",
        );
        let diags = parse_compiler_diagnostics(sample);
        assert!(diags
            .iter()
            .any(|d| d.file == "src/lib.rs" && d.line == 14 && d.code.as_deref() == Some("E0308")));
        assert!(diags.iter().any(|d| d.file == "src/calc.rs"
            && d.line == 22
            && d.code.as_deref() == Some("E0425")));
        assert!(diags.iter().any(|d| d.file == "pricing/tax.py"
            && d.line == 7
            && d.code.as_deref() == Some("AssertionError")));
        assert!(diags.iter().any(|d| d.file == "web/app.ts"
            && d.line == 45
            && d.code.as_deref() == Some("TS2322")));
    }

    #[test]
    fn whole_identifier_and_definition_classification_work() {
        assert!(contains_whole_identifier(
            "let x = compute_tax(a);",
            "compute_tax"
        ));
        assert!(!contains_whole_identifier(
            "let x = compute_tax_cents(a);",
            "compute_tax"
        ));
        assert!(looks_like_symbol_definition(
            "pub fn compute_tax(a: i32) -> i32 {",
            "compute_tax"
        ));
        assert!(!looks_like_symbol_definition(
            "let r = compute_tax(a);",
            "compute_tax"
        ));
    }
}
