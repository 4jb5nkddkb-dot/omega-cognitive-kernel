//! `v9.0` CLI subcommands for `omega-agent`:
//! - `lsp <probe|definition|references|symbols>`
//! - `memory-graph <stats|record|recall|export-dot>`
//! - `fleet-audit <append|verify|list>`

use clap::Subcommand;
use omega_agent::{
    detect_lsp_server_for_repo, lsp_query_definition, lsp_query_diagnostics,
    lsp_query_document_symbols, lsp_query_hover, lsp_query_references, lsp_query_workspace_symbols,
    lsp_rename_symbol, CrossRepoMemoryGraph, EpisodeGraphInput, FleetAuditEventKind,
    FleetAuditLedger, GitRepoHandler,
};
use omega_core::{OmegaError, Result};
use serde_json::json;
use std::path::PathBuf;

/// `omega-agent lsp <action>` subcommands (`v9.0` Phase 1).
#[derive(Debug, Subcommand)]
pub enum LspCliAction {
    /// Probe repository language and check whether an allowlisted LSP server is installed on PATH.
    Probe {
        /// Target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Query semantic goto-definition (live LSP when available, transparent static fallback otherwise).
    Definition {
        /// Target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Repository-relative file path.
        #[arg(long)]
        file: String,
        /// 1-based line number.
        #[arg(long)]
        line: u32,
        /// 0-based UTF-16 character column.
        #[arg(long, default_value_t = 0)]
        character: u32,
    },
    /// Query semantic find-references (live LSP when available, transparent static fallback otherwise).
    References {
        /// Target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Repository-relative file path.
        #[arg(long)]
        file: String,
        /// 1-based line number.
        #[arg(long)]
        line: u32,
        /// 0-based UTF-16 character column.
        #[arg(long, default_value_t = 0)]
        character: u32,
        /// Exclude symbol declaration from results.
        #[arg(long)]
        exclude_declaration: bool,
    },
    /// List document symbols for a repository-relative file.
    Symbols {
        /// Target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Repository-relative file path.
        #[arg(long)]
        file: String,
    },
    /// Query live LSP or fallback diagnostics for a repository-relative file (`v10.0`).
    Diagnostics {
        /// Target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Repository-relative file path.
        #[arg(long)]
        file: String,
    },
    /// Query hover type signature & docs at 1-based `--line` and 0-based `--character` (`v10.0`).
    Hover {
        /// Target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Repository-relative file path.
        #[arg(long)]
        file: String,
        /// 1-based line number.
        #[arg(long)]
        line: u32,
        /// 0-based UTF-16 character column.
        #[arg(long, default_value_t = 0)]
        character: u32,
    },
    /// Search workspace-wide symbols matching `--query` (`v10.0`).
    WorkspaceSymbols {
        /// Target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Substring query (empty lists top symbols).
        #[arg(long, default_value = "")]
        query: String,
    },
    /// Preview or atomically apply a cross-file semantic rename (`v10.0`).
    Rename {
        /// Target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Repository-relative file path.
        #[arg(long)]
        file: String,
        /// 1-based line number.
        #[arg(long)]
        line: u32,
        /// 0-based UTF-16 character column.
        #[arg(long, default_value_t = 0)]
        character: u32,
        /// Validated replacement identifier.
        #[arg(long)]
        new_name: String,
        /// Preview edits without modifying disk (default true for safety).
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        dry_run: bool,
    },
}

/// `omega-agent memory-graph <action>` subcommands (`v9.0` Phase 2).
#[derive(Debug, Subcommand)]
pub enum MemoryGraphCliAction {
    /// Print JSON statistics for a persisted CrossRepoMemoryGraph.
    Stats {
        /// Path to the persisted memory graph JSON file.
        #[arg(long, default_value = ".omega-fleet/memory_graph.json")]
        store: PathBuf,
    },
    /// Record an episode, recurring patterns, and optional verified fix recipe into the graph.
    Record {
        /// Path to the persisted memory graph JSON file.
        #[arg(long, default_value = ".omega-fleet/memory_graph.json")]
        store: PathBuf,
        /// Repository identifier (e.g. `billing-svc`).
        #[arg(long)]
        repo_id: String,
        /// Natural-language objective or bug summary.
        #[arg(long)]
        objective: String,
        /// Outcome summary / root cause.
        #[arg(long)]
        summary: String,
        /// Whether the episode passed verification (default true).
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        succeeded: bool,
        /// Recurring error/symbol patterns encountered (repeatable).
        #[arg(long = "pattern")]
        patterns: Vec<String>,
        /// Optional reusable fix recipe text.
        #[arg(long)]
        recipe: Option<String>,
        /// Optional touched files (repeatable).
        #[arg(long = "file")]
        files: Vec<String>,
        /// Optional tags (repeatable).
        #[arg(long = "tag")]
        tags: Vec<String>,
    },
    /// Recall top cross-repository fix recipes and episodes for a query.
    Recall {
        /// Path to the persisted memory graph JSON file.
        #[arg(long, default_value = ".omega-fleet/memory_graph.json")]
        store: PathBuf,
        /// Natural-language query or error signature.
        #[arg(long)]
        query: String,
        /// Optional target repository ID (highlights cross-repo transfers).
        #[arg(long)]
        target_repo: Option<String>,
        /// Maximum number of hits returned (`1..=32`).
        #[arg(long, default_value_t = 5)]
        top_k: usize,
    },
    /// Export the memory graph in Graphviz DOT format.
    ExportDot {
        /// Path to the persisted memory graph JSON file.
        #[arg(long, default_value = ".omega-fleet/memory_graph.json")]
        store: PathBuf,
    },
}

/// `omega-agent fleet-audit <action>` subcommands (`v9.0` Phase 3).
#[derive(Debug, Subcommand)]
pub enum FleetAuditCliAction {
    /// Append a SHA-256 hash-chained event to the Fleet audit ledger.
    Append {
        /// Path to the persisted Fleet audit ledger JSON file.
        #[arg(long, default_value = ".omega-fleet/audit_ledger.json")]
        store: PathBuf,
        /// Event kind (`job_enqueued`, `job_completed`, `kill_switch_tripped`, etc.).
        #[arg(long)]
        kind: String,
        /// Actor identity (`operator-cli`, `tower-daemon`, etc.).
        #[arg(long, default_value = "omega-cli")]
        actor: String,
        /// Human-readable non-secret event detail.
        #[arg(long)]
        detail: String,
        /// Optional associated job ID.
        #[arg(long)]
        job_id: Option<String>,
        /// Optional associated repo ID.
        #[arg(long)]
        repo_id: Option<String>,
    },
    /// Verify the full SHA-256 hash chain from genesis to head fail-closed.
    Verify {
        /// Path to the persisted Fleet audit ledger JSON file.
        #[arg(long, default_value = ".omega-fleet/audit_ledger.json")]
        store: PathBuf,
    },
    /// List audit entries with sequence number > `--since`.
    List {
        /// Path to the persisted Fleet audit ledger JSON file.
        #[arg(long, default_value = ".omega-fleet/audit_ledger.json")]
        store: PathBuf,
        /// Return entries strictly after this sequence number.
        #[arg(long, default_value_t = 0)]
        since: u64,
    },
}

pub fn handle_lsp_cli(action: LspCliAction) -> Result<()> {
    match action {
        LspCliAction::Probe { repo } => {
            let report = detect_lsp_server_for_repo(&repo);
            print_json(&json!(report))
        }
        LspCliAction::Definition {
            repo,
            file,
            line,
            character,
        } => {
            let handler = GitRepoHandler::new(&repo)?;
            let (backend, locations) =
                lsp_query_definition(&handler, &file, line.saturating_sub(1), character, None)?;
            print_json(&json!({ "backend": backend, "locations": locations }))
        }
        LspCliAction::References {
            repo,
            file,
            line,
            character,
            exclude_declaration,
        } => {
            let handler = GitRepoHandler::new(&repo)?;
            let (backend, locations) = lsp_query_references(
                &handler,
                &file,
                line.saturating_sub(1),
                character,
                !exclude_declaration,
                None,
            )?;
            print_json(&json!({ "backend": backend, "locations": locations }))
        }
        LspCliAction::Symbols { repo, file } => {
            let handler = GitRepoHandler::new(&repo)?;
            let (backend, symbols) = lsp_query_document_symbols(&handler, &file, None)?;
            print_json(&json!({ "backend": backend, "symbols": symbols }))
        }
        LspCliAction::Diagnostics { repo, file } => {
            let handler = GitRepoHandler::new(&repo)?;
            let (backend, diagnostics) = lsp_query_diagnostics(&handler, &file, None)?;
            print_json(&json!({ "backend": backend, "diagnostics": diagnostics }))
        }
        LspCliAction::Hover {
            repo,
            file,
            line,
            character,
        } => {
            let handler = GitRepoHandler::new(&repo)?;
            let (backend, hover) =
                lsp_query_hover(&handler, &file, line.saturating_sub(1), character, None)?;
            print_json(&json!({ "backend": backend, "hover": hover }))
        }
        LspCliAction::WorkspaceSymbols { repo, query } => {
            let handler = GitRepoHandler::new(&repo)?;
            let (backend, symbols) = lsp_query_workspace_symbols(&handler, &query, None)?;
            print_json(&json!({ "backend": backend, "symbols": symbols }))
        }
        LspCliAction::Rename {
            repo,
            file,
            line,
            character,
            new_name,
            dry_run,
        } => {
            let handler = GitRepoHandler::new(&repo)?;
            let (report, _) = lsp_rename_symbol(
                &handler,
                &file,
                line.saturating_sub(1),
                character,
                &new_name,
                dry_run,
                None,
            )?;
            print_json(&json!(report))
        }
    }
}

pub fn handle_memory_graph_cli(action: MemoryGraphCliAction) -> Result<()> {
    match action {
        MemoryGraphCliAction::Stats { store } => {
            let graph = CrossRepoMemoryGraph::load_or_default(&store)?;
            print_json(&json!(graph.stats()))
        }
        MemoryGraphCliAction::Record {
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
            let mut graph = CrossRepoMemoryGraph::load_or_default(&store)?;
            let receipt = graph.record_episode(EpisodeGraphInput {
                episode_id: None,
                repo_id,
                objective,
                succeeded,
                summary,
                patterns,
                fix_recipe: recipe,
                files_touched: files,
                tags,
                timestamp_epoch_secs: None,
            })?;
            graph.save_to(&store)?;
            print_json(&json!(receipt))
        }
        MemoryGraphCliAction::Recall {
            store,
            query,
            target_repo,
            top_k,
        } => {
            let graph = CrossRepoMemoryGraph::load_or_default(&store)?;
            let hits = graph.recall_cross_repo(&query, target_repo.as_deref(), top_k);
            print_json(&json!(hits))
        }
        MemoryGraphCliAction::ExportDot { store } => {
            let graph = CrossRepoMemoryGraph::load_or_default(&store)?;
            println!("{}", graph.export_graphviz_dot());
            Ok(())
        }
    }
}

pub fn handle_fleet_audit_cli(action: FleetAuditCliAction) -> Result<()> {
    match action {
        FleetAuditCliAction::Append {
            store,
            kind,
            actor,
            detail,
            job_id,
            repo_id,
        } => {
            let event_kind = FleetAuditEventKind::parse_str(&kind)?;
            let mut ledger = FleetAuditLedger::load_or_default(&store)?;
            let entry = ledger.append(event_kind, job_id, repo_id, actor, detail)?;
            ledger.save_to(&store)?;
            print_json(&json!(entry))
        }
        FleetAuditCliAction::Verify { store } => {
            let ledger = FleetAuditLedger::load_or_default(&store)?;
            let verified = ledger.verify_chain()?;
            print_json(&json!({
                "status": "ok",
                "verified_entries": verified,
                "head_hash": ledger.head_hash(),
            }))
        }
        FleetAuditCliAction::List { store, since } => {
            let ledger = FleetAuditLedger::load_or_default(&store)?;
            let entries = ledger.entries_since(since);
            print_json(&json!(entries))
        }
    }
}

fn print_json(val: &serde_json::Value) -> Result<()> {
    let text = serde_json::to_string_pretty(val)
        .map_err(|e| OmegaError::Config(format!("failed serializing JSON output: {e}")))?;
    println!("{text}");
    Ok(())
}
