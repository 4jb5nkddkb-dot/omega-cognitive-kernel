//! Converged `omega-kernel agent` argument definitions for `v9.0`/`v10.0` LSP 3.17 refactoring
//! and Enterprise Control Plane (`federated-audit`, `otel-export`, `prometheus-metrics`).

use std::path::PathBuf;

#[derive(Debug, clap::Subcommand)]
pub(crate) enum LspAction {
    /// Probe repository language and check whether an allowlisted LSP server is installed on PATH.
    Probe {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Query semantic goto-definition (live LSP when available, transparent static fallback otherwise).
    Definition {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        file: String,
        #[arg(long)]
        line: u32,
        #[arg(long, default_value_t = 0)]
        character: u32,
    },
    /// Query semantic find-references (live LSP when available, transparent static fallback otherwise).
    References {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        file: String,
        #[arg(long)]
        line: u32,
        #[arg(long, default_value_t = 0)]
        character: u32,
        #[arg(long)]
        exclude_declaration: bool,
    },
    /// List document symbols for a repository-relative file.
    Symbols {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        file: String,
    },
    /// Query live LSP or fallback diagnostics for a repository-relative file (`v10.0`).
    Diagnostics {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        file: String,
    },
    /// Query hover type signature & docs at 1-based `--line` and 0-based `--character` (`v10.0`).
    Hover {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        file: String,
        #[arg(long)]
        line: u32,
        #[arg(long, default_value_t = 0)]
        character: u32,
    },
    /// Search workspace-wide symbols matching `--query` (`v10.0`).
    WorkspaceSymbols {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value = "")]
        query: String,
    },
    /// Preview or atomically apply a cross-file semantic rename (`v10.0`).
    Rename {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        file: String,
        #[arg(long)]
        line: u32,
        #[arg(long, default_value_t = 0)]
        character: u32,
        #[arg(long)]
        new_name: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        dry_run: bool,
    },
}

#[derive(Debug, clap::Subcommand)]
pub(crate) enum ControlPlaneAction {
    /// Verify and ingest a node's SHA-256 FleetAuditLedger into a federated audit store.
    FederatedAuditIngest {
        #[arg(long, default_value = ".omega-fleet/federated_audit.json")]
        store: PathBuf,
        #[arg(long)]
        node_id: String,
        #[arg(long, default_value = "default-cluster")]
        cluster_id: String,
        #[arg(long)]
        ledger: PathBuf,
    },
    /// Cryptographically verify every node chain in a federated audit store and print root SHA-256.
    FederatedAuditVerify {
        #[arg(long, default_value = ".omega-fleet/federated_audit.json")]
        store: PathBuf,
    },
    /// Export an OpenTelemetry OTLP/JSON v1 trace snapshot (with automatic secret redaction).
    OtelExport {
        #[arg(long, default_value = "omega-control-plane")]
        service_name: String,
        #[arg(long)]
        cluster_id: Option<String>,
        #[arg(long, default_value = "omega.control_plane.probe")]
        span_name: String,
        #[arg(long)]
        traceparent: Option<String>,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Render Prometheus 0.0.4 text exposition metrics from persisted Fleet/Audit/Memory stores.
    PrometheusMetrics {
        #[arg(long, default_value = "default-cluster")]
        cluster_id: String,
        #[arg(long, default_value = "cp-main")]
        node_id: String,
        #[arg(long)]
        federated_audit: Option<PathBuf>,
        #[arg(long)]
        memory_graph: Option<PathBuf>,
    },
}
