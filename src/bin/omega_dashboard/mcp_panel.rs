//! Interactive MCP Servers manager for `Agent Studio` (`v6.6` Phase 1).
//!
//! Allows operators to configure `stdio` and Streamable HTTP MCP servers, store
//! HTTP Bearer tokens exclusively in the OS Keyring (or session RAM — never in
//! `prefs.json`), discover exposed tools asynchronously without freezing the GUI,
//! and explicitly classify tools as `Read` (usable during `--goal` planning),
//! `Destructive` (default fail-closed HITL), or `Denied`.

use crate::keyring_store::{self, SecretVault};
use crate::prefs::{sanitize_env_var_name, McpServerPref};
use crate::theme::{
    self, ACCENT_AMBER, ACCENT_BLUE, ACCENT_CYAN, ACCENT_GREEN, ACCENT_PURPLE, ACCENT_RED,
    TEXT_MUTED, TEXT_PRIMARY,
};
use eframe::egui::{self, Color32, RichText};
use omega_cognitive_kernel::agent::{
    discover_mcp_tools, AutonomyLevel, McpDiscoverOptions, McpDiscoveryReport, McpServerAttachment,
};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum McpTransportKind {
    Stdio,
    Http,
}

impl McpTransportKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
        }
    }

    pub(crate) fn from_str(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("http") {
            Self::Http
        } else {
            Self::Stdio
        }
    }
}

pub(crate) struct McpServerUiEntry {
    pub server_name: String,
    pub enabled: bool,
    pub transport: McpTransportKind,
    pub stdio_command: String,
    pub stdio_args: String,
    pub http_url: String,
    pub bearer_env_name: String,
    /// In-memory Bearer token override for HTTP MCP servers (NEVER persisted to prefs.json).
    pub session_bearer_token: String,
    pub show_bearer: bool,
    pub keyring_saved: bool,
    pub allow_read_tools: Vec<String>,
    pub deny_tools: Vec<String>,
    pub trust_read_only_hint: bool,
    pub allow_insecure_http: bool,
    pub last_discovery: Option<McpDiscoveryReport>,
    pub last_error: Option<String>,
    pub notice: Option<String>,
}

impl Drop for McpServerUiEntry {
    fn drop(&mut self) {
        self.session_bearer_token.clear();
    }
}

impl Default for McpServerUiEntry {
    fn default() -> Self {
        Self {
            server_name: "docs".into(),
            enabled: true,
            transport: McpTransportKind::Stdio,
            stdio_command: String::new(),
            stdio_args: String::new(),
            http_url: String::new(),
            bearer_env_name: String::new(),
            session_bearer_token: String::new(),
            show_bearer: false,
            keyring_saved: false,
            allow_read_tools: Vec::new(),
            deny_tools: Vec::new(),
            trust_read_only_hint: false,
            allow_insecure_http: false,
            last_discovery: None,
            last_error: None,
            notice: None,
        }
    }
}

impl McpServerUiEntry {
    pub(crate) fn from_pref(pref: &McpServerPref) -> Self {
        let mut entry = Self::default();
        entry.server_name = pref.server_name.clone();
        entry.enabled = pref.enabled;
        entry.transport = McpTransportKind::from_str(&pref.transport);
        entry.stdio_command = pref.stdio_command.clone();
        entry.stdio_args = pref.stdio_args.clone();
        entry.http_url = pref.http_url.clone();
        entry.bearer_env_name = pref.bearer_env_name.clone();
        entry.allow_read_tools = pref.allow_read_tools.clone();
        entry.deny_tools = pref.deny_tools.clone();
        entry.trust_read_only_hint = pref.trust_read_only_hint;
        entry.allow_insecure_http = pref.allow_insecure_http;
        entry
    }

    pub(crate) fn to_pref(&self) -> McpServerPref {
        McpServerPref {
            server_name: self.server_name.clone(),
            enabled: self.enabled,
            transport: self.transport.as_str().to_string(),
            stdio_command: self.stdio_command.clone(),
            stdio_args: self.stdio_args.clone(),
            http_url: self.http_url.clone(),
            bearer_env_name: self.bearer_env_name.clone(),
            allow_read_tools: self.allow_read_tools.clone(),
            deny_tools: self.deny_tools.clone(),
            trust_read_only_hint: self.trust_read_only_hint,
            allow_insecure_http: self.allow_insecure_http,
        }
        .sanitized()
    }

    pub(crate) fn keyring_account(&self) -> String {
        keyring_store::keyring_account_for_mcp(&self.server_name, &self.bearer_env_name)
    }

    pub(crate) fn set_tool_read_allowed(&mut self, tool_name: &str) {
        self.deny_tools.retain(|t| t != tool_name);
        if !self.allow_read_tools.iter().any(|t| t == tool_name) {
            self.allow_read_tools.push(tool_name.to_string());
        }
    }

    pub(crate) fn set_tool_destructive_default(&mut self, tool_name: &str) {
        self.allow_read_tools.retain(|t| t != tool_name);
        self.deny_tools.retain(|t| t != tool_name);
    }

    pub(crate) fn set_tool_denied(&mut self, tool_name: &str) {
        self.allow_read_tools.retain(|t| t != tool_name);
        if !self.deny_tools.iter().any(|t| t == tool_name) {
            self.deny_tools.push(tool_name.to_string());
        }
    }

    pub(crate) fn parsed_stdio_args(&self) -> Vec<String> {
        self.stdio_args
            .split_whitespace()
            .map(ToString::to_string)
            .collect()
    }

    pub(crate) fn to_attachment(
        &self,
        vault: &dyn SecretVault,
        timeout_secs: u64,
    ) -> Result<McpServerAttachment, String> {
        let name = self.server_name.trim();
        if name.is_empty() {
            return Err("MCP server name must not be empty.".into());
        }
        match self.transport {
            McpTransportKind::Stdio => {
                let cmd = self.stdio_command.trim();
                if cmd.is_empty() {
                    return Err(format!(
                        "MCP server '{name}': stdio command must not be empty."
                    ));
                }
                Ok(McpServerAttachment {
                    server_name: name.to_string(),
                    stdio_command: Some(cmd.to_string()),
                    stdio_args: self.parsed_stdio_args(),
                    http_url: None,
                    bearer_token: None,
                    bearer_token_env: None,
                    allow_insecure_http: false,
                    timeout_secs: timeout_secs.max(5),
                    allow_read_tools: self.allow_read_tools.clone(),
                    deny_tools: self.deny_tools.clone(),
                    trust_read_only_hint: self.trust_read_only_hint,
                })
            }
            McpTransportKind::Http => {
                let url = self.http_url.trim();
                if url.is_empty() {
                    return Err(format!("MCP server '{name}': HTTP URL must not be empty."));
                }
                let direct_token = if !self.session_bearer_token.trim().is_empty() {
                    Some(keyring_store::validate_secret_value(
                        &self.session_bearer_token,
                    )?)
                } else {
                    vault.get_secret(&self.keyring_account()).ok().flatten()
                };
                let env_opt = {
                    let clean = sanitize_env_var_name(&self.bearer_env_name);
                    (!clean.is_empty()).then_some(clean)
                };
                Ok(McpServerAttachment {
                    server_name: name.to_string(),
                    stdio_command: None,
                    stdio_args: Vec::new(),
                    http_url: Some(url.to_string()),
                    bearer_token: direct_token,
                    bearer_token_env: env_opt,
                    allow_insecure_http: self.allow_insecure_http,
                    timeout_secs: timeout_secs.max(5),
                    allow_read_tools: self.allow_read_tools.clone(),
                    deny_tools: self.deny_tools.clone(),
                    trust_read_only_hint: self.trust_read_only_hint,
                })
            }
        }
    }
}

struct DiscoverJob {
    server_idx: usize,
    rx: Receiver<Result<McpDiscoveryReport, String>>,
}

pub(crate) struct McpPanelState {
    pub servers: Vec<McpServerUiEntry>,
    secret_vault: Arc<dyn SecretVault>,
    active_discover: Option<DiscoverJob>,
}

impl Default for McpPanelState {
    fn default() -> Self {
        Self {
            servers: Vec::new(),
            secret_vault: keyring_store::default_vault(),
            active_discover: None,
        }
    }
}

impl McpPanelState {
    #[cfg(test)]
    pub(crate) fn with_secret_vault(mut self, vault: Arc<dyn SecretVault>) -> Self {
        self.secret_vault = vault;
        self
    }

    #[cfg(test)]
    pub(crate) fn set_secret_vault(&mut self, vault: Arc<dyn SecretVault>) {
        self.secret_vault = vault;
    }

    pub(crate) fn enabled_count(&self) -> usize {
        self.servers.iter().filter(|s| s.enabled).count()
    }

    pub(crate) fn apply_prefs(&mut self, prefs: &[McpServerPref]) {
        self.servers = prefs.iter().map(McpServerUiEntry::from_pref).collect();
        for entry in &mut self.servers {
            if entry.transport == McpTransportKind::Http {
                entry.keyring_saved = self
                    .secret_vault
                    .get_secret(&entry.keyring_account())
                    .ok()
                    .flatten()
                    .is_some();
            }
        }
    }

    pub(crate) fn export_prefs(&self) -> Vec<McpServerPref> {
        self.servers.iter().map(McpServerUiEntry::to_pref).collect()
    }

    pub(crate) fn add_server(&mut self) {
        let next_idx = self.servers.len() + 1;
        let mut entry = McpServerUiEntry::default();
        entry.server_name = format!("mcp-{next_idx}");
        self.servers.push(entry);
    }

    pub(crate) fn save_bearer_to_keyring(&mut self, idx: usize) -> Result<String, String> {
        let Some(entry) = self.servers.get_mut(idx) else {
            return Err("invalid MCP server index".into());
        };
        let account = entry.keyring_account();
        self.secret_vault
            .set_secret(&account, &entry.session_bearer_token)?;
        entry.session_bearer_token.clear();
        entry.show_bearer = false;
        entry.keyring_saved = true;
        let msg = format!(
            "Saved Bearer token to {} (slot `{account}`).",
            self.secret_vault.backend_label()
        );
        entry.notice = Some(msg.clone());
        Ok(msg)
    }

    pub(crate) fn delete_bearer_from_keyring(&mut self, idx: usize) -> Result<bool, String> {
        let Some(entry) = self.servers.get_mut(idx) else {
            return Err("invalid MCP server index".into());
        };
        let account = entry.keyring_account();
        entry.session_bearer_token.clear();
        entry.show_bearer = false;
        let deleted = self.secret_vault.delete_secret(&account)?;
        entry.keyring_saved = false;
        entry.notice = Some(if deleted {
            format!("Deleted Bearer token from OS Keyring (slot `{account}`).")
        } else {
            format!("No saved Bearer token existed for slot `{account}`.")
        });
        Ok(deleted)
    }

    pub(crate) fn build_enabled_attachments(
        &self,
        timeout_secs: u64,
    ) -> Result<Vec<McpServerAttachment>, String> {
        let mut out = Vec::new();
        for entry in &self.servers {
            if !entry.enabled {
                continue;
            }
            out.push(entry.to_attachment(self.secret_vault.as_ref(), timeout_secs)?);
        }
        Ok(out)
    }

    pub(crate) fn start_discovery(
        &mut self,
        idx: usize,
        level: AutonomyLevel,
        timeout_secs: u64,
    ) -> Result<(), String> {
        if self.active_discover.is_some() {
            return Err("An MCP discovery probe is already running.".into());
        }
        let Some(entry) = self.servers.get_mut(idx) else {
            return Err("invalid MCP server index".into());
        };
        let attachment = entry.to_attachment(self.secret_vault.as_ref(), timeout_secs)?;
        entry.last_error = None;
        entry.notice = Some("Discovering MCP tools…".into());

        let opts = McpDiscoverOptions {
            server_name: attachment.server_name,
            stdio_command: attachment.stdio_command,
            stdio_args: attachment.stdio_args,
            http_url: attachment.http_url,
            bearer_token: attachment.bearer_token,
            bearer_token_env: attachment.bearer_token_env,
            allow_insecure_http: attachment.allow_insecure_http,
            timeout_secs: attachment.timeout_secs,
            allow_read_tools: attachment.allow_read_tools,
            deny_tools: attachment.deny_tools,
            trust_read_only_hint: attachment.trust_read_only_hint,
            level,
        };
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let res = discover_mcp_tools(&opts).map_err(|e| format!("{e}"));
            let _ = tx.send(res);
        });
        self.active_discover = Some(DiscoverJob {
            server_idx: idx,
            rx,
        });
        Ok(())
    }

    pub(crate) fn poll_discovery(&mut self) -> bool {
        let Some(job) = self.active_discover.as_ref() else {
            return false;
        };
        let result = match job.rx.try_recv() {
            Ok(res) => Some(res),
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => {
                Some(Err("MCP discovery worker disconnected.".into()))
            }
        };
        let idx = job.server_idx;
        self.active_discover = None;
        if let (Some(res), Some(entry)) = (result, self.servers.get_mut(idx)) {
            match res {
                Ok(report) => {
                    entry.notice = Some(format!(
                        "Discovered {} tool(s) from '{}'.",
                        report.registered_count, report.server
                    ));
                    entry.last_error = None;
                    entry.last_discovery = Some(report);
                }
                Err(err) => {
                    entry.notice = None;
                    entry.last_error = Some(err);
                }
            }
        }
        true
    }

    /// Renders the collapsible MCP Servers card inside `Agent Studio`.
    /// Returns `true` when non-secret preferences should be persisted.
    pub(crate) fn ui_card(
        &mut self,
        ui: &mut egui::Ui,
        autonomy_level: AutonomyLevel,
        timeout_secs: u64,
    ) -> bool {
        let _ = self.poll_discovery();
        if self.active_discover.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(120));
        }

        let mut prefs_dirty = false;
        let enabled_n = self.enabled_count();
        let total_n = self.servers.len();

        theme::card_frame().show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("3. External MCP Servers (Fail-Closed Read Context)")
                        .strong()
                        .size(14.0)
                        .color(ACCENT_CYAN),
                );
                if enabled_n > 0 {
                    theme::pill_badge(
                        ui,
                        &format!("{enabled_n}/{total_n} attached"),
                        ACCENT_GREEN,
                        Color32::from_rgb(20, 48, 34),
                    );
                } else {
                    theme::pill_badge(
                        ui,
                        "Optional — 0 attached",
                        TEXT_MUTED,
                        Color32::from_rgb(29, 35, 49),
                    );
                }
                if ui.button("+ Add MCP Server").clicked() {
                    self.add_server();
                    prefs_dirty = true;
                }
            });
            ui.label(
                RichText::new(
                    "All discovered MCP tools default to Destructive (HITL-locked). Only tools explicitly marked Allow Read are callable during --goal planning.",
                )
                .small()
                .color(TEXT_MUTED),
            );

            let mut remove_idx: Option<usize> = None;
            let mut discover_idx: Option<usize> = None;
            let mut save_key_idx: Option<usize> = None;
            let mut del_key_idx: Option<usize> = None;
            let discovering_idx = self.active_discover.as_ref().map(|j| j.server_idx);

            for (idx, entry) in self.servers.iter_mut().enumerate() {
                ui.add_space(6.0);
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if ui.checkbox(&mut entry.enabled, "Attach").changed() {
                        prefs_dirty = true;
                    }
                    ui.label("Name:");
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut entry.server_name)
                                .desired_width(110.0)
                                .hint_text("docs / github"),
                        )
                        .changed()
                    {
                        prefs_dirty = true;
                    }
                    if ui
                        .selectable_label(entry.transport == McpTransportKind::Stdio, "stdio")
                        .clicked()
                    {
                        entry.transport = McpTransportKind::Stdio;
                        prefs_dirty = true;
                    }
                    if ui
                        .selectable_label(entry.transport == McpTransportKind::Http, "HTTP / SSE")
                        .clicked()
                    {
                        entry.transport = McpTransportKind::Http;
                        prefs_dirty = true;
                    }
                    let busy = discovering_idx.is_some();
                    if ui
                        .add_enabled(!busy, egui::Button::new("Discover Tools"))
                        .clicked()
                    {
                        discover_idx = Some(idx);
                    }
                    if discovering_idx == Some(idx) {
                        ui.spinner();
                    }
                    if ui
                        .button(RichText::new("Remove").color(ACCENT_RED))
                        .clicked()
                    {
                        remove_idx = Some(idx);
                    }
                });

                match entry.transport {
                    McpTransportKind::Stdio => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Command:");
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut entry.stdio_command)
                                        .desired_width(160.0)
                                        .hint_text("python3 / npx"),
                                )
                                .changed()
                            {
                                prefs_dirty = true;
                            }
                            ui.label("Args:");
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut entry.stdio_args)
                                        .desired_width(260.0)
                                        .hint_text("-y @modelcontextprotocol/server-everything"),
                                )
                                .changed()
                            {
                                prefs_dirty = true;
                            }
                        });
                    }
                    McpTransportKind::Http => {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("URL:");
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut entry.http_url)
                                        .desired_width(290.0)
                                        .hint_text("https://api.githubcopilot.com/mcp/"),
                                )
                                .changed()
                            {
                                prefs_dirty = true;
                            }
                            if ui
                                .checkbox(&mut entry.allow_insecure_http, "Allow HTTP")
                                .changed()
                            {
                                prefs_dirty = true;
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Bearer:");
                            let hint = if entry.keyring_saved {
                                "Saved in OS Keyring (leave blank or paste override)"
                            } else {
                                "Optional token (memory or OS Keyring)"
                            };
                            ui.add(
                                egui::TextEdit::singleline(&mut entry.session_bearer_token)
                                    .password(!entry.show_bearer)
                                    .desired_width(210.0)
                                    .hint_text(hint),
                            );
                            if ui
                                .button(if entry.show_bearer { "Hide" } else { "Show" })
                                .clicked()
                            {
                                entry.show_bearer = !entry.show_bearer;
                            }
                            let has_tok = !entry.session_bearer_token.trim().is_empty();
                            if ui
                                .add_enabled(has_tok, egui::Button::new("Save to Keyring"))
                                .clicked()
                            {
                                save_key_idx = Some(idx);
                            }
                            if entry.keyring_saved
                                && ui
                                    .button(RichText::new("Delete Keyring").color(ACCENT_RED))
                                    .clicked()
                            {
                                del_key_idx = Some(idx);
                            }
                            ui.label("Env:");
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut entry.bearer_env_name)
                                        .desired_width(130.0)
                                        .hint_text("GITHUB_TOKEN"),
                                )
                                .changed()
                            {
                                prefs_dirty = true;
                            }
                        });
                    }
                }

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .checkbox(
                            &mut entry.trust_read_only_hint,
                            "Trust MCP readOnlyHint: true (still blocks destructiveHint)",
                        )
                        .changed()
                    {
                        prefs_dirty = true;
                    }
                    if !entry.allow_read_tools.is_empty() {
                        theme::pill_badge(
                            ui,
                            &format!("Read allowlist: {}", entry.allow_read_tools.len()),
                            ACCENT_GREEN,
                            Color32::from_rgb(20, 48, 34),
                        );
                    }
                    if !entry.deny_tools.is_empty() {
                        theme::pill_badge(
                            ui,
                            &format!("Denied: {}", entry.deny_tools.len()),
                            ACCENT_RED,
                            Color32::from_rgb(60, 22, 24),
                        );
                    }
                });

                if let Some(ref err) = entry.last_error {
                    ui.label(RichText::new(format!("Error: {err}")).small().color(ACCENT_RED));
                } else if let Some(ref note) = entry.notice {
                    ui.label(RichText::new(note).small().color(TEXT_MUTED));
                }

                if let Some(report) = entry.last_discovery.clone() {
                    egui::CollapsingHeader::new(format!(
                        "Discovered tools ({}) — click to classify Read / HITL / Deny",
                        report.tools.len()
                    ))
                    .id_salt(format!("mcp_tools_{idx}_{}", entry.server_name))
                    .default_open(true)
                    .show(ui, |ui| {
                        for tool in &report.tools {
                            let is_read = entry.allow_read_tools.iter().any(|t| t == &tool.name);
                            let is_denied = entry.deny_tools.iter().any(|t| t == &tool.name);
                            let is_hitl = !is_read && !is_denied;
                            ui.horizontal_wrapped(|ui| {
                                ui.monospace(
                                    RichText::new(&tool.name).size(11.5).color(TEXT_PRIMARY),
                                );
                                if ui
                                    .selectable_label(
                                        is_read,
                                        RichText::new("Allow Read").small().color(ACCENT_GREEN),
                                    )
                                    .clicked()
                                {
                                    entry.set_tool_read_allowed(&tool.name);
                                    prefs_dirty = true;
                                }
                                if ui
                                    .selectable_label(
                                        is_hitl,
                                        RichText::new("Destructive (HITL)")
                                            .small()
                                            .color(ACCENT_AMBER),
                                    )
                                    .clicked()
                                {
                                    entry.set_tool_destructive_default(&tool.name);
                                    prefs_dirty = true;
                                }
                                if ui
                                    .selectable_label(
                                        is_denied,
                                        RichText::new("Deny").small().color(ACCENT_RED),
                                    )
                                    .clicked()
                                {
                                    entry.set_tool_denied(&tool.name);
                                    prefs_dirty = true;
                                }
                                if !tool.description.is_empty() {
                                    ui.label(
                                        RichText::new(&tool.description)
                                            .small()
                                            .color(TEXT_MUTED),
                                    );
                                }
                            });
                        }
                    });
                }
            }

            if let Some(idx) = save_key_idx {
                if let Err(err) = self.save_bearer_to_keyring(idx) {
                    if let Some(e) = self.servers.get_mut(idx) {
                        e.last_error = Some(err);
                    }
                }
            }
            if let Some(idx) = del_key_idx {
                if let Err(err) = self.delete_bearer_from_keyring(idx) {
                    if let Some(e) = self.servers.get_mut(idx) {
                        e.last_error = Some(err);
                    }
                }
            }
            if let Some(idx) = discover_idx {
                if let Err(err) = self.start_discovery(idx, autonomy_level, timeout_secs) {
                    if let Some(e) = self.servers.get_mut(idx) {
                        e.last_error = Some(err);
                    }
                }
            }
            if let Some(idx) = remove_idx {
                if idx < self.servers.len() {
                    self.servers.remove(idx);
                    prefs_dirty = true;
                }
            }
        });

        // Touch ACCENT_BLUE / ACCENT_PURPLE via lint-safe helper if unused on minimal build.
        let _ = (ACCENT_BLUE, ACCENT_PURPLE);
        prefs_dirty
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyring_store::test_support::MockSecretVault;
    use std::fs;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    fn temp_dir(prefix: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn mcp_panel_discovers_stdio_tools_enforces_keyring_and_sanitizes_prefs() {
        let tmp = temp_dir("omega-gui-mcp");
        let script = tmp.join("mcp_probe.py");
        fs::write(
            &script,
            r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    m = req.get("method")
    if m == "initialize":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"protocolVersion": "2025-03-26", "capabilities": {"tools": {}}, "serverInfo": {"name": "docs", "version": "1.0"}}}
    elif m == "tools/list":
        resp = {"jsonrpc": "2.0", "id": rid, "result": {"tools": [
            {"name": "search_docs", "description": "Search API docs", "inputSchema": {"type": "object"}},
            {"name": "drop_table", "description": "Drop table", "inputSchema": {"type": "object"}}
        ]}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
        )
        .unwrap();

        let vault = MockSecretVault::new();
        let mut panel = McpPanelState::default().with_secret_vault(vault.clone());
        let mut stdio_entry = McpServerUiEntry::default();
        stdio_entry.server_name = "docs".into();
        stdio_entry.enabled = true;
        stdio_entry.transport = McpTransportKind::Stdio;
        stdio_entry.stdio_command = "python3".into();
        stdio_entry.stdio_args = script.to_string_lossy().to_string();
        panel.servers.push(stdio_entry);

        let mut http_entry = McpServerUiEntry::default();
        http_entry.server_name = "github-remote".into();
        http_entry.enabled = true;
        http_entry.transport = McpTransportKind::Http;
        http_entry.http_url = "https://user:leak@api.githubcopilot.com/mcp/?token=bad".into();
        http_entry.bearer_env_name = "GITHUB_MCP_TOKEN".into();
        http_entry.session_bearer_token = "ghp_super_secret_token".into();
        panel.servers.push(http_entry);

        // 1. Save HTTP Bearer token to OS Keyring -> plaintext UI buffer wiped.
        panel
            .save_bearer_to_keyring(1)
            .expect("save MCP bearer to keyring");
        assert!(panel.servers[1].session_bearer_token.is_empty());
        assert!(panel.servers[1].keyring_saved);

        // 2. Exported prefs strip URL userinfo/query and NEVER contain the Bearer secret.
        let exported = panel.export_prefs();
        let json = serde_json::to_string(&exported).unwrap();
        assert!(!json.contains("ghp_super_secret_token"));
        assert!(!json.contains("user:leak"));
        assert!(!json.contains("token=bad"));
        assert_eq!(exported[1].http_url, "https://api.githubcopilot.com/mcp/");

        // 3. Background discovery against real stdio Python MCP server succeeds fail-closed.
        panel
            .start_discovery(0, AutonomyLevel::L2BoundedReversible, 10)
            .expect("start stdio discovery");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !panel.poll_discovery() {
            assert!(Instant::now() < deadline, "MCP discovery timed out");
            thread::sleep(Duration::from_millis(20));
        }
        let report = panel.servers[0]
            .last_discovery
            .as_ref()
            .expect("discovery report");
        assert_eq!(report.registered_count, 2);
        // Default fail-closed: both tools start as destructive.
        assert!(report.tools.iter().all(|t| t.risk_tier == "destructive"));

        // 4. Operator promotes search_docs to Allow Read and denies drop_table.
        panel.servers[0].set_tool_read_allowed("search_docs");
        panel.servers[0].set_tool_denied("drop_table");

        // 5. build_enabled_attachments resolves keyring token for HTTP server + policies for stdio.
        let attachments = panel
            .build_enabled_attachments(15)
            .expect("build attachments");
        assert_eq!(attachments.len(), 2);
        assert_eq!(attachments[0].allow_read_tools, vec!["search_docs"]);
        assert_eq!(attachments[0].deny_tools, vec!["drop_table"]);
        assert_eq!(
            attachments[1].bearer_token.as_deref(),
            Some("ghp_super_secret_token")
        );

        assert!(panel.delete_bearer_from_keyring(1).unwrap());
        let attachments_after = panel
            .build_enabled_attachments(15)
            .expect("build after delete");
        assert_eq!(attachments_after[1].bearer_token, None);

        let _ = fs::remove_dir_all(&tmp);
    }
}
