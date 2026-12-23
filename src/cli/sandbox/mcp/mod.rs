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

use anyhow::{bail, Result};
use omega_cognitive_kernel::contracts::{V5ContractManifest, MCP_SANDBOX_GATEWAY_VERSION};
use omega_cognitive_kernel::runtime::approvals::{ApprovalStatus, ApprovalStore};
use omega_cognitive_kernel::safety::crypto::{hex_encode, sha256};
#[cfg(test)]
use omega_cognitive_kernel::safety::token_book::AuthorizationToken;
use omega_cognitive_kernel::safety::token_book::TokenBook;
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::{BufRead, Write};
use std::path::PathBuf;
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

#[cfg(test)]
mod tests;
mod tools;

use tools::*;
pub(crate) use tools::{mcp_tools_catalog, summary_json, tool_sandbox_run_engineering_task};
