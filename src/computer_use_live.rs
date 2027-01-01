//! Live hardware/OS bridge adapters for Dual-Brain Computer Use (`v4.1.0` Phase 2).
//!
//! Provides zero-extra-dependency, fail-closed adapters connecting
//! [`crate::computer_use::DualBrainRunner`] to:
//! 1. **Real Browser CDP / Playwright** via NDJSON stdio bridge ([`BrowserBridgeTarget`],
//!    [`SubprocessBrowserBridge`]) with URL scheme + domain allowlist enforcement.
//! 2. **Real Ubuntu AT-SPI D-Bus desktop** via bounded subprocess helper
//!    ([`UbuntuAtSpiSubprocessBackend`]).
//! 3. **Local Ollama 2B–7B `FastActor` preset** ([`OllamaFastActorConfig`]) enforcing
//!    loopback-only endpoints by default.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::computer_use::desktop::{AtSpiWindowTree, UbuntuDesktopBackend, WindowRegion};
use crate::computer_use::{fingerprint_hex, StructuredTarget};
use crate::dual_brain::{ActionVerification, ComputerAction, ScreenAnchor};

/// Maximum single NDJSON response line accepted from an external bridge helper (2 MiB).
pub const MAX_BRIDGE_LINE_BYTES: usize = 2 * 1024 * 1024;

/// Request frame sent over NDJSON stdio to a live browser CDP/Playwright bridge helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BrowserBridgeRequest {
    /// Captures the current page URL, title, and structured DOM digest.
    SnapshotDom,
    /// Navigates to an allowlisted `http://` or `https://` URL.
    Navigate {
        /// Destination URL.
        url: String,
    },
    /// Clicks a CSS/ARIA selector.
    Click {
        /// Selector string.
        selector: String,
    },
    /// Types text into a selector (`selector=value`).
    TypeText {
        /// Target input selector.
        selector: String,
        /// Text value to enter.
        text: String,
    },
}

/// Response frame returned by a live browser CDP/Playwright bridge helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserBridgeResponse {
    /// Whether the bridge operation succeeded.
    pub ok: bool,
    /// Current page origin/domain (e.g. `"github.com"` or `"127.0.0.1"`).
    pub domain: String,
    /// Current page URL.
    pub url: String,
    /// Compact structured DOM summary (title + visible interactive node digest).
    #[serde(default)]
    pub dom_summary: String,
    /// Deterministic hash of the structured DOM state (computed by helper or fallback).
    #[serde(default)]
    pub dom_hash: String,
    /// Optional error message when `ok == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl BrowserBridgeResponse {
    fn effective_hash(&self) -> String {
        if !self.dom_hash.is_empty() {
            return self.dom_hash.clone();
        }
        let repr = format!("cdp|{}|{}|{}", self.domain, self.url, self.dom_summary);
        fingerprint_hex(repr.as_bytes())
    }
}

/// Transport abstraction for live browser CDP/Playwright helpers (subprocess or mock).
pub trait BrowserBridgeTransport {
    /// Sends one structured [`BrowserBridgeRequest`] and waits for a [`BrowserBridgeResponse`].
    fn send(&mut self, req: &BrowserBridgeRequest) -> Result<BrowserBridgeResponse, String>;
}

/// Reads a single UTF-8 line from `reader`, failing closed if it exceeds `max_bytes`.
fn read_bounded_line<R: BufRead>(reader: &mut R, max_bytes: usize) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut limited = reader.take((max_bytes as u64).saturating_add(1));
    let n = limited
        .read_until(b'\n', &mut buf)
        .map_err(|e| format!("bridge read failed: {e}"))?;
    if n == 0 {
        return Err("bridge process closed stdout (EOF)".to_string());
    }
    if buf.len() > max_bytes {
        return Err(format!(
            "bridge response exceeded {max_bytes}-byte safety cap"
        ));
    }
    String::from_utf8(buf).map_err(|e| format!("bridge emitted non-UTF-8 output: {e}"))
}

/// RAII subprocess transport talking NDJSON over stdin/stdout to a Playwright/CDP helper
/// (e.g. `python3 scripts/cdp-bridge-helper.py`).
pub struct SubprocessBrowserBridge {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl SubprocessBrowserBridge {
    /// Spawns a controlled bridge subprocess with piped stdin/stdout (no shell interpolation).
    pub fn spawn(program: &str, args: &[&str]) -> Result<Self, String> {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("spawn browser bridge '{program}': {e}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "browser bridge stdin unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "browser bridge stdout unavailable".to_string())?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }
}

impl Drop for SubprocessBrowserBridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl BrowserBridgeTransport for SubprocessBrowserBridge {
    fn send(&mut self, req: &BrowserBridgeRequest) -> Result<BrowserBridgeResponse, String> {
        let line =
            serde_json::to_string(req).map_err(|e| format!("serialize bridge request: {e}"))?;
        writeln!(self.stdin, "{line}").map_err(|e| format!("write bridge stdin: {e}"))?;
        self.stdin
            .flush()
            .map_err(|e| format!("flush bridge stdin: {e}"))?;
        let raw = read_bounded_line(&mut self.stdout, MAX_BRIDGE_LINE_BYTES)?;
        serde_json::from_str(raw.trim()).map_err(|e| format!("parse bridge response JSON: {e}"))
    }
}

/// Extracts lowercase host from an `http://` or `https://` URL; rejects all other schemes,
/// credentials, control/whitespace characters, and malformed hosts fail-closed.
pub fn validate_http_url_host(url: &str) -> Result<String, String> {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!(
            "invalid whitespace or control character in URL '{url}'"
        ));
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(format!(
            "forbidden URL scheme in '{url}'; only http:// and https:// are permitted"
        ));
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(format!(
            "forbidden URL scheme in '{url}'; only http:// and https:// are permitted"
        ));
    }
    // Split authority on '/', '?', '#', and '\' so query/fragment/backslash suffixes
    // can never smuggle an allowlisted suffix into the host check.
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err(format!("invalid or credentialed URL authority in '{url}'"));
    }
    let host = if let Some(inner_and_tail) = authority.strip_prefix('[') {
        let Some((ipv6_inner, tail)) = inner_and_tail.split_once(']') else {
            return Err(format!("unclosed IPv6 host bracket in '{url}'"));
        };
        if ipv6_inner.is_empty()
            || !ipv6_inner
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return Err(format!("invalid IPv6 host in '{url}'"));
        }
        if !tail.is_empty() {
            let Some(port) = tail.strip_prefix(':') else {
                return Err(format!(
                    "invalid authority suffix after IPv6 host in '{url}'"
                ));
            };
            if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
                return Err(format!("invalid port in '{url}'"));
            }
        }
        format!("[{ipv6_inner}]")
    } else {
        let (h, port_opt) = match authority.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (authority, None),
        };
        if let Some(port) = port_opt {
            if port.is_empty() || !port.chars().all(|c| c.is_ascii_digit()) {
                return Err(format!("invalid port in '{url}'"));
            }
        }
        if h.is_empty()
            || h.starts_with('.')
            || h.ends_with('.')
            || h.contains("..")
            || !h
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        {
            return Err(format!("invalid URL host '{h}' in '{url}'"));
        }
        h.to_string()
    };
    Ok(host.to_ascii_lowercase())
}

/// Fail-closed browser CDP/Playwright target implementing [`StructuredTarget`].
///
/// Enforces:
/// - Only `http://` and `https://` navigation (rejects `javascript:`, `file://`, `data:`).
/// - Explicit domain allowlist (empty allowlist defaults strictly to loopback hosts).
/// - Mandatory before/after DOM anchor hash verification on every action.
pub struct BrowserBridgeTarget<T: BrowserBridgeTransport> {
    transport: T,
    allowed_domains: BTreeSet<String>,
    last_anchor: Option<ScreenAnchor>,
    action_count: u64,
}

impl<T: BrowserBridgeTransport> BrowserBridgeTarget<T> {
    /// Creates a new [`BrowserBridgeTarget`] permitting only `allowed_domains`.
    ///
    /// If `allowed_domains` is empty, defaults fail-closed to loopback (`127.0.0.1`, `localhost`, `[::1]`).
    pub fn new(transport: T, allowed_domains: impl IntoIterator<Item = String>) -> Self {
        let mut set: BTreeSet<String> = allowed_domains
            .into_iter()
            .map(|d| d.trim().to_ascii_lowercase())
            .filter(|d| !d.is_empty())
            .collect();
        if set.is_empty() {
            set.insert("127.0.0.1".to_string());
            set.insert("localhost".to_string());
            set.insert("[::1]".to_string());
        }
        Self {
            transport,
            allowed_domains: set,
            last_anchor: None,
            action_count: 0,
        }
    }

    /// Returns the total number of executed browser actions.
    pub fn action_count(&self) -> u64 {
        self.action_count
    }

    /// Returns whether `host` is permitted by the configured allowlist.
    pub fn is_host_allowed(&self, host: &str) -> bool {
        let h = host.to_ascii_lowercase();
        self.allowed_domains
            .iter()
            .any(|allowed| h == *allowed || h.ends_with(&format!(".{allowed}")))
    }

    fn validate_response_url(&self, url: &str) -> Result<(), String> {
        if url.is_empty() || url == "about:blank" {
            return Ok(());
        }
        let host = validate_http_url_host(url)?;
        if !self.is_host_allowed(&host) {
            return Err(format!(
                "redirected_to_disallowed_domain: browser landed on '{host}' ({url}) outside allowlist"
            ));
        }
        Ok(())
    }

    /// Captures and caches an initial live DOM [`ScreenAnchor`] from the browser bridge so
    /// the first [`DualBrainRunner::step`] sees real page state rather than `cdp:uninitialized`.
    pub fn init_snapshot(&mut self) -> Result<ScreenAnchor, String> {
        self.fetch_anchor()
    }

    fn fetch_anchor(&mut self) -> Result<ScreenAnchor, String> {
        let resp = self.transport.send(&BrowserBridgeRequest::SnapshotDom)?;
        if !resp.ok {
            return Err(resp
                .error
                .unwrap_or_else(|| "browser snapshot failed".to_string()));
        }
        self.validate_response_url(&resp.url)?;
        let anchor = ScreenAnchor {
            domain: resp.domain.clone(),
            state_hash: resp.effective_hash(),
            summary: format!("url={} {}", resp.url, resp.dom_summary),
        };
        self.last_anchor = Some(anchor.clone());
        Ok(anchor)
    }
}

impl<T: BrowserBridgeTransport> StructuredTarget for BrowserBridgeTarget<T> {
    fn snapshot_anchor(&self) -> ScreenAnchor {
        self.last_anchor.clone().unwrap_or_else(|| ScreenAnchor {
            domain: "cdp:uninitialized".to_string(),
            state_hash: fingerprint_hex(b"cdp:uninitialized"),
            summary: "awaiting first bridge snapshot".to_string(),
        })
    }

    fn execute(&mut self, action: &ComputerAction) -> Result<ActionVerification, String> {
        let before = self.fetch_anchor()?.state_hash;

        let req = match action.name.as_str() {
            "read_dom" => BrowserBridgeRequest::SnapshotDom,
            "navigate" => {
                let host = validate_http_url_host(&action.target)?;
                if !self.is_host_allowed(&host) {
                    return Err(format!(
                        "domain '{host}' is not in BrowserBridgeTarget allowlist"
                    ));
                }
                BrowserBridgeRequest::Navigate {
                    url: action.target.clone(),
                }
            }
            "click" => BrowserBridgeRequest::Click {
                selector: action.target.clone(),
            },
            "type" => {
                let (sel, text) = action.target.split_once('=').ok_or_else(|| {
                    "type action target must use 'selector=value' format".to_string()
                })?;
                BrowserBridgeRequest::TypeText {
                    selector: sel.to_string(),
                    text: text.to_string(),
                }
            }
            other => {
                return Err(format!(
                    "unsupported browser bridge action '{other}'; expected read_dom|navigate|click|type"
                ));
            }
        };

        self.action_count = self.action_count.saturating_add(1);
        let resp = self.transport.send(&req)?;
        if !resp.ok {
            // Best-effort sync of cached anchor so a background navigation/timeout does not
            // leave snapshot_anchor() stale on the next step, and record the true after_hash
            // in the Akashic verification trail.
            let actual_after = self
                .fetch_anchor()
                .ok()
                .map(|a| a.state_hash)
                .unwrap_or_else(|| before.clone());
            let state_changed = actual_after != before;
            return Ok(ActionVerification {
                before_hash: before,
                after_hash: actual_after,
                state_changed,
                matched_expected: false,
                error: 0.85,
                sensor_confidence: 0.96,
            });
        }

        self.validate_response_url(&resp.url)?;
        let after_anchor = ScreenAnchor {
            domain: resp.domain.clone(),
            state_hash: resp.effective_hash(),
            summary: format!("url={} {}", resp.url, resp.dom_summary),
        };
        let after = after_anchor.state_hash.clone();
        self.last_anchor = Some(after_anchor);

        let state_changed = after != before;
        let is_read = action.name == "read_dom" || !action.risk_tier.is_mutating();
        let matched_expected = match &action.expected_state_hash {
            Some(exp) => &after == exp,
            None => is_read || state_changed,
        };
        let error = if matched_expected { 0.05 } else { 0.80 };

        Ok(ActionVerification {
            before_hash: before,
            after_hash: after,
            state_changed,
            matched_expected,
            error,
            sensor_confidence: 0.97,
        })
    }
}

/// Subprocess-backed Ubuntu AT-SPI D-Bus backend implementing [`UbuntuDesktopBackend`].
///
/// Invokes a bounded local helper binary (no shell interpolation, 2 MiB stdout cap) so
/// real Ubuntu desktops can plug into [`crate::computer_use::UbuntuDesktopTarget`] without
/// requiring D-Bus C libraries in the Rust crate.
#[derive(Debug, Clone)]
pub struct UbuntuAtSpiSubprocessBackend {
    program: String,
    args: Vec<String>,
}

impl UbuntuAtSpiSubprocessBackend {
    /// Creates a new AT-SPI subprocess backend using `program` and `args`.
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
        }
    }

    fn run_helper(&self, payload: &serde_json::Value) -> Result<String, String> {
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("spawn ubuntu AT-SPI helper '{}': {e}", self.program))?;
        if let Some(mut stdin) = child.stdin.take() {
            let body = serde_json::to_vec(payload)
                .map_err(|e| format!("serialize AT-SPI helper request: {e}"))?;
            stdin
                .write_all(&body)
                .map_err(|e| format!("write AT-SPI helper stdin: {e}"))?;
        }
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "AT-SPI helper stdout unavailable".to_string())?;
        // Drain stderr concurrently (keeping up to 4 KiB for diagnostics) to prevent
        // POSIX pipe deadlocks if the helper writes verbose GTK/D-Bus warnings.
        let stderr_handle = child.stderr.take().map(|mut stderr| {
            std::thread::spawn(move || {
                let mut err_buf = Vec::new();
                let _ = stderr.by_ref().take(4096).read_to_end(&mut err_buf);
                let _ = std::io::copy(&mut stderr, &mut std::io::sink());
                err_buf
            })
        });
        let mut buf = Vec::new();
        stdout
            .take((MAX_BRIDGE_LINE_BYTES as u64).saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| format!("read AT-SPI helper stdout: {e}"))?;
        if buf.len() > MAX_BRIDGE_LINE_BYTES {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = stderr_handle {
                let _ = h.join();
            }
            return Err(format!(
                "AT-SPI helper stdout exceeded {MAX_BRIDGE_LINE_BYTES}-byte safety cap"
            ));
        }
        let status = child
            .wait()
            .map_err(|e| format!("wait for AT-SPI helper: {e}"))?;
        let err_buf = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if !status.success() {
            let stderr_text = String::from_utf8_lossy(&err_buf);
            return Err(format!(
                "AT-SPI helper exited with {status}: {}",
                stderr_text.trim()
            ));
        }
        String::from_utf8(buf).map_err(|e| format!("AT-SPI helper emitted non-UTF-8 output: {e}"))
    }
}

impl UbuntuDesktopBackend for UbuntuAtSpiSubprocessBackend {
    fn snapshot_tree(&self) -> Result<AtSpiWindowTree, String> {
        let raw = self.run_helper(&serde_json::json!({ "op": "snapshot_tree" }))?;
        serde_json::from_str(raw.trim()).map_err(|e| format!("parse AT-SPI window tree JSON: {e}"))
    }

    fn perform_semantic_action(&mut self, action: &ComputerAction) -> Result<(), String> {
        let _ = self.run_helper(&serde_json::json!({
            "op": "semantic_action",
            "name": action.name,
            "target": action.target,
        }))?;
        Ok(())
    }

    fn perform_region_action(
        &mut self,
        region: &WindowRegion,
        action: &ComputerAction,
    ) -> Result<(), String> {
        let _ = self.run_helper(&serde_json::json!({
            "op": "region_action",
            "name": action.name,
            "region": region,
        }))?;
        Ok(())
    }
}

/// Safe local Ollama OpenAI-compatible preset for [`crate::computer_use::ProviderFastActor`].
///
/// Enforces loopback-only endpoints (`127.0.0.1`, `localhost`, `[::1]`) by default so
/// desktop/browser context is never accidentally exfiltrated to an external host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OllamaFastActorConfig {
    /// OpenAI-compatible chat completions endpoint (default: `http://127.0.0.1:11434/v1/chat/completions`).
    pub endpoint: String,
    /// Local model tag (e.g. `"qwen2.5:3b"`, `"llama3.2:3b"`).
    pub model: String,
    /// Sampling temperature for deterministic UI grounding (default: `0.1`).
    pub temperature: f32,
    /// Whether non-loopback endpoints are explicitly allowed (default: `false`, fail-closed).
    pub allow_remote: bool,
}

impl OllamaFastActorConfig {
    /// Creates a loopback-only local Ollama configuration for `model`.
    pub fn local_default(model: impl Into<String>) -> Self {
        Self {
            endpoint: "http://127.0.0.1:11434/v1/chat/completions".to_string(),
            model: model.into(),
            temperature: 0.1,
            allow_remote: false,
        }
    }

    /// Validates that `endpoint` is a valid HTTP(S) URL and strictly loopback unless `allow_remote == true`.
    pub fn validate(&self) -> Result<(), String> {
        if self.model.trim().is_empty() {
            return Err("ollama model name must not be empty".to_string());
        }
        let host = validate_http_url_host(&self.endpoint)?;
        let is_loopback = matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]");
        if !self.allow_remote && !is_loopback {
            return Err(format!(
                "refusing non-loopback Ollama endpoint host '{host}' while allow_remote=false"
            ));
        }
        Ok(())
    }

    /// Builds a validated [`crate::runtime::OpenAiCompatibleProvider`] targeting this Ollama server.
    #[cfg(feature = "ureq")]
    pub fn build_provider(
        &self,
        timeout_secs: u64,
    ) -> Result<crate::runtime::OpenAiCompatibleProvider, String> {
        self.validate()?;
        let base_url = self
            .endpoint
            .trim_end_matches('/')
            .strip_suffix("/chat/completions")
            .unwrap_or(self.endpoint.trim_end_matches('/'))
            .to_string();
        let cfg = crate::runtime::OpenAiCompatibleConfig {
            base_url,
            model: self.model.clone(),
            api_key: None,
            timeout_secs: timeout_secs.max(1),
        };
        crate::runtime::OpenAiCompatibleProvider::new(cfg)
            .map_err(|e| format!("build Ollama OpenAiCompatibleProvider: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dual_brain::ActionRiskTier;

    struct MockBrowserTransport {
        url: String,
        domain: String,
        revision: u64,
    }

    impl MockBrowserTransport {
        fn new() -> Self {
            Self {
                url: "http://127.0.0.1:8080/login".to_string(),
                domain: "127.0.0.1".to_string(),
                revision: 0,
            }
        }
    }

    impl BrowserBridgeTransport for MockBrowserTransport {
        fn send(&mut self, req: &BrowserBridgeRequest) -> Result<BrowserBridgeResponse, String> {
            match req {
                BrowserBridgeRequest::SnapshotDom => {}
                BrowserBridgeRequest::Navigate { url } => {
                    self.url = url.clone();
                    self.domain = validate_http_url_host(url)?;
                    self.revision += 1;
                }
                BrowserBridgeRequest::Click { selector } => {
                    if selector == "#missing" {
                        return Ok(BrowserBridgeResponse {
                            ok: false,
                            domain: self.domain.clone(),
                            url: self.url.clone(),
                            dom_summary: "missing element".to_string(),
                            dom_hash: String::new(),
                            error: Some("selector #missing not found".to_string()),
                        });
                    }
                    self.revision += 1;
                }
                BrowserBridgeRequest::TypeText { .. } => {
                    self.revision += 1;
                }
            }
            Ok(BrowserBridgeResponse {
                ok: true,
                domain: self.domain.clone(),
                url: self.url.clone(),
                dom_summary: format!("rev={}", self.revision),
                dom_hash: String::new(),
                error: None,
            })
        }
    }

    #[test]
    fn browser_bridge_executes_allowed_navigation_click_and_type() {
        let mut target = BrowserBridgeTarget::new(
            MockBrowserTransport::new(),
            vec!["127.0.0.1".to_string(), "github.com".to_string()],
        );
        let v1 = target
            .execute(&ComputerAction {
                name: "navigate".to_string(),
                target: "https://github.com/pulls".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect("allowed domain navigate");
        assert!(v1.state_changed);
        assert!(v1.matched_expected);

        let v2 = target
            .execute(&ComputerAction {
                name: "type".to_string(),
                target: "#search=omega".to_string(),
                risk_tier: crate::dual_brain::ACTION_RISK_INPUT,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect("type input");
        assert!(v2.state_changed);

        let v_miss = target
            .execute(&ComputerAction {
                name: "click".to_string(),
                target: "#missing".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect("missing selector returns drift verification");
        assert!(!v_miss.matched_expected);
        assert!(v_miss.error >= 0.8);
    }

    #[test]
    fn browser_bridge_rejects_forbidden_schemes_and_unlisted_domains_fail_closed() {
        let mut target = BrowserBridgeTarget::new(MockBrowserTransport::new(), Vec::new());

        let err_js = target
            .execute(&ComputerAction {
                name: "navigate".to_string(),
                target: "javascript:alert(1)".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect_err("javascript: scheme must fail closed");
        assert!(err_js.contains("forbidden URL scheme"));

        let err_file = target
            .execute(&ComputerAction {
                name: "navigate".to_string(),
                target: "file:///etc/passwd".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect_err("file:// scheme must fail closed");
        assert!(err_file.contains("forbidden URL scheme"));

        let err_ext = target
            .execute(&ComputerAction {
                name: "navigate".to_string(),
                target: "https://evil.example.com/phish".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect_err("unlisted external domain must fail closed");
        assert!(err_ext.contains("not in BrowserBridgeTarget allowlist"));
    }

    #[test]
    fn ollama_fast_actor_config_enforces_loopback_by_default() {
        let local = OllamaFastActorConfig::local_default("qwen2.5:3b");
        assert!(local.validate().is_ok());

        let mut remote = OllamaFastActorConfig::local_default("qwen2.5:3b");
        remote.endpoint = "https://remote-gpu.example.com/v1/chat/completions".to_string();
        let err = remote
            .validate()
            .expect_err("remote endpoint must be rejected by default");
        assert!(err.contains("non-loopback"));

        remote.allow_remote = true;
        assert!(remote.validate().is_ok());
    }

    struct RedirectingMockTransport;
    impl BrowserBridgeTransport for RedirectingMockTransport {
        fn send(&mut self, req: &BrowserBridgeRequest) -> Result<BrowserBridgeResponse, String> {
            match req {
                BrowserBridgeRequest::SnapshotDom => Ok(BrowserBridgeResponse {
                    ok: true,
                    domain: "example.com".to_string(),
                    url: "https://example.com/start".to_string(),
                    dom_summary: "start".to_string(),
                    dom_hash: String::new(),
                    error: None,
                }),
                BrowserBridgeRequest::Navigate { .. } => Ok(BrowserBridgeResponse {
                    ok: true,
                    domain: "evil.attacker.invalid".to_string(),
                    url: "https://evil.attacker.invalid/phish".to_string(),
                    dom_summary: "phish".to_string(),
                    dom_hash: String::new(),
                    error: None,
                }),
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn browser_bridge_rejects_redirect_to_unlisted_domain_fail_closed() {
        let mut target =
            BrowserBridgeTarget::new(RedirectingMockTransport, vec!["example.com".to_string()]);
        let snap = target
            .init_snapshot()
            .expect("initial snapshot on allowed domain");
        assert_eq!(snap.domain, "example.com");

        let err = target
            .execute(&ComputerAction {
                name: "navigate".to_string(),
                target: "https://example.com/open-redirect".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect_err("redirect to unlisted domain must fail closed");
        assert!(err.contains("redirected_to_disallowed_domain"));
    }

    #[test]
    fn validate_http_url_host_blocks_query_fragment_backslash_allowlist_bypass() {
        assert_eq!(
            validate_http_url_host("HTTPS://Example.COM:443/path").expect("valid https"),
            "example.com"
        );
        assert_eq!(
            validate_http_url_host("http://[::1]:11434/v1").expect("valid ipv6"),
            "[::1]"
        );

        let mut target = BrowserBridgeTarget::new(
            MockBrowserTransport::new(),
            vec!["127.0.0.1".to_string(), "example.com".to_string()],
        );
        for spoofed in [
            "https://evil.com?x=.example.com",
            "https://evil.com#.example.com",
            r"https://evil.com\.example.com",
            "https://example.com@evil.com/phish",
            "https://example.com./phish",
        ] {
            let res = target.execute(&ComputerAction {
                name: "navigate".to_string(),
                target: spoofed.to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            });
            assert!(
                res.is_err(),
                "spoofed URL '{spoofed}' must be rejected fail-closed"
            );
        }
        assert_eq!(target.action_count(), 0);
    }

    #[test]
    fn browser_bridge_treats_read_dom_as_non_mutating_even_with_mutating_tier() {
        let mut target =
            BrowserBridgeTarget::new(MockBrowserTransport::new(), vec!["127.0.0.1".to_string()]);
        let ver = target
            .execute(&ComputerAction {
                name: "read_dom".to_string(),
                target: "body".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect("read_dom succeeds");
        assert!(!ver.state_changed);
        assert!(
            ver.matched_expected,
            "read_dom must verify true even if a small model tags it with a mutating risk tier"
        );
        assert!(ver.error < 0.2);
    }

    struct TimeoutThenLoadedTransport {
        snapshot_calls: usize,
    }
    impl BrowserBridgeTransport for TimeoutThenLoadedTransport {
        fn send(&mut self, req: &BrowserBridgeRequest) -> Result<BrowserBridgeResponse, String> {
            match req {
                BrowserBridgeRequest::SnapshotDom => {
                    self.snapshot_calls += 1;
                    if self.snapshot_calls == 1 {
                        Ok(BrowserBridgeResponse {
                            ok: true,
                            domain: "local".to_string(),
                            url: "about:blank".to_string(),
                            dom_summary: "blank".to_string(),
                            dom_hash: "blank_hash".to_string(),
                            error: None,
                        })
                    } else {
                        Ok(BrowserBridgeResponse {
                            ok: true,
                            domain: "example.com".to_string(),
                            url: "https://example.com".to_string(),
                            dom_summary: "Example Domain".to_string(),
                            dom_hash: "loaded_hash".to_string(),
                            error: None,
                        })
                    }
                }
                BrowserBridgeRequest::Navigate { .. } => Ok(BrowserBridgeResponse {
                    ok: false,
                    domain: "example.com".to_string(),
                    url: "https://example.com".to_string(),
                    dom_summary: String::new(),
                    dom_hash: String::new(),
                    error: Some("navigation timeout".to_string()),
                }),
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn browser_bridge_records_synced_after_hash_when_navigation_times_out_after_loading() {
        let mut target = BrowserBridgeTarget::new(
            TimeoutThenLoadedTransport { snapshot_calls: 0 },
            vec!["example.com".to_string()],
        );
        let ver = target
            .execute(&ComputerAction {
                name: "navigate".to_string(),
                target: "https://example.com".to_string(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_hash: None,
                approval_token: None,
            })
            .expect("returns ActionVerification on !resp.ok");
        assert_eq!(ver.before_hash, "blank_hash");
        assert_eq!(ver.after_hash, "loaded_hash");
        assert!(ver.state_changed);
        assert!(!ver.matched_expected);
        assert_eq!(target.snapshot_anchor().state_hash, "loaded_hash");
    }
}
