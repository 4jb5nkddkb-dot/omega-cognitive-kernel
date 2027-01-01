//! Converged `omega-kernel agent` handlers for `v9.0` subcommands:
//! `lsp`, `memory-graph`, and `fleet-audit`.

use crate::cli::args::{FleetAuditAction, LspAction, MemoryGraphAction};
use omega_agent::{
    detect_lsp_server_for_repo, lsp_query_definition, lsp_query_diagnostics,
    lsp_query_document_symbols, lsp_query_hover, lsp_query_references, lsp_query_workspace_symbols,
    lsp_rename_symbol, CrossRepoMemoryGraph, EpisodeGraphInput, FleetAuditEventKind,
    FleetAuditLedger, GitRepoHandler,
};
use omega_core::{OmegaError, Result};
use serde_json::json;

pub(crate) fn run_lsp_action(action: &LspAction) -> Result<()> {
    match action {
        LspAction::Probe { repo } => {
            let report = detect_lsp_server_for_repo(repo);
            print_json(&report)
        }
        LspAction::Definition {
            repo,
            file,
            line,
            character,
        } => {
            let handler = GitRepoHandler::new(repo)?;
            let (backend, locations) =
                lsp_query_definition(&handler, file, line.saturating_sub(1), *character, None)?;
            print_json(&json!({ "backend": backend, "locations": locations }))
        }
        LspAction::References {
            repo,
            file,
            line,
            character,
            exclude_declaration,
        } => {
            let handler = GitRepoHandler::new(repo)?;
            let (backend, locations) = lsp_query_references(
                &handler,
                file,
                line.saturating_sub(1),
                *character,
                !*exclude_declaration,
                None,
            )?;
            print_json(&json!({ "backend": backend, "locations": locations }))
        }
        LspAction::Symbols { repo, file } => {
            let handler = GitRepoHandler::new(repo)?;
            let (backend, symbols) = lsp_query_document_symbols(&handler, file, None)?;
            print_json(&json!({ "backend": backend, "symbols": symbols }))
        }
        LspAction::Diagnostics { repo, file } => {
            let handler = GitRepoHandler::new(repo)?;
            let (backend, diagnostics) = lsp_query_diagnostics(&handler, file, None)?;
            print_json(&json!({ "backend": backend, "diagnostics": diagnostics }))
        }
        LspAction::Hover {
            repo,
            file,
            line,
            character,
        } => {
            let handler = GitRepoHandler::new(repo)?;
            let (backend, hover) =
                lsp_query_hover(&handler, file, line.saturating_sub(1), *character, None)?;
            print_json(&json!({ "backend": backend, "hover": hover }))
        }
        LspAction::WorkspaceSymbols { repo, query } => {
            let handler = GitRepoHandler::new(repo)?;
            let (backend, symbols) = lsp_query_workspace_symbols(&handler, query, None)?;
            print_json(&json!({ "backend": backend, "symbols": symbols }))
        }
        LspAction::Rename {
            repo,
            file,
            line,
            character,
            new_name,
            dry_run,
        } => {
            let handler = GitRepoHandler::new(repo)?;
            let (report, _) = lsp_rename_symbol(
                &handler,
                file,
                line.saturating_sub(1),
                *character,
                new_name,
                *dry_run,
                None,
            )?;
            print_json(&report)
        }
    }
}

pub(crate) fn run_memory_graph_action(action: &MemoryGraphAction) -> Result<()> {
    match action {
        MemoryGraphAction::Stats { store } => {
            let graph = CrossRepoMemoryGraph::load_or_default(store)?;
            print_json(&graph.stats())
        }
        MemoryGraphAction::Record {
            store,
            repo_id,
            objective,
            summary,
            succeeded,
            patterns,
            recipe,
            files,
            tags,
        } => {
            let mut graph = CrossRepoMemoryGraph::load_or_default(store)?;
            let receipt = graph.record_episode(EpisodeGraphInput {
                episode_id: None,
                repo_id: repo_id.clone(),
                objective: objective.clone(),
                succeeded: *succeeded,
                summary: summary.clone(),
                patterns: patterns.clone(),
                fix_recipe: recipe.clone(),
                files_touched: files.clone(),
                tags: tags.clone(),
                timestamp_epoch_secs: None,
            })?;
            graph.save_to(store)?;
            print_json(&receipt)
        }
        MemoryGraphAction::Recall {
            store,
            query,
            target_repo,
            top_k,
        } => {
            let graph = CrossRepoMemoryGraph::load_or_default(store)?;
            let hits = graph.recall_cross_repo(query, target_repo.as_deref(), *top_k);
            print_json(&hits)
        }
        MemoryGraphAction::ExportDot { store } => {
            let graph = CrossRepoMemoryGraph::load_or_default(store)?;
            println!("{}", graph.export_graphviz_dot());
            Ok(())
        }
    }
}

pub(crate) fn run_fleet_audit_action(action: &FleetAuditAction) -> Result<()> {
    match action {
        FleetAuditAction::Append {
            store,
            kind,
            actor,
            detail,
            job_id,
            repo_id,
        } => {
            let event_kind = FleetAuditEventKind::parse_str(kind)?;
            let mut ledger = FleetAuditLedger::load_or_default(store)?;
            let entry = ledger.append(
                event_kind,
                job_id.clone(),
                repo_id.clone(),
                actor.clone(),
                detail.clone(),
            )?;
            ledger.save_to(store)?;
            print_json(&entry)
        }
        FleetAuditAction::Verify { store } => {
            let ledger = FleetAuditLedger::load_or_default(store)?;
            let verified = ledger.verify_chain()?;
            print_json(&json!({
                "status": "ok",
                "verified_entries": verified,
                "head_hash": ledger.head_hash(),
            }))
        }
        FleetAuditAction::List { store, since } => {
            let ledger = FleetAuditLedger::load_or_default(store)?;
            let entries = ledger.entries_since(*since);
            print_json(&entries)
        }
    }
}

fn print_json<T: serde::Serialize>(val: &T) -> Result<()> {
    let text = serde_json::to_string_pretty(val)
        .map_err(|e| OmegaError::Config(format!("failed serializing JSON output: {e}")))?;
    println!("{text}");
    Ok(())
}
