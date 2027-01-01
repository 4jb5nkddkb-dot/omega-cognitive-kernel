//! Python bindings for `v10.0` LSP 3.17 Diagnostics/Hover/Rename/Workspace Symbols,
//! Federated Multi-Node SHA-256 Audit Aggregation, OpenTelemetry OTLP/JSON Export,
//! and Prometheus 0.0.4 Metrics (`AgentRuntimeV10`).

use crate::error::PythonBindingError;
use omega_cognitive_kernel::agent::{
    lsp_query_diagnostics, lsp_query_hover, lsp_query_workspace_symbols, lsp_rename_symbol,
    render_prometheus_metrics, EnterpriseMetricsSnapshot, FederatedAuditAggregator,
    FleetAuditLedger, GitRepoHandler, NodeAuditBundle, OtelSpanKind, OtelSpanStatus,
    OtelTraceBuffer, W3cTraceContext,
};
use pyo3::prelude::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;

fn omega_err_to_py(err: omega_cognitive_kernel::OmegaError) -> PyErr {
    PythonBindingError::Kernel(err).into()
}

/// Python facade for `v10.0` Semantic LSP Refactoring, Federated Audit, and Enterprise OTel/Prometheus Control Plane.
#[pyclass]
#[derive(Debug, Default, Clone)]
pub struct AgentRuntimeV10;

#[pymethods]
impl AgentRuntimeV10 {
    /// Creates a new `AgentRuntimeV10` instance.
    #[new]
    fn new() -> Self {
        Self
    }

    /// Queries LSP pull/push diagnostics (with static fallback) for `relative_path`, returning JSON.
    fn lsp_diagnostics(&self, repo_root: PathBuf, relative_path: &str) -> PyResult<String> {
        let handler = GitRepoHandler::new(&repo_root).map_err(omega_err_to_py)?;
        let (backend, diagnostics) =
            lsp_query_diagnostics(&handler, relative_path, None).map_err(omega_err_to_py)?;
        serde_json::to_string(&json!({ "backend": backend, "diagnostics": diagnostics }))
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Queries LSP hover signature & docs at 1-based `line` and 0-based `character`, returning JSON.
    #[pyo3(signature = (repo_root, relative_path, line, character=0))]
    fn lsp_hover(
        &self,
        repo_root: PathBuf,
        relative_path: &str,
        line: u32,
        character: u32,
    ) -> PyResult<String> {
        let handler = GitRepoHandler::new(&repo_root).map_err(omega_err_to_py)?;
        let (backend, hover) = lsp_query_hover(
            &handler,
            relative_path,
            line.saturating_sub(1),
            character,
            None,
        )
        .map_err(omega_err_to_py)?;
        serde_json::to_string(&json!({ "backend": backend, "hover": hover }))
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Searches workspace-wide symbols matching `query` (live LSP or static fallback), returning JSON.
    #[pyo3(signature = (repo_root, query=""))]
    fn lsp_workspace_symbols(&self, repo_root: PathBuf, query: &str) -> PyResult<String> {
        let handler = GitRepoHandler::new(&repo_root).map_err(omega_err_to_py)?;
        let (backend, symbols) =
            lsp_query_workspace_symbols(&handler, query, None).map_err(omega_err_to_py)?;
        serde_json::to_string(&json!({ "backend": backend, "symbols": symbols }))
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Previews (`dry_run=True`) or atomically applies (`dry_run=False`) a cross-file semantic rename, returning JSON.
    #[pyo3(signature = (repo_root, relative_path, line, character, new_name, dry_run=true))]
    fn lsp_rename(
        &self,
        repo_root: PathBuf,
        relative_path: &str,
        line: u32,
        character: u32,
        new_name: &str,
        dry_run: bool,
    ) -> PyResult<String> {
        let handler = GitRepoHandler::new(&repo_root).map_err(omega_err_to_py)?;
        let (report, _) = lsp_rename_symbol(
            &handler,
            relative_path,
            line.saturating_sub(1),
            character,
            new_name,
            dry_run,
            None,
        )
        .map_err(omega_err_to_py)?;
        serde_json::to_string(&report)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Verifies and ingests a node's `FleetAuditLedger` into a `FederatedAuditAggregator` store, returning JSON.
    fn federated_audit_ingest(
        &self,
        store_path: PathBuf,
        node_id: &str,
        cluster_id: &str,
        ledger_path: PathBuf,
    ) -> PyResult<String> {
        let src = FleetAuditLedger::load_or_default(&ledger_path).map_err(omega_err_to_py)?;
        let mut agg =
            FederatedAuditAggregator::load_or_default(&store_path).map_err(omega_err_to_py)?;
        let node_status = agg
            .ingest_bundle(NodeAuditBundle {
                node_id: node_id.to_string(),
                cluster_id: cluster_id.to_string(),
                entries: src.entries().to_vec(),
            })
            .map_err(omega_err_to_py)?;
        agg.save_to(&store_path).map_err(omega_err_to_py)?;
        let summary = agg.verify_all().map_err(omega_err_to_py)?;
        serde_json::to_string(&json!({
            "status": "ok",
            "ingested_node": node_status,
            "federated_root_sha256": summary.federated_root_sha256,
            "node_count": summary.node_count,
            "total_entries": summary.total_entries,
        }))
        .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Re-verifies every node chain in `store_path` fail-closed and returns cluster summary JSON.
    fn federated_audit_verify(&self, store_path: PathBuf) -> PyResult<String> {
        let agg =
            FederatedAuditAggregator::load_or_default(&store_path).map_err(omega_err_to_py)?;
        let summary = agg.verify_all().map_err(omega_err_to_py)?;
        serde_json::to_string(&summary)
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Records a span with automatic secret attribute redaction and returns OTLP/JSON v1 string.
    #[pyo3(signature = (service_name, span_name, cluster_id=None, traceparent=None, duration_ms=1, attributes=None))]
    fn otel_export_json(
        &self,
        service_name: &str,
        span_name: &str,
        cluster_id: Option<String>,
        traceparent: Option<&str>,
        duration_ms: u64,
        attributes: Option<BTreeMap<String, String>>,
    ) -> PyResult<String> {
        let parent = match traceparent {
            Some(raw) => Some(W3cTraceContext::parse_traceparent(raw).map_err(omega_err_to_py)?),
            None => None,
        };
        let mut buf = OtelTraceBuffer::new(service_name, cluster_id);
        buf.record_span(
            span_name,
            OtelSpanKind::Internal,
            parent.as_ref(),
            duration_ms,
            OtelSpanStatus::Ok,
            None,
            attributes.unwrap_or_default(),
        );
        serde_json::to_string(&buf.to_otlp_json())
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(e.to_string()))
    }

    /// Renders a Prometheus 0.0.4 text exposition snapshot with label-injection escaping.
    #[allow(clippy::too_many_arguments)]
    #[pyo3(signature = (cluster_id, node_id="cp-main", jobs_completed=0, jobs_failed=0, nodes_registered=0, audit_entries=0, lsp_queries_live=0, lsp_renames_applied=0, security_rejections=0))]
    fn prometheus_metrics_snapshot(
        &self,
        cluster_id: &str,
        node_id: &str,
        jobs_completed: u64,
        jobs_failed: u64,
        nodes_registered: u64,
        audit_entries: u64,
        lsp_queries_live: u64,
        lsp_renames_applied: u64,
        security_rejections: u64,
    ) -> String {
        let snap = EnterpriseMetricsSnapshot {
            cluster_id: cluster_id.to_string(),
            node_id: node_id.to_string(),
            fleet_jobs_completed: jobs_completed,
            fleet_jobs_failed: jobs_failed,
            fleet_nodes_registered: nodes_registered,
            federated_audit_entries: audit_entries,
            lsp_queries_live,
            lsp_renames_applied,
            security_rejections_total: security_rejections,
            ..EnterpriseMetricsSnapshot::default()
        };
        render_prometheus_metrics(&snap)
    }
}
