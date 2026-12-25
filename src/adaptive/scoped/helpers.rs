use std::collections::BTreeSet;

use crate::adaptive::session::AdaptiveSessionError;

/// Sanitizes a logical scope name into a safe `<scope>.json` filename.
///
/// Replaces any contiguous run of characters outside `[A-Za-z0-9_.-]` with `_`,
/// and rejects empty or path-traversal names (`.`, `..`).
/// Sanitizes a logical scope name into a safe `<scope>.<ext>` filename.
pub fn safe_scope_filename_with_ext(
    scope: &str,
    ext: &str,
) -> Result<String, AdaptiveSessionError> {
    let trimmed = scope.trim();
    if trimmed.is_empty() {
        return Err(AdaptiveSessionError::Storage(
            "scope name must not be empty".to_string(),
        ));
    }

    let mut cleaned = String::with_capacity(trimmed.len());
    let mut prev_underscore = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.' | '-') {
            cleaned.push(ch);
            prev_underscore = false;
        } else if !prev_underscore {
            cleaned.push('_');
            prev_underscore = true;
        }
    }

    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return Err(AdaptiveSessionError::Storage(
            "scope name must not be empty".to_string(),
        ));
    }
    Ok(format!("{cleaned}.{ext}"))
}

/// Sanitizes a logical scope name into a safe `<scope>.json` filename.
pub fn safe_scope_filename(scope: &str) -> Result<String, AdaptiveSessionError> {
    safe_scope_filename_with_ext(scope, "json")
}

fn escape_prom_label(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

/// Aggregates Prometheus text exposition across multiple scopes, deduplicating
/// `# HELP` / `# TYPE` header lines and injecting `scope="<escaped>"` on each sample.
pub fn aggregate_prometheus_text<'a, S: AsRef<str>>(
    entries: impl IntoIterator<Item = (&'a str, S)>,
) -> String {
    let mut emitted_headers = BTreeSet::new();
    let mut lines = Vec::new();

    for (scope, prom_text) in entries {
        let escaped_scope = escape_prom_label(scope);
        for raw_line in prom_text.as_ref().lines() {
            if raw_line.is_empty() {
                continue;
            }
            if raw_line.starts_with("# ") {
                if emitted_headers.insert(raw_line.to_string()) {
                    lines.push(raw_line.to_string());
                }
                continue;
            }
            if let Some((metric, rest)) = raw_line.split_once('{') {
                lines.push(format!("{metric}{{scope=\"{escaped_scope}\",{rest}"));
            } else if let Some((metric, value)) = raw_line.split_once(' ') {
                lines.push(format!("{metric}{{scope=\"{escaped_scope}\"}} {value}"));
            }
        }
    }

    if lines.is_empty() {
        String::new()
    } else {
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }
}
