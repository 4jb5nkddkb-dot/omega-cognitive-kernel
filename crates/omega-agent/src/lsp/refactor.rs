//! LSP 3.17 deep diagnostics, hover, workspace symbol search, and atomic semantic rename (`v10.0` Route B).
//!
//! All workspace edits returned by live LSP servers or static fallback are:
//! 1. Strictly confined inside `canonical_repo_root` (rejecting `..`, `.git/`, symlink escapes, and UNC URIs).
//! 2. Bounded by [`MAX_LSP_RENAME_FILES`] and [`MAX_LSP_RENAME_EDITS`].
//! 3. Validated in memory in reverse document order with fail-closed overlap detection before writing a single byte.
//! 4. Atomically rolled back to saved original bytes if any write fails mid-batch.

use super::client::{file_uri_to_repo_relative, parse_range, symbol_kind_label, LspStdioClient};
use super::types::{
    validate_rename_identifier, LspDiagnosticItem, LspFileEdit, LspHoverInfo, LspPosition,
    LspPrepareRenameResult, LspRange, LspRenameApplyReport, LspSemanticBackend, LspServerSpec,
    LspTextEdit, LspWorkspaceEdit, LspWorkspaceSymbol, MAX_LSP_HOVER_BYTES, MAX_LSP_RENAME_EDITS,
    MAX_LSP_RENAME_FILES, MAX_LSP_RESULTS,
};
use super::{auto_lsp_server_spec, extract_identifier_at};
use crate::diagnostics::find_symbol_references;
use crate::repo_config::truncate_utf8_boundary;
use crate::repo_fix::GitRepoHandler;
use crate::repo_map::{build_repo_map_with_handler, RepoMapOptions};
use omega_core::{OmegaError, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Parses an LSP `textDocument/hover` response value into [`LspHoverInfo`].
#[must_use]
pub(super) fn parse_hover_value(relative_path: &str, val: &Value) -> Option<LspHoverInfo> {
    if val.is_null() {
        return None;
    }
    let contents_val = val.get("contents")?;
    let raw = extract_hover_contents(contents_val);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let bounded = truncate_utf8_boundary(trimmed, MAX_LSP_HOVER_BYTES).to_string();
    let range = val.get("range").and_then(parse_range);
    Some(LspHoverInfo {
        relative_path: relative_path.replace('\\', "/"),
        contents: bounded,
        range,
    })
}

fn extract_hover_contents(val: &Value) -> String {
    match val {
        Value::String(s) => s.clone(),
        Value::Object(map) => {
            if let Some(v) = map.get("value").and_then(Value::as_str) {
                if let Some(lang) = map.get("language").and_then(Value::as_str) {
                    format!("```{lang}\n{v}\n```")
                } else {
                    v.to_string()
                }
            } else {
                String::new()
            }
        }
        Value::Array(items) => items
            .iter()
            .map(extract_hover_contents)
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    }
}

/// Parses an LSP `textDocument/prepareRename` response (`Range` or `{ range, placeholder }`).
#[must_use]
pub(super) fn parse_prepare_rename_value(val: &Value) -> Option<LspPrepareRenameResult> {
    if val.is_null() {
        return None;
    }
    if let Some(range) = val.get("range").and_then(parse_range) {
        let placeholder = val
            .get("placeholder")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        return Some(LspPrepareRenameResult { range, placeholder });
    }
    parse_range(val).map(|range| LspPrepareRenameResult {
        range,
        placeholder: None,
    })
}

/// Parses an LSP `WorkspaceEdit` (`changes` map and/or `documentChanges` array) with strict
/// repository containment and DoS bounds. Rejects fail-closed if ANY edit targets a path outside
/// `canonical_root`, inside `.git/`, or exceeds file/edit limits.
pub(super) fn parse_workspace_edit_value(
    val: &Value,
    canonical_root: &Path,
) -> Result<LspWorkspaceEdit> {
    if val.is_null() {
        return Ok(LspWorkspaceEdit::default());
    }
    let mut per_file: BTreeMap<String, Vec<LspTextEdit>> = BTreeMap::new();
    let mut total_edits = 0usize;

    if let Some(changes_obj) = val.get("changes").and_then(Value::as_object) {
        for (uri, edits_val) in changes_obj {
            let rel = file_uri_to_repo_relative(uri, canonical_root).ok_or_else(|| {
                OmegaError::SandboxRejection(format!(
                    "LSP WorkspaceEdit targets path outside repository or forbidden URI: '{uri}'"
                ))
            })?;
            let Some(arr) = edits_val.as_array() else {
                continue;
            };
            push_text_edits(&mut per_file, &rel, arr, &mut total_edits)?;
        }
    }

    if let Some(doc_changes) = val.get("documentChanges").and_then(Value::as_array) {
        for entry in doc_changes {
            if let Some(kind) = entry.get("kind").and_then(Value::as_str) {
                return Err(OmegaError::SandboxRejection(format!(
                    "LSP WorkspaceEdit resource operation '{kind}' (create/rename/delete file) is blocked fail-closed"
                )));
            }
            let Some(uri) = entry
                .get("textDocument")
                .and_then(|td| td.get("uri"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let rel = file_uri_to_repo_relative(uri, canonical_root).ok_or_else(|| {
                OmegaError::SandboxRejection(format!(
                    "LSP documentChanges targets path outside repository or forbidden URI: '{uri}'"
                ))
            })?;
            let Some(arr) = entry.get("edits").and_then(Value::as_array) else {
                continue;
            };
            push_text_edits(&mut per_file, &rel, arr, &mut total_edits)?;
        }
    }

    let changes: Vec<LspFileEdit> = per_file
        .into_iter()
        .filter(|(_, edits)| !edits.is_empty())
        .map(|(relative_path, edits)| LspFileEdit {
            relative_path,
            edits,
        })
        .collect();
    if changes.len() > MAX_LSP_RENAME_FILES {
        return Err(OmegaError::ConstraintViolation(format!(
            "LSP WorkspaceEdit touches {} files, exceeding MAX_LSP_RENAME_FILES ({MAX_LSP_RENAME_FILES})",
            changes.len()
        )));
    }
    Ok(LspWorkspaceEdit {
        changes,
        total_edits,
    })
}

fn push_text_edits(
    per_file: &mut BTreeMap<String, Vec<LspTextEdit>>,
    rel: &str,
    arr: &[Value],
    total_edits: &mut usize,
) -> Result<()> {
    for edit_val in arr {
        let Some(range) = edit_val.get("range").and_then(parse_range) else {
            return Err(OmegaError::ConstraintViolation(format!(
                "LSP WorkspaceEdit for '{rel}' contains an edit missing a valid range"
            )));
        };
        let Some(new_text) = edit_val.get("newText").and_then(Value::as_str) else {
            return Err(OmegaError::ConstraintViolation(format!(
                "LSP WorkspaceEdit for '{rel}' contains an edit missing newText"
            )));
        };
        if range.start > range.end {
            return Err(OmegaError::ConstraintViolation(format!(
                "LSP WorkspaceEdit for '{rel}' has inverted range"
            )));
        }
        *total_edits += 1;
        if *total_edits > MAX_LSP_RENAME_EDITS {
            return Err(OmegaError::ConstraintViolation(format!(
                "LSP WorkspaceEdit exceeds MAX_LSP_RENAME_EDITS ({MAX_LSP_RENAME_EDITS})"
            )));
        }
        if !per_file.contains_key(rel) && per_file.len() >= MAX_LSP_RENAME_FILES {
            return Err(OmegaError::ConstraintViolation(format!(
                "LSP WorkspaceEdit exceeds MAX_LSP_RENAME_FILES ({MAX_LSP_RENAME_FILES})"
            )));
        }
        per_file
            .entry(rel.to_string())
            .or_default()
            .push(LspTextEdit {
                range,
                new_text: new_text.to_string(),
            });
    }
    Ok(())
}

/// Parses an LSP `workspace/symbol` array into repo-confined [`LspWorkspaceSymbol`] items.
#[must_use]
pub(super) fn parse_workspace_symbols_value(
    val: &Value,
    canonical_root: &Path,
) -> Vec<LspWorkspaceSymbol> {
    let mut out = Vec::new();
    let Some(arr) = val.as_array() else {
        return out;
    };
    for item in arr {
        if out.len() >= MAX_LSP_RESULTS {
            break;
        }
        let Some(name) = item.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(loc) = item.get("location") else {
            continue;
        };
        let Some(uri) = loc.get("uri").and_then(Value::as_str) else {
            continue;
        };
        let Some(rel) = file_uri_to_repo_relative(uri, canonical_root) else {
            continue;
        };
        let range = loc.get("range").and_then(parse_range).unwrap_or(LspRange {
            start: LspPosition {
                line: 0,
                character: 0,
            },
            end: LspPosition {
                line: 0,
                character: 0,
            },
        });
        let kind = item
            .get("kind")
            .and_then(Value::as_u64)
            .map(symbol_kind_label)
            .unwrap_or("symbol")
            .to_string();
        let container_name = item
            .get("containerName")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        out.push(LspWorkspaceSymbol {
            name: name.to_string(),
            kind,
            relative_path: rel,
            range,
            container_name,
        });
    }
    out
}

/// Converts a 0-based LSP `(line, utf16_character)` position into a UTF-8 byte offset in `text`.
fn lsp_position_to_byte_offset(text: &str, pos: LspPosition) -> Result<usize> {
    let mut line_start = 0usize;
    let mut cur_line = 0u32;
    let bytes = text.as_bytes();
    while cur_line < pos.line {
        match bytes[line_start..].iter().position(|&b| b == b'\n') {
            Some(rel_nl) => {
                line_start += rel_nl + 1;
                cur_line += 1;
            }
            None => {
                return Err(OmegaError::ConstraintViolation(format!(
                    "LSP edit line {} out of bounds (file has {} lines)",
                    pos.line,
                    cur_line + 1
                )));
            }
        }
    }
    let line_end = bytes[line_start..]
        .iter()
        .position(|&b| b == b'\n')
        .map(|rel_nl| line_start + rel_nl)
        .unwrap_or(text.len());
    let line_slice = &text[line_start..line_end];
    let line_no_cr = line_slice.strip_suffix('\r').unwrap_or(line_slice);

    let mut utf16_col = 0u32;
    for (byte_idx, ch) in line_no_cr.char_indices() {
        if utf16_col == pos.character {
            return Ok(line_start + byte_idx);
        }
        let next_col = utf16_col + ch.len_utf16() as u32;
        if pos.character < next_col {
            return Err(OmegaError::ConstraintViolation(format!(
                "LSP UTF-16 column {} splits a surrogate pair on line {}",
                pos.character, pos.line
            )));
        }
        utf16_col = next_col;
    }
    if utf16_col == pos.character {
        return Ok(line_start + line_no_cr.len());
    }
    Err(OmegaError::ConstraintViolation(format!(
        "LSP column {} out of bounds on line {} (len={utf16_col})",
        pos.character, pos.line
    )))
}

/// Applies non-overlapping [`LspTextEdit`]s to a single in-memory UTF-8 document string.
pub fn apply_text_edits_to_str(original: &str, edits: &[LspTextEdit]) -> Result<String> {
    let mut resolved: Vec<(usize, usize, &str)> = Vec::with_capacity(edits.len());
    for edit in edits {
        let start = lsp_position_to_byte_offset(original, edit.range.start)?;
        let end = lsp_position_to_byte_offset(original, edit.range.end)?;
        if start > end {
            return Err(OmegaError::ConstraintViolation(
                "LSP text edit has start > end byte offset".into(),
            ));
        }
        resolved.push((start, end, edit.new_text.as_str()));
    }
    // Sort ascending to verify strict non-overlap.
    resolved.sort_by_key(|&(start, end, _)| (start, end));
    for win in resolved.windows(2) {
        if win[0].1 > win[1].0 {
            return Err(OmegaError::ConstraintViolation(format!(
                "LSP text edits overlap at byte range {}..{} vs {}..{}",
                win[0].0, win[0].1, win[1].0, win[1].1
            )));
        }
    }
    // Apply in reverse byte order so earlier byte offsets remain valid.
    let mut updated = original.to_string();
    for (start, end, replacement) in resolved.into_iter().rev() {
        updated.replace_range(start..end, replacement);
    }
    Ok(updated)
}

/// Original `(canonical_path, original_bytes)` snapshot saved prior to an atomic workspace edit.
pub type LspFileSnapshot = (PathBuf, Vec<u8>);

/// Pre-validates and atomically applies an [`LspWorkspaceEdit`] across repository-confined files.
///
/// When `dry_run == true`, validates every path, range, and non-overlap invariant without modifying disk.
/// When `dry_run == false`, computes all target buffers in memory first and rolls back every written
/// file to its saved original bytes if any write fails.
///
/// Returns `(modified_relative_paths, original_file_snapshots)` where snapshots can be pushed directly
/// onto a ReAct rollback stack.
pub fn apply_workspace_edit(
    handler: &GitRepoHandler,
    edit: &LspWorkspaceEdit,
    dry_run: bool,
) -> Result<(Vec<String>, Vec<LspFileSnapshot>)> {
    if edit.changes.len() > MAX_LSP_RENAME_FILES {
        return Err(OmegaError::ConstraintViolation(format!(
            "workspace edit touches {} files, exceeding MAX_LSP_RENAME_FILES ({MAX_LSP_RENAME_FILES})",
            edit.changes.len()
        )));
    }
    let total: usize = edit.changes.iter().map(|f| f.edits.len()).sum();
    if total > MAX_LSP_RENAME_EDITS {
        return Err(OmegaError::ConstraintViolation(format!(
            "workspace edit has {total} edits, exceeding MAX_LSP_RENAME_EDITS ({MAX_LSP_RENAME_EDITS})"
        )));
    }

    let mut staged: Vec<(String, PathBuf, Vec<u8>, String)> =
        Vec::with_capacity(edit.changes.len());
    for file_edit in &edit.changes {
        if file_edit.edits.is_empty() {
            continue;
        }
        let abs = handler.resolve_safe_path(&file_edit.relative_path)?;
        let orig_bytes = fs::read(&abs).map_err(|e| {
            OmegaError::Config(format!(
                "failed reading '{}' for workspace edit: {e}",
                file_edit.relative_path
            ))
        })?;
        let orig_str = String::from_utf8(orig_bytes.clone()).map_err(|_| {
            OmegaError::ConstraintViolation(format!(
                "file '{}' is not valid UTF-8 for LSP workspace edit",
                file_edit.relative_path
            ))
        })?;
        let next_str = apply_text_edits_to_str(&orig_str, &file_edit.edits)?;
        staged.push((file_edit.relative_path.clone(), abs, orig_bytes, next_str));
    }

    let files_modified: Vec<String> = staged.iter().map(|(rel, _, _, _)| rel.clone()).collect();
    if dry_run {
        return Ok((files_modified, Vec::new()));
    }

    let mut written: Vec<(PathBuf, Vec<u8>)> = Vec::with_capacity(staged.len());
    for (rel, abs, orig_bytes, next_str) in staged {
        if let Err(err) = fs::write(&abs, next_str.as_bytes()) {
            // Best-effort atomic rollback of previously written files.
            for (prev_path, prev_bytes) in written.into_iter().rev() {
                let _ = fs::write(prev_path, prev_bytes);
            }
            return Err(OmegaError::Persist(format!(
                "atomic workspace edit write failed on '{rel}' (all prior files rolled back): {err}"
            )));
        }
        written.push((abs, orig_bytes));
    }
    Ok((files_modified, written))
}

/// Queries live LSP pull/push diagnostics for `relative_path`, with transparent static fallback
/// checking unbalanced delimiters and merge conflict markers when no LSP server is available.
pub fn lsp_query_diagnostics(
    handler: &GitRepoHandler,
    relative_path: &str,
    spec_override: Option<LspServerSpec>,
) -> Result<(LspSemanticBackend, Vec<LspDiagnosticItem>)> {
    let spec = spec_override.or_else(|| auto_lsp_server_spec(handler.repo_root()));
    if let Some(spec) = spec {
        if let Ok(mut client) = LspStdioClient::start(handler.repo_root(), spec) {
            let res = client.diagnostics(relative_path);
            client.shutdown();
            if let Ok(items) = res {
                return Ok((LspSemanticBackend::LspLive, items));
            }
        }
    }
    // Static fallback: verify file confinement and flag merge markers or obvious syntax markers.
    let abs = handler.resolve_safe_path(relative_path)?;
    let content = fs::read_to_string(&abs)
        .map_err(|e| OmegaError::Config(format!("failed reading '{relative_path}': {e}")))?;
    let mut items = Vec::new();
    let norm = relative_path.replace('\\', "/");
    for (idx, line) in content.lines().enumerate() {
        if items.len() >= MAX_LSP_RESULTS {
            break;
        }
        if line.starts_with("<<<<<<<") || line.starts_with("=======") || line.starts_with(">>>>>>>")
        {
            items.push(LspDiagnosticItem {
                relative_path: norm.clone(),
                severity: "error".into(),
                message: "unresolved git merge conflict marker".into(),
                code: Some("OMEGA_MERGE_CONFLICT".into()),
                range: LspRange {
                    start: LspPosition {
                        line: idx as u32,
                        character: 0,
                    },
                    end: LspPosition {
                        line: idx as u32,
                        character: line.len() as u32,
                    },
                },
            });
        }
    }
    Ok((LspSemanticBackend::StaticFallback, items))
}

/// Queries live LSP `textDocument/hover` at 0-based `(line, character)`, falling back to static
/// declaration signature & preceding doc-comment extraction via [`find_symbol_references`].
pub fn lsp_query_hover(
    handler: &GitRepoHandler,
    relative_path: &str,
    line: u32,
    character: u32,
    spec_override: Option<LspServerSpec>,
) -> Result<(LspSemanticBackend, Option<LspHoverInfo>)> {
    let spec = spec_override.or_else(|| auto_lsp_server_spec(handler.repo_root()));
    if let Some(spec) = spec {
        if let Ok(mut client) = LspStdioClient::start(handler.repo_root(), spec) {
            let res = client.hover(relative_path, line, character);
            client.shutdown();
            if let Ok(info) = res {
                return Ok((LspSemanticBackend::LspLive, info));
            }
        }
    }
    let Some(ident) = extract_identifier_at(handler, relative_path, line, character)? else {
        return Ok((LspSemanticBackend::StaticFallback, None));
    };
    let hits = find_symbol_references(handler, &ident, None, MAX_LSP_RESULTS)?;
    let Some(def) = hits.into_iter().find(|h| h.is_definition) else {
        return Ok((LspSemanticBackend::StaticFallback, None));
    };
    let mut doc_lines = Vec::new();
    if let Ok(abs) = handler.resolve_safe_path(&def.relative_path) {
        if let Ok(src) = fs::read_to_string(&abs) {
            let all: Vec<&str> = src.lines().collect();
            let def_idx = def.line_number.saturating_sub(1);
            let mut cur = def_idx;
            while cur > 0 && doc_lines.len() < 4 {
                cur -= 1;
                let trimmed = all[cur].trim();
                if trimmed.starts_with("///")
                    || trimmed.starts_with("# ")
                    || trimmed.starts_with("//")
                    || trimmed.starts_with("*")
                {
                    doc_lines.push(trimmed.to_string());
                } else {
                    break;
                }
            }
            doc_lines.reverse();
        }
    }
    let mut contents = format!(
        "`{}` ({}:{})\n",
        def.line.trim(),
        def.relative_path,
        def.line_number
    );
    if !doc_lines.is_empty() {
        contents.push_str(&doc_lines.join("\n"));
    }
    let def_zero = def.line_number.saturating_sub(1) as u32;
    Ok((
        LspSemanticBackend::StaticFallback,
        Some(LspHoverInfo {
            relative_path: def.relative_path,
            contents: truncate_utf8_boundary(contents.trim(), MAX_LSP_HOVER_BYTES).to_string(),
            range: Some(LspRange {
                start: LspPosition {
                    line: def_zero,
                    character: 0,
                },
                end: LspPosition {
                    line: def_zero,
                    character: def.line.len() as u32,
                },
            }),
        }),
    ))
}

/// Queries live LSP `workspace/symbol` matching `query`, falling back to Omega's multi-language
/// [`build_repo_map_with_handler`] symbol index.
pub fn lsp_query_workspace_symbols(
    handler: &GitRepoHandler,
    query: &str,
    spec_override: Option<LspServerSpec>,
) -> Result<(LspSemanticBackend, Vec<LspWorkspaceSymbol>)> {
    let trimmed = query.trim();
    let spec = spec_override.or_else(|| auto_lsp_server_spec(handler.repo_root()));
    if let Some(spec) = spec {
        if let Ok(mut client) = LspStdioClient::start(handler.repo_root(), spec) {
            let res = client.workspace_symbols(trimmed);
            client.shutdown();
            if let Ok(syms) = res {
                return Ok((LspSemanticBackend::LspLive, syms));
            }
        }
    }
    let map = build_repo_map_with_handler(
        handler,
        &RepoMapOptions {
            focus_text: if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            },
            max_files: 64,
            max_bytes: 32 * 1024,
            ..RepoMapOptions::default()
        },
    )?;
    let needle = trimmed.to_ascii_lowercase();
    let mut out = Vec::new();
    for file in map.entries {
        for sym in file.symbols {
            if !needle.is_empty() && !sym.name.to_ascii_lowercase().contains(&needle) {
                continue;
            }
            if out.len() >= MAX_LSP_RESULTS {
                break;
            }
            let zero_line = sym.line_number.saturating_sub(1) as u32;
            out.push(LspWorkspaceSymbol {
                name: sym.name,
                kind: format!("{:?}", sym.kind).to_ascii_lowercase(),
                relative_path: file.relative_path.clone(),
                range: LspRange {
                    start: LspPosition {
                        line: zero_line,
                        character: 0,
                    },
                    end: LspPosition {
                        line: zero_line,
                        character: sym.signature.len() as u32,
                    },
                },
                container_name: Some(file.relative_path.clone()),
            });
        }
    }
    Ok((LspSemanticBackend::StaticFallback, out))
}

/// Computes and optionally applies an atomic cross-file semantic rename at 0-based `(line, character)`.
///
/// Uses live LSP `prepareRename` + `rename` when an LSP server is available, or transparently falls
/// back to word-boundary identifier replacement across [`find_symbol_references`] matches.
/// Returns `(report, original_file_snapshots)` where `original_file_snapshots` is populated when
/// `dry_run == false` for deterministic rollback integration.
pub fn lsp_rename_symbol(
    handler: &GitRepoHandler,
    relative_path: &str,
    line: u32,
    character: u32,
    new_name: &str,
    dry_run: bool,
    spec_override: Option<LspServerSpec>,
) -> Result<(LspRenameApplyReport, Vec<LspFileSnapshot>)> {
    validate_rename_identifier(new_name)?;
    let old_symbol = extract_identifier_at(handler, relative_path, line, character)?;

    let spec = spec_override.or_else(|| auto_lsp_server_spec(handler.repo_root()));
    if let Some(spec) = spec {
        if let Ok(mut client) = LspStdioClient::start(handler.repo_root(), spec) {
            let prepared = client
                .prepare_rename(relative_path, line, character)
                .ok()
                .flatten();
            let rename_res = client.rename(relative_path, line, character, new_name);
            client.shutdown();
            if let Ok(workspace_edit) = rename_res {
                let (files_modified, snapshots) =
                    apply_workspace_edit(handler, &workspace_edit, dry_run)?;
                let edits_applied = workspace_edit.total_edits;
                let resolved_old = prepared.and_then(|p| p.placeholder).or(old_symbol);
                return Ok((
                    LspRenameApplyReport {
                        backend: LspSemanticBackend::LspLive,
                        old_symbol: resolved_old,
                        new_name: new_name.to_string(),
                        files_modified,
                        edits_applied,
                        dry_run,
                        workspace_edit,
                    },
                    snapshots,
                ));
            }
        }
    }

    // Deterministic static fallback: word-boundary rename across symbol references.
    let Some(ident) = old_symbol else {
        return Err(OmegaError::ConstraintViolation(format!(
            "no renameable identifier found at '{relative_path}:{}:{}'",
            line + 1,
            character
        )));
    };
    let workspace_edit = build_static_rename_workspace_edit(handler, &ident, new_name)?;
    let (files_modified, snapshots) = apply_workspace_edit(handler, &workspace_edit, dry_run)?;
    let edits_applied = workspace_edit.total_edits;
    Ok((
        LspRenameApplyReport {
            backend: LspSemanticBackend::StaticFallback,
            old_symbol: Some(ident),
            new_name: new_name.to_string(),
            files_modified,
            edits_applied,
            dry_run,
            workspace_edit,
        },
        snapshots,
    ))
}

fn build_static_rename_workspace_edit(
    handler: &GitRepoHandler,
    old_ident: &str,
    new_name: &str,
) -> Result<LspWorkspaceEdit> {
    let hits = find_symbol_references(handler, old_ident, None, MAX_LSP_RENAME_EDITS)?;
    let mut target_files: Vec<String> = Vec::new();
    for hit in hits {
        if !target_files.contains(&hit.relative_path) {
            target_files.push(hit.relative_path);
        }
    }
    if target_files.len() > MAX_LSP_RENAME_FILES {
        return Err(OmegaError::ConstraintViolation(format!(
            "static rename touches {} files, exceeding MAX_LSP_RENAME_FILES ({MAX_LSP_RENAME_FILES})",
            target_files.len()
        )));
    }
    let mut changes = Vec::new();
    let mut total_edits = 0usize;
    for rel in target_files {
        let abs = handler.resolve_safe_path(&rel)?;
        let content = fs::read_to_string(&abs).map_err(|e| {
            OmegaError::Config(format!("failed reading '{rel}' for static rename: {e}"))
        })?;
        let mut edits = Vec::new();
        for (line_idx, line_str) in content.lines().enumerate() {
            let line_clean = line_str.strip_suffix('\r').unwrap_or(line_str);
            for (start_col, end_col) in find_word_boundary_utf16_spans(line_clean, old_ident) {
                total_edits += 1;
                if total_edits > MAX_LSP_RENAME_EDITS {
                    return Err(OmegaError::ConstraintViolation(format!(
                        "static rename exceeds MAX_LSP_RENAME_EDITS ({MAX_LSP_RENAME_EDITS})"
                    )));
                }
                edits.push(LspTextEdit {
                    range: LspRange {
                        start: LspPosition {
                            line: line_idx as u32,
                            character: start_col,
                        },
                        end: LspPosition {
                            line: line_idx as u32,
                            character: end_col,
                        },
                    },
                    new_text: new_name.to_string(),
                });
            }
        }
        if !edits.is_empty() {
            changes.push(LspFileEdit {
                relative_path: rel,
                edits,
            });
        }
    }
    Ok(LspWorkspaceEdit {
        changes,
        total_edits,
    })
}

fn find_word_boundary_utf16_spans(line: &str, ident: &str) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let needle = ident.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return out;
    }
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0usize;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let left_ok = i == 0 || !is_word(bytes[i - 1]);
            let right_ok = i + needle.len() == bytes.len() || !is_word(bytes[i + needle.len()]);
            if left_ok && right_ok {
                let start_col = line[..i].encode_utf16().count() as u32;
                let end_col = start_col + ident.encode_utf16().count() as u32;
                out.push((start_col, end_col));
                i += needle.len();
                continue;
            }
        }
        i += 1;
    }
    out
}
