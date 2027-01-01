//! `v10.0` Enterprise Control Plane CLI subcommands for `omega-agent`:
//! - `control-plane federated-audit-ingest`
//! - `control-plane federated-audit-verify`
//! - `control-plane otel-export`
//! - `control-plane prometheus-metrics`

use clap::Subcommand;
use omega_agent::{
    render_prometheus_metrics, EnterpriseMetricsSnapshot, FederatedAuditAggregator,
    FleetAuditLedger, NodeAuditBundle, OtelSpanKind, OtelSpanStatus, OtelTraceBuffer,
    W3cTraceContext,
};
use omega_core::{OmegaError, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// `omega-agent control-plane <action>` subcommands (`v10.0` Route C).
#[derive(Debug, Subcommand)]
pub enum ControlPlaneCliAction {
    /// Verify and ingest a node's SHA-256 FleetAuditLedger into a FederatedAuditAggregator store.
    FederatedAuditIngest {
        /// Path to the federated audit aggregator JSON store.
        #[arg(long, default_value = ".omega-fleet/federated_audit.json")]
        store: PathBuf,
        /// Source node identifier (`[a-z0-9][a-z0-9._-]{0,63}`).
        #[arg(long)]
        node_id: String,
        /// Cluster identifier.
        #[arg(long, default_value = "default-cluster")]
        cluster_id: String,
        /// Path to the source node's `FleetAuditLedger` JSON file.
        #[arg(long)]
        ledger: PathBuf,
    },
    /// Cryptographically verify every node chain in the federated audit store and print the cluster root SHA-256.
    FederatedAuditVerify {
        /// Path to the federated audit aggregator JSON store.
        #[arg(long, default_value = ".omega-fleet/federated_audit.json")]
        store: PathBuf,
    },
    /// Generate and export an OpenTelemetry OTLP/JSON v1 trace snapshot (auto-scrubbing sensitive attributes).
    OtelExport {
        /// Service name resource attribute.
        #[arg(long, default_value = "omega-control-plane")]
        service_name: String,
        /// Optional cluster ID resource attribute.
        #[arg(long)]
        cluster_id: Option<String>,
        /// Operation span name.
        #[arg(long, default_value = "omega.control_plane.probe")]
        span_name: String,
        /// Optional W3C `traceparent` header to attach as parent context.
        #[arg(long)]
        traceparent: Option<String>,
        /// Optional output file path (prints JSON to stdout if omitted).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Render Prometheus 0.0.4 text exposition metrics from persisted Fleet/Audit/Memory stores.
    PrometheusMetrics {
        /// Cluster identifier label.
        #[arg(long, default_value = "default-cluster")]
        cluster_id: String,
        /// Node identifier label.
        #[arg(long, default_value = "cp-main")]
        node_id: String,
        /// Optional path to a federated audit store JSON file.
        #[arg(long)]
        federated_audit: Option<PathBuf>,
        /// Optional path to a cross-repo memory graph JSON file.
        #[arg(long)]
        memory_graph: Option<PathBuf>,
    },
}

pub fn handle_control_plane_cli(action: ControlPlaneCliAction) -> Result<()> {
    match action {
        ControlPlaneCliAction::FederatedAuditIngest {
            store,
            node_id,
            cluster_id,
            ledger,
        } => {
            let src = FleetAuditLedger::load_or_default(&ledger)?;
            let mut agg = FederatedAuditAggregator::load_or_default(&store)?;
            let status = agg.ingest_bundle(NodeAuditBundle {
                node_id,
                cluster_id,
                entries: src.entries().to_vec(),
            })?;
            agg.save_to(&store)?;
            let summary = agg.verify_all()?;
            print_json(&json!({
                "status": "ok",
                "ingested_node": status,
                "federated_root_sha256": summary.federated_root_sha256,
                "total_nodes": summary.node_count,
                "total_entries": summary.total_entries,
            }))
        }
        ControlPlaneCliAction::FederatedAuditVerify { store } => {
            let agg = FederatedAuditAggregator::load_or_default(&store)?;
            let summary = agg.verify_all()?;
            print_json(&json!(summary))
        }
        ControlPlaneCliAction::OtelExport {
            service_name,
            cluster_id,
            span_name,
            traceparent,
            out,
        } => {
            let parent = match traceparent.as_deref() {
                Some(raw) => Some(W3cTraceContext::parse_traceparent(raw)?),
                None => None,
            };
            let mut buf = OtelTraceBuffer::new(service_name, cluster_id);
            let mut attrs = BTreeMap::new();
            attrs.insert("omega.surface".into(), "cli".into());
            buf.record_span(
                span_name,
                OtelSpanKind::Internal,
                parent.as_ref(),
                1,
                OtelSpanStatus::Ok,
                None,
                attrs,
            );
            if let Some(path) = out {
                let bytes = buf.write_otlp_json_file(&path)?;
                print_json(&json!({
                    "status": "exported",
                    "path": path.display().to_string(),
                    "bytes": bytes,
                    "spans": buf.spans().len(),
                }))
            } else {
                print_json(&buf.to_otlp_json())
            }
        }
        ControlPlaneCliAction::PrometheusMetrics {
            cluster_id,
            node_id,
            federated_audit,
            memory_graph,
        } => {
            let mut snap = EnterpriseMetricsSnapshot {
                cluster_id,
                node_id,
                ..EnterpriseMetricsSnapshot::default()
            };
            if let Some(path) = federated_audit {
                let agg = FederatedAuditAggregator::load_or_default(&path)?;
                let sum = agg.verify_all()?;
                snap.fleet_nodes_registered = sum.node_count as u64;
                snap.federated_audit_entries = sum.total_entries as u64;
            }
            if let Some(path) = memory_graph {
                let g = omega_agent::CrossRepoMemoryGraph::load_or_default(&path)?;
                snap.memory_graph_nodes = g.stats().total_nodes as u64;
            }
            print!("{}", render_prometheus_metrics(&snap));
            Ok(())
        }
    }
}

fn print_json(val: &Value) -> Result<()> {
    let text = serde_json::to_string_pretty(val)
        .map_err(|e| OmegaError::Config(format!("failed serializing JSON output: {e}")))?;
    println!("{text}");
    Ok(())
}
