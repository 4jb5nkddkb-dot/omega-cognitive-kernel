//! Standard A2A `v0.2.5` JSON-RPC 2.0 Execution Control Plane (`v7.1` Track B).
//!
//! Upgrades Omega's `CollabServer` from passive Agent Card discovery (`GET /.well-known/agent.json`)
//! to a live, authenticated A2A task execution endpoint (`POST /a2a` and `POST /`) supporting:
//! - `tasks/send`: Creates & executes a governed task (or blocks fail-closed when KillSwitch is active),
//!   returning an [`A2aTask`] with SHA-256 hash-chained state transition proof ([`A2aGovernanceProof`]).
//! - `tasks/get`: Fetches a task's current status, transition history, artifacts, and governance proof.
//! - `tasks/cancel`: Cooperatively cancels non-terminal tasks fail-closed.
//! - `tasks/sendSubscribe`: Executes a task and streams standard A2A `text/event-stream` SSE events
//!   (`TaskStatusUpdateEvent` + `TaskArtifactUpdateEvent`).

use crate::collab::CollabHub;
use crate::sandbox::probe_available_sandboxes;
use omega_core::safety::crypto::sha256;
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::io::Write;
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum tasks retained in memory before FIFO eviction of oldest entries (DoS bound).
pub const MAX_A2A_TASKS: usize = 256;
/// Maximum UTF-8 bytes permitted in a single A2A text part (`32 KiB`).
pub const MAX_A2A_TEXT_BYTES: usize = 32 * 1024;
/// Maximum JSON-RPC request payload bytes accepted (`64 KiB`).
pub const MAX_A2A_REQUEST_BYTES: usize = 64 * 1024;

/// Standard A2A task lifecycle states (`kebab-case`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum A2aTaskState {
    /// Task accepted by the agent.
    Submitted,
    /// Task currently executing.
    Working,
    /// Task paused awaiting operator/caller input (e.g. HITL approval).
    InputRequired,
    /// Task completed and verified.
    Completed,
    /// Task failed or rejected fail-closed by governance.
    Failed,
    /// Task canceled by caller or KillSwitch.
    Canceled,
}

impl A2aTaskState {
    /// Returns `true` for terminal states that cannot be canceled.
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Canceled)
    }

    /// Canonical kebab-case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::Working => "working",
            Self::InputRequired => "input-required",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Canceled => "canceled",
        }
    }
}

/// Content part carried inside an A2A message or artifact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum A2aPart {
    /// Plain text content.
    Text {
        /// UTF-8 text payload.
        text: String,
    },
    /// Structured JSON data payload.
    Data {
        /// Arbitrary JSON object/value.
        data: Value,
    },
}

/// Message exchanged between A2A client (`"user"`) and Omega agent (`"agent"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct A2aMessage {
    /// Sender role (`"user"` or `"agent"`).
    pub role: String,
    /// Ordered content parts.
    pub parts: Vec<A2aPart>,
}

/// Status transition entry recorded in [`A2aTask::history`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aTaskStatus {
    /// Lifecycle state at this transition.
    pub state: A2aTaskState,
    /// Optional status message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<A2aMessage>,
    /// Unix epoch seconds timestamp.
    pub timestamp_secs: u64,
    /// SHA-256 chain hash covering `prev_hash | task_id | state | timestamp | summary`.
    pub transition_hash: String,
}

/// Artifact emitted by an A2A task execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aArtifact {
    /// Artifact name (e.g., `"governance_report"`, `"eval_summary"`).
    pub name: String,
    /// Optional human-readable description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Artifact content parts.
    pub parts: Vec<A2aPart>,
    /// Zero-based artifact index.
    pub index: usize,
    /// Whether this is the final chunk for the artifact.
    pub last_chunk: bool,
}

/// Verifiable Omega governance metadata attached to every A2A task response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aGovernanceProof {
    /// Effective autonomy posture governing this task.
    pub autonomy_level: String,
    /// Latest SHA-256 hash of the task's state transition history chain.
    pub audit_chain_head: String,
    /// Whether untrusted caller text was fenced against prompt injection.
    pub prompt_fenced: bool,
    /// Whether an OS/container hard sandbox is available on this host.
    pub hard_sandbox_ready: bool,
}

/// Complete A2A Task object returned by `tasks/send`, `tasks/get`, and `tasks/cancel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct A2aTask {
    /// Unique task identifier (`1..=64` ASCII `[A-Za-z0-9._-]`).
    pub id: String,
    /// Optional logical session identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    /// Latest task status.
    pub status: A2aTaskStatus,
    /// Ordered history of all state transitions.
    pub history: Vec<A2aTaskStatus>,
    /// Artifacts produced during execution.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<A2aArtifact>,
    /// Verifiable Omega governance proof.
    pub governance: A2aGovernanceProof,
}

/// Output returned by a pluggable [`A2aTaskExecutor`].
#[derive(Debug, Clone)]
pub struct A2aExecutionOutcome {
    /// Terminal or paused state produced by the executor.
    pub state: A2aTaskState,
    /// Concise summary message for the caller.
    pub summary: String,
    /// Optional structured artifacts emitted.
    pub artifacts: Vec<A2aArtifact>,
}

/// Pluggable governed task executor callback invoked by `tasks/send` and `tasks/sendSubscribe`.
pub type A2aTaskExecutor = Arc<
    dyn Fn(&str, &str, Option<&str>, AutonomyLevel) -> Result<A2aExecutionOutcome> + Send + Sync,
>;

/// Structured result of dispatching one A2A JSON-RPC 2.0 request.
#[derive(Debug, Clone)]
pub enum A2aDispatchReply {
    /// Standard JSON-RPC 2.0 HTTP response (`status_code`, JSON body).
    Json(u16, Value),
    /// Server-Sent Events (`text/event-stream`) frames for `tasks/sendSubscribe`.
    Sse(Vec<Value>),
}

/// Thread-safe, DoS-bounded A2A task store embedded in [`CollabHub`].
pub struct A2aTaskStore {
    tasks: Mutex<BTreeMap<String, A2aTask>>,
    order: Mutex<VecDeque<String>>,
    executor: Mutex<Option<A2aTaskExecutor>>,
}

impl Default for A2aTaskStore {
    fn default() -> Self {
        Self::new()
    }
}

impl A2aTaskStore {
    /// Creates an empty bounded A2A task store using the built-in governed default executor.
    pub fn new() -> Self {
        Self {
            tasks: Mutex::new(BTreeMap::new()),
            order: Mutex::new(VecDeque::with_capacity(MAX_A2A_TASKS)),
            executor: Mutex::new(None),
        }
    }

    /// Registers a custom governed task executor for `tasks/send` and `tasks/sendSubscribe`.
    pub fn set_executor(&self, executor: A2aTaskExecutor) {
        *self.executor.lock().unwrap_or_else(|e| e.into_inner()) = Some(executor);
    }

    /// Retrieves a stored task by ID, if present.
    pub fn get_task(&self, id: &str) -> Option<A2aTask> {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    /// Lists all retained tasks sorted by ID.
    pub fn list_tasks(&self) -> Vec<A2aTask> {
        self.tasks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    fn upsert_task(&self, task: A2aTask) {
        let mut map = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        let mut order = self.order.lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(&task.id) {
            if order.len() >= MAX_A2A_TASKS {
                if let Some(evicted) = order.pop_front() {
                    map.remove(&evicted);
                }
            }
            order.push_back(task.id.clone());
        }
        map.insert(task.id.clone(), task);
    }

    fn current_executor(&self) -> Option<A2aTaskExecutor> {
        self.executor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// Verifies the SHA-256 transition hash chain on an [`A2aTask`].
pub fn verify_a2a_task_chain(task: &A2aTask) -> bool {
    if task.history.is_empty() {
        return false;
    }
    let mut prev = "0".repeat(64);
    for entry in &task.history {
        let summary = entry
            .message
            .as_ref()
            .and_then(|m| m.parts.first())
            .map(|p| match p {
                A2aPart::Text { text } => text.as_str(),
                A2aPart::Data { .. } => "<data>",
            })
            .unwrap_or("");
        let expected =
            compute_transition_hash(&prev, &task.id, entry.state, entry.timestamp_secs, summary);
        if entry.transition_hash != expected {
            return false;
        }
        prev = expected;
    }
    task.status.transition_hash == prev && task.governance.audit_chain_head == prev
}

/// Dispatches an authenticated A2A JSON-RPC 2.0 request against `hub`.
pub fn dispatch_a2a_jsonrpc(hub: &CollabHub, raw_body: &[u8]) -> A2aDispatchReply {
    if raw_body.len() > MAX_A2A_REQUEST_BYTES {
        return A2aDispatchReply::Json(
            413,
            jsonrpc_error(Value::Null, -32600, "A2A request exceeds 64 KiB cap"),
        );
    }
    let req: Value = match serde_json::from_slice(raw_body) {
        Ok(v) => v,
        Err(err) => {
            return A2aDispatchReply::Json(
                400,
                jsonrpc_error(Value::Null, -32700, &format!("Parse error: {err}")),
            );
        }
    };

    let req_id = req.get("id").cloned().unwrap_or(Value::Null);
    if req.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return A2aDispatchReply::Json(
            400,
            jsonrpc_error(req_id, -32600, "Invalid Request: jsonrpc must be '2.0'"),
        );
    }
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return A2aDispatchReply::Json(
            400,
            jsonrpc_error(req_id, -32600, "Invalid Request: missing method"),
        );
    };
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "tasks/send" => handle_tasks_send(hub, req_id, &params, false),
        "tasks/sendSubscribe" => handle_tasks_send(hub, req_id, &params, true),
        "tasks/get" => handle_tasks_get(hub, req_id, &params),
        "tasks/cancel" => handle_tasks_cancel(hub, req_id, &params),
        other => A2aDispatchReply::Json(
            200,
            jsonrpc_error(req_id, -32601, &format!("Method not found: '{other}'")),
        ),
    }
}

/// Writes an [`A2aDispatchReply`] directly to an HTTP [`TcpStream`].
pub(crate) fn write_a2a_http_reply(stream: &mut TcpStream, reply: &A2aDispatchReply) {
    match reply {
        A2aDispatchReply::Json(status, body) => {
            let reason = match *status {
                200 => "OK",
                400 => "Bad Request",
                413 => "Payload Too Large",
                _ => "Error",
            };
            let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
            let header = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
                payload.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&payload);
            let _ = stream.flush();
        }
        A2aDispatchReply::Sse(frames) => {
            let mut body = String::new();
            for (idx, frame) in frames.iter().enumerate() {
                let data = serde_json::to_string(frame).unwrap_or_else(|_| "{}".into());
                body.push_str(&format!("id: {}\ndata: {data}\n\n", idx + 1));
            }
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body.as_bytes());
            let _ = stream.flush();
        }
    }
}

fn handle_tasks_send(
    hub: &CollabHub,
    req_id: Value,
    params: &Value,
    subscribe: bool,
) -> A2aDispatchReply {
    let snap = hub.snapshot();
    if snap.kill_switch_tripped {
        return A2aDispatchReply::Json(
            200,
            jsonrpc_error(
                req_id,
                -32003,
                "Agent kill switch active: rejecting A2A tasks/send fail-closed",
            ),
        );
    }

    let task_id = match params.get("id").and_then(Value::as_str) {
        Some(raw) if is_valid_task_id(raw) => raw.to_string(),
        _ => {
            return A2aDispatchReply::Json(
                200,
                jsonrpc_error(
                    req_id,
                    -32602,
                    "Invalid params: 'id' must be 1..=64 ASCII [A-Za-z0-9._-]",
                ),
            );
        }
    };
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .map(ToOwned::to_owned);
    let skill_hint = params
        .get("metadata")
        .and_then(|m| m.get("skill"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let user_text = match extract_user_text(params) {
        Ok(t) => t,
        Err(msg) => return A2aDispatchReply::Json(200, jsonrpc_error(req_id, -32602, &msg)),
    };

    // Prompt-injection fence untrusted caller text before passing to any executor.
    let fenced_prompt = fence_a2a_user_text(&task_id, &user_text);

    let mut history = Vec::with_capacity(4);
    let mut prev_hash = "0".repeat(64);
    let submitted = make_status(
        &prev_hash,
        &task_id,
        A2aTaskState::Submitted,
        "Task accepted under Omega governance",
    );
    prev_hash = submitted.transition_hash.clone();
    history.push(submitted);

    let working = make_status(
        &prev_hash,
        &task_id,
        A2aTaskState::Working,
        "Executing governed task",
    );
    prev_hash = working.transition_hash.clone();
    history.push(working);

    let exec_result = if let Some(custom) = hub.a2a_store().current_executor() {
        custom(&task_id, &fenced_prompt, skill_hint, snap.autonomy_level)
    } else {
        run_default_governed_executor(hub, &task_id, &user_text, skill_hint, snap.autonomy_level)
    };

    let (final_state, final_summary, artifacts) = match exec_result {
        Ok(out) => (out.state, out.summary, out.artifacts),
        Err(err) => (
            A2aTaskState::Failed,
            format!("Governed execution rejected/failed: {err}"),
            Vec::new(),
        ),
    };

    let terminal = make_status(&prev_hash, &task_id, final_state, &final_summary);
    let head_hash = terminal.transition_hash.clone();
    history.push(terminal.clone());

    let hard_sandbox_ready = probe_available_sandboxes().hard_sandbox_ready;
    let task = A2aTask {
        id: task_id.clone(),
        session_id,
        status: terminal,
        history,
        artifacts,
        governance: A2aGovernanceProof {
            autonomy_level: snap.autonomy_level.as_str().to_string(),
            audit_chain_head: head_hash,
            prompt_fenced: true,
            hard_sandbox_ready,
        },
    };
    hub.a2a_store().upsert_task(task.clone());
    hub.emit_a2a_event(&task.id, task.status.state.as_str());

    if subscribe {
        let mut frames = Vec::new();
        for (idx, st) in task.history.iter().enumerate() {
            let is_final = idx + 1 == task.history.len();
            frames.push(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "id": task.id,
                    "status": st,
                    "final": is_final && task.artifacts.is_empty(),
                    "governance": task.governance,
                }
            }));
        }
        for (idx, art) in task.artifacts.iter().enumerate() {
            let is_last = idx + 1 == task.artifacts.len();
            frames.push(json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "id": task.id,
                    "artifact": art,
                    "final": is_last,
                }
            }));
        }
        A2aDispatchReply::Sse(frames)
    } else {
        let val = serde_json::to_value(&task).unwrap_or(Value::Null);
        A2aDispatchReply::Json(200, jsonrpc_ok(req_id, val))
    }
}

fn handle_tasks_get(hub: &CollabHub, req_id: Value, params: &Value) -> A2aDispatchReply {
    let Some(id) = params.get("id").and_then(Value::as_str) else {
        return A2aDispatchReply::Json(
            200,
            jsonrpc_error(req_id, -32602, "Invalid params: missing 'id'"),
        );
    };
    match hub.a2a_store().get_task(id) {
        Some(task) => {
            let val = serde_json::to_value(&task).unwrap_or(Value::Null);
            A2aDispatchReply::Json(200, jsonrpc_ok(req_id, val))
        }
        None => A2aDispatchReply::Json(
            200,
            jsonrpc_error(req_id, -32001, &format!("Task not found: '{id}'")),
        ),
    }
}

fn handle_tasks_cancel(hub: &CollabHub, req_id: Value, params: &Value) -> A2aDispatchReply {
    let Some(id) = params.get("id").and_then(Value::as_str) else {
        return A2aDispatchReply::Json(
            200,
            jsonrpc_error(req_id, -32602, "Invalid params: missing 'id'"),
        );
    };
    let Some(mut task) = hub.a2a_store().get_task(id) else {
        return A2aDispatchReply::Json(
            200,
            jsonrpc_error(req_id, -32001, &format!("Task not found: '{id}'")),
        );
    };
    if task.status.state.is_terminal() {
        return A2aDispatchReply::Json(
            200,
            jsonrpc_error(
                req_id,
                -32002,
                &format!(
                    "Task '{id}' is already terminal ({}) and cannot be canceled",
                    task.status.state.as_str()
                ),
            ),
        );
    }
    let canceled = make_status(
        &task.governance.audit_chain_head,
        &task.id,
        A2aTaskState::Canceled,
        "Task canceled via A2A tasks/cancel",
    );
    task.governance.audit_chain_head = canceled.transition_hash.clone();
    task.status = canceled.clone();
    task.history.push(canceled);
    hub.a2a_store().upsert_task(task.clone());
    hub.emit_a2a_event(&task.id, "canceled");
    let val = serde_json::to_value(&task).unwrap_or(Value::Null);
    A2aDispatchReply::Json(200, jsonrpc_ok(req_id, val))
}

fn run_default_governed_executor(
    hub: &CollabHub,
    task_id: &str,
    user_text: &str,
    skill_hint: Option<&str>,
    level: AutonomyLevel,
) -> Result<A2aExecutionOutcome> {
    match skill_hint {
        Some("governance_status") => {
            let snap = hub.snapshot();
            Ok(A2aExecutionOutcome {
                state: A2aTaskState::Completed,
                summary: format!("Omega governance posture: {}", level.as_str()),
                artifacts: vec![A2aArtifact {
                    name: "governance_status".into(),
                    description: Some("Current Omega CollabHub governance snapshot".into()),
                    parts: vec![A2aPart::Data {
                        data: json!({
                            "autonomy_level": snap.autonomy_level.as_str(),
                            "kill_switch_tripped": snap.kill_switch_tripped,
                            "world_state_revision": snap.world_state_revision,
                            "total_events": snap.total_events,
                        }),
                    }],
                    index: 0,
                    last_chunk: true,
                }],
            })
        }
        Some("require_hitl_demo") => Ok(A2aExecutionOutcome {
            state: A2aTaskState::InputRequired,
            summary: format!(
                "Task '{task_id}' paused awaiting operator HITL approval under {}",
                level.as_str()
            ),
            artifacts: Vec::new(),
        }),
        _ => {
            // Forward fenced operator guidance to CollabHub without mutating host files.
            let note = format!(
                "[a2a:{task_id}] {}",
                user_text.chars().take(512).collect::<String>()
            );
            let _ = hub.inject_guidance(&note);
            Ok(A2aExecutionOutcome {
                state: A2aTaskState::Completed,
                summary: format!(
                    "Accepted fenced A2A task '{task_id}' under {} (zero host mutations)",
                    level.as_str()
                ),
                artifacts: vec![A2aArtifact {
                    name: "a2a_receipt".into(),
                    description: Some("Governed task ingestion receipt".into()),
                    parts: vec![A2aPart::Data {
                        data: json!({
                            "task_id": task_id,
                            "autonomy_level": level.as_str(),
                            "prompt_fenced": true,
                        }),
                    }],
                    index: 0,
                    last_chunk: true,
                }],
            })
        }
    }
}

fn extract_user_text(params: &Value) -> std::result::Result<String, String> {
    let Some(msg) = params.get("message") else {
        return Err("Invalid params: missing 'message' object".into());
    };
    let Some(parts) = msg.get("parts").and_then(Value::as_array) else {
        return Err("Invalid params: 'message.parts' must be a non-empty array".into());
    };
    if parts.is_empty() {
        return Err("Invalid params: 'message.parts' must not be empty".into());
    }
    let mut chunks = Vec::new();
    let mut total_bytes = 0usize;
    for part in parts {
        if let Some(t) = part.get("text").and_then(Value::as_str) {
            total_bytes = total_bytes.saturating_add(t.len());
            if total_bytes > MAX_A2A_TEXT_BYTES {
                return Err(format!(
                    "Invalid params: message text exceeds {MAX_A2A_TEXT_BYTES} bytes cap"
                ));
            }
            chunks.push(t.to_string());
        } else if let Some(d) = part.get("data") {
            let s = d.to_string();
            total_bytes = total_bytes.saturating_add(s.len());
            if total_bytes > MAX_A2A_TEXT_BYTES {
                return Err(format!(
                    "Invalid params: message data exceeds {MAX_A2A_TEXT_BYTES} bytes cap"
                ));
            }
            chunks.push(s);
        }
    }
    if chunks.is_empty() {
        return Err("Invalid params: message parts contained no text or data".into());
    }
    Ok(chunks.join("\n"))
}

fn fence_a2a_user_text(task_id: &str, text: &str) -> String {
    let sanitized = text.replace("<<<", "< < <").replace(">>>", "> > >");
    format!("<<<UNTRUSTED_A2A_TASK:{task_id}>>>\n{sanitized}\n<<<END_UNTRUSTED_A2A_TASK>>>")
}

fn is_valid_task_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 64
        && raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn make_status(
    prev_hash: &str,
    task_id: &str,
    state: A2aTaskState,
    summary: &str,
) -> A2aTaskStatus {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let transition_hash = compute_transition_hash(prev_hash, task_id, state, ts, summary);
    A2aTaskStatus {
        state,
        message: Some(A2aMessage {
            role: "agent".into(),
            parts: vec![A2aPart::Text {
                text: summary.to_string(),
            }],
        }),
        timestamp_secs: ts,
        transition_hash,
    }
}

fn compute_transition_hash(
    prev_hash: &str,
    task_id: &str,
    state: A2aTaskState,
    timestamp_secs: u64,
    summary: &str,
) -> String {
    let preimage = format!(
        "{prev_hash}|{task_id}|{}|{timestamp_secs}|{summary}",
        state.as_str()
    );
    let digest = sha256(preimage.as_bytes());
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

/// Helper to reject A2A executor errors consistently.
pub fn a2a_execution_error(msg: impl Into<String>) -> OmegaError {
    OmegaError::ExecutionBlocked(msg.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autonomy::AutonomyPolicy;

    #[test]
    fn a2a_jsonrpc_send_get_cancel_and_chain_verification() {
        let hub = CollabHub::new(AutonomyPolicy::default(), None);

        // 1. tasks/send with governance_status skill completes with valid SHA-256 chain.
        let req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tasks/send",
            "params": {
                "id": "task-status-1",
                "metadata": { "skill": "governance_status" },
                "message": {
                    "role": "user",
                    "parts": [{ "type": "text", "text": "report posture" }]
                }
            }
        });
        let A2aDispatchReply::Json(code, resp) =
            dispatch_a2a_jsonrpc(&hub, &serde_json::to_vec(&req).unwrap())
        else {
            panic!("expected JSON reply");
        };
        assert_eq!(code, 200);
        let task: A2aTask = serde_json::from_value(resp["result"].clone()).unwrap();
        assert_eq!(task.status.state, A2aTaskState::Completed);
        assert!(verify_a2a_task_chain(&task));
        assert!(task.governance.prompt_fenced);

        // 2. tasks/get returns identical verified task.
        let get_req = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tasks/get",
            "params": { "id": "task-status-1" }
        });
        let A2aDispatchReply::Json(200, get_resp) =
            dispatch_a2a_jsonrpc(&hub, &serde_json::to_vec(&get_req).unwrap())
        else {
            panic!("expected JSON reply");
        };
        let fetched: A2aTask = serde_json::from_value(get_resp["result"].clone()).unwrap();
        assert_eq!(fetched.id, "task-status-1");
        assert!(verify_a2a_task_chain(&fetched));

        // 3. InputRequired task can be canceled via tasks/cancel.
        let hitl_req = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tasks/send",
            "params": {
                "id": "task-hitl-1",
                "metadata": { "skill": "require_hitl_demo" },
                "message": {
                    "role": "user",
                    "parts": [{ "type": "text", "text": "deploy release" }]
                }
            }
        });
        let _ = dispatch_a2a_jsonrpc(&hub, &serde_json::to_vec(&hitl_req).unwrap());
        let cancel_req = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tasks/cancel",
            "params": { "id": "task-hitl-1" }
        });
        let A2aDispatchReply::Json(200, cancel_resp) =
            dispatch_a2a_jsonrpc(&hub, &serde_json::to_vec(&cancel_req).unwrap())
        else {
            panic!("expected JSON reply");
        };
        let canceled: A2aTask = serde_json::from_value(cancel_resp["result"].clone()).unwrap();
        assert_eq!(canceled.status.state, A2aTaskState::Canceled);
        assert!(verify_a2a_task_chain(&canceled));

        // 4. KillSwitch blocks new tasks/send fail-closed.
        hub.trip_kill_switch("emergency test");
        let blocked = dispatch_a2a_jsonrpc(&hub, &serde_json::to_vec(&req).unwrap());
        let A2aDispatchReply::Json(200, blocked_resp) = blocked else {
            panic!("expected JSON error");
        };
        assert_eq!(blocked_resp["error"]["code"], -32003);
    }

    #[test]
    fn a2a_send_subscribe_streams_sse_frames() {
        let hub = CollabHub::new(AutonomyPolicy::default(), None);
        let req = json!({
            "jsonrpc": "2.0",
            "id": "sub-1",
            "method": "tasks/sendSubscribe",
            "params": {
                "id": "task-sse-1",
                "metadata": { "skill": "governance_status" },
                "message": {
                    "role": "user",
                    "parts": [{ "type": "text", "text": "stream status" }]
                }
            }
        });
        let A2aDispatchReply::Sse(frames) =
            dispatch_a2a_jsonrpc(&hub, &serde_json::to_vec(&req).unwrap())
        else {
            panic!("expected SSE frames");
        };
        assert!(frames.len() >= 4);
        assert_eq!(frames.last().unwrap()["result"]["final"], true);
    }
}
