//! Converged `omega-kernel agent control-plane` handlers (`v10.0` Route C).

use crate::cli::args::ControlPlaneAction;
use omega_agent::{
    render_prometheus_metrics, CrossRepoMemoryGraph, EnterpriseMetricsSnapshot,
    FederatedAuditAggregator, FleetAuditLedger, NodeAuditBundle, OtelSpanKind, OtelSpanStatus,
    OtelTraceBuffer, W3cTraceContext,
};
use omega_core::{OmegaError, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) fn run_control_plane_action(action: &ControlPlaneAction) -> Result<()> {
    match action {
        ControlPlaneAction::FederatedAuditIngest {
            store,
            node_id,
            cluster_id,
            ledger,
        } => {
            let src = FleetAuditLedger::load_or_default(ledger)?;
            let mut agg = FederatedAuditAggregator::load_or_default(store)?;
            let status = agg.ingest_bundle(NodeAuditBundle {
                node_id: node_id.clone(),
                cluster_id: cluster_id.clone(),
                entries: src.entries().to_vec(),
            })?;
            agg.save_to(store)?;
            let summary = agg.verify_all()?;
            print_json(&json!({
                "status": "ok",
                "ingested_node": status,
                "federated_root_sha256": summary.federated_root_sha256,
                "total_nodes": summary.node_count,
                "total_entries": summary.total_entries,
            }))
        }
        ControlPlaneAction::FederatedAuditVerify { store } => {
            let agg = FederatedAuditAggregator::load_or_default(store)?;
            let summary = agg.verify_all()?;
            print_json(&json!(summary))
        }
        ControlPlaneAction::OtelExport {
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
            let mut buf = OtelTraceBuffer::new(service_name.clone(), cluster_id.clone());
            let mut attrs = BTreeMap::new();
            attrs.insert("omega.surface".into(), "omega-kernel-cli".into());
            buf.record_span(
                span_name.clone(),
                OtelSpanKind::Internal,
                parent.as_ref(),
                1,
                OtelSpanStatus::Ok,
                None,
                attrs,
            );
            if let Some(path) = out {
                let bytes = buf.write_otlp_json_file(path)?;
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
        ControlPlaneAction::PrometheusMetrics {
            cluster_id,
            node_id,
            federated_audit,
            memory_graph,
        } => {
            let mut snap = EnterpriseMetricsSnapshot {
                cluster_id: cluster_id.clone(),
                node_id: node_id.clone(),
                ..EnterpriseMetricsSnapshot::default()
            };
            if let Some(path) = federated_audit {
                let agg = FederatedAuditAggregator::load_or_default(path)?;
                let sum = agg.verify_all()?;
                snap.fleet_nodes_registered = sum.node_count as u64;
                snap.federated_audit_entries = sum.total_entries as u64;
            }
            if let Some(path) = memory_graph {
                let g = CrossRepoMemoryGraph::load_or_default(path)?;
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
