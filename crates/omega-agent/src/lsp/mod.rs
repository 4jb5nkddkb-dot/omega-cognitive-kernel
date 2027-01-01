//! Lightweight Stdio LSP 3.17 Semantic Bridge (`v9.0` Phase 1).
//!
//! Provides zero-dependency `Content-Length` framed JSON-RPC 2.0 communication with
//! allowlisted local language servers (`rust-analyzer`, `basedpyright-langserver`,
//! `pyright-langserver`, `pylsp`, `typescript-language-server`, `gopls`, `clangd`),
//! complete with:
//! - Ambient secret scrubbing (`env_clear()` + [`ALLOWED_LSP_ENV_VARS`])
//! - Canonical repository containment on every returned `file://` URI
//! - Bounded wall-clock timeouts and leak-free RAII subprocess shutdown
//! - Transparent static fallback to [`crate::diagnostics::find_symbol_references`]
//!   and [`crate::repo_map`] when no language server binary is installed on the host.

mod client;
mod refactor;
#[cfg(test)]
mod tests;
mod types;

pub use client::{
    file_uri_to_repo_relative, path_to_file_uri, read_lsp_frame, write_lsp_frame, LspStdioClient,
};
pub use refactor::{
    apply_text_edits_to_str, apply_workspace_edit, lsp_query_diagnostics, lsp_query_hover,
    lsp_query_workspace_symbols, lsp_rename_symbol, LspFileSnapshot,
};
pub use types::{
    validate_lsp_program, validate_rename_identifier, LspDiagnosticItem, LspDocumentSymbol,
    LspFileEdit, LspHoverInfo, LspLanguage, LspLocation, LspPosition, LspPrepareRenameResult,
    LspProbeReport, LspRange, LspRenameApplyReport, LspSemanticBackend, LspServerSpec, LspTextEdit,
    LspWorkspaceEdit, LspWorkspaceSymbol, ALLOWED_LSP_ENV_VARS, ALLOWED_LSP_SERVERS,
    DEFAULT_LSP_TIMEOUT_MS, MAX_LSP_HOVER_BYTES, MAX_LSP_MESSAGE_BYTES, MAX_LSP_RENAME_EDITS,
    MAX_LSP_RENAME_FILES, MAX_LSP_RESULTS,
};

use crate::diagnostics::find_symbol_references;
use crate::repo_fix::GitRepoHandler;
use omega_core::{OmegaError, Result};
use std::fs;
use std::path::{Path, PathBuf};

/// Searches `PATH` directly (without spawning a shell) for an executable binary name.
#[must_use]
pub fn find_binary_on_path(program: &str) -> Option<PathBuf> {
    if program.trim().is_empty() {
        return None;
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{program}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
            let cmd = dir.join(format!("{program}.cmd"));
            if cmd.is_file() {
                return Some(cmd);
            }
        }
    }
    None
}

/// Detects the repository's primary language and probes whether a matching allowlisted LSP server is installed.
#[must_use]
pub fn detect_lsp_server_for_repo(repo_root: &Path) -> LspProbeReport {
    let root_str = fs::canonicalize(repo_root)
        .unwrap_or_else(|_| repo_root.to_path_buf())
        .to_string_lossy()
        .to_string();

    let candidates: Vec<(LspLanguage, &str, Vec<&str>)> = if repo_root.join("Cargo.toml").is_file()
    {
        vec![(LspLanguage::Rust, "rust-analyzer", vec![])]
    } else if repo_root.join("pyproject.toml").is_file()
        || repo_root.join("requirements.txt").is_file()
        || repo_root.join("setup.py").is_file()
    {
        vec![
            (
                LspLanguage::Python,
                "basedpyright-langserver",
                vec!["--stdio"],
            ),
            (LspLanguage::Python, "pyright-langserver", vec!["--stdio"]),
            (LspLanguage::Python, "pylsp", vec![]),
        ]
    } else if repo_root.join("tsconfig.json").is_file() || repo_root.join("package.json").is_file()
    {
        vec![(
            LspLanguage::TypeScript,
            "typescript-language-server",
            vec!["--stdio"],
        )]
    } else if repo_root.join("go.mod").is_file() {
        vec![(LspLanguage::Go, "gopls", vec![])]
    } else if repo_root.join("CMakeLists.txt").is_file()
        || repo_root.join("compile_commands.json").is_file()
    {
        vec![(LspLanguage::Cpp, "clangd", vec![])]
    } else {
        vec![]
    };

    if candidates.is_empty() {
        return LspProbeReport {
            repo_root: root_str,
            detected_language: None,
            server_program: None,
            server_args: Vec::new(),
            server_available: false,
            resolved_path: None,
            fallback_mode: "static_symbol_refs (no recognized language manifest)".into(),
        };
    }

    for (lang, prog, args) in &candidates {
        if let Some(found) = find_binary_on_path(prog) {
            return LspProbeReport {
                repo_root: root_str,
                detected_language: Some(*lang),
                server_program: Some((*prog).to_string()),
                server_args: args.iter().map(|s| (*s).to_string()).collect(),
                server_available: true,
                resolved_path: Some(found.to_string_lossy().to_string()),
                fallback_mode: "lsp_live".into(),
            };
        }
    }

    let (lang, prog, args) = &candidates[0];
    LspProbeReport {
        repo_root: root_str,
        detected_language: Some(*lang),
        server_program: Some((*prog).to_string()),
        server_args: args.iter().map(|s| (*s).to_string()).collect(),
        server_available: false,
        resolved_path: None,
        fallback_mode: format!(
            "static_symbol_refs (install `{prog}` on PATH to enable live LSP semantic queries)"
        ),
    }
}

/// Builds a ready-to-launch [`LspServerSpec`] if an allowlisted server is available for `repo_root`.
#[must_use]
pub fn auto_lsp_server_spec(repo_root: &Path) -> Option<LspServerSpec> {
    let probe = detect_lsp_server_for_repo(repo_root);
    if !probe.server_available {
        return None;
    }
    let lang = probe.detected_language?;
    let prog = probe.server_program?;
    LspServerSpec::for_allowlisted(lang, prog, probe.server_args).ok()
}

/// Extracts the identifier token under 0-based `(line, character)` inside a repository file.
pub fn extract_identifier_at(
    handler: &GitRepoHandler,
    relative_path: &str,
    line: u32,
    character: u32,
) -> Result<Option<String>> {
    let abs = handler.resolve_safe_path(relative_path)?;
    let content = fs::read_to_string(&abs)
        .map_err(|e| OmegaError::Config(format!("failed reading '{relative_path}': {e}")))?;
    let Some(line_str) = content.lines().nth(line as usize) else {
        return Ok(None);
    };
    let chars: Vec<char> = line_str.chars().collect();
    if chars.is_empty() {
        return Ok(None);
    }
    let mut idx = (character as usize).min(chars.len().saturating_sub(1));
    let is_ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    if !is_ident(chars[idx]) && idx > 0 && is_ident(chars[idx - 1]) {
        idx -= 1;
    }
    if !is_ident(chars[idx]) {
        return Ok(None);
    }
    let mut start = idx;
    while start > 0 && is_ident(chars[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < chars.len() && is_ident(chars[end]) {
        end += 1;
    }
    let ident: String = chars[start..end].iter().collect();
    if ident.is_empty() || ident.chars().all(|c| c.is_ascii_digit()) {
        Ok(None)
    } else {
        Ok(Some(ident))
    }
}

/// Queries semantic `goto_definition` via a live LSP server when available, or falls back
/// transparently to Omega's zero-dependency static symbol definition index.
pub fn lsp_query_definition(
    handler: &GitRepoHandler,
    relative_path: &str,
    line: u32,
    character: u32,
    spec_override: Option<LspServerSpec>,
) -> Result<(LspSemanticBackend, Vec<LspLocation>)> {
    let spec = spec_override.or_else(|| auto_lsp_server_spec(handler.repo_root()));
    if let Some(spec) = spec {
        if let Ok(mut client) = LspStdioClient::start(handler.repo_root(), spec) {
            let res = client.goto_definition(relative_path, line, character);
            client.shutdown();
            if let Ok(locs) = res {
                return Ok((LspSemanticBackend::LspLive, locs));
            }
        }
    }
    // Deterministic static fallback using identifier under cursor.
    let Some(ident) = extract_identifier_at(handler, relative_path, line, character)? else {
        return Ok((LspSemanticBackend::StaticFallback, Vec::new()));
    };
    let hits = find_symbol_references(handler, &ident, None, MAX_LSP_RESULTS)?;
    let locs = hits
        .into_iter()
        .filter(|h| h.is_definition)
        .map(|h| LspLocation {
            relative_path: h.relative_path,
            range: LspRange {
                start: LspPosition {
                    line: h.line_number.saturating_sub(1) as u32,
                    character: 0,
                },
                end: LspPosition {
                    line: h.line_number.saturating_sub(1) as u32,
                    character: h.line.len() as u32,
                },
            },
            preview: Some(h.line),
        })
        .collect();
    Ok((LspSemanticBackend::StaticFallback, locs))
}

/// Queries semantic `find_references` via a live LSP server when available, or falls back
/// transparently to Omega's zero-dependency static symbol reference index.
pub fn lsp_query_references(
    handler: &GitRepoHandler,
    relative_path: &str,
    line: u32,
    character: u32,
    include_declaration: bool,
    spec_override: Option<LspServerSpec>,
) -> Result<(LspSemanticBackend, Vec<LspLocation>)> {
    let spec = spec_override.or_else(|| auto_lsp_server_spec(handler.repo_root()));
    if let Some(spec) = spec {
        if let Ok(mut client) = LspStdioClient::start(handler.repo_root(), spec) {
            let res = client.find_references(relative_path, line, character, include_declaration);
            client.shutdown();
            if let Ok(locs) = res {
                return Ok((LspSemanticBackend::LspLive, locs));
            }
        }
    }
    let Some(ident) = extract_identifier_at(handler, relative_path, line, character)? else {
        return Ok((LspSemanticBackend::StaticFallback, Vec::new()));
    };
    let hits = find_symbol_references(handler, &ident, None, MAX_LSP_RESULTS)?;
    let locs = hits
        .into_iter()
        .filter(|h| include_declaration || !h.is_definition)
        .map(|h| LspLocation {
            relative_path: h.relative_path,
            range: LspRange {
                start: LspPosition {
                    line: h.line_number.saturating_sub(1) as u32,
                    character: 0,
                },
                end: LspPosition {
                    line: h.line_number.saturating_sub(1) as u32,
                    character: h.line.len() as u32,
                },
            },
            preview: Some(h.line),
        })
        .collect();
    Ok((LspSemanticBackend::StaticFallback, locs))
}

/// Queries semantic `document_symbols` via a live LSP server when available, or falls back
/// to lightweight static top-level declaration extraction.
pub fn lsp_query_document_symbols(
    handler: &GitRepoHandler,
    relative_path: &str,
    spec_override: Option<LspServerSpec>,
) -> Result<(LspSemanticBackend, Vec<LspDocumentSymbol>)> {
    let spec = spec_override.or_else(|| auto_lsp_server_spec(handler.repo_root()));
    if let Some(spec) = spec {
        if let Ok(mut client) = LspStdioClient::start(handler.repo_root(), spec) {
            let res = client.document_symbols(relative_path);
            client.shutdown();
            if let Ok(syms) = res {
                return Ok((LspSemanticBackend::LspLive, syms));
            }
        }
    }
    let abs = handler.resolve_safe_path(relative_path)?;
    let content = fs::read_to_string(&abs)
        .map_err(|e| OmegaError::Config(format!("failed reading '{relative_path}': {e}")))?;
    let mut syms = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        if syms.len() >= MAX_LSP_RESULTS {
            break;
        }
        let trimmed = line.trim();
        let extracted = extract_static_symbol_line(trimmed);
        if let Some((kind, name)) = extracted {
            syms.push(LspDocumentSymbol {
                name,
                kind: kind.to_string(),
                relative_path: relative_path.replace('\\', "/"),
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
                detail: Some(trimmed.chars().take(120).collect()),
            });
        }
    }
    Ok((LspSemanticBackend::StaticFallback, syms))
}

fn extract_static_symbol_line(trimmed: &str) -> Option<(&'static str, String)> {
    let patterns: &[(&str, &str)] = &[
        ("pub async fn ", "function"),
        ("pub fn ", "function"),
        ("async fn ", "function"),
        ("fn ", "function"),
        ("pub struct ", "struct"),
        ("struct ", "struct"),
        ("pub enum ", "enum"),
        ("enum ", "enum"),
        ("pub trait ", "interface"),
        ("trait ", "interface"),
        ("async def ", "function"),
        ("def ", "function"),
        ("class ", "class"),
        ("export async function ", "function"),
        ("export function ", "function"),
        ("function ", "function"),
        ("export class ", "class"),
        ("export interface ", "interface"),
        ("func ", "function"),
    ];
    for (prefix, kind) in patterns {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                return Some((kind, name));
            }
        }
    }
    None
}
