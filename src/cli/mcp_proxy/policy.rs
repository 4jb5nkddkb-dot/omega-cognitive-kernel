use super::super::mcp_tenant::TenantContext;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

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
    let normalized = raw.replace('\\', "/");
    let mut out = PathBuf::new();
    let mut is_abs = false;
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::CurDir => {}
            Component::Prefix(p) => {
                is_abs = true;
                out.push(p.as_os_str());
            }
            Component::RootDir => {
                is_abs = true;
                out.push(comp.as_os_str());
            }
            Component::ParentDir => {
                // Never silently drop leading `..` on relative paths (prevents `../../../workspace/x` bypass).
                match out.components().next_back() {
                    Some(Component::Normal(_)) => {
                        out.pop();
                    }
                    Some(Component::RootDir) | Some(Component::Prefix(_)) if is_abs => {}
                    _ => {
                        out.push(Component::ParentDir.as_os_str());
                    }
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

fn collect_path_candidates(
    val: &Value,
    depth: usize,
    out: &mut Vec<String>,
) -> std::result::Result<(), ()> {
    const MAX_JSON_DEPTH: usize = 16;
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
    if depth > MAX_JSON_DEPTH {
        return Err(());
    }
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                if PATH_KEYS.contains(&k.as_str()) {
                    if let Some(s) = v.as_str() {
                        out.push(s.to_string());
                    } else if let Some(arr) = v.as_array() {
                        for item in arr {
                            if let Some(s) = item.as_str() {
                                out.push(s.to_string());
                            } else {
                                collect_path_candidates(item, depth + 1, out)?;
                            }
                        }
                    } else {
                        collect_path_candidates(v, depth + 1, out)?;
                    }
                } else {
                    collect_path_candidates(v, depth + 1, out)?;
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_path_candidates(item, depth + 1, out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn extract_path_candidates(arguments: Option<&Value>) -> std::result::Result<Vec<String>, ()> {
    let Some(val) = arguments else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    collect_path_candidates(val, 0, &mut out)?;
    Ok(out)
}

fn check_path_arguments(arguments: Option<&Value>, allowed_prefixes: &[String]) -> Option<String> {
    let Ok(candidates) = extract_path_candidates(arguments) else {
        return Some(
            "tool arguments exceeded maximum JSON nesting depth (fail-closed)".to_string(),
        );
    };
    let normalized_prefixes: Vec<PathBuf> = allowed_prefixes
        .iter()
        .map(|p| normalize_lexical_path(p))
        .collect();
    for raw in candidates {
        if raw.contains('\0') {
            return Some("path argument contains forbidden NUL byte".to_string());
        }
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
