//! Deterministic structured computer-use targets (DOM sandbox and allowlisted CLI).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::dual_brain::{
    detect_action_corruption, ActionVerification, ComputerAction, ScreenAnchor,
};

use super::storage::fingerprint_hex;

/// Trait implemented by deterministic structured computer-use targets (DOM/CDP, AT-SPI, CLI).
pub trait StructuredTarget {
    /// Captures the current objective [`ScreenAnchor`] fingerprint.
    fn snapshot_anchor(&self) -> ScreenAnchor;

    /// Executes a single approved [`ComputerAction`] and returns post-action verification.
    fn execute(&mut self, action: &ComputerAction) -> Result<ActionVerification, String>;
}

/// Structured, deterministic in-memory DOM sandbox target for browser/UI testing and replay.
#[derive(Debug, Clone)]
pub struct StructuredDomTarget {
    domain: String,
    route: String,
    blocking_modal: Option<String>,
    clickable_nodes: BTreeMap<String, String>,
    inputs: BTreeMap<String, String>,
    action_count: u64,
}

impl StructuredDomTarget {
    /// Creates a new DOM target at `domain` and initial `route`.
    pub fn new(domain: impl Into<String>, route: impl Into<String>) -> Self {
        Self {
            domain: domain.into(),
            route: route.into(),
            blocking_modal: None,
            clickable_nodes: BTreeMap::new(),
            inputs: BTreeMap::new(),
            action_count: 0,
        }
    }

    /// Registers a clickable selector that transitions the DOM to `next_route`.
    pub fn add_clickable(&mut self, selector: impl Into<String>, next_route: impl Into<String>) {
        self.clickable_nodes
            .insert(selector.into(), next_route.into());
    }

    /// Sets an active blocking modal that intercepts clicks until `dismiss_selector` is clicked.
    pub fn set_blocking_modal(&mut self, dismiss_selector: impl Into<String>) {
        self.blocking_modal = Some(dismiss_selector.into());
    }

    /// Returns the total number of executed target actions.
    pub fn action_count(&self) -> u64 {
        self.action_count
    }

    /// Returns the current logical route.
    pub fn route(&self) -> &str {
        &self.route
    }

    fn compute_hash(&self) -> String {
        let repr = format!(
            "{}|{}|{:?}|{:?}",
            self.domain, self.route, self.blocking_modal, self.inputs
        );
        fingerprint_hex(repr.as_bytes())
    }
}

impl StructuredTarget for StructuredDomTarget {
    fn snapshot_anchor(&self) -> ScreenAnchor {
        let summary = match &self.blocking_modal {
            Some(sel) => format!("route={} modal_dismiss={sel}", self.route),
            None => format!("route={}", self.route),
        };
        ScreenAnchor {
            domain: self.domain.clone(),
            state_hash: self.compute_hash(),
            summary,
        }
    }

    fn execute(&mut self, action: &ComputerAction) -> Result<ActionVerification, String> {
        let before = self.compute_hash();
        self.action_count = self.action_count.saturating_add(1);

        match action.name.as_str() {
            "read_dom" => {
                return Ok(ActionVerification {
                    before_hash: before.clone(),
                    after_hash: before,
                    state_changed: false,
                    matched_expected: true,
                    error: 0.0,
                    sensor_confidence: 0.99,
                });
            }
            "click" => {
                if let Some(ref dismiss_sel) = self.blocking_modal {
                    if &action.target == dismiss_sel {
                        self.blocking_modal = None;
                    }
                    // Clicking anything else while a modal is active is a no-op (drift).
                } else if let Some(next_route) = self.clickable_nodes.get(&action.target) {
                    self.route = next_route.clone();
                }
            }
            "type" if self.blocking_modal.is_none() => {
                if let Some((field, val)) = action.target.split_once('=') {
                    self.inputs.insert(field.to_string(), val.to_string());
                }
            }
            _ => {}
        }

        let after = self.compute_hash();
        let state_changed = after != before;
        let matched_expected = match &action.expected_state_hash {
            Some(exp) => &after == exp,
            None => state_changed,
        };
        let error = if matched_expected { 0.05 } else { 0.75 };

        Ok(ActionVerification {
            before_hash: before,
            after_hash: after,
            state_changed,
            matched_expected,
            error,
            sensor_confidence: 0.98,
        })
    }
}

/// Fail-closed allowlisted CLI execution target (no shell interpolation, empty allowlist denies all).
#[derive(Debug, Clone)]
pub struct AllowlistedCliTarget {
    allowlist: BTreeSet<String>,
    cwd: PathBuf,
    last_stdout_hash: String,
    max_output_bytes: usize,
    verify_local_paths: bool,
}

impl AllowlistedCliTarget {
    /// Creates a new CLI target permitting only binaries explicitly listed in `allowlist`.
    pub fn new(allowlist: impl IntoIterator<Item = String>, cwd: PathBuf) -> Self {
        Self {
            allowlist: allowlist.into_iter().collect(),
            cwd,
            last_stdout_hash: fingerprint_hex(b"init"),
            max_output_bytes: 64 * 1024,
            verify_local_paths: false,
        }
    }

    /// Enables pre-execution local path anchor checks: any non-flag argument that looks
    /// like a local file path (contains `/` or starts with `./` or `../`, excluding URLs)
    /// must exist relative to `cwd` before spawning the command.
    pub fn with_verify_local_paths(mut self, enabled: bool) -> Self {
        self.verify_local_paths = enabled;
        self
    }
}

impl StructuredTarget for AllowlistedCliTarget {
    fn snapshot_anchor(&self) -> ScreenAnchor {
        ScreenAnchor {
            domain: "cli".to_string(),
            state_hash: self.last_stdout_hash.clone(),
            summary: format!("cwd={}", self.cwd.display()),
        }
    }

    fn execute(&mut self, action: &ComputerAction) -> Result<ActionVerification, String> {
        let before = self.last_stdout_hash.clone();
        if let Some(marker) = detect_action_corruption(action) {
            return Err(format!(
                "refusing to execute corrupted CLI action containing '{marker}'"
            ));
        }
        let parts: Vec<&str> = action.target.split_whitespace().collect();
        let Some((program, args)) = parts.split_first() else {
            return Err("empty CLI target command".to_string());
        };

        // Reject shell metacharacters and non-allowlisted binaries fail-closed.
        if !self.allowlist.contains(*program) {
            return Err(format!("binary '{program}' is not in CLI allowlist"));
        }
        const FORBIDDEN: &[char] = &[';', '|', '&', '$', '`', '>', '<', '\n', '\r'];
        if action.target.chars().any(|c| FORBIDDEN.contains(&c)) {
            return Err("shell metacharacters are forbidden in structured CLI target".to_string());
        }
        if self.verify_local_paths {
            for arg in args {
                if arg.starts_with('-') || arg.starts_with("http://") || arg.starts_with("https://")
                {
                    continue;
                }
                if arg.contains('/') || arg.starts_with("./") || arg.starts_with("../") {
                    let candidate = Path::new(arg);
                    let resolved = if candidate.is_absolute() {
                        candidate.to_path_buf()
                    } else {
                        self.cwd.join(candidate)
                    };
                    if !resolved.exists() {
                        return Err(format!(
                            "local path argument '{arg}' does not exist under cwd"
                        ));
                    }
                }
            }
        }

        let mut child = Command::new(program)
            .args(args)
            .current_dir(&self.cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn '{program}': {e}"))?;

        let stderr_handle = child.stderr.take().map(|mut stderr| {
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut stderr, &mut std::io::sink());
            })
        });

        let mut buf = Vec::new();
        if let Some(mut stdout) = child.stdout.take() {
            stdout
                .by_ref()
                .take(self.max_output_bytes as u64)
                .read_to_end(&mut buf)
                .map_err(|e| format!("failed to read stdout from '{program}': {e}"))?;
            let _ = std::io::copy(&mut stdout, &mut std::io::sink());
        }
        let status = child
            .wait()
            .map_err(|e| format!("failed to wait for '{program}': {e}"))?;
        if let Some(h) = stderr_handle {
            let _ = h.join();
        }

        let after = fingerprint_hex(&buf);
        self.last_stdout_hash = after.clone();

        let ok = status.success();
        Ok(ActionVerification {
            before_hash: before.clone(),
            after_hash: after.clone(),
            state_changed: after != before,
            matched_expected: ok,
            error: if ok { 0.05 } else { 0.85 },
            sensor_confidence: 0.99,
        })
    }
}
