use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// Validated multi-tenant isolation key (`team` / `project` / `env`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TenantContext {
    pub(crate) team: String,
    pub(crate) project: String,
    pub(crate) env: String,
}

impl Default for TenantContext {
    fn default() -> Self {
        Self {
            team: "default".to_string(),
            project: "default".to_string(),
            env: "dev".to_string(),
        }
    }
}

impl TenantContext {
    pub(crate) fn new(team: &str, project: &str, env: &str) -> Result<Self> {
        Ok(Self {
            team: validate_tenant_segment("team", team)?,
            project: validate_tenant_segment("project", project)?,
            env: validate_tenant_segment("env", env)?,
        })
    }

    pub(crate) fn is_default(&self) -> bool {
        self.team == "default" && self.project == "default" && self.env == "dev"
    }

    /// Canonical `team/project/env` key used in policy `[tenants."..."]` tables and quota maps.
    pub(crate) fn key(&self) -> String {
        format!("{}/{}/{}", self.team, self.project, self.env)
    }

    /// Isolated filesystem directory for this tenant's state under `base_dir`.
    pub(crate) fn state_dir_under(&self, base_dir: &Path) -> PathBuf {
        base_dir
            .join("tenants")
            .join(&self.team)
            .join(&self.project)
            .join(&self.env)
    }
}

pub(crate) fn validate_tenant_segment(field: &str, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!(
            "invalid {field} identifier {raw:?}; expected 1-64 ASCII alphanumeric, '-' or '_' characters"
        );
    }
    Ok(trimmed.to_string())
}

/// Structured JSONL audit record emitted by `mcp-proxy` with tenant attribution.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct McpAuditRecord {
    pub(crate) ts_ms: u64,
    #[serde(default = "default_team")]
    pub(crate) team: String,
    #[serde(default = "default_project")]
    pub(crate) project: String,
    #[serde(default = "default_env")]
    pub(crate) env: String,
    pub(crate) mode: String,
    pub(crate) tool: String,
    pub(crate) decision: String,
    pub(crate) scope: Option<String>,
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) duration_ms: u64,
    #[serde(default)]
    pub(crate) caller_subject: Option<String>,
    #[serde(default)]
    pub(crate) auth_method: Option<String>,
}

fn default_team() -> String {
    "default".to_string()
}

fn default_project() -> String {
    "default".to_string()
}

fn default_env() -> String {
    "dev".to_string()
}

/// Query filter for `omega-kernel mcp-audit`.
#[derive(Debug, Clone, Default)]
pub(crate) struct AuditQuery {
    pub(crate) team: Option<String>,
    pub(crate) project: Option<String>,
    pub(crate) env: Option<String>,
    pub(crate) tool: Option<String>,
    pub(crate) decision: Option<String>,
    pub(crate) since_ms: Option<u64>,
    pub(crate) until_ms: Option<u64>,
    pub(crate) limit: Option<usize>,
}

impl AuditQuery {
    pub(crate) fn matches(&self, rec: &McpAuditRecord) -> bool {
        if let Some(t) = &self.team {
            if &rec.team != t {
                return false;
            }
        }
        if let Some(p) = &self.project {
            if &rec.project != p {
                return false;
            }
        }
        if let Some(e) = &self.env {
            if &rec.env != e {
                return false;
            }
        }
        if let Some(tool) = &self.tool {
            if &rec.tool != tool {
                return false;
            }
        }
        if let Some(dec) = &self.decision {
            if &rec.decision != dec {
                return false;
            }
        }
        if let Some(since) = self.since_ms {
            if rec.ts_ms < since {
                return false;
            }
        }
        if let Some(until) = self.until_ms {
            if rec.ts_ms > until {
                return false;
            }
        }
        true
    }
}

pub(crate) fn query_audit_file(path: &Path, query: &AuditQuery) -> Result<Vec<McpAuditRecord>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read audit log {}", path.display()))?;
    let mut matches = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rec: McpAuditRecord = serde_json::from_str(trimmed)
            .with_context(|| format!("invalid JSONL record at {}:{}", path.display(), idx + 1))?;
        if query.matches(&rec) {
            matches.push(rec);
            if let Some(limit) = query.limit {
                if matches.len() >= limit {
                    break;
                }
            }
        }
    }
    Ok(matches)
}

fn csv_escape(val: &str) -> String {
    if val.contains(',') || val.contains('"') || val.contains('\n') {
        format!("\"{}\"", val.replace('"', "\"\""))
    } else {
        val.to_string()
    }
}

pub(crate) fn export_audit_records(records: &[McpAuditRecord], format: &str) -> Result<String> {
    match format.trim().to_ascii_lowercase().as_str() {
        "jsonl" => {
            let mut out = String::new();
            for rec in records {
                out.push_str(&serde_json::to_string(rec)?);
                out.push('\n');
            }
            Ok(out)
        }
        "json" => Ok(serde_json::to_string_pretty(records)? + "\n"),
        "csv" => {
            let mut out = String::from(
                "ts_ms,team,project,env,mode,tool,decision,scope,reason,duration_ms,caller_subject,auth_method\n",
            );
            for rec in records {
                let scope = rec.scope.as_deref().unwrap_or("");
                let reason = rec.reason.as_deref().unwrap_or("");
                let caller = rec.caller_subject.as_deref().unwrap_or("");
                let auth_m = rec.auth_method.as_deref().unwrap_or("");
                let _ = writeln!(
                    out,
                    "{},{},{},{},{},{},{},{},{},{},{},{}",
                    rec.ts_ms,
                    csv_escape(&rec.team),
                    csv_escape(&rec.project),
                    csv_escape(&rec.env),
                    csv_escape(&rec.mode),
                    csv_escape(&rec.tool),
                    csv_escape(&rec.decision),
                    csv_escape(scope),
                    csv_escape(reason),
                    rec.duration_ms,
                    csv_escape(caller),
                    csv_escape(auth_m)
                );
            }
            Ok(out)
        }
        other => bail!("unsupported audit export format {other:?}; expected jsonl, json, or csv"),
    }
}

/// Prometheus operational metrics for `mcp-proxy` scoped to a single bounded [`TenantContext`].
#[derive(Debug, Default, Clone)]
pub(crate) struct McpProxyMetrics {
    calls_by_decision: BTreeMap<String, u64>,
    duration_sum_ms: u64,
    duration_count: u64,
    quota_limit: u64,
    quota_remaining: u64,
}

impl McpProxyMetrics {
    pub(crate) fn record_call(
        &mut self,
        decision: &str,
        duration_ms: u64,
        quota_limit: Option<usize>,
        quota_remaining: Option<usize>,
    ) {
        *self
            .calls_by_decision
            .entry(decision.to_string())
            .or_insert(0) += 1;
        self.duration_sum_ms = self.duration_sum_ms.saturating_add(duration_ms);
        self.duration_count = self.duration_count.saturating_add(1);
        self.quota_limit = quota_limit.unwrap_or(0) as u64;
        self.quota_remaining = quota_remaining.unwrap_or(0) as u64;
    }

    pub(crate) fn to_prometheus_text(&self, tenant: &TenantContext, mode: &str) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# HELP omega_mcp_proxy_calls_total Total MCP tool calls processed by omega-kernel mcp-proxy"
        );
        let _ = writeln!(out, "# TYPE omega_mcp_proxy_calls_total counter");
        for decision in [
            "allow",
            "blocked",
            "shadow_would_block",
            "quota_exceeded",
            "upstream_error",
        ] {
            let count = self.calls_by_decision.get(decision).copied().unwrap_or(0);
            let _ = writeln!(
                out,
                "omega_mcp_proxy_calls_total{{team=\"{}\",project=\"{}\",env=\"{}\",mode=\"{}\",decision=\"{}\"}} {}",
                tenant.team, tenant.project, tenant.env, mode, decision, count
            );
        }
        let _ = writeln!(
            out,
            "# HELP omega_mcp_proxy_call_duration_ms_sum Cumulative MCP proxy call latency in milliseconds"
        );
        let _ = writeln!(out, "# TYPE omega_mcp_proxy_call_duration_ms_sum counter");
        let _ = writeln!(
            out,
            "omega_mcp_proxy_call_duration_ms_sum{{team=\"{}\",project=\"{}\",env=\"{}\"}} {}",
            tenant.team, tenant.project, tenant.env, self.duration_sum_ms
        );
        let _ = writeln!(
            out,
            "# HELP omega_mcp_proxy_call_duration_ms_count Total timed MCP proxy calls"
        );
        let _ = writeln!(out, "# TYPE omega_mcp_proxy_call_duration_ms_count counter");
        let _ = writeln!(
            out,
            "omega_mcp_proxy_call_duration_ms_count{{team=\"{}\",project=\"{}\",env=\"{}\"}} {}",
            tenant.team, tenant.project, tenant.env, self.duration_count
        );
        let _ = writeln!(
            out,
            "# HELP omega_mcp_proxy_tenant_quota_limit Configured per-minute call quota for this tenant (0 = unlimited)"
        );
        let _ = writeln!(out, "# TYPE omega_mcp_proxy_tenant_quota_limit gauge");
        let _ = writeln!(
            out,
            "omega_mcp_proxy_tenant_quota_limit{{team=\"{}\",project=\"{}\",env=\"{}\"}} {}",
            tenant.team, tenant.project, tenant.env, self.quota_limit
        );
        let _ = writeln!(
            out,
            "# HELP omega_mcp_proxy_tenant_quota_remaining Remaining calls in the current 60s window for this tenant"
        );
        let _ = writeln!(out, "# TYPE omega_mcp_proxy_tenant_quota_remaining gauge");
        let _ = writeln!(
            out,
            "omega_mcp_proxy_tenant_quota_remaining{{team=\"{}\",project=\"{}\",env=\"{}\"}} {}",
            tenant.team, tenant.project, tenant.env, self.quota_remaining
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tenant_context_validates_and_isolates_state_paths() {
        assert!(TenantContext::new("../bad", "proj", "prod").is_err());
        assert!(TenantContext::new("team/a", "proj", "prod").is_err());
        let a = TenantContext::new("payments", "checkout", "prod").expect("valid");
        let b = TenantContext::new("payments", "checkout", "staging").expect("valid");
        let base = Path::new("/tmp/omega-state");
        assert_ne!(a.state_dir_under(base), b.state_dir_under(base));
        assert_eq!(
            a.state_dir_under(base),
            PathBuf::from("/tmp/omega-state/tenants/payments/checkout/prod")
        );
    }

    #[test]
    fn audit_query_and_csv_export_work() {
        let dir = std::env::temp_dir().join(format!("omega-audit-test-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("mkdir");
        let file = dir.join("audit.jsonl");
        let r1 = McpAuditRecord {
            ts_ms: 1000,
            team: "alpha".to_string(),
            project: "gw".to_string(),
            env: "prod".to_string(),
            mode: "active".to_string(),
            tool: "read_file".to_string(),
            decision: "allow".to_string(),
            scope: None,
            reason: None,
            duration_ms: 3,
            caller_subject: None,
            auth_method: None,
        };
        let r2 = McpAuditRecord {
            ts_ms: 2000,
            team: "beta".to_string(),
            project: "gw".to_string(),
            env: "prod".to_string(),
            mode: "active".to_string(),
            tool: "delete_file".to_string(),
            decision: "blocked".to_string(),
            scope: Some("fs".to_string()),
            reason: Some("denied, \"dangerous\"".to_string()),
            duration_ms: 1,
            caller_subject: None,
            auth_method: None,
        };
        fs::write(
            &file,
            format!(
                "{}\n{}\n",
                serde_json::to_string(&r1).expect("j1"),
                serde_json::to_string(&r2).expect("j2")
            ),
        )
        .expect("write");

        let q = AuditQuery {
            team: Some("beta".to_string()),
            decision: Some("blocked".to_string()),
            ..AuditQuery::default()
        };
        let found = query_audit_file(&file, &q).expect("query");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].tool, "delete_file");

        let csv = export_audit_records(&found, "csv").expect("csv");
        assert!(csv.contains("\"denied, \"\"dangerous\"\"\""));

        let _ = fs::remove_dir_all(dir);
    }
}
