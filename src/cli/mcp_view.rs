use anyhow::{Context, Result};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

use super::mcp_policy::PolicyStore;
use super::mcp_tenant::{query_audit_file, AuditQuery};
use omega_cognitive_kernel::audit::AuditLog;
use omega_cognitive_kernel::runtime::trace::{extract_timelines_from_records, TraceTimeline};

#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct ServerStats {
    pub(crate) server: String,
    pub(crate) total_calls: u64,
    pub(crate) allowed: u64,
    pub(crate) blocked: u64,
    pub(crate) shadow_would_block: u64,
    pub(crate) quota_exceeded: u64,
    pub(crate) auth_denied: u64,
    pub(crate) upstream_error: u64,
    pub(crate) last_seen_ms: u64,
    pub(crate) tools: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct TenantStats {
    pub(crate) tenant: String,
    pub(crate) total_calls: u64,
    pub(crate) allowed: u64,
    pub(crate) blocked: u64,
    pub(crate) shadow_would_block: u64,
    pub(crate) quota_exceeded: u64,
    pub(crate) auth_denied: u64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ManagedPolicySummary {
    pub(crate) name: String,
    pub(crate) active_version: u64,
    pub(crate) sha256_prefix: String,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct RecentCallEntry {
    pub(crate) ts_ms: u64,
    pub(crate) server: String,
    pub(crate) tenant: String,
    pub(crate) caller_subject: Option<String>,
    pub(crate) mode: String,
    pub(crate) tool: String,
    pub(crate) decision: String,
    pub(crate) scope: Option<String>,
    pub(crate) reason: Option<String>,
    pub(crate) duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct GuardScopeSummary {
    pub(crate) scope: String,
    pub(crate) mode: String,
    pub(crate) version: u64,
    pub(crate) confirmed_policy: serde_json::Value,
}

#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct UnifiedSummary {
    pub(crate) read_only: bool,
    pub(crate) total_calls: u64,
    pub(crate) allowed_calls: u64,
    pub(crate) blocked_calls: u64,
    pub(crate) shadow_would_block_calls: u64,
    pub(crate) quota_exceeded_calls: u64,
    pub(crate) auth_denied_calls: u64,
    pub(crate) upstream_error_calls: u64,
    pub(crate) valve_adjustments: u64,
    pub(crate) servers: Vec<ServerStats>,
    pub(crate) tenants: Vec<TenantStats>,
    pub(crate) policies: Vec<ManagedPolicySummary>,
    pub(crate) guard_scopes: Vec<GuardScopeSummary>,
    pub(crate) valve_events: Vec<RecentCallEntry>,
    pub(crate) recent_calls: Vec<RecentCallEntry>,
    pub(crate) runtime_traces: Vec<TraceTimeline>,
}

fn collect_audit_files(audit_logs: &[PathBuf], audit_dir: Option<&Path>) -> Result<Vec<PathBuf>> {
    let mut files: Vec<PathBuf> = audit_logs.to_vec();
    if let Some(dir) = audit_dir {
        if dir.exists() {
            for entry in fs::read_dir(dir)
                .with_context(|| format!("failed to read audit dir {}", dir.display()))?
            {
                let path = entry?.path();
                if path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
                    files.push(path);
                }
            }
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn server_name_from_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("mcp-server")
        .trim_end_matches("-audit")
        .trim_end_matches("_audit")
        .to_string()
}

fn collect_policy_summaries(policy_dir: Option<&Path>) -> Result<Vec<ManagedPolicySummary>> {
    let Some(dir) = policy_dir else {
        return Ok(Vec::new());
    };
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let store = PolicyStore::new(dir);
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Ok(rec) = store.load_current(name) {
            let prefix: String = rec.sha256.chars().take(12).collect();
            out.push(ManagedPolicySummary {
                name: name.to_string(),
                active_version: rec.version,
                sha256_prefix: prefix,
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

fn collect_guard_scopes(state_dir: Option<&Path>) -> Result<Vec<GuardScopeSummary>> {
    let Some(dir) = state_dir else {
        return Ok(Vec::new());
    };
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let scope = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("default")
            .to_string();
        let mode = val
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("shadow")
            .to_string();
        let version = val.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
        let confirmed_policy = val
            .get("confirmed_policy")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        out.push(GuardScopeSummary {
            scope,
            mode,
            version,
            confirmed_policy,
        });
    }
    out.sort_by(|a, b| a.scope.cmp(&b.scope));
    Ok(out)
}

#[allow(dead_code)]
pub(crate) fn build_unified_summary(
    audit_logs: &[PathBuf],
    audit_dir: Option<&Path>,
    policy_dir: Option<&Path>,
    recent_limit: usize,
) -> Result<UnifiedSummary> {
    build_unified_summary_with_state(audit_logs, audit_dir, policy_dir, None, recent_limit)
}

fn collect_runtime_traces(
    trace_log: Option<&Path>,
    state_dir: Option<&Path>,
    limit: usize,
) -> Result<Vec<TraceTimeline>> {
    let candidate = match trace_log {
        Some(path) => Some(path.to_path_buf()),
        None => state_dir
            .map(|dir| dir.join("runtime-trace.jsonl"))
            .filter(|path| path.exists()),
    };
    let Some(path) = candidate else {
        return Ok(Vec::new());
    };
    if !path.exists() {
        return Ok(Vec::new());
    }
    let records = AuditLog { path: path.clone() }
        .read_all()
        .map_err(|error| {
            anyhow::anyhow!(
                "failed to read runtime trace log {}: {error}",
                path.display()
            )
        })?;
    Ok(extract_timelines_from_records(&records, limit.max(1)))
}

#[allow(dead_code)]
pub(crate) fn build_unified_summary_with_state(
    audit_logs: &[PathBuf],
    audit_dir: Option<&Path>,
    policy_dir: Option<&Path>,
    state_dir: Option<&Path>,
    recent_limit: usize,
) -> Result<UnifiedSummary> {
    build_unified_summary_with_traces(
        audit_logs,
        audit_dir,
        policy_dir,
        state_dir,
        None,
        recent_limit,
    )
}

pub(crate) fn build_unified_summary_with_traces(
    audit_logs: &[PathBuf],
    audit_dir: Option<&Path>,
    policy_dir: Option<&Path>,
    state_dir: Option<&Path>,
    trace_log: Option<&Path>,
    recent_limit: usize,
) -> Result<UnifiedSummary> {
    let files = collect_audit_files(audit_logs, audit_dir)?;
    let mut summary = UnifiedSummary {
        read_only: true,
        ..UnifiedSummary::default()
    };
    let mut server_map: BTreeMap<String, ServerStats> = BTreeMap::new();
    let mut tenant_map: BTreeMap<String, TenantStats> = BTreeMap::new();
    let mut all_calls: Vec<RecentCallEntry> = Vec::new();

    for file in &files {
        if !file.exists() {
            continue;
        }
        let server_name = server_name_from_path(file);
        let records = query_audit_file(file, &AuditQuery::default())?;
        let srv = server_map
            .entry(server_name.clone())
            .or_insert_with(|| ServerStats {
                server: server_name.clone(),
                ..ServerStats::default()
            });

        for rec in records {
            summary.total_calls += 1;
            srv.total_calls += 1;
            srv.last_seen_ms = srv.last_seen_ms.max(rec.ts_ms);
            *srv.tools.entry(rec.tool.clone()).or_insert(0) += 1;

            let tenant_key = format!("{}/{}/{}", rec.team, rec.project, rec.env);
            let ten = tenant_map
                .entry(tenant_key.clone())
                .or_insert_with(|| TenantStats {
                    tenant: tenant_key.clone(),
                    ..TenantStats::default()
                });
            ten.total_calls += 1;

            match rec.decision.as_str() {
                "allow" => {
                    summary.allowed_calls += 1;
                    srv.allowed += 1;
                    ten.allowed += 1;
                }
                "blocked" => {
                    summary.blocked_calls += 1;
                    srv.blocked += 1;
                    ten.blocked += 1;
                }
                "shadow_would_block" => {
                    summary.shadow_would_block_calls += 1;
                    srv.shadow_would_block += 1;
                    ten.shadow_would_block += 1;
                }
                "quota_exceeded" => {
                    summary.quota_exceeded_calls += 1;
                    srv.quota_exceeded += 1;
                    ten.quota_exceeded += 1;
                }
                "auth_denied" => {
                    summary.auth_denied_calls += 1;
                    srv.auth_denied += 1;
                    ten.auth_denied += 1;
                }
                "valve_tightened" | "valve_recovered" | "shadow_valve_would_tighten" => {
                    summary.valve_adjustments += 1;
                }
                _ => {
                    summary.upstream_error_calls += 1;
                    srv.upstream_error += 1;
                }
            }

            let entry = RecentCallEntry {
                ts_ms: rec.ts_ms,
                server: server_name.clone(),
                tenant: tenant_key,
                caller_subject: rec.caller_subject,
                mode: rec.mode,
                tool: rec.tool,
                decision: rec.decision,
                scope: rec.scope,
                reason: rec.reason,
                duration_ms: rec.duration_ms,
            };
            if matches!(
                entry.decision.as_str(),
                "valve_tightened" | "valve_recovered" | "shadow_valve_would_tighten"
            ) {
                summary.valve_events.push(entry.clone());
            }
            all_calls.push(entry);
        }
    }

    all_calls.sort_by_key(|a| std::cmp::Reverse(a.ts_ms));
    all_calls.truncate(recent_limit.max(1));

    summary.servers = server_map.into_values().collect();
    summary.tenants = tenant_map.into_values().collect();
    summary.policies = collect_policy_summaries(policy_dir)?;
    summary.guard_scopes = collect_guard_scopes(state_dir)?;
    summary
        .valve_events
        .sort_by_key(|a| std::cmp::Reverse(a.ts_ms));
    summary.valve_events.truncate(recent_limit.max(1));
    summary.recent_calls = all_calls;
    summary.runtime_traces = collect_runtime_traces(trace_log, state_dir, recent_limit)?;
    Ok(summary)
}

fn html_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(crate) fn render_summary_html(summary: &UnifiedSummary) -> String {
    let mut server_rows = String::new();
    for s in &summary.servers {
        server_rows.push_str(&format!(
            "<tr><td><code>{}</code></td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>\n",
            html_escape(&s.server),
            s.total_calls,
            s.allowed,
            s.blocked,
            s.shadow_would_block,
            s.quota_exceeded,
            s.auth_denied
        ));
    }
    if server_rows.is_empty() {
        server_rows.push_str("<tr><td colspan=\"7\">No audit records found yet.</td></tr>\n");
    }

    let mut policy_rows = String::new();
    for p in &summary.policies {
        policy_rows.push_str(&format!(
            "<tr><td><code>{}</code></td><td>v{}</td><td><code>{}</code></td></tr>\n",
            html_escape(&p.name),
            p.active_version,
            html_escape(&p.sha256_prefix)
        ));
    }
    if policy_rows.is_empty() {
        policy_rows.push_str("<tr><td colspan=\"3\">No managed policies loaded.</td></tr>\n");
    }

    let mut call_rows = String::new();
    for c in &summary.recent_calls {
        let caller = c.caller_subject.as_deref().unwrap_or("-");
        let reason = c.reason.as_deref().unwrap_or("-");
        call_rows.push_str(&format!(
            "<tr><td>{}</td><td><code>{}</code></td><td><code>{}</code></td><td>{}</td><td><code>{}</code></td><td><code>{}</code></td><td>{}</td></tr>\n",
            c.ts_ms,
            html_escape(&c.server),
            html_escape(&c.tenant),
            html_escape(caller),
            html_escape(&c.tool),
            html_escape(&c.decision),
            html_escape(reason)
        ));
    }
    if call_rows.is_empty() {
        call_rows.push_str("<tr><td colspan=\"7\">No tool calls recorded.</td></tr>\n");
    }

    let mut trace_rows = String::new();
    for t in &summary.runtime_traces {
        let chain = t
            .spans
            .iter()
            .map(|s| format!("{}:{}", s.stage.to_ascii_uppercase(), s.label))
            .collect::<Vec<_>>()
            .join(" -> ");
        let status_label = if t.all_ok { "OK" } else { "ERROR" };
        let trace_id_str = t.trace_id.to_string();
        let short_trace: String = trace_id_str.chars().take(8).collect();
        let short_task: String = t.task_id.to_string().chars().take(8).collect();
        trace_rows.push_str(&format!(
            "<tr><td><a href=\"/api/v1/traces/{}\"><code>{}</code></a></td><td><code>{}</code></td><td><code>{}</code></td><td>{}</td><td><code>{}</code></td></tr>\n",
            html_escape(&trace_id_str),
            html_escape(&short_trace),
            html_escape(&short_task),
            html_escape(&chain),
            t.total_duration_ms,
            status_label
        ));
    }
    if trace_rows.is_empty() {
        trace_rows.push_str(
            "<tr><td colspan=\"5\">No autonomous runtime traces recorded yet.</td></tr>\n",
        );
    }

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Omega MCP Guard — Read-Only Unified View</title>
<style>
  body {{ font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; margin: 36px auto; max-width: 1120px; padding: 0 20px; color: #0f172a; background: #ffffff; }}
  h1 {{ margin: 0 0 8px; font-size: 28px; }}
  .sub {{ color: #475569; margin: 0 0 24px; font-size: 14px; }}
  .kpis {{ display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); gap: 16px; padding: 16px 0; border-top: 2px solid #0f172a; border-bottom: 1px solid #cbd5e1; margin-bottom: 28px; }}
  .kpi-v {{ font-size: 26px; font-weight: 700; font-family: ui-monospace, monospace; }}
  .kpi-l {{ font-size: 12px; color: #475569; }}
  h2 {{ margin: 28px 0 10px; font-size: 18px; }}
  table {{ width: 100%; border-collapse: collapse; font-size: 13.5px; }}
  th, td {{ text-align: left; padding: 9px 10px; border-bottom: 1px solid #e2e8f0; }}
  th {{ font-size: 12px; color: #475569; border-bottom: 2px solid #0f172a; }}
  code {{ font-family: ui-monospace, monospace; font-size: 12.5px; }}
</style>
</head>
<body>
  <h1>Omega Gatekeeper — Unified Control Plane</h1>
  <p class="sub">Single read-only control plane for all MCP, HTTP &amp; Python guardrail channels (GET-only). JSON API: <a href="/api/v1/summary">/api/v1/summary</a></p>
  <section class="kpis" style="grid-template-columns: repeat(6, minmax(0, 1fr));">
    <div><div class="kpi-v">{}</div><div class="kpi-l">Total Calls</div></div>
    <div><div class="kpi-v">{}</div><div class="kpi-l">Allowed</div></div>
    <div><div class="kpi-v">{}</div><div class="kpi-l">Blocked</div></div>
    <div><div class="kpi-v">{}</div><div class="kpi-l">Shadow Would-Block</div></div>
    <div><div class="kpi-v">{}</div><div class="kpi-l">Valve Adjustments</div></div>
    <div><div class="kpi-v">{}</div><div class="kpi-l">Quota / Auth Denied</div></div>
  </section>
  <h2>Connected MCP Servers</h2>
  <table>
    <thead><tr><th>Server</th><th>Total</th><th>Allowed</th><th>Blocked</th><th>Shadow</th><th>Quota</th><th>Auth Denied</th></tr></thead>
    <tbody>{}</tbody>
  </table>
  <h2>Managed Policy Versions</h2>
  <table>
    <thead><tr><th>Policy</th><th>Active Version</th><th>SHA-256 Prefix</th></tr></thead>
    <tbody>{}</tbody>
  </table>
  <h2>Autonomous Runtime Traces (Trigger -&gt; Memory -&gt; Plan -&gt; Tool -&gt; Outcome)</h2>
  <table>
    <thead><tr><th>Trace ID</th><th>Task ID</th><th>Causal Chain</th><th>Duration (ms)</th><th>Status</th></tr></thead>
    <tbody>{}</tbody>
  </table>
  <h2>Recent Tool Calls &amp; Policy Hits</h2>
  <table>
    <thead><tr><th>Timestamp (ms)</th><th>Server</th><th>Tenant</th><th>Caller</th><th>Tool</th><th>Decision</th><th>Reason</th></tr></thead>
    <tbody>{}</tbody>
  </table>
</body>
</html>
"#,
        summary.total_calls,
        summary.allowed_calls,
        summary.blocked_calls,
        summary.shadow_would_block_calls,
        summary.valve_adjustments,
        summary.quota_exceeded_calls + summary.auth_denied_calls,
        server_rows,
        policy_rows,
        trace_rows,
        call_rows
    )
}

fn write_http(
    mut stream: TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &str,
    extra_headers: &str,
) {
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

#[allow(dead_code)]
pub(crate) fn serve_read_only_http(
    listen_addr: &str,
    audit_logs: &[PathBuf],
    audit_dir: Option<&Path>,
    policy_dir: Option<&Path>,
    recent_limit: usize,
) -> Result<()> {
    serve_read_only_http_with_state(
        listen_addr,
        audit_logs,
        audit_dir,
        policy_dir,
        None,
        recent_limit,
    )
}

#[allow(dead_code)]
pub(crate) fn serve_read_only_http_with_state(
    listen_addr: &str,
    audit_logs: &[PathBuf],
    audit_dir: Option<&Path>,
    policy_dir: Option<&Path>,
    state_dir: Option<&Path>,
    recent_limit: usize,
) -> Result<()> {
    serve_read_only_http_with_traces(
        listen_addr,
        audit_logs,
        audit_dir,
        policy_dir,
        state_dir,
        None,
        recent_limit,
    )
}

pub(crate) fn serve_read_only_http_with_traces(
    listen_addr: &str,
    audit_logs: &[PathBuf],
    audit_dir: Option<&Path>,
    policy_dir: Option<&Path>,
    state_dir: Option<&Path>,
    trace_log: Option<&Path>,
    recent_limit: usize,
) -> Result<()> {
    let listener = TcpListener::bind(listen_addr)
        .with_context(|| format!("failed to bind mcp-view listener on {listen_addr}"))?;
    eprintln!(
        "Omega MCP Guard read-only unified view listening on http://{}",
        listener.local_addr()?
    );
    let auth_token = std::env::var("OMEGA_MCP_VIEW_TOKEN")
        .ok()
        .filter(|t| !t.is_empty());
    serve_on_listener(
        listener,
        auth_token,
        audit_logs,
        audit_dir,
        policy_dir,
        state_dir,
        trace_log,
        recent_limit,
    )
}

#[allow(clippy::too_many_arguments)]
fn serve_on_listener(
    listener: TcpListener,
    auth_token: Option<String>,
    audit_logs: &[PathBuf],
    audit_dir: Option<&Path>,
    policy_dir: Option<&Path>,
    state_dir: Option<&Path>,
    trace_log: Option<&Path>,
    recent_limit: usize,
) -> Result<()> {
    if !listener.local_addr()?.ip().is_loopback() && auth_token.is_none() {
        eprintln!(
            "WARNING: mcp-view is bound to a non-loopback address without authentication; \
             set OMEGA_MCP_VIEW_TOKEN to require a bearer token."
        );
    }
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            continue;
        };
        // Single-threaded server: bound how long one client can hold it.
        let timeout = Some(std::time::Duration::from_secs(5));
        let _ = stream.set_read_timeout(timeout);
        let _ = stream.set_write_timeout(timeout);
        let mut buf = [0u8; 8192];
        let mut n = 0;
        while n < buf.len() {
            match stream.read(&mut buf[n..]) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    n += read;
                    if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
            }
        }
        if n == 0 {
            continue;
        }
        let head = String::from_utf8_lossy(&buf[..n]);
        let req_line = head.lines().next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let raw_path = parts.next().unwrap_or("/");
        let path = raw_path.split('?').next().unwrap_or("/");

        if method != "GET" && method != "HEAD" {
            write_http(
                stream,
                405,
                "Method Not Allowed",
                "application/json",
                r#"{"error":"read-only control plane: only GET and HEAD are permitted"}"#,
                "Allow: GET, HEAD\r\n",
            );
            continue;
        }

        if let Some(token) = auth_token.as_deref() {
            let presented = head.lines().skip(1).find_map(|l| {
                let (name, value) = l.split_once(':')?;
                name.trim()
                    .eq_ignore_ascii_case("authorization")
                    .then(|| value.trim().strip_prefix("Bearer ").map(str::trim))
                    .flatten()
            });
            let ok = presented.is_some_and(|p| {
                p.len() == token.len()
                    && p.bytes()
                        .zip(token.bytes())
                        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                        == 0
            });
            if !ok {
                write_http(
                    stream,
                    401,
                    "Unauthorized",
                    "application/json",
                    r#"{"error":"missing or invalid bearer token"}"#,
                    "WWW-Authenticate: Bearer\r\n",
                );
                continue;
            }
        }

        let summary = match build_unified_summary_with_traces(
            audit_logs,
            audit_dir,
            policy_dir,
            state_dir,
            trace_log,
            recent_limit,
        ) {
            Ok(s) => s,
            Err(err) => {
                eprintln!("mcp-view: failed to build summary: {err:#}");
                write_http(
                    stream,
                    500,
                    "Internal Server Error",
                    "application/json",
                    r#"{"error":"failed to build summary"}"#,
                    "",
                );
                continue;
            }
        };
        match path {
            "/api/v1/summary" | "/api/summary" => {
                let json_body = serde_json::to_string_pretty(&summary)?;
                let body = if method == "HEAD" { "" } else { &json_body };
                write_http(
                    stream,
                    200,
                    "OK",
                    "application/json; charset=utf-8",
                    body,
                    "",
                );
            }
            "/api/v1/traces" => {
                let json_body = serde_json::to_string_pretty(&summary.runtime_traces)?;
                let body = if method == "HEAD" { "" } else { &json_body };
                write_http(
                    stream,
                    200,
                    "OK",
                    "application/json; charset=utf-8",
                    body,
                    "",
                );
            }
            p if p.starts_with("/api/v1/traces/") => {
                let target_id = p.trim_start_matches("/api/v1/traces/");
                if let Some(found) = summary
                    .runtime_traces
                    .iter()
                    .find(|t| t.trace_id.to_string().eq_ignore_ascii_case(target_id))
                {
                    let json_body = serde_json::to_string_pretty(found)?;
                    let body = if method == "HEAD" { "" } else { &json_body };
                    write_http(
                        stream,
                        200,
                        "OK",
                        "application/json; charset=utf-8",
                        body,
                        "",
                    );
                } else {
                    write_http(
                        stream,
                        404,
                        "Not Found",
                        "application/json",
                        r#"{"error":"trace not found"}"#,
                        "",
                    );
                }
            }
            "/" | "/index.html" => {
                let html = render_summary_html(&summary);
                let body = if method == "HEAD" { "" } else { &html };
                write_http(stream, 200, "OK", "text/html; charset=utf-8", body, "");
            }
            _ => {
                write_http(
                    stream,
                    404,
                    "Not Found",
                    "application/json",
                    r#"{"error":"not found"}"#,
                    "",
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::mcp_tenant::McpAuditRecord;

    fn spawn_server(token: Option<&str>, audit_logs: Vec<PathBuf>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let token = token.map(str::to_string);
        std::thread::spawn(move || {
            let _ = serve_on_listener(listener, token, &audit_logs, None, None, None, None, 10);
        });
        port
    }

    fn raw_get(port: u16, extra_header: &str) -> String {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        s.set_read_timeout(Some(std::time::Duration::from_secs(15)))
            .expect("timeout");
        write!(
            s,
            "GET /api/v1/summary HTTP/1.1\r\nHost: x\r\n{extra_header}\r\n"
        )
        .expect("write");
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    }

    #[test]
    fn bearer_token_is_required_when_configured() {
        let port = spawn_server(Some("s3cret-token-value"), vec![]);
        assert!(raw_get(port, "").starts_with("HTTP/1.1 401"));
        assert!(raw_get(port, "Authorization: Bearer wrong-token-value\r\n")
            .starts_with("HTTP/1.1 401"));
        assert!(raw_get(port, "Authorization: Bearer s3cret-token-valu\r\n")
            .starts_with("HTTP/1.1 401"));
        let ok = raw_get(port, "authorization: Bearer s3cret-token-value\r\n");
        assert!(ok.starts_with("HTTP/1.1 200"), "got: {ok}");
    }

    #[test]
    fn no_token_configured_allows_requests() {
        let port = spawn_server(None, vec![]);
        assert!(raw_get(port, "").starts_with("HTTP/1.1 200"));
    }

    #[test]
    fn stalled_client_does_not_block_server_forever() {
        let port = spawn_server(None, vec![]);
        // Connects but never sends a request; the server must time out and move on.
        let _stalled = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let started = std::time::Instant::now();
        assert!(raw_get(port, "").starts_with("HTTP/1.1 200"));
        assert!(started.elapsed() < std::time::Duration::from_secs(12));
    }

    #[test]
    fn summary_failure_returns_500_and_server_keeps_running() {
        let dir = std::env::temp_dir().join(format!("omega-view-500-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("mkdir");
        // A directory where a log file is expected makes summary building fail or be skipped;
        // either way the server must answer and stay alive for the next request.
        let port = spawn_server(None, vec![dir.clone()]);
        let first = raw_get(port, "");
        assert!(
            first.starts_with("HTTP/1.1 500") || first.starts_with("HTTP/1.1 200"),
            "got: {first}"
        );
        let second = raw_get(port, "");
        assert!(second.starts_with("HTTP/1.1 500") || second.starts_with("HTTP/1.1 200"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unified_summary_aggregates_multiple_servers_and_renders_html() {
        let dir = std::env::temp_dir().join(format!("omega-view-test-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("mkdir");

        let fs_log = dir.join("filesystem-audit.jsonl");
        let gh_log = dir.join("github-audit.jsonl");

        let r1 = McpAuditRecord {
            ts_ms: 100,
            team: "platform".to_string(),
            project: "agents".to_string(),
            env: "prod".to_string(),
            mode: "active".to_string(),
            tool: "read_file".to_string(),
            decision: "allow".to_string(),
            scope: None,
            reason: None,
            duration_ms: 2,
            caller_subject: Some("alice".to_string()),
            auth_method: Some("api_key".to_string()),
        };
        let r2 = McpAuditRecord {
            ts_ms: 200,
            team: "platform".to_string(),
            project: "agents".to_string(),
            env: "prod".to_string(),
            mode: "active".to_string(),
            tool: "delete_repository".to_string(),
            decision: "blocked".to_string(),
            scope: Some("gh".to_string()),
            reason: Some("denied".to_string()),
            duration_ms: 1,
            caller_subject: Some("bob".to_string()),
            auth_method: Some("oidc_jwt".to_string()),
        };
        fs::write(&fs_log, serde_json::to_string(&r1).expect("j1") + "\n").expect("write fs");
        fs::write(&gh_log, serde_json::to_string(&r2).expect("j2") + "\n").expect("write gh");

        let summary = build_unified_summary(&[], Some(&dir), None, 20).expect("summary");
        assert!(summary.read_only);
        assert_eq!(summary.total_calls, 2);
        assert_eq!(summary.allowed_calls, 1);
        assert_eq!(summary.blocked_calls, 1);
        assert_eq!(summary.servers.len(), 2);
        assert_eq!(summary.recent_calls[0].server, "github");
        assert_eq!(summary.recent_calls[1].server, "filesystem");

        let html = render_summary_html(&summary);
        assert!(html.contains("Omega Gatekeeper — Unified Control Plane"));
        assert!(html.contains("delete_repository"));
        assert!(!html.contains("<form"));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unified_summary_includes_runtime_trace_timelines_and_renders_html() {
        use omega_cognitive_kernel::new_uuid;
        use omega_cognitive_kernel::runtime::trace::{TraceLog, TraceStage};

        let dir = std::env::temp_dir().join(format!("omega-view-trace-test-{}", new_uuid()));
        fs::create_dir_all(&dir).expect("mkdir");
        let trace_file = dir.join("runtime-trace.jsonl");
        let log = TraceLog::new(&trace_file);
        let trace_id = new_uuid();
        let task_id = new_uuid();

        log.record_span(
            trace_id,
            task_id,
            TraceStage::Trigger,
            "webhook.alert",
            "disk>90%",
            0,
            true,
        )
        .expect("trigger");
        log.record_span(
            trace_id,
            task_id,
            TraceStage::Memory,
            "recall",
            "recalled 1 entry",
            2,
            true,
        )
        .expect("memory");
        log.record_span(
            trace_id,
            task_id,
            TraceStage::Plan,
            "ollama",
            "step=1",
            30,
            true,
        )
        .expect("plan");
        log.record_span(
            trace_id,
            task_id,
            TraceStage::Tool,
            "ops/df_check",
            "ok",
            10,
            true,
        )
        .expect("tool");
        log.record_span(
            trace_id,
            task_id,
            TraceStage::Outcome,
            "completed",
            "cleaned tmp",
            42,
            true,
        )
        .expect("outcome");

        let summary = build_unified_summary_with_traces(&[], None, None, Some(&dir), None, 20)
            .expect("summary with auto-discovered trace");
        assert_eq!(summary.runtime_traces.len(), 1);
        assert_eq!(summary.runtime_traces[0].trace_id, trace_id);
        assert_eq!(summary.runtime_traces[0].spans.len(), 5);

        let html = render_summary_html(&summary);
        assert!(html.contains("Autonomous Runtime Traces"));
        assert!(html.contains("TRIGGER:webhook.alert -&gt; MEMORY:recall -&gt; PLAN:ollama -&gt; TOOL:ops/df_check -&gt; OUTCOME:completed"));
        assert!(html.contains(&format!("/api/v1/traces/{trace_id}")));

        let _ = fs::remove_dir_all(dir);
    }
}
