//! Enterprise OpenTelemetry (OTLP/JSON v1) & Prometheus Control Plane Observability (`v10.0` Route C).
//!
//! Zero-dependency pure-Rust observability stack built on `std::net` and `omega_core::safety::crypto`:
//! - W3C Trace Context (`traceparent` 128-bit TraceId + 64-bit SpanId) parser, formatter, and generator.
//! - Bounded [`OtelTraceBuffer`] with automatic sensitive-attribute redaction (`token`, `secret`,
//!   `password`, `authorization`, `api_key`, `cookie`, `credential`) and OTLP/JSON v1 export.
//! - Prometheus 0.0.4 text exposition renderer with label-value newline/quote injection escaping.
//! - Live loopback HTTP [`ControlPlaneTelemetryServer`] exposing `/metrics`, `/healthz`, and `/v10/otel/traces`.

use omega_core::safety::crypto::{hex_encode, sha256};
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static SPAN_SEQ: AtomicU64 = AtomicU64::new(1);
static OTLP_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Maximum spans retained in an [`OtelTraceBuffer`] (FIFO ring cap).
pub const MAX_OTEL_SPANS: usize = 2_048;
/// Maximum attributes retained per [`OtelSpan`].
pub const MAX_OTEL_SPAN_ATTRIBUTES: usize = 32;
/// Maximum serialized OTLP/JSON export size (`4 MiB`).
pub const MAX_OTEL_EXPORT_BYTES: usize = 4 * 1024 * 1024;
/// Replacement marker used when sensitive attribute keys are scrubbed fail-closed.
pub const REDACTED_OTEL_VALUE: &str = "[REDACTED]";

/// Parsed W3C Trace Context (`00-<32hex trace_id>-<16hex span_id>-<2hex flags>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct W3cTraceContext {
    /// 32-character lowercase hex 128-bit trace ID (never all zeroes).
    pub trace_id: String,
    /// 16-character lowercase hex 64-bit parent/span ID (never all zeroes).
    pub span_id: String,
    /// W3C trace flags byte (`0x01` = sampled).
    pub trace_flags: u8,
}

impl W3cTraceContext {
    /// Generates a fresh sampled W3C trace context (`trace_flags = 0x01`).
    #[must_use]
    pub fn generate(seed_hint: &str) -> Self {
        Self {
            trace_id: generate_trace_id(seed_hint),
            span_id: generate_span_id(seed_hint),
            trace_flags: 0x01,
        }
    }

    /// Formats this context as a W3C `traceparent` header string.
    #[must_use]
    pub fn to_traceparent(&self) -> String {
        format!(
            "00-{}-{}-{:02x}",
            self.trace_id, self.span_id, self.trace_flags
        )
    }

    /// Parses and strictly validates a W3C `traceparent` header string fail-closed.
    pub fn parse_traceparent(raw: &str) -> Result<Self> {
        let trimmed = raw.trim();
        let parts: Vec<&str> = trimmed.split('-').collect();
        if parts.len() != 4 {
            return Err(OmegaError::ConstraintViolation(
                "W3C traceparent must have 4 '-' separated fields".into(),
            ));
        }
        if parts[0] != "00" {
            return Err(OmegaError::ConstraintViolation(format!(
                "unsupported W3C traceparent version '{}'",
                parts[0]
            )));
        }
        let trace_id = parts[1];
        let span_id = parts[2];
        let flags_hex = parts[3];
        if trace_id.len() != 32 || !is_lower_hex(trace_id) || trace_id.bytes().all(|b| b == b'0') {
            return Err(OmegaError::ConstraintViolation(
                "invalid W3C trace_id (must be 32 lowercase hex chars and non-zero)".into(),
            ));
        }
        if span_id.len() != 16 || !is_lower_hex(span_id) || span_id.bytes().all(|b| b == b'0') {
            return Err(OmegaError::ConstraintViolation(
                "invalid W3C span_id (must be 16 lowercase hex chars and non-zero)".into(),
            ));
        }
        if flags_hex.len() != 2 || !is_lower_hex(flags_hex) {
            return Err(OmegaError::ConstraintViolation(
                "invalid W3C trace_flags (must be 2 lowercase hex chars)".into(),
            ));
        }
        let trace_flags = u8::from_str_radix(flags_hex, 16)
            .map_err(|_| OmegaError::ConstraintViolation("invalid W3C trace_flags byte".into()))?;
        Ok(Self {
            trace_id: trace_id.to_string(),
            span_id: span_id.to_string(),
            trace_flags,
        })
    }
}

fn is_lower_hex(s: &str) -> bool {
    s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn now_unix_nanos() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos().min(u64::MAX as u128) as u64)
        .unwrap_or(0)
}

/// Generates a non-zero 32-char lowercase hex 128-bit W3C TraceId.
#[must_use]
pub fn generate_trace_id(seed_hint: &str) -> String {
    let seq = SPAN_SEQ.fetch_add(1, Ordering::Relaxed);
    let seed = format!(
        "omega-trace-v10|{}|{}|{}|{}",
        seed_hint,
        std::process::id(),
        now_unix_nanos(),
        seq
    );
    hex_encode(&sha256(seed.as_bytes()))[..32].to_string()
}

/// Generates a non-zero 16-char lowercase hex 64-bit W3C SpanId.
#[must_use]
pub fn generate_span_id(seed_hint: &str) -> String {
    let seq = SPAN_SEQ.fetch_add(1, Ordering::Relaxed);
    let seed = format!(
        "omega-span-v10|{}|{}|{}|{}",
        seed_hint,
        std::process::id(),
        now_unix_nanos(),
        seq
    );
    hex_encode(&sha256(seed.as_bytes()))[..16].to_string()
}

/// OpenTelemetry span kind matching OTLP/JSON `SpanKind` numeric codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtelSpanKind {
    /// Internal operation (`SPAN_KIND_INTERNAL = 1`).
    Internal,
    /// Inbound RPC/HTTP server span (`SPAN_KIND_SERVER = 2`).
    Server,
    /// Outbound RPC/HTTP/LSP client span (`SPAN_KIND_CLIENT = 3`).
    Client,
}

impl OtelSpanKind {
    /// Returns the OTLP numeric enum value.
    #[must_use]
    pub const fn otlp_code(self) -> u8 {
        match self {
            Self::Internal => 1,
            Self::Server => 2,
            Self::Client => 3,
        }
    }
}

/// OpenTelemetry span completion status matching OTLP `StatusCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OtelSpanStatus {
    /// Unset (`0`).
    Unset,
    /// Succeeded (`1`).
    Ok,
    /// Failed (`2`).
    Error,
}

impl OtelSpanStatus {
    /// Returns the OTLP numeric status code.
    #[must_use]
    pub const fn otlp_code(self) -> u8 {
        match self {
            Self::Unset => 0,
            Self::Ok => 1,
            Self::Error => 2,
        }
    }
}

/// Single OpenTelemetry trace span stored in [`OtelTraceBuffer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtelSpan {
    /// 32-hex 128-bit TraceId.
    pub trace_id: String,
    /// 16-hex 64-bit SpanId.
    pub span_id: String,
    /// Optional 16-hex parent SpanId.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_span_id: Option<String>,
    /// Span operation name (e.g. `omega.fleet.dispatch`, `omega.lsp.rename`).
    pub name: String,
    /// OTLP span kind.
    pub kind: OtelSpanKind,
    /// Start timestamp in Unix epoch nanoseconds.
    pub start_time_unix_nano: u64,
    /// End timestamp in Unix epoch nanoseconds.
    pub end_time_unix_nano: u64,
    /// Span status code.
    pub status: OtelSpanStatus,
    /// Optional status diagnostic message (redacted / bounded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_message: Option<String>,
    /// Sanitized string key-value attributes (sensitive keys redacted automatically).
    pub attributes: BTreeMap<String, String>,
}

/// Returns `true` if an attribute key appears to carry credentials or secret tokens.
#[must_use]
pub fn is_sensitive_otel_attribute_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "authorization",
        "cookie",
        "credential",
        "private_key",
        "signing_key",
        "bearer",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Bounded OpenTelemetry OTLP/JSON v1 trace buffer for one Omega service/node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OtelTraceBuffer {
    /// OTLP `service.name` resource attribute.
    pub service_name: String,
    /// OTLP `service.version` resource attribute.
    pub service_version: String,
    /// Optional `omega.cluster_id` resource attribute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_id: Option<String>,
    spans: Vec<OtelSpan>,
}

impl OtelTraceBuffer {
    /// Creates a new empty [`OtelTraceBuffer`].
    #[must_use]
    pub fn new(service_name: impl Into<String>, cluster_id: Option<String>) -> Self {
        Self {
            service_name: service_name.into(),
            service_version: env!("CARGO_PKG_VERSION").to_string(),
            cluster_id,
            spans: Vec::new(),
        }
    }

    /// Records a span (auto-scrubbing any sensitive attribute keys fail-closed and enforcing FIFO cap).
    #[allow(clippy::too_many_arguments)]
    pub fn record_span(
        &mut self,
        name: impl Into<String>,
        kind: OtelSpanKind,
        parent: Option<&W3cTraceContext>,
        duration_ms: u64,
        status: OtelSpanStatus,
        status_message: Option<String>,
        raw_attributes: BTreeMap<String, String>,
    ) -> OtelSpan {
        let name = name.into();
        let end_ns = now_unix_nanos();
        let start_ns = end_ns.saturating_sub(duration_ms.saturating_mul(1_000_000));
        let (trace_id, parent_span_id) = match parent {
            Some(ctx) => (ctx.trace_id.clone(), Some(ctx.span_id.clone())),
            None => (generate_trace_id(&name), None),
        };
        let span_id = generate_span_id(&name);
        let mut sanitized = BTreeMap::new();
        for (k, v) in raw_attributes.into_iter().take(MAX_OTEL_SPAN_ATTRIBUTES) {
            let safe_val = if is_sensitive_otel_attribute_key(&k) {
                REDACTED_OTEL_VALUE.to_string()
            } else {
                v.chars().take(512).collect()
            };
            sanitized.insert(k, safe_val);
        }
        let span = OtelSpan {
            trace_id,
            span_id,
            parent_span_id,
            name,
            kind,
            start_time_unix_nano: start_ns,
            end_time_unix_nano: end_ns,
            status,
            status_message: status_message.map(|m| m.chars().take(256).collect()),
            attributes: sanitized,
        };
        if self.spans.len() >= MAX_OTEL_SPANS {
            self.spans.remove(0);
        }
        self.spans.push(span.clone());
        span
    }

    /// Returns recorded spans.
    #[must_use]
    pub fn spans(&self) -> &[OtelSpan] {
        &self.spans
    }

    /// Serializes buffered spans into an OpenTelemetry OTLP/JSON v1 `ExportTraceServiceRequest`.
    #[must_use]
    pub fn to_otlp_json(&self) -> Value {
        let mut res_attrs = vec![
            json!({ "key": "service.name", "value": { "stringValue": self.service_name } }),
            json!({ "key": "service.version", "value": { "stringValue": self.service_version } }),
        ];
        if let Some(cluster) = &self.cluster_id {
            res_attrs
                .push(json!({ "key": "omega.cluster_id", "value": { "stringValue": cluster } }));
        }
        let otlp_spans: Vec<Value> = self
            .spans
            .iter()
            .map(|s| {
                let attrs: Vec<Value> = s
                    .attributes
                    .iter()
                    .map(|(k, v)| json!({ "key": k, "value": { "stringValue": v } }))
                    .collect();
                let mut obj = json!({
                    "traceId": s.trace_id,
                    "spanId": s.span_id,
                    "name": s.name,
                    "kind": s.kind.otlp_code(),
                    "startTimeUnixNano": s.start_time_unix_nano.to_string(),
                    "endTimeUnixNano": s.end_time_unix_nano.to_string(),
                    "attributes": attrs,
                    "status": {
                        "code": s.status.otlp_code(),
                        "message": s.status_message.clone().unwrap_or_default(),
                    }
                });
                if let Some(parent) = &s.parent_span_id {
                    obj["parentSpanId"] = Value::String(parent.clone());
                }
                obj
            })
            .collect();
        json!({
            "resourceSpans": [{
                "resource": { "attributes": res_attrs },
                "scopeSpans": [{
                    "scope": {
                        "name": "omega-cognitive-agent",
                        "version": self.service_version
                    },
                    "spans": otlp_spans
                }]
            }]
        })
    }

    /// Writes the OTLP/JSON v1 payload atomically to `path` with `0o600` Unix permissions.
    pub fn write_otlp_json_file(&self, path: &Path) -> Result<usize> {
        let bytes = serde_json::to_vec_pretty(&self.to_otlp_json())
            .map_err(|e| OmegaError::Persist(format!("serialize OTLP JSON failed: {e}")))?;
        if bytes.len() > MAX_OTEL_EXPORT_BYTES {
            return Err(OmegaError::ConstraintViolation(format!(
                "OTLP export exceeds MAX_OTEL_EXPORT_BYTES ({MAX_OTEL_EXPORT_BYTES})"
            )));
        }
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)
                .map_err(|e| OmegaError::Persist(format!("create OTLP export dir failed: {e}")))?;
        }
        let seq = OTLP_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!(".otlp.tmp.{}.{seq}", std::process::id()));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts
            .open(&tmp)
            .map_err(|e| OmegaError::Persist(format!("open OTLP temp file failed: {e}")))?;
        if let Err(e) = f.write_all(&bytes).and_then(|()| f.sync_all()) {
            let _ = fs::remove_file(&tmp);
            return Err(OmegaError::Persist(format!(
                "write OTLP temp file failed: {e}"
            )));
        }
        drop(f);
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(OmegaError::Persist(format!(
                "rename OTLP temp file failed: {e}"
            )));
        }
        Ok(bytes.len())
    }
}

/// Snapshot of enterprise Control Plane telemetry counters rendered to Prometheus 0.0.4 text format.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnterpriseMetricsSnapshot {
    /// Cluster identifier label.
    pub cluster_id: String,
    /// Node identifier label.
    pub node_id: String,
    /// Completed Fleet jobs counter.
    pub fleet_jobs_completed: u64,
    /// Failed Fleet jobs counter.
    pub fleet_jobs_failed: u64,
    /// Queued Fleet jobs gauge.
    pub fleet_jobs_queued: u64,
    /// Registered distributed Fleet nodes gauge.
    pub fleet_nodes_registered: u64,
    /// Verified federated audit entries counter.
    pub federated_audit_entries: u64,
    /// Live LSP semantic queries counter.
    pub lsp_queries_live: u64,
    /// Static fallback LSP queries counter.
    pub lsp_queries_fallback: u64,
    /// Atomic semantic renames applied counter.
    pub lsp_renames_applied: u64,
    /// Cross-repo memory graph node count gauge.
    pub memory_graph_nodes: u64,
    /// Buffered OTel spans counter.
    pub otel_spans_recorded: u64,
    /// Security rejections (replay/forged/traversal/mTLS mismatch) counter.
    pub security_rejections_total: u64,
}

/// Escapes a Prometheus label value per the Prometheus 0.0.4 text exposition grammar (`\`, `"`, `\n`, `\r`).
#[must_use]
pub fn escape_prometheus_label_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

/// Renders an [`EnterpriseMetricsSnapshot`] into valid Prometheus 0.0.4 text exposition format.
#[must_use]
pub fn render_prometheus_metrics(snap: &EnterpriseMetricsSnapshot) -> String {
    let cluster = escape_prometheus_label_value(&snap.cluster_id);
    let node = escape_prometheus_label_value(&snap.node_id);
    let version = escape_prometheus_label_value(env!("CARGO_PKG_VERSION"));
    format!(
        concat!(
            "# HELP omega_control_plane_info Omega Enterprise Control Plane build metadata.\n",
            "# TYPE omega_control_plane_info gauge\n",
            "omega_control_plane_info{{cluster=\"{cluster}\",node=\"{node}\",version=\"{version}\"}} 1\n",
            "# HELP omega_fleet_jobs_total Total Fleet jobs by terminal status.\n",
            "# TYPE omega_fleet_jobs_total counter\n",
            "omega_fleet_jobs_total{{cluster=\"{cluster}\",status=\"completed\"}} {completed}\n",
            "omega_fleet_jobs_total{{cluster=\"{cluster}\",status=\"failed\"}} {failed}\n",
            "# HELP omega_fleet_jobs_queued Currently queued Fleet jobs.\n",
            "# TYPE omega_fleet_jobs_queued gauge\n",
            "omega_fleet_jobs_queued{{cluster=\"{cluster}\"}} {queued}\n",
            "# HELP omega_fleet_nodes_registered Registered Fleet nodes in cluster trust registry.\n",
            "# TYPE omega_fleet_nodes_registered gauge\n",
            "omega_fleet_nodes_registered{{cluster=\"{cluster}\"}} {nodes}\n",
            "# HELP omega_federated_audit_entries_total Verified SHA-256 federated audit entries.\n",
            "# TYPE omega_federated_audit_entries_total counter\n",
            "omega_federated_audit_entries_total{{cluster=\"{cluster}\"}} {audit}\n",
            "# HELP omega_lsp_queries_total Semantic LSP queries served by backend.\n",
            "# TYPE omega_lsp_queries_total counter\n",
            "omega_lsp_queries_total{{cluster=\"{cluster}\",backend=\"lsp_live\"}} {lsp_live}\n",
            "omega_lsp_queries_total{{cluster=\"{cluster}\",backend=\"static_fallback\"}} {lsp_fb}\n",
            "# HELP omega_lsp_renames_applied_total Atomic cross-file semantic renames applied.\n",
            "# TYPE omega_lsp_renames_applied_total counter\n",
            "omega_lsp_renames_applied_total{{cluster=\"{cluster}\"}} {renames}\n",
            "# HELP omega_memory_graph_nodes Cross-repository memory graph nodes.\n",
            "# TYPE omega_memory_graph_nodes gauge\n",
            "omega_memory_graph_nodes{{cluster=\"{cluster}\"}} {mem_nodes}\n",
            "# HELP omega_otel_spans_recorded_total Recorded OpenTelemetry trace spans.\n",
            "# TYPE omega_otel_spans_recorded_total counter\n",
            "omega_otel_spans_recorded_total{{cluster=\"{cluster}\"}} {spans}\n",
            "# HELP omega_security_rejections_total Fail-closed security rejections (replay, tamper, mTLS, traversal).\n",
            "# TYPE omega_security_rejections_total counter\n",
            "omega_security_rejections_total{{cluster=\"{cluster}\"}} {rejects}\n",
        ),
        cluster = cluster,
        node = node,
        version = version,
        completed = snap.fleet_jobs_completed,
        failed = snap.fleet_jobs_failed,
        queued = snap.fleet_jobs_queued,
        nodes = snap.fleet_nodes_registered,
        audit = snap.federated_audit_entries,
        lsp_live = snap.lsp_queries_live,
        lsp_fb = snap.lsp_queries_fallback,
        renames = snap.lsp_renames_applied,
        mem_nodes = snap.memory_graph_nodes,
        spans = snap.otel_spans_recorded,
        rejects = snap.security_rejections_total,
    )
}

/// Shared state backing [`ControlPlaneTelemetryServer`].
#[derive(Debug)]
pub struct ControlPlaneTelemetryState {
    /// Live Prometheus metrics snapshot.
    pub metrics: Mutex<EnterpriseMetricsSnapshot>,
    /// Live OTLP/JSON trace buffer.
    pub traces: Mutex<OtelTraceBuffer>,
}

/// Running handle for [`ControlPlaneTelemetryServer`]. Shuts down cleanly on [`Drop`].
pub struct ControlPlaneTelemetryHandle {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ControlPlaneTelemetryHandle {
    /// Returns the bound [`SocketAddr`].
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Gracefully stops the observability HTTP listener.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(150));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for ControlPlaneTelemetryHandle {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Zero-dependency HTTP/1.1 Enterprise Control Plane Observability server exposing
/// `/metrics` (Prometheus 0.0.4), `/healthz`, and `/v10/otel/traces` (OTLP/JSON v1).
pub struct ControlPlaneTelemetryServer;

impl ControlPlaneTelemetryServer {
    /// Starts the telemetry HTTP listener on `bind_addr` (recommended: `127.0.0.1:0` or loopback).
    pub fn start(
        bind_addr: &str,
        state: Arc<ControlPlaneTelemetryState>,
    ) -> Result<ControlPlaneTelemetryHandle> {
        let listener = TcpListener::bind(bind_addr).map_err(|e| {
            OmegaError::ExecutionBlocked(format!(
                "failed binding ControlPlaneTelemetryServer on '{bind_addr}': {e}"
            ))
        })?;
        let addr = listener.local_addr().map_err(|e| {
            OmegaError::ExecutionBlocked(format!("failed reading telemetry local_addr: {e}"))
        })?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();

        let thread = thread::Builder::new()
            .name("omega-telemetry-http".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    if stop_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut stream) = incoming else {
                        continue;
                    };
                    if stop_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                    let mut reader = BufReader::new(&stream);
                    let mut req_line = String::new();
                    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                        continue;
                    }
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let (code, reason, ctype, body) = match (method, path) {
                        ("GET", "/metrics") => {
                            let snap = state
                                .metrics
                                .lock()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            (
                                200,
                                "OK",
                                "text/plain; version=0.0.4; charset=utf-8",
                                render_prometheus_metrics(&snap),
                            )
                        }
                        ("GET", "/healthz") => {
                            let body = json!({
                                "status": "ok",
                                "version": env!("CARGO_PKG_VERSION"),
                                "endpoints": ["/metrics", "/healthz", "/v10/otel/traces"]
                            })
                            .to_string();
                            (200, "OK", "application/json", body)
                        }
                        ("GET", "/v10/otel/traces") => {
                            let payload = state
                                .traces
                                .lock()
                                .map(|g| g.to_otlp_json().to_string())
                                .unwrap_or_else(|_| r#"{"resourceSpans":[]}"#.into());
                            (200, "OK", "application/json", payload)
                        }
                        _ => (
                            404,
                            "Not Found",
                            "application/json",
                            r#"{"error":"not found"}"#.into(),
                        ),
                    };
                    let resp = format!(
                        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            })
            .map_err(|e| {
                OmegaError::ExecutionBlocked(format!("failed spawning telemetry thread: {e}"))
            })?;

        Ok(ControlPlaneTelemetryHandle {
            addr,
            stop,
            thread: Some(thread),
        })
    }
}
