//! Tool dispatch, autonomy checks, and bounded prompt builders for the ReAct loop.

use super::{
    ReactFixOptions, WriteCheckpoint, MAX_REACT_OBSERVATION_BYTES, MAX_REACT_READ_BYTES,
    MAX_REACT_TRANSCRIPT_BYTES,
};
use crate::autonomy::{ActionRiskTier, AutonomyContext, AutonomyDecision, AutonomyPolicy};
use crate::diagnostics::{find_symbol_references, run_structured_diagnostics};
use crate::lsp::{
    lsp_query_definition, lsp_query_diagnostics, lsp_query_hover, lsp_query_references,
    lsp_query_workspace_symbols, lsp_rename_symbol, LspSemanticBackend,
};
use crate::repo_config::truncate_utf8_boundary;
use crate::repo_fix::{apply_unified_diff, GitRepoHandler, MAX_CREATE_FILE_BYTES};
use crate::repo_map::{build_repo_map_with_handler, RepoMapOptions};
use crate::runner::current_epoch_secs;
use omega_core::{OmegaError, Result};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;

pub(super) fn check_autonomy(
    policy: &mut AutonomyPolicy,
    tier: ActionRiskTier,
    scope: &str,
    in_hard_sandbox: bool,
) -> Result<()> {
    let ctx = AutonomyContext {
        scope: scope.to_string(),
        risk_tier: tier,
        has_rollback_checkpoint: true,
        in_hard_sandbox,
        now_epoch_secs: current_epoch_secs(),
    };
    match policy.evaluate(&ctx, None) {
        AutonomyDecision::Allow => Ok(()),
        AutonomyDecision::RequireHitl { reason } => Err(OmegaError::ExecutionBlocked(format!(
            "autonomy HITL approval required for '{scope}': {reason}"
        ))),
        AutonomyDecision::Deny { reason } => Err(OmegaError::ExecutionBlocked(format!(
            "autonomy denied '{scope}': {reason}"
        ))),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn execute_react_tool(
    handler: &GitRepoHandler,
    policy: &mut AutonomyPolicy,
    in_hard_sandbox: bool,
    tool: &str,
    args: &Value,
    opts: &ReactFixOptions,
    scoped_subdir: Option<&str>,
    rollback_stack: &mut Vec<WriteCheckpoint>,
    modified_files: &mut BTreeSet<String>,
    write_actions_applied: &mut usize,
    max_writes: usize,
) -> Result<(&'static str, String)> {
    match tool {
        "read_file" => {
            let rel = args
                .get("relative_path")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let abs = match handler.resolve_safe_path(rel) {
                Ok(p) => p,
                Err(e) => return Ok(("error", format!("read_file rejected: {e}"))),
            };
            let content = match fs::read_to_string(&abs) {
                Ok(c) => c,
                Err(e) => return Ok(("error", format!("read_file failed on '{rel}': {e}"))),
            };
            let start = args
                .get("start_line")
                .and_then(Value::as_u64)
                .map(|n| n.max(1) as usize)
                .unwrap_or(1);
            let end = args
                .get("end_line")
                .and_then(Value::as_u64)
                .map(|n| n as usize);
            let numbered: String = content
                .lines()
                .enumerate()
                .filter(|(idx, _)| {
                    let line_no = idx + 1;
                    line_no >= start && end.is_none_or(|e| line_no <= e)
                })
                .map(|(idx, line)| format!("{}: {line}", idx + 1))
                .collect::<Vec<_>>()
                .join("\n");
            Ok((
                "ok",
                truncate_utf8_boundary(&numbered, MAX_REACT_READ_BYTES).to_string(),
            ))
        }
        "search_repo" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if query.is_empty() {
                return Ok(("error", "search_repo requires non-empty 'query'".into()));
            }
            let limit = args
                .get("max_matches")
                .and_then(Value::as_u64)
                .map(|n| (n as usize).clamp(1, 25))
                .unwrap_or(15);
            match handler.search_repo(query, scoped_subdir, limit, false) {
                Ok(hits) if hits.is_empty() => Ok(("ok", format!("no matches for '{query}'"))),
                Ok(hits) => {
                    let rendered = hits
                        .into_iter()
                        .map(|h| format!("{}:{}: {}", h.relative_path, h.line_number, h.line))
                        .collect::<Vec<_>>()
                        .join("\n");
                    Ok(("ok", rendered))
                }
                Err(e) => Ok(("error", format!("search_repo error: {e}"))),
            }
        }
        "list_files" => {
            let subdir = args
                .get("subdir")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or(scoped_subdir);
            match handler.list_files(subdir, 120) {
                Ok(files) => Ok(("ok", files.join("\n"))),
                Err(e) => Ok(("error", format!("list_files error: {e}"))),
            }
        }
        "repo_map" => {
            let focus = args
                .get("focus_query")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            match build_repo_map_with_handler(
                handler,
                &RepoMapOptions {
                    subdir: scoped_subdir.map(ToString::to_string),
                    focus_text: focus,
                    max_files: 24,
                    max_bytes: 4096,
                    ..RepoMapOptions::default()
                },
            ) {
                Ok(map) => Ok(("ok", map.rendered)),
                Err(e) => Ok(("error", format!("repo_map error: {e}"))),
            }
        }
        "run_test" => {
            let argv: Vec<String> = args
                .get("argv")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(|| opts.test_command.clone());
            match handler.run_allowed_command(&argv) {
                Ok((passed, output)) => Ok((
                    if passed { "ok" } else { "error" },
                    format!(
                        "exit={} cmd=`{}`\n{}",
                        if passed { "0 (PASS)" } else { "non-zero (FAIL)" },
                        argv.join(" "),
                        truncate_utf8_boundary(&output, MAX_REACT_OBSERVATION_BYTES)
                    ),
                )),
                Err(e) => Ok(("error", format!("run_test rejected: {e}"))),
            }
        }
        "run_diagnostics" => {
            let argv: Vec<String> = args
                .get("argv")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(|| opts.test_command.clone());
            match run_structured_diagnostics(handler, &argv) {
                Ok(rep) => {
                    let rendered = serde_json::to_string(&rep)
                        .unwrap_or_else(|_| format!("passed={}", rep.passed));
                    Ok((
                        if rep.passed { "ok" } else { "error" },
                        truncate_utf8_boundary(&rendered, MAX_REACT_OBSERVATION_BYTES).to_string(),
                    ))
                }
                Err(e) => Ok(("error", format!("run_diagnostics rejected: {e}"))),
            }
        }
        "symbol_refs" => {
            let sym = args
                .get("symbol")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let limit = args
                .get("max_matches")
                .and_then(Value::as_u64)
                .map(|n| (n as usize).clamp(1, 32))
                .unwrap_or(20);
            match find_symbol_references(handler, sym, scoped_subdir, limit) {
                Ok(hits) if hits.is_empty() => Ok(("ok", format!("no symbol refs for '{sym}'"))),
                Ok(hits) => {
                    let rendered = hits
                        .into_iter()
                        .map(|h| {
                            let tag = if h.is_definition { "DEF" } else { "REF" };
                            format!("[{tag}] {}:{}: {}", h.relative_path, h.line_number, h.line)
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    Ok((
                        "ok",
                        truncate_utf8_boundary(&rendered, MAX_REACT_OBSERVATION_BYTES).to_string(),
                    ))
                }
                Err(e) => Ok(("error", format!("symbol_refs error: {e}"))),
            }
        }
        "lsp_definition" => {
            let rel = args
                .get("relative_path")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let line_1based = args.get("line").and_then(Value::as_u64).unwrap_or(1);
            let character = args.get("character").and_then(Value::as_u64).unwrap_or(0) as u32;
            let zero_line = line_1based.saturating_sub(1) as u32;
            match lsp_query_definition(
                handler,
                rel,
                zero_line,
                character,
                opts.lsp_server_override.clone(),
            ) {
                Ok((backend, locs)) if locs.is_empty() => Ok((
                    "ok",
                    format!(
                        "[{}] no definition found at {rel}:{line_1based}:{character}",
                        if backend == LspSemanticBackend::LspLive {
                            "LSP"
                        } else {
                            "FALLBACK"
                        }
                    ),
                )),
                Ok((backend, locs)) => {
                    let tag = if backend == LspSemanticBackend::LspLive {
                        "LSP"
                    } else {
                        "FALLBACK"
                    };
                    let rendered = locs
                        .into_iter()
                        .map(|l| {
                            format!(
                                "[{tag}] {}:{}:{}: {}",
                                l.relative_path,
                                l.range.start.line + 1,
                                l.range.start.character,
                                l.preview.unwrap_or_default()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    Ok((
                        "ok",
                        truncate_utf8_boundary(&rendered, MAX_REACT_OBSERVATION_BYTES).to_string(),
                    ))
                }
                Err(e) => Ok(("error", format!("lsp_definition error: {e}"))),
            }
        }
        "lsp_references" => {
            let rel = args
                .get("relative_path")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let line_1based = args.get("line").and_then(Value::as_u64).unwrap_or(1);
            let character = args.get("character").and_then(Value::as_u64).unwrap_or(0) as u32;
            let include_decl = args
                .get("include_declaration")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let zero_line = line_1based.saturating_sub(1) as u32;
            match lsp_query_references(
                handler,
                rel,
                zero_line,
                character,
                include_decl,
                opts.lsp_server_override.clone(),
            ) {
                Ok((backend, locs)) if locs.is_empty() => Ok((
                    "ok",
                    format!(
                        "[{}] no references found at {rel}:{line_1based}:{character}",
                        if backend == LspSemanticBackend::LspLive {
                            "LSP"
                        } else {
                            "FALLBACK"
                        }
                    ),
                )),
                Ok((backend, locs)) => {
                    let tag = if backend == LspSemanticBackend::LspLive {
                        "LSP"
                    } else {
                        "FALLBACK"
                    };
                    let rendered = locs
                        .into_iter()
                        .map(|l| {
                            format!(
                                "[{tag}] {}:{}:{}: {}",
                                l.relative_path,
                                l.range.start.line + 1,
                                l.range.start.character,
                                l.preview.unwrap_or_default()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    Ok((
                        "ok",
                        truncate_utf8_boundary(&rendered, MAX_REACT_OBSERVATION_BYTES).to_string(),
                    ))
                }
                Err(e) => Ok(("error", format!("lsp_references error: {e}"))),
            }
        }
        "lsp_diagnostics" => {
            let rel = args
                .get("relative_path")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            match lsp_query_diagnostics(handler, rel, opts.lsp_server_override.clone()) {
                Ok((backend, items)) if items.is_empty() => Ok((
                    "ok",
                    format!(
                        "[{}] no diagnostics in '{rel}'",
                        lsp_backend_tag(backend)
                    ),
                )),
                Ok((backend, items)) => {
                    let tag = lsp_backend_tag(backend);
                    let rendered = items
                        .into_iter()
                        .map(|d| {
                            let code = d
                                .code
                                .map(|c| format!(" [{c}]"))
                                .unwrap_or_default();
                            format!(
                                "[{tag}] {} {}:{}:{}{}: {}",
                                d.severity.to_ascii_uppercase(),
                                d.relative_path,
                                d.range.start.line + 1,
                                d.range.start.character,
                                code,
                                d.message
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    Ok((
                        "ok",
                        truncate_utf8_boundary(&rendered, MAX_REACT_OBSERVATION_BYTES).to_string(),
                    ))
                }
                Err(e) => Ok(("error", format!("lsp_diagnostics error: {e}"))),
            }
        }
        "lsp_hover" => {
            let rel = args
                .get("relative_path")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let line_1based = args.get("line").and_then(Value::as_u64).unwrap_or(1);
            let character = args.get("character").and_then(Value::as_u64).unwrap_or(0) as u32;
            let zero_line = line_1based.saturating_sub(1) as u32;
            match lsp_query_hover(
                handler,
                rel,
                zero_line,
                character,
                opts.lsp_server_override.clone(),
            ) {
                Ok((backend, None)) => Ok((
                    "ok",
                    format!(
                        "[{}] no hover info at {rel}:{line_1based}:{character}",
                        lsp_backend_tag(backend)
                    ),
                )),
                Ok((backend, Some(info))) => {
                    let rendered = format!(
                        "[{}] {}\n{}",
                        lsp_backend_tag(backend),
                        info.relative_path,
                        info.contents
                    );
                    Ok((
                        "ok",
                        truncate_utf8_boundary(&rendered, MAX_REACT_OBSERVATION_BYTES).to_string(),
                    ))
                }
                Err(e) => Ok(("error", format!("lsp_hover error: {e}"))),
            }
        }
        "lsp_workspace_symbols" => {
            let query = args
                .get("query")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            match lsp_query_workspace_symbols(handler, query, opts.lsp_server_override.clone()) {
                Ok((backend, syms)) if syms.is_empty() => Ok((
                    "ok",
                    format!(
                        "[{}] no workspace symbols matching '{query}'",
                        lsp_backend_tag(backend)
                    ),
                )),
                Ok((backend, syms)) => {
                    let tag = lsp_backend_tag(backend);
                    let rendered = syms
                        .into_iter()
                        .map(|s| {
                            format!(
                                "[{tag}] ({}) {} — {}:{}:{}",
                                s.kind,
                                s.name,
                                s.relative_path,
                                s.range.start.line + 1,
                                s.range.start.character
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    Ok((
                        "ok",
                        truncate_utf8_boundary(&rendered, MAX_REACT_OBSERVATION_BYTES).to_string(),
                    ))
                }
                Err(e) => Ok(("error", format!("lsp_workspace_symbols error: {e}"))),
            }
        }
        "lsp_rename" => {
            let rel = args
                .get("relative_path")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let line_1based = args.get("line").and_then(Value::as_u64).unwrap_or(1);
            let character = args.get("character").and_then(Value::as_u64).unwrap_or(0) as u32;
            let new_name = args
                .get("new_name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let dry_run = args
                .get("dry_run")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if !dry_run {
                check_write_budget(*write_actions_applied, max_writes)?;
                check_autonomy(
                    policy,
                    ActionRiskTier::ReversibleWrite,
                    "lsp_rename",
                    in_hard_sandbox,
                )?;
            }
            let zero_line = line_1based.saturating_sub(1) as u32;
            match lsp_rename_symbol(
                handler,
                rel,
                zero_line,
                character,
                new_name,
                dry_run,
                opts.lsp_server_override.clone(),
            ) {
                Ok((report, snapshots)) => {
                    if !dry_run && report.edits_applied > 0 {
                        for (abs_path, original_bytes) in snapshots {
                            rollback_stack.push(WriteCheckpoint::ExistingFile {
                                abs_path,
                                original_bytes,
                            });
                        }
                        for f in &report.files_modified {
                            modified_files.insert(f.clone());
                        }
                        *write_actions_applied += 1;
                    }
                    let mode = if dry_run { "previewed" } else { "applied" };
                    Ok((
                        "ok",
                        format!(
                            "[{}] {} rename -> '{}' ({} edit(s) across {} file(s): {})",
                            lsp_backend_tag(report.backend),
                            mode,
                            report.new_name,
                            report.edits_applied,
                            report.files_modified.len(),
                            report.files_modified.join(", ")
                        ),
                    ))
                }
                Err(e) => Ok(("error", format!("lsp_rename error: {e}"))),
            }
        }
        "apply_patch" => {
            check_write_budget(*write_actions_applied, max_writes)?;
            check_autonomy(policy, ActionRiskTier::ReversibleWrite, "apply_patch", in_hard_sandbox)?;
            let rel = args
                .get("relative_path")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let search = args.get("search").and_then(Value::as_str).unwrap_or("");
            let replace = args.get("replace").and_then(Value::as_str).unwrap_or("");
            if search.is_empty() {
                return Ok(("error", "apply_patch requires non-empty 'search'".into()));
            }
            let abs = match handler.resolve_safe_path(rel) {
                Ok(p) => p,
                Err(e) => return Ok(("error", format!("apply_patch path rejected: {e}"))),
            };
            let orig_bytes = match fs::read(&abs) {
                Ok(b) => b,
                Err(e) => return Ok(("error", format!("failed reading '{rel}': {e}"))),
            };
            let orig_str = match String::from_utf8(orig_bytes.clone()) {
                Ok(s) => s,
                Err(_) => return Ok(("error", format!("'{rel}' is not valid UTF-8"))),
            };
            let matches = orig_str.matches(search).count();
            if matches != 1 {
                return Ok((
                    "error",
                    format!("apply_patch search matched {matches} time(s) in '{rel}' (expected exactly 1)"),
                ));
            }
            let updated = orig_str.replacen(search, replace, 1);
            rollback_stack.push(WriteCheckpoint::ExistingFile {
                abs_path: abs.clone(),
                original_bytes: orig_bytes,
            });
            fs::write(&abs, updated.as_bytes()).map_err(|e| {
                OmegaError::Persist(format!("apply_patch write failed on '{rel}': {e}"))
            })?;
            *write_actions_applied += 1;
            modified_files.insert(rel.to_string());
            Ok(("ok", format!("applied patch cleanly to '{rel}'")))
        }
        "apply_diff" => {
            check_write_budget(*write_actions_applied, max_writes)?;
            check_autonomy(policy, ActionRiskTier::ReversibleWrite, "apply_diff", in_hard_sandbox)?;
            let rel = args
                .get("relative_path")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let diff_text = args
                .get("unified_diff")
                .or_else(|| args.get("diff"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let abs = match handler.resolve_safe_path(rel) {
                Ok(p) => p,
                Err(e) => return Ok(("error", format!("apply_diff path rejected: {e}"))),
            };
            let orig_bytes = match fs::read(&abs) {
                Ok(b) => b,
                Err(e) => return Ok(("error", format!("failed reading '{rel}': {e}"))),
            };
            let orig_str = match String::from_utf8(orig_bytes.clone()) {
                Ok(s) => s,
                Err(_) => return Ok(("error", format!("'{rel}' is not valid UTF-8"))),
            };
            let applied = match apply_unified_diff(&orig_str, diff_text) {
                Ok(r) => r,
                Err(e) => return Ok(("error", format!("apply_diff failed on '{rel}': {e}"))),
            };
            rollback_stack.push(WriteCheckpoint::ExistingFile {
                abs_path: abs.clone(),
                original_bytes: orig_bytes,
            });
            fs::write(&abs, applied.content.as_bytes()).map_err(|e| {
                OmegaError::Persist(format!("apply_diff write failed on '{rel}': {e}"))
            })?;
            *write_actions_applied += 1;
            modified_files.insert(rel.to_string());
            Ok((
                "ok",
                format!(
                    "applied unified diff to '{rel}' ({} hunk(s), +{} -{})",
                    applied.hunks_applied, applied.lines_added, applied.lines_removed
                ),
            ))
        }
        "create_file" => {
            check_write_budget(*write_actions_applied, max_writes)?;
            check_autonomy(policy, ActionRiskTier::ReversibleWrite, "create_file", in_hard_sandbox)?;
            let rel = args
                .get("relative_path")
                .or_else(|| args.get("path"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let content = args.get("content").and_then(Value::as_str).unwrap_or("");
            if content.len() > MAX_CREATE_FILE_BYTES {
                return Ok((
                    "error",
                    format!(
                        "create_file content ({} bytes) exceeds cap ({MAX_CREATE_FILE_BYTES})",
                        content.len()
                    ),
                ));
            }
            let abs = match handler.resolve_safe_new_path(rel) {
                Ok(p) => p,
                Err(e) => return Ok(("error", format!("create_file path rejected: {e}"))),
            };
            if let Some(parent) = abs.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    OmegaError::Persist(format!("create_file mkdir failed for '{rel}': {e}"))
                })?;
            }
            rollback_stack.push(WriteCheckpoint::CreatedFile {
                abs_path: abs.clone(),
            });
            fs::write(&abs, content.as_bytes()).map_err(|e| {
                OmegaError::Persist(format!("create_file write failed on '{rel}': {e}"))
            })?;
            *write_actions_applied += 1;
            modified_files.insert(rel.to_string());
            Ok(("ok", format!("created new file '{rel}' ({} bytes)", content.len())))
        }
        other => Ok((
            "error",
            format!(
                "unknown tool '{other}'. Allowed tools: read_file, search_repo, symbol_refs, lsp_definition, lsp_references, lsp_diagnostics, lsp_hover, lsp_workspace_symbols, lsp_rename, list_files, repo_map, run_test, run_diagnostics, apply_patch, apply_diff, create_file, finish"
            ),
        )),
    }
}

fn lsp_backend_tag(backend: LspSemanticBackend) -> &'static str {
    if backend == LspSemanticBackend::LspLive {
        "LSP"
    } else {
        "FALLBACK"
    }
}

fn check_write_budget(applied: usize, max_writes: usize) -> Result<()> {
    if applied >= max_writes {
        return Err(OmegaError::ExecutionBlocked(format!(
            "exceeded max_write_actions budget ({max_writes})"
        )));
    }
    Ok(())
}

pub(super) fn react_system_prompt() -> &'static str {
    concat!(
        "You are Omega v10.0, a bounded, fail-closed multi-turn coding agent. ",
        "On EVERY turn return ONLY a valid JSON object: ",
        "{\"thought\":\"short reasoning\",\"tool\":\"<tool_name>\",\"args\":{...}}. ",
        "Available tools:\n",
        "- read_file: {\"relative_path\":\"...\",\"start_line\":1,\"end_line\":120}\n",
        "- search_repo: {\"query\":\"...\",\"max_matches\":15}\n",
        "- symbol_refs: {\"symbol\":\"identifier_name\",\"max_matches\":20}\n",
        "- lsp_definition: {\"relative_path\":\"...\",\"line\":1,\"character\":0}\n",
        "- lsp_references: {\"relative_path\":\"...\",\"line\":1,\"character\":0,\"include_declaration\":true}\n",
        "- lsp_diagnostics: {\"relative_path\":\"...\"}\n",
        "- lsp_hover: {\"relative_path\":\"...\",\"line\":1,\"character\":0}\n",
        "- lsp_workspace_symbols: {\"query\":\"symbol_substring\"}\n",
        "- lsp_rename: {\"relative_path\":\"...\",\"line\":1,\"character\":0,\"new_name\":\"new_ident\",\"dry_run\":false}\n",
        "- list_files: {\"subdir\":\"optional\"}\n",
        "- repo_map: {\"focus_query\":\"optional\"}\n",
        "- run_test: {\"argv\":[\"optional override\"]}\n",
        "- run_diagnostics: {\"argv\":[\"optional check/test command\"]}\n",
        "- apply_patch: {\"relative_path\":\"...\",\"search\":\"exact unique snippet\",\"replace\":\"...\"}\n",
        "- apply_diff: {\"relative_path\":\"...\",\"unified_diff\":\"@@ -l,c +l,c @@\\n...\"}\n",
        "- create_file: {\"relative_path\":\"...\",\"content\":\"...\"}\n",
        "- finish: {\"summary\":\"short summary of verified fix\"}\n",
        "Rules: inspect files/symbols before editing, use lsp_diagnostics/lsp_hover/lsp_definition/lsp_references/lsp_rename and run_diagnostics for precise semantic refactoring, keep edits minimal, run tests, and call `finish` ONLY after tests pass. ",
        "Never attempt paths outside the repository or inside `.git`."
    )
}

pub(super) fn build_react_user_prompt(
    opts: &ReactFixOptions,
    ecosystem_block: &str,
    transcript: &[String],
    turn_idx: usize,
    max_turns: usize,
    writes_used: usize,
    max_writes: usize,
) -> String {
    let mut joined = String::new();
    // Keep most recent observations within MAX_REACT_TRANSCRIPT_BYTES.
    let mut kept: Vec<&str> = Vec::new();
    let mut total = 0usize;
    for entry in transcript.iter().rev() {
        if total + entry.len() + 2 > MAX_REACT_TRANSCRIPT_BYTES && !kept.is_empty() {
            break;
        }
        kept.push(entry.as_str());
        total += entry.len() + 2;
    }
    kept.reverse();
    for entry in kept {
        joined.push_str(entry);
        joined.push_str("\n\n");
    }
    format!(
        "Objective: {}\nTest command: `{}`\nTurn: {turn_idx}/{max_turns} | Writes used: {writes_used}/{max_writes}\n{ecosystem_block}\n--- EXECUTION TRANSCRIPT ---\n{joined}--- END TRANSCRIPT ---\nRespond with ONE JSON tool call now.",
        opts.objective,
        opts.test_command.join(" "),
    )
}
