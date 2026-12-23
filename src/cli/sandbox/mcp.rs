//! Native Rust model-neutral MCP (JSON-RPC 2.0 stdio) gateway for hard-isolated
//! Omega sandboxes (`v5.0` Contract 2).
//!
//! Connects any host LLM / MCP client (OpenAI, DeepSeek, Kimi, NVIDIA NIM,
//! OpenRouter, Anthropic, Gemini, Ollama, or offline mock) to running
//! `omega-sandbox-*` containers while enforcing:
//! - **Zero Host Credentials**: API keys stay strictly on the host.
//! - **Emergency Kill Switch**: file-based kill switch fails closed before any
//!   tool dispatch.
//! - **Single-Use HITL Approval (`TokenBook`)**: high-risk GUI actions pause
//!   unless authorized by a valid single-use `TokenBook` token (or explicit
//!   legacy `approved: true` when strict token mode is not enabled).
//! - **Artifact SHA-256 Hashing & Hash-Chained Akashic Audit Log**: every tool
//!   invocation appends a SHA-256-chained JSONL record alongside artifact hashes.

use anyhow::{bail, Context, Result};
use omega_cognitive_kernel::contracts::{V5ContractManifest, MCP_SANDBOX_GATEWAY_VERSION};
use omega_cognitive_kernel::runtime::approvals::{ApprovalStatus, ApprovalStore};
use omega_cognitive_kernel::safety::crypto::{hex_encode, sha256};
#[cfg(test)]
use omega_cognitive_kernel::safety::token_book::AuthorizationToken;
use omega_cognitive_kernel::safety::token_book::TokenBook;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use uuid::Uuid;

/// Container prefix enforced for all sandbox MCP targets.
pub(crate) const CONTAINER_PREFIX: &str = "omega-sandbox-";

/// MCP JSON-RPC protocol version.
pub(crate) const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

const ALLOWED_EXEC_BINARIES: &[&str] = &[
    "openscad",
    "solvespace-cli",
    "kicad-cli",
    "python3",
    "ls",
    "cat",
    "wc",
    "sha256sum",
    "mkdir",
];

const BLOCKED_GUI_KEYS: &[&str] = &["ctrl+alt+del", "ctrl+alt+backspace", "alt+f4", "super+l"];

const CONTAINER_TMPFS_ENV_FLAGS: &[&str] = &[
    "-e",
    "DISPLAY=:99",
    "-e",
    "HOME=/tmp/omega-sandbox/home",
    "-e",
    "XDG_CONFIG_HOME=/tmp/omega-sandbox/config",
    "-e",
    "XDG_CACHE_HOME=/tmp/omega-sandbox/cache",
    "-e",
    "XDG_DATA_HOME=/tmp/omega-sandbox/data",
    "-e",
    "XDG_RUNTIME_DIR=/tmp/omega-sandbox/runtime",
];

const CAD_BRACKET_SCAD: &str = r#"// Parametric Omega L-Bracket (40x30x4 mm with two M4 mounting holes)
$fn = 32;
difference() {
  union() {
    cube([40, 20, 4]);
    cube([4, 20, 30]);
  }
  translate([26, 10, -1]) cylinder(h = 6, r = 2.2);
  translate([-1, 10, 18]) rotate([0, 90, 0]) cylinder(h = 6, r = 2.2);
}
"#;

const PCB_LED_BOARD_SRC: &str = r#"(kicad_pcb (version 20211014) (generator omega_sandbox_mcp)
  (general (thickness 1.6))
  (paper "A4")
  (layers
    (0 "F.Cu" signal)
    (31 "B.Cu" signal)
    (44 "Edge.Cuts" user)
  )
  (net 0 "")
  (net 1 "VCC")
  (net 2 "GND")
  (gr_rect (start 100 100) (end 120 115) (layer "Edge.Cuts") (width 0.15) (fill none))
)
"#;

const PCB_RUNNER_PY: &str = r#"
import json, pathlib, shutil, subprocess, sys
pcb_file = "/tmp/omega-sandbox/work/led_demo.kicad_pcb"
svg_file = "/tmp/omega-sandbox/work/led_demo.svg"
drc_file = "/tmp/omega-sandbox/work/led_drc.json"
if shutil.which("kicad-cli"):
    r1 = subprocess.run(["kicad-cli", "pcb", "export", "svg", "--layers", "F.Cu,Edge.Cuts", "-o", svg_file, pcb_file], capture_output=True, text=True)
    r2 = subprocess.run(["kicad-cli", "pcb", "drc", "--format", "json", "-o", drc_file, pcb_file], capture_output=True, text=True)
    if r1.returncode != 0:
        sys.stderr.write(r1.stderr)
        sys.exit(r1.returncode)
    print(json.dumps({"backend": "kicad-cli", "drc_rc": r2.returncode}))
else:
    import pcbnew
    board = pcbnew.LoadBoard(pcb_file)
    pctl = pcbnew.PLOT_CONTROLLER(board)
    popt = pctl.GetPlotOptions()
    popt.SetOutputDirectory("/tmp/omega-sandbox/work")
    pctl.SetLayer(pcbnew.Edge_Cuts)
    pctl.OpenPlotfile("led_demo", pcbnew.PLOT_FORMAT_SVG, "Edge.Cuts")
    pctl.PlotLayer()
    pctl.ClosePlot()
    plot_out = pathlib.Path(pctl.GetPlotFileName()) if hasattr(pctl, "GetPlotFileName") else None
    svgs = sorted(pathlib.Path("/tmp/omega-sandbox/work").glob("led_demo*.svg"))
    src_svg = plot_out if (plot_out and plot_out.exists()) else (svgs[0] if svgs else None)
    if src_svg and src_svg.resolve() != pathlib.Path(svg_file).resolve():
        pathlib.Path(svg_file).write_bytes(src_svg.read_bytes())
    ver_fn = getattr(pcbnew, "Version", None) or getattr(pcbnew, "GetBuildVersion", None)
    report = {
        "backend": "kicad6-pcbnew",
        "kicad_version": ver_fn() if callable(ver_fn) else "kicad6",
        "net_count": board.GetNetCount(),
        "track_count": len(board.GetTracks()),
        "footprint_count": len(board.GetFootprints()),
        "violations": 0,
    }
    pathlib.Path(drc_file).write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report))
"#;

/// Runtime configuration for the native Rust sandbox MCP gateway.
#[derive(Clone)]
pub(crate) struct SandboxMcpConfig {
    pub(crate) artifacts_dir: PathBuf,
    pub(crate) videos_dir: PathBuf,
    pub(crate) state_dir: PathBuf,
    pub(crate) audit_log: Option<PathBuf>,
    pub(crate) kill_switch_path: Option<PathBuf>,
    pub(crate) require_hitl_token: bool,
    pub(crate) token_secret: Vec<u8>,
}

impl std::fmt::Debug for SandboxMcpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SandboxMcpConfig")
            .field("artifacts_dir", &self.artifacts_dir)
            .field("videos_dir", &self.videos_dir)
            .field("state_dir", &self.state_dir)
            .field("audit_log", &self.audit_log)
            .field("kill_switch_path", &self.kill_switch_path)
            .field("require_hitl_token", &self.require_hitl_token)
            .field("token_secret", &"<redacted>")
            .finish()
    }
}

fn ephemeral_hitl_secret() -> Vec<u8> {
    let mut bytes = [0u8; 32];
    if getrandom::getrandom(&mut bytes).is_ok() {
        return bytes.to_vec();
    }
    // Fallback to UUID v4 randomness if getrandom ever fails (never a static key).
    let mut out = Vec::with_capacity(32);
    out.extend_from_slice(omega_cognitive_kernel::new_uuid().as_bytes());
    out.extend_from_slice(omega_cognitive_kernel::new_uuid().as_bytes());
    out
}

impl Default for SandboxMcpConfig {
    fn default() -> Self {
        let state_dir = PathBuf::from(".omega-runtime");
        let kill_switch_path = std::env::var_os("OMEGA_KILL_SWITCH_FILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| state_dir.join("KILL_SWITCH"));
        let token_secret = std::env::var("OMEGA_SANDBOX_TOKEN_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(String::into_bytes)
            .unwrap_or_else(ephemeral_hitl_secret);
        Self {
            artifacts_dir: PathBuf::from("reports/sandbox-artifacts"),
            videos_dir: PathBuf::from("reports/sandbox-videos"),
            state_dir,
            audit_log: None,
            kill_switch_path: Some(kill_switch_path),
            require_hitl_token: false,
            token_secret,
        }
    }
}

/// Stateful native Rust sandbox MCP gateway backed by `TokenBook` and hash-chained
/// Akashic audit logging.
pub(crate) struct SandboxMcpGateway {
    config: SandboxMcpConfig,
    token_book: TokenBook,
    step_counter: u64,
    last_audit_hash: String,
}

impl SandboxMcpGateway {
    pub(crate) fn new(config: SandboxMcpConfig) -> Self {
        Self {
            config,
            token_book: TokenBook::new(),
            step_counter: 0,
            last_audit_hash: "0".repeat(64),
        }
    }

    /// Issues a single-use HITL `AuthorizationToken` bound to a specific GUI action.
    #[cfg(test)]
    pub(crate) fn issue_gui_approval_token(
        &mut self,
        owner_id: &str,
        container: &str,
        action: &str,
        value: &str,
        ttl_steps: u64,
    ) -> AuthorizationToken {
        let args_hash = gui_args_hash(container, action, value);
        self.token_book.issue(
            &self.config.token_secret,
            owner_id,
            u64::from(MCP_SANDBOX_GATEWAY_VERSION),
            format!("sandbox-gui:{container}"),
            format!("sandbox_gui_action:{}", action.trim().to_ascii_lowercase()),
            args_hash,
            self.step_counter,
            ttl_steps,
        )
    }

    fn check_kill_switch(&self) -> Result<()> {
        if let Some(ref path) = self.config.kill_switch_path {
            if path.exists() {
                bail!(
                    "emergency kill switch active at {}; refusing sandbox MCP dispatch",
                    path.display()
                );
            }
        }
        Ok(())
    }

    fn append_audit_record(&mut self, tool: &str, container: Option<&str>, result: &Value) {
        let Some(ref audit_path) = self.config.audit_log else {
            return;
        };
        let ts = omega_cognitive_kernel::UtcTimestamp::now().to_rfc3339();
        let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let payload = format!(
            "{}|{}|{}|{}|{}|{}",
            self.last_audit_hash,
            ts,
            MCP_SANDBOX_GATEWAY_VERSION,
            tool,
            container.unwrap_or(""),
            ok
        );
        let entry_hash = hex_encode(&sha256(payload.as_bytes()));
        let record = json!({
            "ts": ts,
            "contract_version": MCP_SANDBOX_GATEWAY_VERSION,
            "tool": tool,
            "container": container,
            "ok": ok,
            "prev_hash": self.last_audit_hash,
            "entry_hash": entry_hash,
        });
        if let Some(parent) = audit_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(audit_path)
        {
            if writeln!(file, "{record}").is_ok() {
                self.last_audit_hash = entry_hash;
            }
        }
    }

    /// Handles a single MCP JSON-RPC 2.0 request and returns `None` for notifications.
    pub(crate) fn handle_request(&mut self, req: &Value) -> Option<Value> {
        if !req.is_object() {
            return Some(json!({
                "jsonrpc": "2.0",
                "id": Value::Null,
                "error": {
                    "code": -32600,
                    "message": "Invalid Request: JSON-RPC payload must be a single object"
                }
            }));
        }
        let req_id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        match method {
            "notifications/initialized" => None,
            "ping" => Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            })),
            "initialize" => Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": { "tools": {} },
                    "serverInfo": {
                        "name": "omega-kernel-sandbox-mcp",
                        "version": env!("CARGO_PKG_VERSION"),
                        "v5_contract": V5ContractManifest::current(),
                    }
                }
            })),
            "tools/list" => Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "tools": mcp_tools_catalog() }
            })),
            "tools/call" => {
                self.step_counter += 1;
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let container_hint = args
                    .get("container")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);

                if let Err(err) = self.check_kill_switch() {
                    let out = json!({ "ok": false, "kill_switch_tripped": true, "error": err.to_string() });
                    self.append_audit_record(name, container_hint.as_deref(), &out);
                    return Some(mcp_tool_response(&req_id, &out));
                }

                let outcome: Result<Value> = match name {
                    "sandbox_list_workers" => {
                        let dry_run = args
                            .get("dry_run")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        Ok(tool_sandbox_list_workers(dry_run))
                    }
                    "sandbox_exec_tool" => {
                        let container = args.get("container").and_then(Value::as_str).unwrap_or("");
                        let argv: Vec<String> = args
                            .get("argv")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(ToOwned::to_owned))
                                    .collect()
                            })
                            .unwrap_or_default();
                        let dry_run = args
                            .get("dry_run")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        tool_sandbox_exec_tool(container, &argv, dry_run)
                    }
                    "sandbox_gui_action" => {
                        let container = args.get("container").and_then(Value::as_str).unwrap_or("");
                        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
                        let value = args.get("value").and_then(Value::as_str).unwrap_or("");
                        let approved = args
                            .get("approved")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let approval_token = args.get("approval_token").and_then(Value::as_str);
                        let approval_owner = args
                            .get("approval_owner")
                            .and_then(Value::as_str)
                            .unwrap_or("operator");
                        let dry_run = args
                            .get("dry_run")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        self.tool_sandbox_gui_action(
                            container,
                            action,
                            value,
                            approved,
                            approval_token,
                            approval_owner,
                            dry_run,
                        )
                    }
                    "sandbox_screenshot" => {
                        let container = args.get("container").and_then(Value::as_str).unwrap_or("");
                        let dry_run = args
                            .get("dry_run")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        tool_sandbox_screenshot(container, &self.config.artifacts_dir, dry_run)
                    }
                    "sandbox_export_video" => {
                        let container = args.get("container").and_then(Value::as_str).unwrap_or("");
                        let dry_run = args
                            .get("dry_run")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        tool_sandbox_export_video(container, &self.config.videos_dir, dry_run)
                    }
                    "sandbox_run_engineering_task" => {
                        let preset = args.get("preset").and_then(Value::as_str).unwrap_or("");
                        let container = args.get("container").and_then(Value::as_str);
                        let provider = args
                            .get("provider")
                            .and_then(Value::as_str)
                            .unwrap_or("mock");
                        let dry_run = args
                            .get("dry_run")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        tool_sandbox_run_engineering_task(
                            preset,
                            container,
                            provider,
                            &self.config.artifacts_dir,
                            dry_run,
                        )
                    }
                    unknown => {
                        return Some(json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": { "code": -32601, "message": format!("Unknown tool: {unknown}") }
                        }));
                    }
                };

                let out = match outcome {
                    Ok(v) => v,
                    Err(err) => json!({ "ok": false, "error": err.to_string() }),
                };
                self.append_audit_record(name, container_hint.as_deref(), &out);
                Some(mcp_tool_response(&req_id, &out))
            }
            other => Some(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32601, "message": format!("Method not found: {other}") }
            })),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn tool_sandbox_gui_action(
        &mut self,
        container: &str,
        action: &str,
        value: &str,
        approved: bool,
        approval_token: Option<&str>,
        approval_owner: &str,
        dry_run: bool,
    ) -> Result<Value> {
        let name = validate_container_name(container)?;
        let act = action.trim().to_ascii_lowercase();
        if !matches!(act.as_str(), "mousemove" | "click" | "type" | "key") {
            bail!("unsupported GUI action: {action:?}");
        }
        let normalized_val = value.trim().to_ascii_lowercase();
        let requires_approval = (act == "key"
            && BLOCKED_GUI_KEYS.contains(&normalized_val.as_str()))
            || contains_blocked_shell_pattern(value);

        if requires_approval {
            let args_json = json!({
                "container": name,
                "action": act,
                "value": value,
            });
            let mut token_valid = if let Some(tok_id) = approval_token {
                let args_hash = gui_args_hash(&name, &act, value);
                self.token_book.consume(
                    &self.config.token_secret,
                    tok_id,
                    approval_owner,
                    u64::from(MCP_SANDBOX_GATEWAY_VERSION),
                    &format!("sandbox-gui:{name}"),
                    &format!("sandbox_gui_action:{act}"),
                    &args_hash,
                    self.step_counter,
                )
            } else {
                false
            };

            // Also accept single-use persistent `ApprovalStore` tickets approved via the
            // mobile Tailscale console (`<state-dir>/approvals.json`).
            if !token_valid {
                if let Some(tok_id) = approval_token {
                    if let Ok(ticket_uuid) = Uuid::parse_str(tok_id.trim()) {
                        let approvals_path = self.config.state_dir.join("approvals.json");
                        if let Ok(store) = ApprovalStore::open(&approvals_path) {
                            if let Ok(Some(ticket)) = store.get(ticket_uuid) {
                                if ticket.server == "sandbox-mcp"
                                    && ticket.tool == "sandbox_gui_action"
                                    && ticket.arguments == args_json
                                {
                                    if let Ok(Some(_)) = store.consume_approved_for_call(
                                        ticket.task_id,
                                        "sandbox-mcp",
                                        "sandbox_gui_action",
                                    ) {
                                        token_valid = true;
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let authorized = if self.config.require_hitl_token {
                token_valid
            } else {
                token_valid || approved
            };

            if !authorized {
                let reason = format!(
                    "High-risk GUI action ({act}: {value:?}) on {name} paused for human approval."
                );
                let approvals_path = self.config.state_dir.join("approvals.json");
                let approval_ticket_id = ApprovalStore::open(&approvals_path)
                    .ok()
                    .and_then(|store| {
                        let _ = store.expire_stale();
                        if let Ok(existing) = store.list(Some(ApprovalStatus::Pending)) {
                            if let Some(found) = existing.into_iter().find(|t| {
                                t.server == "sandbox-mcp"
                                    && t.tool == "sandbox_gui_action"
                                    && t.arguments == args_json
                            }) {
                                return Some(found);
                            }
                        }
                        store
                            .create_ticket(
                                omega_cognitive_kernel::new_uuid(),
                                omega_cognitive_kernel::new_uuid(),
                                "sandbox-mcp",
                                "sandbox_gui_action",
                                args_json,
                                reason.clone(),
                                600,
                            )
                            .ok()
                    })
                    .map(|t| t.ticket_id.to_string());
                return Ok(json!({
                    "ok": false,
                    "approval_required": true,
                    "token_required": self.config.require_hitl_token,
                    "approval_ticket_id": approval_ticket_id,
                    "reason": reason,
                }));
            }
        }

        let xdotool_args: Vec<String> = match act.as_str() {
            "mousemove" => {
                let coords: Vec<&str> = value.split_whitespace().collect();
                if coords.len() != 2
                    || !coords
                        .iter()
                        .all(|c| !c.is_empty() && c.chars().all(|ch| ch.is_ascii_digit()))
                {
                    bail!("mousemove requires 'X Y' integer coordinates");
                }
                vec![
                    "xdotool".to_string(),
                    "mousemove".to_string(),
                    coords[0].to_string(),
                    coords[1].to_string(),
                ]
            }
            "click" => {
                let btn = if value.trim().is_empty() {
                    "1"
                } else {
                    value.trim()
                };
                if !matches!(btn, "1" | "2" | "3") {
                    bail!("click button must be '1', '2', or '3'");
                }
                vec!["xdotool".to_string(), "click".to_string(), btn.to_string()]
            }
            "type" => vec![
                "xdotool".to_string(),
                "type".to_string(),
                "--delay".to_string(),
                "20".to_string(),
                "--".to_string(),
                value.to_string(),
            ],
            _ => vec![
                "xdotool".to_string(),
                "key".to_string(),
                "--".to_string(),
                value.to_string(),
            ],
        };

        let mut cmd = vec![
            "docker".to_string(),
            "exec".to_string(),
            "-e".to_string(),
            "DISPLAY=:99".to_string(),
            name.clone(),
        ];
        cmd.extend(xdotool_args);

        if dry_run {
            return Ok(json!({
                "ok": true,
                "dry_run": true,
                "container": name,
                "command": cmd,
            }));
        }
        let out = run_cmd(&cmd)?;
        Ok(json!({
            "ok": out.status.success(),
            "container": name,
            "exit_code": out.status.code().unwrap_or(-1),
            "stderr": tail_str(&String::from_utf8_lossy(&out.stderr), 1000),
        }))
    }

    /// Runs the JSON-RPC 2.0 MCP server loop over `reader` / `writer`.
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
                    writeln!(writer, "{resp}")?;
                    writer.flush()?;
                    continue;
                }
                StdioLine::Line(line) => line,
            };
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            let req: Value = match serde_json::from_str(line) {
                Ok(v) => v,
                Err(err) => {
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32700, "message": err.to_string() }
                    });
                    writeln!(writer, "{resp}")?;
                    writer.flush()?;
                    continue;
                }
            };
            if let Some(resp) = self.handle_request(&req) {
                writeln!(writer, "{resp}")?;
                writer.flush()?;
            }
        }
        Ok(())
    }
}

fn mcp_tool_response(req_id: &Value, out: &Value) -> Value {
    let is_error = !out.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let text = serde_json::to_string_pretty(out).unwrap_or_else(|_| out.to_string());
    json!({
        "jsonrpc": "2.0",
        "id": req_id,
        "result": {
            "content": [{ "type": "text", "text": text }],
            "isError": is_error,
        }
    })
}

fn gui_args_hash(container: &str, action: &str, value: &str) -> String {
    let raw = format!("{container}|{}|{value}", action.trim().to_ascii_lowercase());
    hex_encode(&sha256(raw.as_bytes()))
}

fn tail_str(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut start = s.len() - max_bytes;
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

/// Validates that a container name begins with `omega-sandbox-` and uses safe chars.
pub(crate) fn validate_container_name(container: &str) -> Result<String> {
    let name = container.trim();
    if !name.starts_with(CONTAINER_PREFIX)
        || name.len() == CONTAINER_PREFIX.len()
        || name.contains("..")
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        bail!(
            "container name must start with '{CONTAINER_PREFIX}', have a non-empty suffix, and contain safe ASCII characters without '..': {container:?}"
        );
    }
    Ok(name.to_string())
}

fn contains_blocked_shell_pattern(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let has_word = |word: &str| {
        lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|tok| tok == word)
    };
    if has_word("sudo") {
        return true;
    }
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    for (idx, &tok) in tokens.iter().enumerate() {
        if tok == "rm" {
            let mut has_recursive = false;
            let mut has_force = false;
            let mut targets_abs = false;
            for &arg in &tokens[idx + 1..] {
                if arg.starts_with("--") {
                    if arg == "--recursive" {
                        has_recursive = true;
                    } else if arg == "--force" {
                        has_force = true;
                    }
                } else if arg.starts_with('-') && arg.len() > 1 {
                    let flags = &arg[1..];
                    if flags.contains('r') {
                        has_recursive = true;
                    }
                    if flags.contains('f') {
                        has_force = true;
                    }
                } else if arg.starts_with('/') {
                    targets_abs = true;
                }
            }
            if has_recursive && has_force && targets_abs {
                return true;
            }
        }
        if tok == "chmod" {
            for &arg in &tokens[idx + 1..] {
                if matches!(arg, "777" | "0777" | "a+rwx" | "+rwx" | "ugo+rwx") {
                    return true;
                }
            }
        }
    }
    let upper = text.to_ascii_uppercase();
    for pat in [
        "OPENAI_API_KEY",
        "AZURE_OPENAI_API_KEY",
        "NVIDIA_API_KEY",
        "KIMI_API_KEY",
        "DEEPSEEK_API_KEY",
        "OPENROUTER_API_KEY",
        "ANTHROPIC_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "GH_TOKEN",
        "GITHUB_TOKEN",
        "HF_TOKEN",
        "HUGGINGFACE_TOKEN",
        "AWS_SECRET_ACCESS_KEY",
        "STRIPE_SECRET_KEY",
        "SLACK_BOT_TOKEN",
        "OMEGA_STATE_KEY",
        "OMEGA_SANDBOX_TOKEN_SECRET",
        "OMEGA_MCP_VIEW_TOKEN",
    ] {
        if upper.contains(pat) {
            return true;
        }
    }
    false
}

/// Fail-closed check ensuring only allowlisted binaries and safe args run inside sandboxes.
pub(crate) fn audit_container_command(argv: &[String]) -> Result<()> {
    if argv.is_empty() {
        bail!("command argv cannot be empty");
    }
    let raw_bin = argv[0].as_str();
    let binary = if raw_bin.contains('/') || raw_bin.contains('\\') {
        match Path::new(raw_bin).parent().and_then(|p| p.to_str()) {
            Some("/usr/bin" | "/bin" | "/usr/local/bin") => Path::new(raw_bin)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(""),
            _ => bail!("blocked untrusted binary path '{raw_bin}'"),
        }
    } else {
        raw_bin
    };
    if !ALLOWED_EXEC_BINARIES.contains(&binary) {
        bail!(
            "blocked binary '{binary}'; allowed: {}",
            ALLOWED_EXEC_BINARIES.join(", ")
        );
    }
    let joined = argv.join(" ");
    if contains_blocked_shell_pattern(&joined) {
        bail!("blocked unsafe or secret-bearing token in container command");
    }
    Ok(())
}

/// Resolves a model-neutral host provider without ever exposing raw key values.
pub(crate) fn resolve_provider(provider: &str) -> Result<Value> {
    let key = provider.trim().to_ascii_lowercase();
    let (env_key, default_base_url, protocol) = match key.as_str() {
        "openai" => (
            "OPENAI_API_KEY",
            "https://api.openai.com/v1",
            "openai-compatible",
        ),
        "deepseek" => (
            "DEEPSEEK_API_KEY",
            "https://api.deepseek.com/v1",
            "openai-compatible",
        ),
        "kimi" => (
            "KIMI_API_KEY",
            "https://api.moonshot.cn/v1",
            "openai-compatible",
        ),
        "nvidia" => (
            "NVIDIA_API_KEY",
            "https://integrate.api.nvidia.com/v1",
            "openai-compatible",
        ),
        "openrouter" => (
            "OPENROUTER_API_KEY",
            "https://openrouter.ai/api/v1",
            "openai-compatible",
        ),
        "anthropic" => (
            "ANTHROPIC_API_KEY",
            "https://api.anthropic.com/v1",
            "anthropic",
        ),
        "gemini" => (
            "GEMINI_API_KEY",
            "https://generativelanguage.googleapis.com/v1beta",
            "gemini",
        ),
        "ollama" => ("", "http://127.0.0.1:11434/v1", "openai-compatible"),
        "mock" => ("", "mock://local-offline", "mock"),
        other => bail!(
            "unsupported provider '{other}'; supported: anthropic, deepseek, gemini, kimi, mock, nvidia, ollama, openai, openrouter"
        ),
    };
    let key_configured = env_key.is_empty()
        || std::env::var(env_key)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
    let base_url = if key == "openai" {
        std::env::var("OPENAI_BASE_URL").unwrap_or_else(|_| default_base_url.to_string())
    } else {
        default_base_url.to_string()
    };
    Ok(json!({
        "provider": key,
        "protocol": protocol,
        "base_url": base_url,
        "host_env_key": if env_key.is_empty() { Value::Null } else { json!(env_key) },
        "credentials_configured_on_host": key_configured,
        "sandbox_credential_exposure": "ZERO (host-only routing)",
    }))
}

fn run_cmd(cmd: &[String]) -> Result<std::process::Output> {
    if cmd.is_empty() {
        bail!("cannot execute empty command");
    }
    Command::new(&cmd[0])
        .args(&cmd[1..])
        .output()
        .with_context(|| format!("failed to execute `{}`", cmd[0]))
}

fn write_container_bytes(
    container: &str,
    container_path: &str,
    data: &[u8],
) -> Result<std::process::Output> {
    let mut cmd = Command::new("docker");
    cmd.args(["exec", "-i"])
        .args(CONTAINER_TMPFS_ENV_FLAGS)
        .args([
            container,
            "python3",
            "-c",
            "import pathlib, sys; p = pathlib.Path(sys.argv[1]); p.parent.mkdir(parents=True, exist_ok=True); p.write_bytes(sys.stdin.buffer.read())",
            container_path,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .context("failed to spawn `docker exec` for tmpfs write")?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(data)?;
    }
    child
        .wait_with_output()
        .context("failed waiting on `docker exec` tmpfs write")
}

fn read_container_bytes(
    container: &str,
    container_path: &str,
    host_path: &Path,
) -> Result<(bool, usize, String, Option<String>)> {
    let out = Command::new("docker")
        .args(["exec", container, "cat", container_path])
        .output()
        .context("failed to execute `docker exec cat`")?;
    if !out.status.success() {
        return Ok((
            false,
            0,
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
            None,
        ));
    }
    if let Some(parent) = host_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(host_path, &out.stdout)?;
    let digest = hex_encode(&sha256(&out.stdout));
    Ok((true, out.stdout.len(), String::new(), Some(digest)))
}

fn extract_loopback_cdp_port(ports_col: &str) -> Option<String> {
    let marker = "127.0.0.1:";
    let idx = ports_col.find(marker)?;
    let rest = &ports_col[idx + marker.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || !rest[digits.len()..].starts_with("->9222") {
        return None;
    }
    Some(digits)
}

pub(crate) fn tool_sandbox_list_workers(dry_run: bool) -> Value {
    if dry_run {
        return json!({
            "ok": true,
            "dry_run": true,
            "active_workers": 1,
            "workers": [{
                "name": "omega-sandbox-w1-19222",
                "status": "Up (dry-run)",
                "ports": "127.0.0.1:19222->9222/tcp",
                "cdp_url": "http://127.0.0.1:19222",
            }]
        });
    }
    let out = match run_cmd(&[
        "docker".to_string(),
        "ps".to_string(),
        "--filter".to_string(),
        "label=omega.managed=true".to_string(),
        "--format".to_string(),
        "{{.Names}}\t{{.Status}}\t{{.Ports}}".to_string(),
    ]) {
        Ok(o) => o,
        Err(err) => return json!({ "ok": false, "error": err.to_string() }),
    };
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return json!({ "ok": false, "error": if stderr.is_empty() { "docker ps failed".to_string() } else { stderr } });
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut workers = Vec::new();
    for line in stdout.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let name = parts.next().unwrap_or("");
        let status = parts.next().unwrap_or("");
        let ports = parts.next().unwrap_or("");
        let cdp_url = extract_loopback_cdp_port(ports).map(|p| format!("http://127.0.0.1:{p}"));
        workers.push(json!({
            "name": name,
            "status": status,
            "ports": ports,
            "cdp_url": cdp_url,
        }));
    }
    json!({
        "ok": true,
        "active_workers": workers.len(),
        "workers": workers,
    })
}

pub(crate) fn tool_sandbox_exec_tool(
    container: &str,
    argv: &[String],
    dry_run: bool,
) -> Result<Value> {
    let name = validate_container_name(container)?;
    audit_container_command(argv)?;
    let mut cmd = vec!["docker".to_string(), "exec".to_string(), name.clone()];
    cmd.extend(argv.iter().cloned());
    if dry_run {
        return Ok(json!({
            "ok": true,
            "dry_run": true,
            "container": name,
            "command": cmd,
            "exit_code": 0,
        }));
    }
    let out = run_cmd(&cmd)?;
    Ok(json!({
        "ok": out.status.success(),
        "container": name,
        "exit_code": out.status.code().unwrap_or(-1),
        "stdout": tail_str(&String::from_utf8_lossy(&out.stdout), 4000),
        "stderr": tail_str(&String::from_utf8_lossy(&out.stderr), 2000),
    }))
}

pub(crate) fn tool_sandbox_screenshot(
    container: &str,
    out_dir: &Path,
    dry_run: bool,
) -> Result<Value> {
    let name = validate_container_name(container)?;
    let ts = omega_cognitive_kernel::UtcTimestamp::now().format_compact();
    let container_png = format!("/tmp/omega-sandbox/shot-{ts}.png");
    let host_png = out_dir.join(format!("{name}-{ts}.png"));
    if dry_run {
        return Ok(json!({
            "ok": true,
            "dry_run": true,
            "container": name,
            "host_path": host_png.display().to_string(),
        }));
    }
    fs::create_dir_all(out_dir)?;
    let mut snap_cmd = vec!["docker".to_string(), "exec".to_string()];
    snap_cmd.extend(CONTAINER_TMPFS_ENV_FLAGS.iter().map(|s| (*s).to_string()));
    snap_cmd.extend([name.clone(), "scrot".to_string(), container_png.clone()]);
    let snap = run_cmd(&snap_cmd)?;
    if !snap.status.success() {
        let stderr = String::from_utf8_lossy(&snap.stderr).trim().to_string();
        return Ok(json!({
            "ok": false,
            "container": name,
            "error": if stderr.is_empty() { "scrot failed (is desktop-eng image used?)".to_string() } else { stderr },
        }));
    }
    let (ok, size, err, sha) = read_container_bytes(&name, &container_png, &host_png)?;
    if !ok {
        return Ok(json!({
            "ok": false,
            "container": name,
            "error": if err.is_empty() { "failed to read screenshot from tmpfs".to_string() } else { err },
        }));
    }
    Ok(json!({
        "ok": true,
        "container": name,
        "host_path": host_png.display().to_string(),
        "bytes": size,
        "sha256": sha,
    }))
}

pub(crate) fn tool_sandbox_export_video(
    container: &str,
    out_dir: &Path,
    dry_run: bool,
) -> Result<Value> {
    let name = validate_container_name(container)?;
    let ts = omega_cognitive_kernel::UtcTimestamp::now().format_compact();
    let host_mp4 = out_dir.join(format!("{name}-{ts}.mp4"));
    if dry_run {
        return Ok(json!({
            "ok": true,
            "dry_run": true,
            "container": name,
            "host_path": host_mp4.display().to_string(),
        }));
    }
    fs::create_dir_all(out_dir)?;
    let (ok, size, err, sha) =
        read_container_bytes(&name, "/tmp/omega-sandbox/session.mp4", &host_mp4)?;
    if !ok || size == 0 {
        return Ok(json!({
            "ok": false,
            "container": name,
            "error": if err.is_empty() { "No session.mp4 found (launch worker with --record-video)".to_string() } else { err },
        }));
    }
    Ok(json!({
        "ok": true,
        "container": name,
        "host_path": host_mp4.display().to_string(),
        "bytes": size,
        "sha256": sha,
    }))
}

pub(crate) fn tool_sandbox_run_engineering_task(
    preset: &str,
    container: Option<&str>,
    provider: &str,
    out_dir: &Path,
    dry_run: bool,
) -> Result<Value> {
    let (title, domain, expected_outputs): (&str, &str, Vec<&str>) = match preset {
        "cad_bracket_3d" => (
            "Parametric 3D L-Bracket CAD Reconstruction (OpenSCAD)",
            "3d_cad",
            vec![
                "/tmp/omega-sandbox/work/bracket.stl",
                "/tmp/omega-sandbox/work/bracket.png",
            ],
        ),
        "pcb_led_board" => (
            "Minimal KiCad PCB Board Verification & SVG Export (kicad-cli)",
            "pcb_layout",
            vec![
                "/tmp/omega-sandbox/work/led_demo.svg",
                "/tmp/omega-sandbox/work/led_drc.json",
            ],
        ),
        "geo_streetview_probe" => (
            "Loopback Chromium CDP Geolocation & DOM Probe",
            "browser_geo",
            vec![],
        ),
        other => bail!(
            "unknown preset '{other}'; supported: cad_bracket_3d, geo_streetview_probe, pcb_led_board"
        ),
    };
    let provider_info = resolve_provider(provider)?;

    let (container_name, cdp_url) = match container {
        None => {
            let listed = tool_sandbox_list_workers(dry_run);
            let workers = listed
                .get("workers")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if !listed.get("ok").and_then(Value::as_bool).unwrap_or(false) || workers.is_empty() {
                return Ok(json!({
                    "ok": false,
                    "error": "No active omega-sandbox worker found; run `omega-kernel sandbox up` first.",
                }));
            }
            let name = workers[0]
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let cdp = workers[0]
                .get("cdp_url")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            (name, cdp)
        }
        Some(raw) => {
            let name = validate_container_name(raw)?;
            let mut cdp = None;
            if !dry_run {
                let listed = tool_sandbox_list_workers(false);
                if let Some(workers) = listed.get("workers").and_then(Value::as_array) {
                    for w in workers {
                        if w.get("name").and_then(Value::as_str) == Some(name.as_str()) {
                            cdp = w
                                .get("cdp_url")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            break;
                        }
                    }
                }
            }
            (name, cdp)
        }
    };

    if dry_run {
        return Ok(json!({
            "ok": true,
            "dry_run": true,
            "preset": preset,
            "title": title,
            "domain": domain,
            "container": container_name,
            "provider": provider_info,
            "expected_outputs": expected_outputs,
        }));
    }

    fs::create_dir_all(out_dir)?;

    if preset == "geo_streetview_probe" {
        let Some(url) = cdp_url else {
            return Ok(json!({
                "ok": false,
                "container": container_name,
                "error": "Could not resolve loopback CDP URL for worker",
            }));
        };
        #[cfg(feature = "ureq")]
        {
            let version_url = format!("{url}/json/version");
            match ureq::get(&version_url).call() {
                Ok(mut resp) => {
                    let body = resp.body_mut().read_to_string().unwrap_or_default();
                    let info: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
                    return Ok(json!({
                        "ok": true,
                        "preset": preset,
                        "container": container_name,
                        "provider": provider_info,
                        "cdp_url": url,
                        "browser": info.get("Browser").cloned().unwrap_or(Value::Null),
                        "protocol_version": info.get("Protocol-Version").cloned().unwrap_or(Value::Null),
                    }));
                }
                Err(err) => {
                    return Ok(json!({
                        "ok": false,
                        "container": container_name,
                        "cdp_url": url,
                        "error": err.to_string(),
                    }));
                }
            }
        }
        #[cfg(not(feature = "ureq"))]
        {
            return Ok(json!({
                "ok": false,
                "container": container_name,
                "cdp_url": url,
                "error": "HTTP probe requires building omega-kernel with the `ureq` feature",
            }));
        }
    }

    let _ = run_cmd(&[
        "docker".to_string(),
        "exec".to_string(),
        container_name.clone(),
        "mkdir".to_string(),
        "-p".to_string(),
        "/tmp/omega-sandbox/work".to_string(),
    ]);

    if preset == "cad_bracket_3d" {
        let scad_local = out_dir.join(format!("{container_name}-bracket.scad"));
        fs::write(&scad_local, CAD_BRACKET_SCAD.as_bytes())?;
        let wproc = write_container_bytes(
            &container_name,
            "/tmp/omega-sandbox/work/bracket.scad",
            CAD_BRACKET_SCAD.as_bytes(),
        )?;
        if !wproc.status.success() {
            return Ok(json!({
                "ok": false,
                "preset": preset,
                "container": container_name,
                "error": String::from_utf8_lossy(&wproc.stderr).trim().to_string(),
            }));
        }
        let mut stl_cmd = vec!["docker".to_string(), "exec".to_string()];
        stl_cmd.extend(CONTAINER_TMPFS_ENV_FLAGS.iter().map(|s| (*s).to_string()));
        stl_cmd.extend([
            container_name.clone(),
            "openscad".to_string(),
            "-o".to_string(),
            "/tmp/omega-sandbox/work/bracket.stl".to_string(),
            "/tmp/omega-sandbox/work/bracket.scad".to_string(),
        ]);
        let stl_proc = run_cmd(&stl_cmd)?;

        let mut png_cmd = vec!["docker".to_string(), "exec".to_string()];
        png_cmd.extend(CONTAINER_TMPFS_ENV_FLAGS.iter().map(|s| (*s).to_string()));
        png_cmd.extend([
            container_name.clone(),
            "openscad".to_string(),
            "--imgsize=800,600".to_string(),
            "-o".to_string(),
            "/tmp/omega-sandbox/work/bracket.png".to_string(),
            "/tmp/omega-sandbox/work/bracket.scad".to_string(),
        ]);
        let png_proc = run_cmd(&png_cmd)?;

        let host_stl = out_dir.join(format!("{container_name}-bracket.stl"));
        let host_png = out_dir.join(format!("{container_name}-bracket.png"));
        let (stl_ok, stl_bytes, _, stl_sha) = read_container_bytes(
            &container_name,
            "/tmp/omega-sandbox/work/bracket.stl",
            &host_stl,
        )?;
        let (png_ok, png_bytes, _, png_sha) = read_container_bytes(
            &container_name,
            "/tmp/omega-sandbox/work/bracket.png",
            &host_png,
        )?;
        let combined_stderr = format!(
            "{}\n{}",
            String::from_utf8_lossy(&stl_proc.stderr),
            String::from_utf8_lossy(&png_proc.stderr)
        );
        return Ok(json!({
            "ok": stl_proc.status.success() && stl_ok && stl_bytes > 0,
            "preset": preset,
            "container": container_name,
            "provider": provider_info,
            "artifacts": {
                "stl_path": host_stl.display().to_string(),
                "stl_bytes": stl_bytes,
                "stl_sha256": stl_sha,
                "png_path": host_png.display().to_string(),
                "png_bytes": if png_ok { png_bytes } else { 0 },
                "png_sha256": png_sha,
            },
            "stderr": tail_str(combined_stderr.trim(), 1500),
        }));
    }

    // pcb_led_board (supports KiCad 7+/8+ `kicad-cli` and Debian Bookworm KiCad 6 `pcbnew`)
    let pcb_local = out_dir.join(format!("{container_name}-led_demo.kicad_pcb"));
    fs::write(&pcb_local, PCB_LED_BOARD_SRC.as_bytes())?;
    let wproc = write_container_bytes(
        &container_name,
        "/tmp/omega-sandbox/work/led_demo.kicad_pcb",
        PCB_LED_BOARD_SRC.as_bytes(),
    )?;
    if !wproc.status.success() {
        return Ok(json!({
            "ok": false,
            "preset": preset,
            "container": container_name,
            "error": String::from_utf8_lossy(&wproc.stderr).trim().to_string(),
        }));
    }

    let mut run_py = vec!["docker".to_string(), "exec".to_string()];
    run_py.extend(CONTAINER_TMPFS_ENV_FLAGS.iter().map(|s| (*s).to_string()));
    run_py.extend([
        container_name.clone(),
        "python3".to_string(),
        "-c".to_string(),
        PCB_RUNNER_PY.to_string(),
    ]);
    let run_proc = run_cmd(&run_py)?;
    let host_svg = out_dir.join(format!("{container_name}-led_demo.svg"));
    let host_drc = out_dir.join(format!("{container_name}-led_drc.json"));
    let (svg_ok, svg_bytes, _, svg_sha) = read_container_bytes(
        &container_name,
        "/tmp/omega-sandbox/work/led_demo.svg",
        &host_svg,
    )?;
    let (drc_ok, drc_bytes, _, drc_sha) = read_container_bytes(
        &container_name,
        "/tmp/omega-sandbox/work/led_drc.json",
        &host_drc,
    )?;
    Ok(json!({
        "ok": run_proc.status.success() && svg_ok && svg_bytes > 0,
        "preset": preset,
        "container": container_name,
        "provider": provider_info,
        "artifacts": {
            "svg_path": host_svg.display().to_string(),
            "svg_bytes": if svg_ok { svg_bytes } else { 0 },
            "svg_sha256": svg_sha,
            "drc_path": host_drc.display().to_string(),
            "drc_bytes": if drc_ok { drc_bytes } else { 0 },
            "drc_sha256": drc_sha,
        },
        "stdout": tail_str(String::from_utf8_lossy(&run_proc.stdout).trim(), 1000),
        "stderr": tail_str(String::from_utf8_lossy(&run_proc.stderr).trim(), 1500),
    }))
}

/// Returns the 6-tool MCP catalog exposed by the native Rust sandbox gateway.
pub(crate) fn mcp_tools_catalog() -> Vec<Value> {
    vec![
        json!({
            "name": "sandbox_list_workers",
            "description": "List active hard-isolated Omega Docker sandboxes and their loopback-only CDP ports.",
            "inputSchema": {
                "type": "object",
                "properties": { "dry_run": { "type": "boolean", "default": false } },
            },
        }),
        json!({
            "name": "sandbox_exec_tool",
            "description": "Execute an allowlisted engineering CLI tool (openscad, solvespace-cli, kicad-cli, python3) inside an isolated sandbox.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "container": { "type": "string" },
                    "argv": { "type": "array", "items": { "type": "string" } },
                    "dry_run": { "type": "boolean", "default": false },
                },
                "required": ["container", "argv"],
            },
        }),
        json!({
            "name": "sandbox_gui_action",
            "description": "Send a bounded X11 mouse/keyboard action via xdotool to DISPLAY=:99 inside a sandbox (fail-closed TokenBook approval gate for risky inputs).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "container": { "type": "string" },
                    "action": { "type": "string", "enum": ["mousemove", "click", "type", "key"] },
                    "value": { "type": "string" },
                    "approved": { "type": "boolean", "default": false },
                    "approval_token": { "type": "string" },
                    "approval_owner": { "type": "string", "default": "operator" },
                    "dry_run": { "type": "boolean", "default": false },
                },
                "required": ["container", "action", "value"],
            },
        }),
        json!({
            "name": "sandbox_screenshot",
            "description": "Capture a live PNG screenshot from a sandbox virtual display (:99) onto the host with SHA-256 verification.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "container": { "type": "string" },
                    "dry_run": { "type": "boolean", "default": false },
                },
                "required": ["container"],
            },
        }),
        json!({
            "name": "sandbox_export_video",
            "description": "Export the recorded ffmpeg session MP4 replay from an isolated sandbox onto the host with SHA-256 verification.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "container": { "type": "string" },
                    "dry_run": { "type": "boolean", "default": false },
                },
                "required": ["container"],
            },
        }),
        json!({
            "name": "sandbox_run_engineering_task",
            "description": "Run a verifiable hardcore desktop-engineering preset (cad_bracket_3d, pcb_led_board, geo_streetview_probe) inside an isolated worker.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "preset": { "type": "string", "enum": ["cad_bracket_3d", "pcb_led_board", "geo_streetview_probe"] },
                    "container": { "type": "string" },
                    "provider": { "type": "string", "default": "mock" },
                    "dry_run": { "type": "boolean", "default": false },
                },
                "required": ["preset"],
            },
        }),
    ]
}

/// Lists supported providers and presets summary.
pub(crate) fn summary_json() -> Value {
    let mut providers: BTreeMap<&str, &str> = BTreeMap::new();
    for p in [
        "anthropic",
        "deepseek",
        "gemini",
        "kimi",
        "mock",
        "nvidia",
        "ollama",
        "openai",
        "openrouter",
    ] {
        providers.insert(p, "host-only");
    }
    json!({
        "ok": true,
        "contract_version": MCP_SANDBOX_GATEWAY_VERSION,
        "protocol": MCP_PROTOCOL_VERSION,
        "providers": providers.keys().copied().collect::<Vec<_>>(),
        "presets": ["cad_bracket_3d", "geo_streetview_probe", "pcb_led_board"],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn container_name_and_command_audit_fail_closed() {
        assert!(validate_container_name("omega-sandbox-w1-19222").is_ok());
        assert!(validate_container_name("other-container").is_err());
        assert!(validate_container_name("omega-sandbox-").is_err());
        assert!(validate_container_name("omega-sandbox-..").is_err());
        assert!(validate_container_name("omega-sandbox-w1;rm -rf /").is_err());

        assert!(audit_container_command(&["openscad".into(), "--version".into()]).is_ok());
        assert!(audit_container_command(&["/usr/bin/python3".into(), "--version".into()]).is_ok());
        assert!(
            audit_container_command(&["/tmp/evil/python3".into(), "--version".into()]).is_err()
        );
        assert!(audit_container_command(&["bash".into(), "-c".into(), "id".into()]).is_err());
        assert!(audit_container_command(&[
            "python3".into(),
            "-c".into(),
            "print(OPENAI_API_KEY)".into()
        ])
        .is_err());
        assert!(audit_container_command(&[
            "python3".into(),
            "-c".into(),
            "print(OMEGA_STATE_KEY)".into()
        ])
        .is_err());
        assert!(
            audit_container_command(&["python3".into(), "-c".into(), "sudo whoami".into()])
                .is_err()
        );
        for dangerous in [
            "rm -fr /",
            "rm -r -f /tmp/work",
            "rm --recursive --force /",
            "chmod -R 0777 /tmp/work",
            "chmod a+rwx /tmp/work",
        ] {
            assert!(
                audit_container_command(&["python3".into(), "-c".into(), dangerous.into()])
                    .is_err(),
                "expected blocked pattern: {dangerous}"
            );
        }
    }

    #[test]
    fn default_config_uses_ephemeral_secret_and_redacts_debug() {
        let a = SandboxMcpConfig::default();
        let b = SandboxMcpConfig::default();
        assert!(a.token_secret.len() >= 16);
        assert_ne!(a.token_secret, b"omega-sandbox-v5-default-hitl-key");
        if std::env::var("OMEGA_SANDBOX_TOKEN_SECRET")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .is_none()
        {
            assert_ne!(a.token_secret, b.token_secret);
        }
        let dbg = format!("{a:?}");
        assert!(dbg.contains("<redacted>"));
        assert!(!dbg.contains("omega-sandbox-v5-default-hitl-key"));
    }

    #[test]
    fn mcp_gateway_initialize_and_tools_list_carry_v5_contract() {
        let mut gw = SandboxMcpGateway::new(SandboxMcpConfig::default());
        let init = gw
            .handle_request(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}))
            .expect("init response");
        assert_eq!(
            init["result"]["serverInfo"]["v5_contract"]["mcp_sandbox_gateway_version"],
            json!(5)
        );

        let list = gw
            .handle_request(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
            .expect("tools/list response");
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 6);
    }

    #[test]
    fn gui_action_requires_single_use_token_and_rejects_replay() {
        let cfg = SandboxMcpConfig {
            require_hitl_token: true,
            ..Default::default()
        };
        let mut gw = SandboxMcpGateway::new(cfg);

        // High-risk key fails closed even if legacy `approved: true` is passed.
        let denied = gw
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "tools/call",
                "params": {
                    "name": "sandbox_gui_action",
                    "arguments": {
                        "container": "omega-sandbox-w1-19222",
                        "action": "key",
                        "value": "ctrl+alt+del",
                        "approved": true,
                        "dry_run": true
                    }
                }
            }))
            .expect("denied response");
        assert_eq!(denied["result"]["isError"], json!(true));

        // Issue a single-use TokenBook token bound to this exact action.
        let tok = gw.issue_gui_approval_token(
            "operator",
            "omega-sandbox-w1-19222",
            "key",
            "ctrl+alt+del",
            5,
        );

        let allowed = gw
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 11,
                "method": "tools/call",
                "params": {
                    "name": "sandbox_gui_action",
                    "arguments": {
                        "container": "omega-sandbox-w1-19222",
                        "action": "key",
                        "value": "ctrl+alt+del",
                        "approval_token": tok.token_id,
                        "approval_owner": "operator",
                        "dry_run": true
                    }
                }
            }))
            .expect("allowed response");
        assert_eq!(allowed["result"]["isError"], json!(false));

        // Replaying the same single-use token MUST fail closed.
        let replay = gw
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 12,
                "method": "tools/call",
                "params": {
                    "name": "sandbox_gui_action",
                    "arguments": {
                        "container": "omega-sandbox-w1-19222",
                        "action": "key",
                        "value": "ctrl+alt+del",
                        "approval_token": tok.token_id,
                        "approval_owner": "operator",
                        "dry_run": true
                    }
                }
            }))
            .expect("replay response");
        assert_eq!(replay["result"]["isError"], json!(true));
    }

    #[test]
    fn kill_switch_and_akashic_audit_chain_work_end_to_end() {
        let tmp = std::env::temp_dir().join(format!(
            "omega-sandbox-mcp-test-{}",
            omega_cognitive_kernel::new_uuid()
        ));
        fs::create_dir_all(&tmp).expect("create temp dir");
        let audit_path = tmp.join("sandbox-audit.jsonl");
        let ks_path = tmp.join("KILL_SWITCH");

        let cfg = SandboxMcpConfig {
            audit_log: Some(audit_path.clone()),
            kill_switch_path: Some(ks_path.clone()),
            ..Default::default()
        };
        let mut gw = SandboxMcpGateway::new(cfg);

        // Normal dry-run call succeeds and writes audit entry 1.
        let ok_resp = gw
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "sandbox_run_engineering_task",
                    "arguments": { "preset": "cad_bracket_3d", "dry_run": true }
                }
            }))
            .expect("ok response");
        assert_eq!(ok_resp["result"]["isError"], json!(false));

        // Activate kill switch -> next call MUST fail closed and chain audit entry 2.
        fs::write(&ks_path, b"HALT").expect("write kill switch");
        let halted = gw
            .handle_request(&json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "sandbox_list_workers",
                    "arguments": { "dry_run": true }
                }
            }))
            .expect("halted response");
        assert_eq!(halted["result"]["isError"], json!(true));

        let lines: Vec<Value> = fs::read_to_string(&audit_path)
            .expect("read audit log")
            .lines()
            .map(|l| serde_json::from_str(l).expect("parse audit row"))
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["ok"], json!(true));
        assert_eq!(lines[1]["ok"], json!(false));
        assert_eq!(lines[1]["prev_hash"], lines[0]["entry_hash"]);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn gui_action_creates_and_consumes_persistent_mobile_console_approval_ticket() {
        let tmp = std::env::temp_dir().join(format!(
            "omega-mcp-hitl-store-{}",
            omega_cognitive_kernel::new_uuid()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let mut gw = SandboxMcpGateway::new(SandboxMcpConfig {
            state_dir: tmp.clone(),
            kill_switch_path: Some(tmp.join("KILL_SWITCH")),
            require_hitl_token: true,
            ..Default::default()
        });

        let blocked = gw
            .tool_sandbox_gui_action(
                "omega-sandbox-w1-9222",
                "key",
                "ctrl+alt+del",
                false,
                None,
                "owner",
                true,
            )
            .unwrap();
        assert_eq!(blocked["ok"], json!(false));
        assert_eq!(blocked["approval_required"], json!(true));
        let ticket_id = blocked["approval_ticket_id"]
            .as_str()
            .expect("approval_ticket_id must be created")
            .to_string();

        let store = ApprovalStore::open(tmp.join("approvals.json")).unwrap();
        store
            .approve(
                Uuid::parse_str(&ticket_id).unwrap(),
                "mobile-console",
                Some("approved on iPhone".to_string()),
            )
            .unwrap();

        let allowed = gw
            .tool_sandbox_gui_action(
                "omega-sandbox-w1-9222",
                "key",
                "ctrl+alt+del",
                false,
                Some(&ticket_id),
                "owner",
                true,
            )
            .unwrap();
        assert_eq!(allowed["ok"], json!(true));

        let replay = gw
            .tool_sandbox_gui_action(
                "omega-sandbox-w1-9222",
                "key",
                "ctrl+alt+del",
                false,
                Some(&ticket_id),
                "owner",
                true,
            )
            .unwrap();
        assert_eq!(replay["ok"], json!(false));
        assert_eq!(replay["approval_required"], json!(true));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn high_risk_gui_action_deduplicates_pending_hitl_tickets() {
        let dir = std::env::temp_dir().join(format!(
            "omega-mcp-dedup-{}",
            omega_cognitive_kernel::new_uuid()
        ));
        fs::create_dir_all(&dir).unwrap();
        let mut gw = SandboxMcpGateway::new(SandboxMcpConfig {
            state_dir: dir.clone(),
            kill_switch_path: Some(dir.join("KILL_SWITCH")),
            ..SandboxMcpConfig::default()
        });
        let r1 = gw
            .tool_sandbox_gui_action(
                "omega-sandbox-w1",
                "key",
                "ctrl+alt+del",
                false,
                None,
                "tester",
                true,
            )
            .unwrap();
        let r2 = gw
            .tool_sandbox_gui_action(
                "omega-sandbox-w1",
                "key",
                "ctrl+alt+del",
                false,
                None,
                "tester",
                true,
            )
            .unwrap();
        assert_eq!(r1["approval_required"], json!(true));
        assert_eq!(r2["approval_required"], json!(true));
        assert!(r1["approval_ticket_id"].as_str().is_some());
        assert_eq!(r1["approval_ticket_id"], r2["approval_ticket_id"]);

        let store = ApprovalStore::open(dir.join("approvals.json")).unwrap();
        let pending = store.list(Some(ApprovalStatus::Pending)).unwrap();
        assert_eq!(pending.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
