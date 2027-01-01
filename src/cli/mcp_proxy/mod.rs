use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::fs::OpenOptions;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use super::mcp_auth::{
    authenticate_credential, current_unix_secs, extract_credential, AuthConfig, CallerIdentity,
    PresentedCredential,
};
use omega_cognitive_kernel::safety::Vault;

use super::mcp_tenant::{McpAuditRecord, McpProxyMetrics, TenantContext};

mod policy;
mod transport;
pub(crate) use policy::*;
pub(crate) use transport::*;

/// Transparent MCP guardrail proxy runtime.
pub(crate) fn resolve_state_vault(
    encrypt_state: bool,
    state_key: Option<&str>,
) -> Result<Option<Vault>> {
    if !encrypt_state {
        return Ok(None);
    }
    let resolved = state_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("OMEGA_STATE_KEY")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .ok_or_else(|| {
            anyhow!(
                "--encrypt-state requires --state-key <secret> or OMEGA_STATE_KEY (>= 16 chars)"
            )
        })?;
    let vault = Vault::from_secret(&resolved, b"omega-gatekeeper-state-v1", 10_000)
        .map_err(|e| anyhow!("failed to initialize encrypted state vault: {e}"))?;
    Ok(Some(vault))
}

pub(crate) struct McpProxyServer {
    mode: ProxyMode,
    tenant: TenantContext,
    tenant_quota_override: Option<usize>,
    engine: ProxyPolicyEngine,
    upstream: UpstreamTransport,
    audit_log: Option<PathBuf>,
    metrics_out: Option<PathBuf>,
    metrics: McpProxyMetrics,
    auth: AuthConfig,
    session_identity: Option<CallerIdentity>,
    state_vault: Option<Vault>,
    encrypted_audit_buf: String,
}

impl McpProxyServer {
    #[allow(dead_code, clippy::too_many_arguments)]
    pub(crate) fn open_with_tenant_and_auth(
        upstream_cmd: Option<&str>,
        upstream_url: Option<&str>,
        mode: &str,
        policy: McpProxyPolicy,
        auth_header: Option<String>,
        audit_log: Option<PathBuf>,
        tenant: TenantContext,
        tenant_quota_override: Option<usize>,
        metrics_out: Option<PathBuf>,
        auth: AuthConfig,
    ) -> Result<Self> {
        Self::open_with_options(
            upstream_cmd,
            upstream_url,
            mode,
            policy,
            auth_header,
            audit_log,
            tenant,
            tenant_quota_override,
            metrics_out,
            auth,
            false,
            false,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open_with_options(
        upstream_cmd: Option<&str>,
        upstream_url: Option<&str>,
        mode: &str,
        mut policy: McpProxyPolicy,
        auth_header: Option<String>,
        audit_log: Option<PathBuf>,
        tenant: TenantContext,
        tenant_quota_override: Option<usize>,
        metrics_out: Option<PathBuf>,
        auth: AuthConfig,
        adaptive_valve_flag: bool,
        encrypt_state: bool,
        state_key: Option<&str>,
    ) -> Result<Self> {
        if adaptive_valve_flag {
            policy.adaptive_valve.enabled = true;
        }
        let state_vault = resolve_state_vault(encrypt_state, state_key)?;
        let proxy_mode = ProxyMode::parse(mode)?;
        policy.validate()?;
        let extra_headers = policy.forward_headers.clone();
        let resolved_auth = auth_header.or_else(|| std::env::var("OMEGA_MCP_UPSTREAM_AUTH").ok());

        let upstream = match (upstream_cmd, upstream_url) {
            (Some(cmd), None) => UpstreamTransport::spawn_stdio(cmd)?,
            (None, Some(url)) => {
                #[cfg(feature = "ureq")]
                {
                    UpstreamTransport::new_http(url.to_string(), resolved_auth, extra_headers)?
                }
                #[cfg(not(feature = "ureq"))]
                {
                    let _ = (url, resolved_auth, extra_headers);
                    bail!("--upstream-url requires building with the `ureq` feature");
                }
            }
            (Some(_), Some(_)) => {
                bail!("specify either --upstream (stdio) or --upstream-url (HTTP), not both")
            }
            (None, None) => {
                bail!("must specify either --upstream <cmd> or --upstream-url <url>")
            }
        };

        Ok(Self {
            mode: proxy_mode,
            tenant,
            tenant_quota_override,
            engine: ProxyPolicyEngine::new(policy),
            upstream,
            audit_log,
            metrics_out,
            metrics: McpProxyMetrics::default(),
            auth,
            session_identity: None,
            state_vault,
            encrypted_audit_buf: String::new(),
        })
    }

    /// Writes and fsyncs the audit record BEFORE returning any tool response to the caller.
    #[allow(clippy::too_many_arguments)]
    fn write_durable_audit_entry(
        &mut self,
        tenant: &TenantContext,
        tool: &str,
        decision: &str,
        scope: Option<&str>,
        reason: Option<&str>,
        duration_ms: u64,
        identity: Option<&CallerIdentity>,
    ) -> Result<()> {
        let Some(path) = &self.audit_log else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let entry = McpAuditRecord {
            ts_ms,
            team: tenant.team.clone(),
            project: tenant.project.clone(),
            env: tenant.env.clone(),
            mode: self.mode.as_str().to_string(),
            tool: tool.to_string(),
            decision: decision.to_string(),
            scope: scope.map(ToString::to_string),
            reason: reason.map(ToString::to_string),
            duration_ms,
            caller_subject: identity.map(|id| id.subject.clone()),
            auth_method: identity.map(|id| id.auth_method.clone()),
        };
        let line = serde_json::to_string(&entry)?;
        if let Some(vault) = &self.state_vault {
            let vault_path = PathBuf::from(format!("{}.vault", path.display()));
            if self.encrypted_audit_buf.is_empty() && vault_path.exists() {
                let existing = vault
                    .load_sealed(&vault_path)
                    .map_err(|e| anyhow!("failed to open existing encrypted audit vault: {e}"))?;
                self.encrypted_audit_buf = String::from_utf8(existing)
                    .context("encrypted audit vault payload is not UTF-8")?;
            }
            self.encrypted_audit_buf.push_str(&line);
            self.encrypted_audit_buf.push('\n');
            vault
                .save_sealed(&vault_path, self.encrypted_audit_buf.as_bytes())
                .map_err(|e| anyhow!("failed to seal encrypted audit vault: {e}"))?;
        } else {
            let mut file = OpenOptions::new().create(true).append(true).open(path)?;
            writeln!(file, "{line}")?;
            file.flush()?;
            file.sync_data()?;
        }
        Ok(())
    }

    fn resolve_caller_identity(&mut self, request: &Value) -> Result<Option<CallerIdentity>> {
        if !self.auth.is_enabled() {
            return Ok(None);
        }
        if let Some(cred) = extract_credential(request) {
            let id = authenticate_credential(&self.auth, &cred, current_unix_secs())?;
            return Ok(Some(id));
        }
        if let Some(cached) = &self.session_identity {
            return Ok(Some(cached.clone()));
        }
        if let Ok(tok) = std::env::var("OMEGA_MCP_CALLER_TOKEN") {
            let trimmed = tok.trim();
            if !trimmed.is_empty() {
                let cred = if let Some(b) = trimmed.strip_prefix("Bearer ") {
                    PresentedCredential::Bearer(b.to_string())
                } else {
                    PresentedCredential::ApiKey(trimmed.to_string())
                };
                let id = authenticate_credential(&self.auth, &cred, current_unix_secs())?;
                return Ok(Some(id));
            }
        }
        bail!("authentication required: missing API key or OIDC bearer token")
    }

    fn flush_metrics(&self) {
        let Some(path) = &self.metrics_out else {
            return;
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let text = self
            .metrics
            .to_prometheus_text(&self.tenant, self.mode.as_str());
        let tmp = path.with_extension("prom.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    pub(crate) fn handle_request(&mut self, request: &Value) -> Option<Value> {
        if !request.is_object() {
            let reason = if request.is_array() {
                "Omega MCP Guard rejects JSON-RPC batch requests (fail-closed)"
            } else {
                "Omega MCP Guard requires a JSON-RPC request object"
            };
            return Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {
                    "code": -32600,
                    "message": reason
                }
            }));
        }
        let id = request.get("id").cloned();
        let is_notification = id.is_none();
        let method = request.get("method").and_then(Value::as_str).unwrap_or("");
        let started = Instant::now();

        if method == "initialize" && self.auth.is_enabled() {
            if let Some(cred) = extract_credential(request) {
                match authenticate_credential(&self.auth, &cred, current_unix_secs()) {
                    Ok(identity) => {
                        self.session_identity = Some(identity);
                    }
                    Err(err) => {
                        return id.map(|req_id| {
                            json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "error": {
                                    "code": -32001,
                                    "message": format!("Omega MCP Guard authentication failed: {err}")
                                }
                            })
                        });
                    }
                }
            }
        }

        if method == "tools/call" {
            let params = request.get("params");
            let tool_name = params
                .and_then(|p| p.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("<unknown>");
            let arguments = params.and_then(|p| p.get("arguments"));

            let caller_identity = match self.resolve_caller_identity(request) {
                Ok(id_opt) => id_opt,
                Err(err) => {
                    let elapsed = started.elapsed().as_millis() as u64;
                    let reason = err.to_string();
                    self.metrics.record_call("auth_denied", elapsed, None, None);
                    self.flush_metrics();
                    let tenant_copy = self.tenant.clone();
                    if let Err(audit_err) = self.write_durable_audit_entry(
                        &tenant_copy,
                        tool_name,
                        "auth_denied",
                        None,
                        Some(&reason),
                        elapsed,
                        None,
                    ) {
                        return id.map(|req_id| {
                            json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "error": {
                                    "code": -32000,
                                    "message": format!("Omega MCP Guard durable audit write failed: {audit_err}")
                                }
                            })
                        });
                    }
                    return id.map(|req_id| {
                        json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": -32001,
                                "message": format!("Omega MCP Guard authentication failed: {reason}")
                            }
                        })
                    });
                }
            };

            let effective_tenant = caller_identity
                .as_ref()
                .and_then(|ci| ci.tenant_override.as_ref())
                .unwrap_or(&self.tenant)
                .clone();

            let now = Instant::now();
            let (quota_ok, quota_limit, quota_remaining) =
                self.engine
                    .check_tenant_quota(&effective_tenant, self.tenant_quota_override, now);

            let verdict = if !quota_ok {
                PolicyVerdict {
                    allowed: false,
                    scope: Some(self.tenant.key()),
                    reason: Some(format!(
                        "tenant '{}' exceeded quota ({} calls/min)",
                        self.tenant.key(),
                        quota_limit.unwrap_or(0)
                    )),
                }
            } else {
                self.engine.evaluate_tool_call(tool_name, arguments, now)
            };

            if !verdict.allowed {
                let decision_label = if !quota_ok {
                    "quota_exceeded"
                } else {
                    "blocked"
                };
                let reason_text = verdict
                    .reason
                    .as_deref()
                    .unwrap_or("blocked by Omega MCP Guard policy");
                match self.mode {
                    ProxyMode::Active => {
                        let elapsed = started.elapsed().as_millis() as u64;
                        self.metrics.record_call(
                            decision_label,
                            elapsed,
                            quota_limit,
                            quota_remaining,
                        );
                        self.flush_metrics();
                        if let Err(audit_err) = self.write_durable_audit_entry(
                            &effective_tenant,
                            tool_name,
                            decision_label,
                            verdict.scope.as_deref(),
                            Some(reason_text),
                            elapsed,
                            caller_identity.as_ref(),
                        ) {
                            return id.map(|req_id| {
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "error": {
                                        "code": -32000,
                                        "message": format!("Omega MCP Guard durable audit write failed: {audit_err}")
                                    }
                                })
                            });
                        }
                        return id.map(|req_id| {
                            json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": {
                                    "content": [{
                                        "type": "text",
                                        "text": format!("Omega MCP Guard blocked '{tool_name}': {reason_text}")
                                    }],
                                    "isError": true
                                }
                            })
                        });
                    }
                    ProxyMode::Shadow => {
                        let fwd = self.upstream.forward(request, is_notification);
                        let elapsed = started.elapsed().as_millis() as u64;
                        self.metrics.record_call(
                            "shadow_would_block",
                            elapsed,
                            quota_limit,
                            quota_remaining,
                        );
                        self.flush_metrics();
                        if let Err(audit_err) = self.write_durable_audit_entry(
                            &effective_tenant,
                            tool_name,
                            "shadow_would_block",
                            verdict.scope.as_deref(),
                            Some(reason_text),
                            elapsed,
                            caller_identity.as_ref(),
                        ) {
                            return id.map(|req_id| {
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "error": {
                                        "code": -32000,
                                        "message": format!("Omega MCP Guard durable audit write failed: {audit_err}")
                                    }
                                })
                            });
                        }
                        return match fwd {
                            Ok(resp) => resp,
                            Err(err) => id.map(|req_id| {
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "error": {
                                        "code": -32000,
                                        "message": format!("Omega MCP proxy upstream error: {err}")
                                    }
                                })
                            }),
                        };
                    }
                }
            } else {
                let fwd = self.upstream.forward(request, is_notification);
                let elapsed = started.elapsed().as_millis() as u64;
                let upstream_ok = match &fwd {
                    Ok(Some(v)) => {
                        v.get("error").is_none()
                            && v.get("result")
                                .and_then(|r| r.get("isError"))
                                .and_then(|b| b.as_bool())
                                != Some(true)
                    }
                    Ok(None) => true,
                    Err(_) => false,
                };
                let decision_label = if upstream_ok {
                    "allow"
                } else {
                    "upstream_error"
                };
                self.metrics
                    .record_call(decision_label, elapsed, quota_limit, quota_remaining);
                self.flush_metrics();
                let valve_event = self.engine.record_upstream_outcome(upstream_ok, self.mode);
                if let Err(audit_err) = self.write_durable_audit_entry(
                    &effective_tenant,
                    tool_name,
                    decision_label,
                    verdict.scope.as_deref(),
                    fwd.as_ref().err().map(|e| e.to_string()).as_deref(),
                    elapsed,
                    caller_identity.as_ref(),
                ) {
                    return id.map(|req_id| {
                        json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": -32000,
                                "message": format!("Omega MCP Guard durable audit write failed: {audit_err}")
                            }
                        })
                    });
                }
                if let Some((valve_decision, valve_reason)) = valve_event {
                    // The valve audit entry is part of the durable audit trail:
                    // surface a failure on stderr instead of dropping it silently.
                    if let Err(audit_err) = self.write_durable_audit_entry(
                        &effective_tenant,
                        "__adaptive_valve__",
                        valve_decision,
                        verdict.scope.as_deref(),
                        Some(&valve_reason),
                        0,
                        caller_identity.as_ref(),
                    ) {
                        eprintln!(
                            "Omega MCP Guard: failed to write adaptive-valve audit entry: {audit_err}"
                        );
                    }
                }
                return match fwd {
                    Ok(resp) => resp,
                    Err(err) => id.map(|req_id| {
                        json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": -32000,
                                "message": format!("Omega MCP proxy upstream error: {err}")
                            }
                        })
                    }),
                };
            }
        }

        match self.upstream.forward(request, is_notification) {
            Ok(resp) => resp,
            Err(err) => id.map(|req_id| {
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {
                        "code": -32000,
                        "message": format!("Omega MCP proxy upstream error: {err}")
                    }
                })
            }),
        }
    }

    pub(crate) fn serve_stdio<R: BufRead, W: Write>(
        &mut self,
        mut reader: R,
        mut writer: W,
    ) -> Result<()> {
        use crate::cli::helpers::{read_bounded_stdio_line, StdioLine, MAX_STDIO_JSONRPC_BYTES};
        loop {
            let raw = match read_bounded_stdio_line(&mut reader, MAX_STDIO_JSONRPC_BYTES)? {
                StdioLine::Eof => break,
                StdioLine::TooLarge => {
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": {
                            "code": -32600,
                            "message": format!("Request exceeded {MAX_STDIO_JSONRPC_BYTES}-byte safety cap")
                        }
                    });
                    writeln!(writer, "{}", serde_json::to_string(&resp)?)?;
                    writer.flush()?;
                    continue;
                }
                StdioLine::Line(line) => line,
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let resp = match serde_json::from_str::<Value>(trimmed) {
                Ok(req) => self.handle_request(&req),
                Err(err) => Some(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                })),
            };
            if let Some(payload) = resp {
                writeln!(writer, "{}", serde_json::to_string(&payload)?)?;
                writer.flush()?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
