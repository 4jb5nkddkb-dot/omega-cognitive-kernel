//! Python bindings for `v9.0` Semantic LSP Bridge, Cross-Repository Long-Horizon Memory Graph,
//! and Tamper-Evident SHA-256 Fleet Audit Ledger (`AgentRuntimeV9`).

use crate::error::PythonBindingError;
use omega_cognitive_kernel::agent::{
    detect_lsp_server_for_repo, lsp_query_definition, lsp_query_document_symbols,
    lsp_query_references, render_fenced_recall_prompt, CrossRepoMemoryGraph, EpisodeGraphInput,
    FleetAuditEventKind, FleetAuditLedger, GitRepoHandler, DEFAULT_MEMORY_GRAPH_PROMPT_BYTES,
};
use pyo3::prelude::*;

fn omega_err_to_py(err: omega_cognitive_kernel::OmegaError) -> PyErr {
    PythonBindingError::Kernel(err).into()
}
use serde_json::json;
use std::path::PathBuf;

/// Python facade for `v9.0` Semantic LSP Intelligence, Cross-Repo Memory Graph, and SHA-256 Fleet Audit.
#[pyclass]
#[derive(Debug, Default, Clone)]
pub struct AgentRuntimeV9;

#[pymethods]
impl AgentRuntimeV9 {
    /// Creates a new `AgentRuntimeV9` instance.
    #[new]
    fn new() -> Self {
        crate::warn_deprecated_runtime("AgentRuntimeV9");
        Self
    }

    /// Probes `repo_root` language and allowlisted LSP binary availability, returning JSON.
    fn lsp_probe(&self, repo_root: PathBuf) -> PyResult<String> {
        let report = detect_lsp_server_for_repo(&repo_root);
        serde_json::to_string(&report)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Queries semantic `goto_definition` at 1-based `line` and 0-based `character`, returning JSON.
    #[pyo3(signature = (repo_root, relative_path, line, character=0))]
    fn lsp_definition(
        &self,
        repo_root: PathBuf,
        relative_path: &str,
        line: u32,
        character: u32,
    ) -> PyResult<String> {
        let handler = GitRepoHandler::new(&repo_root).map_err(omega_err_to_py)?;
        let (backend, locations) = lsp_query_definition(
            &handler,
            relative_path,
            line.saturating_sub(1),
            character,
            None,
        )
        .map_err(omega_err_to_py)?;
        serde_json::to_string(&json!({ "backend": backend, "locations": locations }))
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Queries semantic `find_references` at 1-based `line` and 0-based `character`, returning JSON.
    #[pyo3(signature = (repo_root, relative_path, line, character=0, include_declaration=true))]
    fn lsp_references(
        &self,
        repo_root: PathBuf,
        relative_path: &str,
        line: u32,
        character: u32,
        include_declaration: bool,
    ) -> PyResult<String> {
        let handler = GitRepoHandler::new(&repo_root).map_err(omega_err_to_py)?;
        let (backend, locations) = lsp_query_references(
            &handler,
            relative_path,
            line.saturating_sub(1),
            character,
            include_declaration,
            None,
        )
        .map_err(omega_err_to_py)?;
        serde_json::to_string(&json!({ "backend": backend, "locations": locations }))
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Lists document symbols for `relative_path` inside `repo_root`, returning JSON.
    fn lsp_symbols(&self, repo_root: PathBuf, relative_path: &str) -> PyResult<String> {
        let handler = GitRepoHandler::new(&repo_root).map_err(omega_err_to_py)?;
        let (backend, symbols) =
            lsp_query_document_symbols(&handler, relative_path, None).map_err(omega_err_to_py)?;
        serde_json::to_string(&json!({ "backend": backend, "symbols": symbols }))
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Records a cross-repository episode + patterns + optional fix recipe into `graph_path`, returning JSON receipt.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (graph_path, repo_id, objective, succeeded, summary, patterns=None, fix_recipe=None, files_touched=None, tags=None))]
    fn memory_graph_record(
        &self,
        graph_path: PathBuf,
        repo_id: &str,
        objective: &str,
        succeeded: bool,
        summary: &str,
        patterns: Option<Vec<String>>,
        fix_recipe: Option<String>,
        files_touched: Option<Vec<String>>,
        tags: Option<Vec<String>>,
    ) -> PyResult<String> {
        let mut graph =
            CrossRepoMemoryGraph::load_or_default(&graph_path).map_err(omega_err_to_py)?;
        let receipt = graph
            .record_episode(EpisodeGraphInput {
                episode_id: None,
                repo_id: repo_id.to_string(),
                objective: objective.to_string(),
                succeeded,
                summary: summary.to_string(),
                patterns: patterns.unwrap_or_default(),
                fix_recipe,
                files_touched: files_touched.unwrap_or_default(),
                tags: tags.unwrap_or_default(),
                timestamp_epoch_secs: None,
            })
            .map_err(omega_err_to_py)?;
        graph.save_to(&graph_path).map_err(omega_err_to_py)?;
        serde_json::to_string(&receipt)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Recalls top cross-repository lessons for `query` from `graph_path`, returning JSON with hits & fenced prompt.
    #[pyo3(signature = (graph_path, query, target_repo=None, top_k=5))]
    fn memory_graph_recall(
        &self,
        graph_path: PathBuf,
        query: &str,
        target_repo: Option<&str>,
        top_k: usize,
    ) -> PyResult<String> {
        let graph = CrossRepoMemoryGraph::load_or_default(&graph_path).map_err(omega_err_to_py)?;
        let hits = graph.recall_cross_repo(query, target_repo, top_k);
        let fenced_prompt = render_fenced_recall_prompt(&hits, DEFAULT_MEMORY_GRAPH_PROMPT_BYTES);
        serde_json::to_string(&json!({ "hits": hits, "fenced_prompt": fenced_prompt }))
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Returns JSON summary statistics for `graph_path`.
    fn memory_graph_stats(&self, graph_path: PathBuf) -> PyResult<String> {
        let graph = CrossRepoMemoryGraph::load_or_default(&graph_path).map_err(omega_err_to_py)?;
        serde_json::to_string(&graph.stats())
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Exports `graph_path` as a Graphviz DOT string.
    fn memory_graph_export_dot(&self, graph_path: PathBuf) -> PyResult<String> {
        let graph = CrossRepoMemoryGraph::load_or_default(&graph_path).map_err(omega_err_to_py)?;
        Ok(graph.export_graphviz_dot())
    }

    /// Appends a SHA-256 hash-chained Fleet audit event to `ledger_path`, returning JSON entry.
    #[pyo3(signature = (ledger_path, kind, actor, detail, job_id=None, repo_id=None))]
    fn fleet_audit_append(
        &self,
        ledger_path: PathBuf,
        kind: &str,
        actor: &str,
        detail: &str,
        job_id: Option<String>,
        repo_id: Option<String>,
    ) -> PyResult<String> {
        let event_kind = FleetAuditEventKind::parse_str(kind).map_err(omega_err_to_py)?;
        let mut ledger =
            FleetAuditLedger::load_or_default(&ledger_path).map_err(omega_err_to_py)?;
        let entry = ledger
            .append(event_kind, job_id, repo_id, actor, detail)
            .map_err(omega_err_to_py)?;
        ledger.save_to(&ledger_path).map_err(omega_err_to_py)?;
        serde_json::to_string(&entry)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Verifies the full SHA-256 chain in `ledger_path` fail-closed, returning JSON summary.
    fn fleet_audit_verify(&self, ledger_path: PathBuf) -> PyResult<String> {
        let ledger = FleetAuditLedger::load_or_default(&ledger_path).map_err(omega_err_to_py)?;
        let count = ledger.verify_chain().map_err(omega_err_to_py)?;
        serde_json::to_string(&json!({
            "status": "ok",
            "verified_entries": count,
            "head_hash": ledger.head_hash(),
        }))
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Lists SHA-256 audit entries in `ledger_path` with `seq > since_seq`, returning JSON array.
    #[pyo3(signature = (ledger_path, since_seq=0))]
    fn fleet_audit_list(&self, ledger_path: PathBuf, since_seq: u64) -> PyResult<String> {
        let ledger = FleetAuditLedger::load_or_default(&ledger_path).map_err(omega_err_to_py)?;
        let entries = ledger.entries_since(since_seq);
        serde_json::to_string(&entries)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }
}
