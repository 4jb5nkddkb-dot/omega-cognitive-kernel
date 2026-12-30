//! Zero-dependency, fail-closed unified diff (`@@ ... @@`) parser and applier (`v6.9`).
//!
//! Security and correctness invariants:
//! - Bounded diff size ([`MAX_UNIFIED_DIFF_BYTES`]) and hunk count ([`MAX_UNIFIED_DIFF_HUNKS`])
//! - Rejects NUL bytes, binary patch markers, and multi-file diff smuggling (`diff --git` /
//!   `--- ` / `+++ ` headers appearing after hunks have started)
//! - Strict verbatim matching for every context (`' '`) and removed (`'-'`) line — never
//!   performs fuzzy or approximate line matching
//! - Tolerates minor LLM line-number drift ONLY when the full hunk anchor sequence (`>= 2`
//!   anchor lines including a non-empty line) matches uniquely within the remaining file;
//!   fails closed on 0 matches or ambiguous (`>= 2`) matches
//! - Preserves original line endings (`\n` vs `\r\n`) and trailing-newline semantics

use omega_core::{OmegaError, Result};

/// Maximum unified diff payload size accepted for a single file (`256 KiB`).
pub const MAX_UNIFIED_DIFF_BYTES: usize = 256 * 1024;
/// Maximum number of hunks accepted in a single unified diff payload.
pub const MAX_UNIFIED_DIFF_HUNKS: usize = 128;

/// Single line operation inside a parsed [`UnifiedDiffHunk`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    /// Unchanged context line (`' '`).
    Context(String),
    /// Line removed from the original file (`'-'`).
    Remove(String),
    /// Line inserted into the updated file (`'+'`).
    Add(String),
}

/// Parsed unified diff hunk (`@@ -old_start[,old_count] +new_start[,new_count] @@`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedDiffHunk {
    /// 1-based starting line in the original file (`0` only when `old_count == 0`).
    pub old_start: usize,
    /// Number of original lines covered by this hunk (`Context` + `Remove`).
    pub old_count: usize,
    /// 1-based starting line in the updated file.
    pub new_start: usize,
    /// Number of updated lines produced by this hunk (`Context` + `Add`).
    pub new_count: usize,
    /// Ordered hunk operations.
    pub lines: Vec<DiffLine>,
    /// True if `\ No newline at end of file` appeared after a removed/context line.
    pub old_no_trailing_newline: bool,
    /// True if `\ No newline at end of file` appeared after an added/context line.
    pub new_no_trailing_newline: bool,
}

/// Outcome returned by [`apply_unified_diff`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedDiffResult {
    /// Updated full file text after applying all hunks cleanly.
    pub content: String,
    /// Number of hunks applied.
    pub hunks_applied: usize,
    /// Total inserted lines across all hunks.
    pub lines_added: usize,
    /// Total removed lines across all hunks.
    pub lines_removed: usize,
}

/// Parses a single-file unified diff into validated [`UnifiedDiffHunk`]s.
///
/// Rejects empty diffs, NUL bytes, oversized payloads, binary diff markers,
/// multi-file diff headers appearing after hunks have started, malformed hunk
/// headers, and hunk line-count mismatches.
pub fn parse_unified_diff(diff_text: &str) -> Result<Vec<UnifiedDiffHunk>> {
    if diff_text.len() > MAX_UNIFIED_DIFF_BYTES {
        return Err(OmegaError::SandboxRejection(format!(
            "unified diff exceeds maximum size ({} > {MAX_UNIFIED_DIFF_BYTES} bytes)",
            diff_text.len()
        )));
    }
    if diff_text.contains('\0') {
        return Err(OmegaError::SandboxRejection(
            "unified diff must not contain NUL bytes".into(),
        ));
    }

    let raw_lines: Vec<&str> = diff_text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();

    let mut hunks: Vec<UnifiedDiffHunk> = Vec::new();
    let mut idx = 0usize;
    let mut saw_file_header = false;

    while idx < raw_lines.len() {
        let line = raw_lines[idx];

        if line.starts_with("GIT binary patch") || line.starts_with("Binary files ") {
            return Err(OmegaError::SandboxRejection(
                "binary patches are not permitted in ApplyUnifiedDiff".into(),
            ));
        }

        if line.starts_with("@@ ") {
            if hunks.len() >= MAX_UNIFIED_DIFF_HUNKS {
                return Err(OmegaError::SandboxRejection(format!(
                    "unified diff exceeds maximum hunk count ({MAX_UNIFIED_DIFF_HUNKS})"
                )));
            }
            let (old_start, old_count, new_start, new_count) = parse_hunk_header(line)?;
            idx += 1;

            let mut lines = Vec::new();
            let mut seen_old = 0usize;
            let mut seen_new = 0usize;
            let mut last_kind: Option<char> = None;
            let mut old_no_nl = false;
            let mut new_no_nl = false;

            while idx < raw_lines.len() {
                let hline = raw_lines[idx];
                if seen_old == old_count && seen_new == new_count {
                    if hline.starts_with('\\') {
                        if matches!(last_kind, Some('-') | Some(' ')) {
                            old_no_nl = true;
                        }
                        if matches!(last_kind, Some('+') | Some(' ')) {
                            new_no_nl = true;
                        }
                        idx += 1;
                    }
                    break;
                }

                if hline.starts_with("@@ ") {
                    break;
                }
                if hline.starts_with("diff --git ") {
                    return Err(OmegaError::SandboxRejection(
                        "multi-file unified diff rejected; split into one action per relative_path"
                            .into(),
                    ));
                }

                if let Some(rest) = hline.strip_prefix(' ') {
                    lines.push(DiffLine::Context(rest.to_string()));
                    seen_old += 1;
                    seen_new += 1;
                    last_kind = Some(' ');
                } else if let Some(rest) = hline.strip_prefix('-') {
                    lines.push(DiffLine::Remove(rest.to_string()));
                    seen_old += 1;
                    last_kind = Some('-');
                } else if let Some(rest) = hline.strip_prefix('+') {
                    lines.push(DiffLine::Add(rest.to_string()));
                    seen_new += 1;
                    last_kind = Some('+');
                } else if hline.is_empty() && seen_old < old_count && seen_new < new_count {
                    // Some generators strip the leading space on blank context lines.
                    lines.push(DiffLine::Context(String::new()));
                    seen_old += 1;
                    seen_new += 1;
                    last_kind = Some(' ');
                } else if hline.starts_with('\\') {
                    if matches!(last_kind, Some('-') | Some(' ')) {
                        old_no_nl = true;
                    }
                    if matches!(last_kind, Some('+') | Some(' ')) {
                        new_no_nl = true;
                    }
                } else {
                    return Err(OmegaError::SandboxRejection(format!(
                        "unexpected line inside unified diff hunk at line {}: '{}'",
                        idx + 1,
                        hline.chars().take(60).collect::<String>()
                    )));
                }
                idx += 1;
            }

            if seen_old != old_count || seen_new != new_count {
                return Err(OmegaError::SandboxRejection(format!(
                    "unified diff hunk count mismatch at @@ -{old_start},{old_count} +{new_start},{new_count} @@ (got -{seen_old} +{seen_new})"
                )));
            }

            hunks.push(UnifiedDiffHunk {
                old_start,
                old_count,
                new_start,
                new_count,
                lines,
                old_no_trailing_newline: old_no_nl,
                new_no_trailing_newline: new_no_nl,
            });
            continue;
        }

        // Between or before hunks: allow standard single-file preamble headers before first hunk.
        if line.is_empty() {
            idx += 1;
            continue;
        }
        if hunks.is_empty() {
            if line.starts_with("diff --git ") {
                if saw_file_header {
                    return Err(OmegaError::SandboxRejection(
                        "multi-file unified diff rejected; split into one action per relative_path"
                            .into(),
                    ));
                }
                saw_file_header = true;
                idx += 1;
                continue;
            }
            if line.starts_with("--- ")
                || line.starts_with("+++ ")
                || line.starts_with("index ")
                || line.starts_with("old mode ")
                || line.starts_with("new mode ")
            {
                idx += 1;
                continue;
            }
        } else if line.starts_with("diff --git ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
        {
            return Err(OmegaError::SandboxRejection(
                "multi-file unified diff rejected; split into one action per relative_path".into(),
            ));
        }

        return Err(OmegaError::SandboxRejection(format!(
            "unexpected unified diff line {}: '{}'",
            idx + 1,
            line.chars().take(60).collect::<String>()
        )));
    }

    if hunks.is_empty() {
        return Err(OmegaError::SandboxRejection(
            "unified diff contains no @@ ... @@ hunks".into(),
        ));
    }

    Ok(hunks)
}

/// Applies a validated single-file unified diff cleanly to `original`.
pub fn apply_unified_diff(original: &str, diff_text: &str) -> Result<UnifiedDiffResult> {
    let hunks = parse_unified_diff(diff_text)?;

    let uses_crlf = original.contains("\r\n");
    let line_ending = if uses_crlf { "\r\n" } else { "\n" };
    let had_trailing_newline = original.ends_with('\n');

    let orig_lines: Vec<&str> = if original.is_empty() {
        Vec::new()
    } else {
        let trimmed = original.strip_suffix('\n').unwrap_or(original);
        let trimmed = if uses_crlf {
            trimmed.strip_suffix('\r').unwrap_or(trimmed)
        } else {
            trimmed
        };
        trimmed
            .split('\n')
            .map(|l| {
                if uses_crlf {
                    l.strip_suffix('\r').unwrap_or(l)
                } else {
                    l
                }
            })
            .collect()
    };

    let mut out_lines: Vec<String> = Vec::with_capacity(orig_lines.len());
    let mut cursor = 0usize;
    let mut lines_added = 0usize;
    let mut lines_removed = 0usize;
    let mut final_trailing_newline = had_trailing_newline;

    for (hunk_idx, hunk) in hunks.iter().enumerate() {
        let expected_old: Vec<&str> = hunk
            .lines
            .iter()
            .filter_map(|dl| match dl {
                DiffLine::Context(s) | DiffLine::Remove(s) => Some(s.as_str()),
                DiffLine::Add(_) => None,
            })
            .collect();

        let target_start = resolve_hunk_start(&orig_lines, cursor, hunk, &expected_old, hunk_idx)?;

        if target_start < cursor {
            return Err(OmegaError::SandboxRejection(format!(
                "unified diff hunk #{} overlaps earlier hunk (target line {} < cursor {})",
                hunk_idx + 1,
                target_start + 1,
                cursor + 1
            )));
        }

        // Copy untouched lines before this hunk.
        for orig in &orig_lines[cursor..target_start] {
            out_lines.push((*orig).to_string());
        }

        let mut old_pos = target_start;
        for dl in &hunk.lines {
            match dl {
                DiffLine::Context(expected) => {
                    let actual = orig_lines.get(old_pos).copied().ok_or_else(|| {
                        OmegaError::SandboxRejection(format!(
                            "unified diff hunk #{} ran past end of file at line {}",
                            hunk_idx + 1,
                            old_pos + 1
                        ))
                    })?;
                    if actual != expected.as_str() {
                        return Err(OmegaError::SandboxRejection(format!(
                            "unified diff hunk #{} context mismatch at line {}",
                            hunk_idx + 1,
                            old_pos + 1
                        )));
                    }
                    out_lines.push(actual.to_string());
                    old_pos += 1;
                }
                DiffLine::Remove(expected) => {
                    let actual = orig_lines.get(old_pos).copied().ok_or_else(|| {
                        OmegaError::SandboxRejection(format!(
                            "unified diff hunk #{} removal ran past end of file at line {}",
                            hunk_idx + 1,
                            old_pos + 1
                        ))
                    })?;
                    if actual != expected.as_str() {
                        return Err(OmegaError::SandboxRejection(format!(
                            "unified diff hunk #{} removed-line mismatch at line {}",
                            hunk_idx + 1,
                            old_pos + 1
                        )));
                    }
                    old_pos += 1;
                    lines_removed += 1;
                }
                DiffLine::Add(added) => {
                    out_lines.push(added.clone());
                    lines_added += 1;
                }
            }
        }

        cursor = old_pos;

        // If this hunk touches the end of the file, honor explicit no-newline markers.
        if cursor == orig_lines.len() {
            if hunk.new_no_trailing_newline {
                final_trailing_newline = false;
            } else if hunk.old_no_trailing_newline || (original.is_empty() && !out_lines.is_empty())
            {
                final_trailing_newline = true;
            }
        }
    }

    // Copy any trailing untouched lines.
    for orig in &orig_lines[cursor..] {
        out_lines.push((*orig).to_string());
    }

    let mut content = out_lines.join(line_ending);
    if final_trailing_newline && !out_lines.is_empty() {
        content.push_str(line_ending);
    }

    Ok(UnifiedDiffResult {
        content,
        hunks_applied: hunks.len(),
        lines_added,
        lines_removed,
    })
}

fn resolve_hunk_start(
    orig_lines: &[&str],
    cursor: usize,
    hunk: &UnifiedDiffHunk,
    expected_old: &[&str],
    hunk_idx: usize,
) -> Result<usize> {
    let declared_idx = if hunk.old_count == 0 {
        // Pure insertion hunk: `@@ -0,0 +1,N @@` inserts at 0; `@@ -L,0 +... @@` inserts after line L.
        hunk.old_start.min(orig_lines.len())
    } else {
        hunk.old_start.saturating_sub(1)
    };

    if declared_idx >= cursor
        && declared_idx.saturating_add(expected_old.len()) <= orig_lines.len()
        && orig_lines[declared_idx..declared_idx + expected_old.len()] == *expected_old
    {
        return Ok(declared_idx);
    }

    // Exact declared line did not match. Allow unique exact relocation ONLY when the hunk
    // carries at least 2 anchor lines (with at least one non-empty line) to prevent ambiguity.
    let has_strong_anchor =
        expected_old.len() >= 2 && expected_old.iter().any(|l| !l.trim().is_empty());
    if has_strong_anchor && expected_old.len() <= orig_lines.len() {
        let mut matches = Vec::new();
        let max_start = orig_lines.len() - expected_old.len();
        for start in cursor..=max_start {
            if orig_lines[start..start + expected_old.len()] == *expected_old {
                matches.push(start);
                if matches.len() > 1 {
                    break;
                }
            }
        }
        if matches.len() == 1 {
            return Ok(matches[0]);
        }
        if matches.len() > 1 {
            return Err(OmegaError::SandboxRejection(format!(
                "unified diff hunk #{} at @@ -{},{} @@ did not match exact line and matched multiple locations ambiguously",
                hunk_idx + 1,
                hunk.old_start,
                hunk.old_count
            )));
        }
    }

    Err(OmegaError::SandboxRejection(format!(
        "unified diff hunk #{} at @@ -{},{} +{},{} @@ did not match target file content",
        hunk_idx + 1,
        hunk.old_start,
        hunk.old_count,
        hunk.new_start,
        hunk.new_count
    )))
}

fn parse_hunk_header(line: &str) -> Result<(usize, usize, usize, usize)> {
    let rest = line.strip_prefix("@@ ").ok_or_else(|| {
        OmegaError::SandboxRejection(format!("malformed unified diff hunk header: '{line}'"))
    })?;
    let end = rest.find(" @@").ok_or_else(|| {
        OmegaError::SandboxRejection(format!("unclosed unified diff hunk header: '{line}'"))
    })?;
    let range_spec = &rest[..end];
    let mut parts = range_spec.split_whitespace();
    let old_part = parts.next().ok_or_else(|| {
        OmegaError::SandboxRejection(format!("missing old range in hunk header: '{line}'"))
    })?;
    let new_part = parts.next().ok_or_else(|| {
        OmegaError::SandboxRejection(format!("missing new range in hunk header: '{line}'"))
    })?;
    if parts.next().is_some() {
        return Err(OmegaError::SandboxRejection(format!(
            "unexpected extra tokens in hunk header: '{line}'"
        )));
    }

    let (old_start, old_count) = parse_range(old_part, '-')?;
    let (new_start, new_count) = parse_range(new_part, '+')?;
    Ok((old_start, old_count, new_start, new_count))
}

fn parse_range(part: &str, prefix: char) -> Result<(usize, usize)> {
    let rest = part.strip_prefix(prefix).ok_or_else(|| {
        OmegaError::SandboxRejection(format!(
            "unified diff range '{part}' missing '{prefix}' prefix"
        ))
    })?;
    if let Some((start_s, count_s)) = rest.split_once(',') {
        let start = start_s
            .parse::<usize>()
            .map_err(|_| OmegaError::SandboxRejection(format!("invalid hunk start '{start_s}'")))?;
        let count = count_s
            .parse::<usize>()
            .map_err(|_| OmegaError::SandboxRejection(format!("invalid hunk count '{count_s}'")))?;
        Ok((start, count))
    } else {
        let start = rest
            .parse::<usize>()
            .map_err(|_| OmegaError::SandboxRejection(format!("invalid hunk start '{rest}'")))?;
        Ok((start, 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_multi_hunk_diff_and_preserves_crlf_and_unique_offset() {
        let orig = "line1\r\nline2\r\nline3\r\nline4\r\nline5\r\nline6\r\n";
        let diff = concat!(
            "--- a/demo.txt\n",
            "+++ b/demo.txt\n",
            "@@ -1,3 +1,3 @@\n",
            " line1\n",
            "-line2\n",
            "+line2_fixed\n",
            " line3\n",
            "@@ -5,2 +5,3 @@\n",
            " line5\n",
            " line6\n",
            "+line7\n",
        );

        let res = apply_unified_diff(orig, diff).expect("apply multi-hunk diff");
        assert_eq!(res.hunks_applied, 2);
        assert_eq!(res.lines_added, 2);
        assert_eq!(res.lines_removed, 1);
        assert_eq!(
            res.content,
            "line1\r\nline2_fixed\r\nline3\r\nline4\r\nline5\r\nline6\r\nline7\r\n"
        );

        // Off-by-2 line number with unique 3-line anchor still resolves cleanly.
        let shifted = concat!(
            "@@ -3,3 +3,3 @@\n",
            " line1\n",
            "-line2\n",
            "+line2_shifted\n",
            " line3\n",
        );
        let shifted_res = apply_unified_diff(orig, shifted).expect("shifted unique hunk");
        assert!(shifted_res.content.contains("line2_shifted\r\n"));
    }

    #[test]
    fn rejects_mismatched_context_ambiguous_shift_multi_file_and_binary_patches() {
        let orig = "alpha\nbeta\nalpha\nbeta\ngamma\n";

        // Mismatched context fails closed.
        let bad_ctx = "@@ -1,2 +1,2 @@\n alpha\n-WRONG\n+fixed\n";
        assert!(apply_unified_diff(orig, bad_ctx).is_err());

        // Ambiguous shifted anchor fails closed.
        let ambiguous = "@@ -5,2 +5,2 @@\n alpha\n-beta\n+BETA\n";
        assert!(apply_unified_diff(orig, ambiguous).is_err());

        // Multi-file diff smuggling fails closed.
        let multi_file = concat!(
            "diff --git a/a.rs b/a.rs\n",
            "@@ -1,1 +1,1 @@\n",
            "-alpha\n",
            "+ALPHA\n",
            "diff --git a/b.rs b/b.rs\n",
            "@@ -1,1 +1,1 @@\n",
            "-beta\n",
            "+BETA\n",
        );
        assert!(apply_unified_diff(orig, multi_file).is_err());

        // Binary patch marker fails closed.
        let binary = "GIT binary patch\nliteral 0\n";
        assert!(apply_unified_diff(orig, binary).is_err());

        // NUL byte fails closed.
        assert!(apply_unified_diff(orig, "@@ -1,1 +1,1 @@\n-alpha\n+a\0b\n").is_err());
    }
}
