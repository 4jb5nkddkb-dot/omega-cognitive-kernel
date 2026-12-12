use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::mcp_auth::{
    authenticate_credential, current_unix_secs, extract_credential, AuthConfig, CallerIdentity,
    PresentedCredential,
};
use omega_cognitive_kernel::safety::Vault;

use super::mcp_tenant::{McpAuditRecord, McpProxyMetrics, TenantContext};

/// Execution mode for `omega-kernel mcp-proxy`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProxyMode {
    /// Evaluate and log policy decisions, but still forward requests to upstream.
    Shadow,
    /// Enforce policy decisions and block violating `tools/call` requests before upstream.
    Active,
}

impl ProxyMode {
    pub(crate) fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "shadow" => Ok(Self::Shadow),
            "active" => Ok(Self::Active),
            other => bail!("unsupported mcp-proxy mode {other:?}; expected shadow or active"),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Shadow => "shadow",
            Self::Active => "active",
        }
    }
}

/// Optional per-scope guardrail rules inside [`McpProxyPolicy`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ScopePolicy {
    /// Tool names or prefix globs (e.g. `"write_*"`) bound to this scope.
    pub(crate) tools: Vec<String>,
    /// Explicitly denied tools within this scope.
    pub(crate) deny_tools: Vec<String>,
    /// Permitted filesystem path prefixes for path arguments in this scope.
    pub(crate) allowed_path_prefixes: Vec<String>,
    /// Maximum allowed calls per 60-second sliding window for this scope.
    pub(crate) max_calls_per_minute: Option<usize>,
}

/// Declarative guardrail policy for `omega-kernel mcp-proxy` (JSON or TOML).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct McpProxyPolicy {
    /// Default action when a tool is not matched by `allow_tools`/`deny_tools`: `"allow"` or `"deny"`.
    pub(crate) default_action: String,
    /// Optional allowlist of tool names or prefix globs (`"read_*"`).
    pub(crate) allow_tools: Vec<String>,
    /// Denylist of tool names or prefix globs (`"delete_*"`). Takes precedence over allowlist.
    pub(crate) deny_tools: Vec<String>,
    /// Global permitted filesystem path prefixes for path-like tool arguments.
    pub(crate) allowed_path_prefixes: Vec<String>,
    /// Global per-tool sliding-window call budget per 60 seconds.
    pub(crate) max_calls_per_minute: Option<usize>,
    /// Named scope rules matching subsets of tools.
    pub(crate) scopes: BTreeMap<String, ScopePolicy>,
    /// Extra HTTP headers forwarded to `--upstream-url` (values are never logged).
    pub(crate) forward_headers: BTreeMap<String, String>,
    /// Optional per-tenant call quotas keyed by `"team/project/env"`.
    pub(crate) tenants: BTreeMap<String, TenantQuotaPolicy>,
    /// Optional bounded adaptive rate-limit valve tightening on upstream errors.
    pub(crate) adaptive_valve: AdaptiveValvePolicy,
}

/// Per-tenant quota rule inside [`McpProxyPolicy`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct TenantQuotaPolicy {
    pub(crate) max_calls_per_minute: Option<usize>,
}

/// Bounded adaptive rate-limit valve configuration for `mcp-proxy`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AdaptiveValvePolicy {
    pub(crate) enabled: bool,
    pub(crate) min_calls_per_minute: usize,
    pub(crate) max_calls_per_minute: usize,
    pub(crate) step_down: usize,
    pub(crate) step_up: usize,
    pub(crate) error_threshold: usize,
    pub(crate) recovery_successes: usize,
}

impl Default for AdaptiveValvePolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            min_calls_per_minute: 2,
            max_calls_per_minute: 60,
            step_down: 5,
            step_up: 2,
            error_threshold: 2,
            recovery_successes: 5,
        }
    }
}

impl Default for McpProxyPolicy {
    fn default() -> Self {
        Self {
            default_action: "allow".to_string(),
            allow_tools: Vec::new(),
            deny_tools: Vec::new(),
            allowed_path_prefixes: Vec::new(),
            max_calls_per_minute: None,
            scopes: BTreeMap::new(),
            forward_headers: BTreeMap::new(),
            tenants: BTreeMap::new(),
            adaptive_valve: AdaptiveValvePolicy::default(),
        }
    }
}

impl McpProxyPolicy {
    pub(crate) fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read mcp-proxy policy file {}", path.display()))?;
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let policy: Self = if ext == "toml" {
            #[cfg(feature = "toml")]
            {
                toml::from_str(&raw).with_context(|| {
                    format!("failed to parse TOML mcp-proxy policy {}", path.display())
                })?
            }
            #[cfg(not(feature = "toml"))]
            {
                bail!("TOML policy files require building with the `toml` feature");
            }
        } else {
            serde_json::from_str(&raw).with_context(|| {
                format!("failed to parse JSON mcp-proxy policy {}", path.display())
            })?
        };
        policy.validate()?;
        Ok(policy)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        match self.default_action.trim().to_ascii_lowercase().as_str() {
            "allow" | "deny" => {}
            other => {
                bail!("invalid policy default_action {other:?}; expected \"allow\" or \"deny\"")
            }
        }
        if self.adaptive_valve.min_calls_per_minute == 0 {
            bail!("adaptive_valve.min_calls_per_minute must be >= 1");
        }
        if self.adaptive_valve.max_calls_per_minute < self.adaptive_valve.min_calls_per_minute {
            bail!("adaptive_valve.max_calls_per_minute must be >= min_calls_per_minute");
        }
        if self.adaptive_valve.error_threshold == 0 || self.adaptive_valve.recovery_successes == 0 {
            bail!("adaptive_valve thresholds must be >= 1");
        }
        Ok(())
    }
}

/// Evaluation verdict for an intercepted MCP `tools/call`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PolicyVerdict {
    pub(crate) allowed: bool,
    pub(crate) scope: Option<String>,
    pub(crate) reason: Option<String>,
}

/// Stateful policy evaluator enforcing tool allow/deny lists, path scopes, and sliding-window rates.
pub(crate) struct ProxyPolicyEngine {
    policy: McpProxyPolicy,
    tool_windows: BTreeMap<String, VecDeque<Instant>>,
    scope_windows: BTreeMap<String, VecDeque<Instant>>,
    tenant_windows: BTreeMap<String, VecDeque<Instant>>,
    baseline_max_calls_per_minute: Option<usize>,
    effective_max_calls_per_minute: Option<usize>,
    consecutive_upstream_errors: usize,
    consecutive_upstream_successes: usize,
}

impl ProxyPolicyEngine {
    pub(crate) fn new(policy: McpProxyPolicy) -> Self {
        let baseline = policy
            .max_calls_per_minute
            .or(if policy.adaptive_valve.enabled {
                Some(policy.adaptive_valve.max_calls_per_minute)
            } else {
                None
            });
        Self {
            policy,
            tool_windows: BTreeMap::new(),
            scope_windows: BTreeMap::new(),
            tenant_windows: BTreeMap::new(),
            baseline_max_calls_per_minute: baseline,
            effective_max_calls_per_minute: baseline,
            consecutive_upstream_errors: 0,
            consecutive_upstream_successes: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn effective_max_calls_per_minute(&self) -> Option<usize> {
        self.effective_max_calls_per_minute
    }

    pub(crate) fn record_upstream_outcome(
        &mut self,
        ok: bool,
        mode: ProxyMode,
    ) -> Option<(&'static str, String)> {
        if !self.policy.adaptive_valve.enabled {
            return None;
        }
        let baseline = self.baseline_max_calls_per_minute?;
        let current = self.effective_max_calls_per_minute.unwrap_or(baseline);
        let cfg = &self.policy.adaptive_valve;

        if !ok {
            self.consecutive_upstream_successes = 0;
            self.consecutive_upstream_errors += 1;
            if self.consecutive_upstream_errors >= cfg.error_threshold {
                self.consecutive_upstream_errors = 0;
                let floor = cfg.min_calls_per_minute.min(baseline);
                let next = current.saturating_sub(cfg.step_down.max(1)).max(floor);
                if next < current {
                    return match mode {
                        ProxyMode::Active => {
                            self.effective_max_calls_per_minute = Some(next);
                            Some((
                                "valve_tightened",
                                format!(
                                    "adaptive valve tightened max_calls_per_minute from {current} to {next} after upstream errors (baseline {baseline})"
                                ),
                            ))
                        }
                        ProxyMode::Shadow => Some((
                            "shadow_valve_would_tighten",
                            format!(
                                "adaptive valve would tighten max_calls_per_minute from {current} to {next} after upstream errors"
                            ),
                        )),
                    };
                }
            }
        } else {
            self.consecutive_upstream_errors = 0;
            self.consecutive_upstream_successes += 1;
            if self.consecutive_upstream_successes >= cfg.recovery_successes && current < baseline {
                self.consecutive_upstream_successes = 0;
                let next = current.saturating_add(cfg.step_up.max(1)).min(baseline);
                if next > current {
                    return match mode {
                        ProxyMode::Active => {
                            self.effective_max_calls_per_minute = Some(next);
                            Some((
                                "valve_recovered",
                                format!(
                                    "adaptive valve recovered max_calls_per_minute from {current} to {next} (baseline {baseline})"
                                ),
                            ))
                        }
                        ProxyMode::Shadow => None,
                    };
                }
            }
        }
        None
    }

    #[cfg(test)]
    pub(crate) fn reset_adaptive_valve(&mut self) -> Option<String> {
        let baseline = self.baseline_max_calls_per_minute?;
        let prev = self.effective_max_calls_per_minute.replace(baseline);
        self.consecutive_upstream_errors = 0;
        self.consecutive_upstream_successes = 0;
        prev.map(|p| format!("adaptive valve reset from {p} to baseline {baseline}"))
    }

    pub(crate) fn check_tenant_quota(
        &mut self,
        tenant: &TenantContext,
        cli_override: Option<usize>,
        now: Instant,
    ) -> (bool, Option<usize>, Option<usize>) {
        let key = tenant.key();
        let limit = cli_override.or_else(|| {
            self.policy
                .tenants
                .get(&key)
                .and_then(|t| t.max_calls_per_minute)
        });
        let Some(limit) = limit else {
            return (true, None, None);
        };
        let ok = check_sliding_window(&mut self.tenant_windows, &key, limit, now);
        let used = self.tenant_windows.get(&key).map(|q| q.len()).unwrap_or(0);
        let remaining = limit.saturating_sub(used);
        (ok, Some(limit), Some(remaining))
    }

    pub(crate) fn evaluate_tool_call(
        &mut self,
        tool_name: &str,
        arguments: Option<&Value>,
        now: Instant,
    ) -> PolicyVerdict {
        // 1. Global denylist always wins.
        if matches_any_pattern(tool_name, &self.policy.deny_tools) {
            return PolicyVerdict {
                allowed: false,
                scope: None,
                reason: Some(format!(
                    "tool '{tool_name}' is blocked by deny_tools policy"
                )),
            };
        }

        // 2. Global allowlist / default_action.
        if !self.policy.allow_tools.is_empty()
            && !matches_any_pattern(tool_name, &self.policy.allow_tools)
        {
            return PolicyVerdict {
                allowed: false,
                scope: None,
                reason: Some(format!(
                    "tool '{tool_name}' is not permitted by allow_tools policy"
                )),
            };
        }
        if self.policy.allow_tools.is_empty()
            && self.policy.default_action.eq_ignore_ascii_case("deny")
        {
            return PolicyVerdict {
                allowed: false,
                scope: None,
                reason: Some(format!(
                    "tool '{tool_name}' denied by default_action=\"deny\""
                )),
            };
        }

        // 3. Global path prefix check.
        if !self.policy.allowed_path_prefixes.is_empty() {
            if let Some(violation) =
                check_path_arguments(arguments, &self.policy.allowed_path_prefixes)
            {
                return PolicyVerdict {
                    allowed: false,
                    scope: None,
                    reason: Some(violation),
                };
            }
        }

        // 4. Matching scope policy check (deterministic BTreeMap order).
        let matched_scope = self
            .policy
            .scopes
            .iter()
            .find(|(_, sc)| matches_any_pattern(tool_name, &sc.tools))
            .map(|(name, sc)| (name.clone(), sc.clone()));

        if let Some((scope_name, sc)) = &matched_scope {
            if matches_any_pattern(tool_name, &sc.deny_tools) {
                return PolicyVerdict {
                    allowed: false,
                    scope: Some(scope_name.clone()),
                    reason: Some(format!(
                        "tool '{tool_name}' is denied in scope '{scope_name}'"
                    )),
                };
            }
            if !sc.allowed_path_prefixes.is_empty() {
                if let Some(violation) = check_path_arguments(arguments, &sc.allowed_path_prefixes)
                {
                    return PolicyVerdict {
                        allowed: false,
                        scope: Some(scope_name.clone()),
                        reason: Some(format!("scope '{scope_name}': {violation}")),
                    };
                }
            }
            if let Some(limit) = sc.max_calls_per_minute {
                if !check_sliding_window(&mut self.scope_windows, scope_name, limit, now) {
                    return PolicyVerdict {
                        allowed: false,
                        scope: Some(scope_name.clone()),
                        reason: Some(format!(
                            "scope '{scope_name}' exceeded rate limit ({limit} calls/min)"
                        )),
                    };
                }
            }
        }

        // 5. Global per-tool sliding-window rate limit (bounded adaptive valve when enabled).
        if let Some(limit) = self.effective_max_calls_per_minute {
            if !check_sliding_window(&mut self.tool_windows, tool_name, limit, now) {
                return PolicyVerdict {
                    allowed: false,
                    scope: matched_scope.map(|(n, _)| n),
                    reason: Some(format!(
                        "tool '{tool_name}' exceeded rate limit ({limit} calls/min)"
                    )),
                };
            }
        }

        PolicyVerdict {
            allowed: true,
            scope: matched_scope.map(|(n, _)| n),
            reason: None,
        }
    }
}

fn check_sliding_window(
    windows: &mut BTreeMap<String, VecDeque<Instant>>,
    key: &str,
    limit: usize,
    now: Instant,
) -> bool {
    let window = windows.entry(key.to_string()).or_default();
    let cutoff = now.checked_sub(Duration::from_secs(60));
    while let Some(&front) = window.front() {
        if cutoff.is_some_and(|c| front < c) {
            window.pop_front();
        } else {
            break;
        }
    }
    if window.len() >= limit {
        return false;
    }
    window.push_back(now);
    true
}

fn matches_any_pattern(name: &str, patterns: &[String]) -> bool {
    patterns.iter().any(|pat| {
        if let Some(prefix) = pat.strip_suffix('*') {
            name.starts_with(prefix)
        } else {
            name == pat
        }
    })
}

fn normalize_lexical_path(raw: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn extract_path_candidates(arguments: Option<&Value>) -> Vec<String> {
    const PATH_KEYS: &[&str] = &[
        "path",
        "paths",
        "file_path",
        "filepath",
        "source",
        "destination",
        "directory",
        "dir",
        "root",
        "target",
    ];
    let Some(obj) = arguments.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for key in PATH_KEYS {
        if let Some(val) = obj.get(*key) {
            if let Some(s) = val.as_str() {
                out.push(s.to_string());
            } else if let Some(arr) = val.as_array() {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        out.push(s.to_string());
                    }
                }
            }
        }
    }
    out
}

fn check_path_arguments(arguments: Option<&Value>, allowed_prefixes: &[String]) -> Option<String> {
    let candidates = extract_path_candidates(arguments);
    let normalized_prefixes: Vec<PathBuf> = allowed_prefixes
        .iter()
        .map(|p| normalize_lexical_path(p))
        .collect();
    for raw in candidates {
        let norm = normalize_lexical_path(&raw);
        let permitted = normalized_prefixes
            .iter()
            .any(|pref| norm.starts_with(pref));
        if !permitted {
            return Some(format!(
                "path '{raw}' (normalized '{}') is outside allowed_path_prefixes",
                norm.display()
            ));
        }
    }
    None
}

/// Splits a shell-style command string into argv tokens (supports single/double quotes).
pub(crate) fn split_command_line(input: &str) -> Result<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut token_started = false;

    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            token_started = true;
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            continue;
        }
        if in_double {
            match ch {
                '"' => in_double = false,
                '\\' => escaped = true,
                _ => current.push(ch),
            }
            continue;
        }
        match ch {
            '\'' => {
                in_single = true;
                token_started = true;
            }
            '"' => {
                in_double = true;
                token_started = true;
            }
            '\\' => {
                escaped = true;
                token_started = true;
            }
            c if c.is_whitespace() => {
                if token_started {
                    args.push(std::mem::take(&mut current));
                    token_started = false;
                }
            }
            _ => {
                current.push(ch);
                token_started = true;
            }
        }
    }
    if in_single || in_double {
        bail!("unterminated quote in --upstream command");
    }
    if token_started {
        args.push(current);
    }
    if args.is_empty() {
        bail!("--upstream command must not be empty");
    }
    Ok(args)
}

enum UpstreamTransport {
    Stdio {
        child: Child,
        stdin: ChildStdin,
        stdout: BufReader<ChildStdout>,
    },
    #[cfg(feature = "ureq")]
    Http {
        endpoint: String,
        agent: ureq::Agent,
        auth_header: Option<String>,
        extra_headers: BTreeMap<String, String>,
        session_id: Option<String>,
    },
}

impl UpstreamTransport {
    fn spawn_stdio(command_line: &str) -> Result<Self> {
        let argv = split_command_line(command_line)?;
        let mut child = Command::new(&argv[0])
            .args(&argv[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .with_context(|| format!("failed to spawn upstream MCP server '{}'", argv[0]))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow!("failed to open upstream stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| anyhow!("failed to open upstream stdout"))?;
        Ok(Self::Stdio {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    #[cfg(feature = "ureq")]
    fn new_http(
        endpoint: String,
        auth_header: Option<String>,
        extra_headers: BTreeMap<String, String>,
    ) -> Result<Self> {
        let trimmed = endpoint.trim().to_string();
        if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
            bail!("--upstream-url must start with http:// or https://");
        }
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .new_agent();
        Ok(Self::Http {
            endpoint: trimmed,
            agent,
            auth_header,
            extra_headers,
            session_id: None,
        })
    }

    fn forward(&mut self, request: &Value, is_notification: bool) -> Result<Option<Value>> {
        match self {
            Self::Stdio { stdin, stdout, .. } => {
                let line = serde_json::to_string(request)?;
                writeln!(stdin, "{line}")?;
                stdin.flush()?;
                if is_notification {
                    return Ok(None);
                }
                let mut resp_line = String::new();
                loop {
                    resp_line.clear();
                    let n = stdout.read_line(&mut resp_line)?;
                    if n == 0 {
                        bail!("upstream stdio MCP server closed stdout unexpectedly");
                    }
                    let trimmed = resp_line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let parsed: Value = serde_json::from_str(trimmed).with_context(|| {
                        format!("invalid JSON-RPC response from upstream: {trimmed}")
                    })?;
                    return Ok(Some(parsed));
                }
            }
            #[cfg(feature = "ureq")]
            Self::Http {
                endpoint,
                agent,
                auth_header,
                extra_headers,
                session_id,
            } => {
                let body = serde_json::to_string(request)?;
                let mut req = agent
                    .post(endpoint.as_str())
                    .header("Content-Type", "application/json")
                    .header("Accept", "application/json, text/event-stream");
                if let Some(auth) = auth_header {
                    req = req.header("Authorization", auth.as_str());
                }
                if let Some(sid) = session_id {
                    req = req.header("Mcp-Session-Id", sid.as_str());
                }
                for (k, v) in extra_headers.iter() {
                    req = req.header(k, v);
                }
                let mut resp = req
                    .send(body)
                    .map_err(|e| anyhow!("upstream HTTP MCP request failed: {e}"))?;
                let status = resp.status().as_u16();
                if let Some(sid_val) = resp.headers().get("mcp-session-id") {
                    if let Ok(sid_str) = sid_val.to_str() {
                        *session_id = Some(sid_str.to_string());
                    }
                }
                let content_type = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let resp_text = resp
                    .body_mut()
                    .read_to_string()
                    .map_err(|e| anyhow!("failed to read upstream HTTP response body: {e}"))?;

                if status == 202 || (is_notification && resp_text.trim().is_empty()) {
                    return Ok(None);
                }
                if !(200..300).contains(&status) {
                    bail!("upstream HTTP MCP server returned HTTP {status}: {resp_text}");
                }
                if content_type.contains("text/event-stream") {
                    return parse_sse_jsonrpc_response(&resp_text);
                }
                if resp_text.trim().is_empty() {
                    return Ok(None);
                }
                let parsed: Value = serde_json::from_str(resp_text.trim()).with_context(|| {
                    format!("invalid JSON-RPC response from HTTP upstream: {resp_text}")
                })?;
                Ok(Some(parsed))
            }
        }
    }
}

impl Drop for UpstreamTransport {
    fn drop(&mut self) {
        match self {
            Self::Stdio { child, .. } => {
                let _ = child.kill();
                let _ = child.wait();
            }
            #[cfg(feature = "ureq")]
            Self::Http { .. } => {}
        }
    }
}

#[cfg(feature = "ureq")]
fn parse_sse_jsonrpc_response(sse_body: &str) -> Result<Option<Value>> {
    let mut last_json: Option<Value> = None;
    for line in sse_body.lines() {
        let trimmed = line.trim();
        if let Some(data) = trimmed.strip_prefix("data:") {
            let payload = data.trim();
            if payload.is_empty() || payload == "[DONE]" {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(payload) {
                last_json = Some(val);
            }
        }
    }
    Ok(last_json)
}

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
                    let _ = self.write_durable_audit_entry(
                        &effective_tenant,
                        "__adaptive_valve__",
                        valve_decision,
                        verdict.scope.as_deref(),
                        Some(&valve_reason),
                        0,
                        caller_identity.as_ref(),
                    );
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
        reader: R,
        mut writer: W,
    ) -> Result<()> {
        for line in reader.lines() {
            let raw = line?;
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
mod tests {
    use super::*;

    #[test]
    fn policy_engine_enforces_tool_deny_path_traversal_and_rate_limits() {
        let mut policy = McpProxyPolicy {
            deny_tools: vec!["delete_*".to_string()],
            allowed_path_prefixes: vec!["/tmp/safe".to_string()],
            max_calls_per_minute: Some(2),
            ..McpProxyPolicy::default()
        };
        policy.scopes.insert(
            "fs-write".to_string(),
            ScopePolicy {
                tools: vec!["write_file".to_string()],
                deny_tools: Vec::new(),
                allowed_path_prefixes: vec!["/tmp/safe/writable".to_string()],
                max_calls_per_minute: Some(1),
            },
        );
        let mut engine = ProxyPolicyEngine::new(policy);
        let now = Instant::now();

        // Denied by prefix glob.
        let v = engine.evaluate_tool_call("delete_file", None, now);
        assert!(!v.allowed);

        // Path traversal out of /tmp/safe must be caught.
        let v = engine.evaluate_tool_call(
            "read_file",
            Some(&json!({"path": "/tmp/safe/../etc/passwd"})),
            now,
        );
        assert!(!v.allowed);

        // Valid path allowed up to rate limit (2/min), 3rd blocked.
        let ok1 = engine.evaluate_tool_call(
            "read_file",
            Some(&json!({"path": "/tmp/safe/readme.md"})),
            now,
        );
        let ok2 = engine.evaluate_tool_call(
            "read_file",
            Some(&json!({"path": "/tmp/safe/notes.txt"})),
            now,
        );
        let blocked3 = engine.evaluate_tool_call(
            "read_file",
            Some(&json!({"path": "/tmp/safe/third.txt"})),
            now,
        );
        assert!(ok1.allowed && ok2.allowed);
        assert!(!blocked3.allowed);

        // Scope-specific tighter path & rate limit.
        let scope_bad = engine.evaluate_tool_call(
            "write_file",
            Some(&json!({"path": "/tmp/safe/readonly.txt"})),
            now,
        );
        assert!(!scope_bad.allowed);
        assert_eq!(scope_bad.scope.as_deref(), Some("fs-write"));

        let scope_ok = engine.evaluate_tool_call(
            "write_file",
            Some(&json!({"path": "/tmp/safe/writable/out.txt"})),
            now,
        );
        assert!(scope_ok.allowed);
        let scope_rate_blocked = engine.evaluate_tool_call(
            "write_file",
            Some(&json!({"path": "/tmp/safe/writable/out2.txt"})),
            now,
        );
        assert!(!scope_rate_blocked.allowed);
    }

    #[test]
    fn split_command_line_handles_quotes() {
        let parts =
            split_command_line(r#"npx -y @modelcontextprotocol/server-filesystem "/tmp/my dir""#)
                .expect("split");
        assert_eq!(
            parts,
            vec![
                "npx",
                "-y",
                "@modelcontextprotocol/server-filesystem",
                "/tmp/my dir"
            ]
        );
    }

    #[cfg(feature = "ureq")]
    #[test]
    fn parse_sse_extracts_jsonrpc_data_event() {
        let sse =
            "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n\n";
        let val = parse_sse_jsonrpc_response(sse)
            .expect("parse sse")
            .expect("json");
        assert_eq!(val["result"]["ok"], json!(true));
    }

    #[test]
    fn adaptive_valve_tightens_recovers_and_resets_cleanly() {
        let policy = McpProxyPolicy {
            max_calls_per_minute: Some(10),
            adaptive_valve: AdaptiveValvePolicy {
                enabled: true,
                min_calls_per_minute: 2,
                max_calls_per_minute: 10,
                step_down: 4,
                step_up: 2,
                error_threshold: 2,
                recovery_successes: 3,
            },
            ..McpProxyPolicy::default()
        };
        let mut engine = ProxyPolicyEngine::new(policy);
        assert_eq!(engine.effective_max_calls_per_minute(), Some(10));

        // Shadow mode does not mutate effective limit.
        assert!(engine
            .record_upstream_outcome(false, ProxyMode::Shadow)
            .is_none());
        let shadow_evt = engine
            .record_upstream_outcome(false, ProxyMode::Shadow)
            .expect("shadow event");
        assert_eq!(shadow_evt.0, "shadow_valve_would_tighten");
        assert_eq!(engine.effective_max_calls_per_minute(), Some(10));

        // Active mode tightens 10 -> 6 after 2 errors.
        assert!(engine
            .record_upstream_outcome(false, ProxyMode::Active)
            .is_none());
        let active_evt = engine
            .record_upstream_outcome(false, ProxyMode::Active)
            .expect("tighten event");
        assert_eq!(active_evt.0, "valve_tightened");
        assert_eq!(engine.effective_max_calls_per_minute(), Some(6));

        // 3 clean successes recover 6 -> 8.
        assert!(engine
            .record_upstream_outcome(true, ProxyMode::Active)
            .is_none());
        assert!(engine
            .record_upstream_outcome(true, ProxyMode::Active)
            .is_none());
        let rec_evt = engine
            .record_upstream_outcome(true, ProxyMode::Active)
            .expect("recovery event");
        assert_eq!(rec_evt.0, "valve_recovered");
        assert_eq!(engine.effective_max_calls_per_minute(), Some(8));

        // Reset restores baseline 10.
        let reset_msg = engine.reset_adaptive_valve().expect("reset");
        assert!(reset_msg.contains("10"));
        assert_eq!(engine.effective_max_calls_per_minute(), Some(10));
    }
}
