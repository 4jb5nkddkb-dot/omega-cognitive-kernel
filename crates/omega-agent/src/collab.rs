//! Authenticated HTTP + Server-Sent Events (SSE) Human-Agent Collaboration Protocol (`v6.0` Phase 4).
//!
//! Deliberately stays protocol-first (no heavy chat/IDE UI per `POSITIONING.md`),
//! allowing external terminals, mobile approval consoles, Slack/Feishu bots, or IDE
//! front-ends to observe `PlanGraph` progress, stream structured SSE events, inject
//! mid-run guidance, approve/deny HITL nodes, and trip the emergency `KillSwitch`.
//!
//! Security hardening:
//! - Mandatory non-empty Bearer token verified in constant time (`ct_eq`); `Debug` redacted.
//! - CSRF origin guard on mutating `POST` routes (rejects non-loopback `Origin` unless allowlisted).
//! - 5-second socket read/write timeouts and bounded header (8 KiB) + body (256 KiB) limits.

use crate::autonomy::AutonomyPolicy;
use crate::plan_store::PlanStore;
use crate::planner::{PlanGraph, PlanNodeStatus};
use crate::world::WorldState;
use omega_core::safety::crypto::{ct_eq, sha256};
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Maximum HTTP request header bytes accepted by [`CollabServer`].
pub const MAX_COLLAB_HEADER_BYTES: usize = 8 * 1024;
/// Maximum HTTP JSON request body bytes accepted by [`CollabServer`].
pub const MAX_COLLAB_BODY_BYTES: usize = 256 * 1024;
/// Maximum retained SSE history events in the ring buffer.
pub const MAX_COLLAB_EVENT_HISTORY: usize = 512;
/// Maximum concurrent in-flight HTTP worker threads accepted by [`CollabServer`].
pub const MAX_COLLAB_CONCURRENT_CONNS: usize = 32;

/// Structured event published on the SSE stream (`/api/v6/events`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollabEvent {
    /// Monotonic 1-based SSE event sequence ID.
    pub id: u64,
    /// Event kind (`plan_submitted`, `guidance_injected`, `hitl_decision`, `kill_switch_tripped`, `world_updated`).
    pub kind: String,
    /// Unix epoch seconds when emitted.
    pub timestamp_epoch_secs: u64,
    /// Structured JSON payload.
    pub payload: Value,
}

/// Operator guidance message injected mid-run via `POST /api/v6/guidance`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuidanceMessage {
    /// Monotonic guidance sequence ID.
    pub id: u64,
    /// Operator instruction text.
    pub message: String,
    /// Unix epoch seconds when submitted.
    pub submitted_at_epoch_secs: u64,
}

/// Read-only status snapshot returned by `GET /api/v6/status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CollabSnapshot {
    /// Contract series identifier (`"v6"`).
    pub series: String,
    /// Active [`AutonomyLevel`].
    pub autonomy_level: AutonomyLevel,
    /// Whether the emergency kill switch is currently engaged.
    pub kill_switch_tripped: bool,
    /// Active [`PlanGraph`], if submitted or loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_graph: Option<PlanGraph>,
    /// Current [`WorldState`] revision.
    pub world_state_revision: u64,
    /// Current SHA-256 fingerprint of [`WorldState`].
    pub world_state_fingerprint: String,
    /// Pending operator guidance messages awaiting consumption.
    pub pending_guidance: Vec<GuidanceMessage>,
    /// Total collaboration events emitted so far.
    pub total_events: u64,
}

/// Configuration for [`CollabServer`].
#[derive(Clone)]
pub struct CollabServerConfig {
    /// Bind address (recommended loopback `127.0.0.1:8787` or Tailscale private IP).
    pub bind_addr: String,
    /// Mandatory Bearer token required for all `/api/v6/*` routes.
    pub bearer_token: String,
    /// Optional explicit allowlist of browser `Origin` headers for `POST` requests.
    pub allowed_origins: Vec<String>,
    /// Per-connection socket I/O timeout (default 5 seconds).
    pub io_timeout: Duration,
}

impl fmt::Debug for CollabServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CollabServerConfig")
            .field("bind_addr", &self.bind_addr)
            .field("bearer_token", &"<redacted>")
            .field("allowed_origins", &self.allowed_origins)
            .field("io_timeout", &self.io_timeout)
            .finish()
    }
}

impl CollabServerConfig {
    /// Creates a loopback config with mandatory non-empty Bearer token and 5s I/O timeout.
    pub fn new(bind_addr: impl Into<String>, bearer_token: impl Into<String>) -> Result<Self> {
        let token = bearer_token.into();
        if token.trim().is_empty() {
            return Err(OmegaError::Config(
                "CollabServer bearer_token must not be empty (fail-closed)".into(),
            ));
        }
        Ok(Self {
            bind_addr: bind_addr.into(),
            bearer_token: token,
            allowed_origins: Vec::new(),
            io_timeout: Duration::from_secs(5),
        })
    }
}

/// Shared collaboration control state backing both [`CollabServer`] and local callers.
pub struct CollabHub {
    policy: Mutex<AutonomyPolicy>,
    plan: Mutex<Option<PlanGraph>>,
    world_state: Mutex<WorldState>,
    guidance: Mutex<VecDeque<GuidanceMessage>>,
    events: Mutex<VecDeque<CollabEvent>>,
    event_seq: AtomicU64,
    guidance_seq: AtomicU64,
    plan_store: Option<Arc<dyn PlanStore>>,
    a2a_store: crate::a2a_server::A2aTaskStore,
    control_tower: Mutex<Option<Arc<crate::control_tower::ControlTowerState>>>,
}

impl Default for CollabHub {
    fn default() -> Self {
        Self::new(AutonomyPolicy::default(), None)
    }
}

impl CollabHub {
    /// Creates a new [`CollabHub`] with initial [`AutonomyPolicy`] and optional durable [`PlanStore`],
    /// propagating any persistence load error fail-closed.
    pub fn try_new(policy: AutonomyPolicy, plan_store: Option<Arc<dyn PlanStore>>) -> Result<Self> {
        let initial_plan = match &plan_store {
            Some(store) => store.load()?,
            None => None,
        };
        Ok(Self {
            policy: Mutex::new(policy),
            plan: Mutex::new(initial_plan),
            world_state: Mutex::new(WorldState::new()),
            guidance: Mutex::new(VecDeque::new()),
            events: Mutex::new(VecDeque::with_capacity(MAX_COLLAB_EVENT_HISTORY)),
            event_seq: AtomicU64::new(0),
            guidance_seq: AtomicU64::new(0),
            plan_store,
            a2a_store: crate::a2a_server::A2aTaskStore::new(),
            control_tower: Mutex::new(None),
        })
    }

    /// Creates a new [`CollabHub`] with initial [`AutonomyPolicy`] and optional durable [`PlanStore`].
    ///
    /// Falls back to an empty plan if the initial store read fails; prefer [`CollabHub::try_new`]
    /// when persistence corruption must fail closed at startup.
    pub fn new(policy: AutonomyPolicy, plan_store: Option<Arc<dyn PlanStore>>) -> Self {
        let initial_plan = plan_store.as_ref().and_then(|s| s.load().ok().flatten());
        Self {
            policy: Mutex::new(policy),
            plan: Mutex::new(initial_plan),
            world_state: Mutex::new(WorldState::new()),
            guidance: Mutex::new(VecDeque::new()),
            events: Mutex::new(VecDeque::with_capacity(MAX_COLLAB_EVENT_HISTORY)),
            event_seq: AtomicU64::new(0),
            guidance_seq: AtomicU64::new(0),
            plan_store,
            a2a_store: crate::a2a_server::A2aTaskStore::new(),
            control_tower: Mutex::new(None),
        }
    }

    /// Attaches a `v8.0` [`crate::control_tower::ControlTowerState`] serving `/tower` & `/api/v8/*`.
    pub fn attach_control_tower(&self, state: Arc<crate::control_tower::ControlTowerState>) {
        *lock_or_recover(&self.control_tower) = Some(state);
    }

    /// Returns the attached `v8.0` Control Tower state, if any.
    pub fn control_tower(&self) -> Option<Arc<crate::control_tower::ControlTowerState>> {
        lock_or_recover(&self.control_tower).clone()
    }

    /// Returns the embedded bounded A2A task store for registering executors or inspecting tasks.
    pub fn a2a_store(&self) -> &crate::a2a_server::A2aTaskStore {
        &self.a2a_store
    }

    pub(crate) fn emit_a2a_event(&self, task_id: &str, state: &str) {
        self.emit_event(
            "a2a_task_updated",
            json!({ "task_id": task_id, "state": state }),
        );
    }

    pub(crate) fn emit_tower_event(&self, kind: &str, payload: Value) {
        self.emit_event(kind, payload);
    }

    /// Returns a point-in-time [`CollabSnapshot`].
    pub fn snapshot(&self) -> CollabSnapshot {
        let policy = lock_or_recover(&self.policy);
        let plan = lock_or_recover(&self.plan).clone();
        let ws = lock_or_recover(&self.world_state);
        let guidance: Vec<GuidanceMessage> =
            lock_or_recover(&self.guidance).iter().cloned().collect();
        CollabSnapshot {
            series: "v6".into(),
            autonomy_level: policy.level,
            kill_switch_tripped: policy.kill_switch_tripped,
            plan_graph: plan,
            world_state_revision: ws.revision,
            world_state_fingerprint: ws.fingerprint(),
            pending_guidance: guidance,
            total_events: self.event_seq.load(Ordering::Acquire),
        }
    }

    /// Updates the tracked [`WorldState`] and emits a `world_updated` event.
    pub fn update_world_state(&self, state: WorldState) {
        let rev = state.revision;
        let fp = state.fingerprint();
        *lock_or_recover(&self.world_state) = state;
        self.emit_event(
            "world_updated",
            json!({ "revision": rev, "fingerprint": fp }),
        );
    }

    /// Validates and installs a new [`PlanGraph`], persisting to `plan_store` if attached.
    pub fn submit_plan(&self, mut graph: PlanGraph) -> Result<CollabEvent> {
        graph.validate()?;
        graph.refresh_readiness();
        if let Some(store) = &self.plan_store {
            store.save(&graph)?;
        }
        let goal_id = graph.goal.goal_id.clone();
        let node_count = graph.nodes.len();
        *lock_or_recover(&self.plan) = Some(graph);
        Ok(self.emit_event(
            "plan_submitted",
            json!({ "goal_id": goal_id, "node_count": node_count }),
        ))
    }

    /// Enqueues mid-run operator guidance and emits `guidance_injected`.
    pub fn inject_guidance(&self, message: impl Into<String>) -> Result<GuidanceMessage> {
        let message = message.into();
        if message.trim().is_empty() {
            return Err(OmegaError::Config(
                "guidance message must not be empty".into(),
            ));
        }
        let msg = GuidanceMessage {
            id: self.guidance_seq.fetch_add(1, Ordering::AcqRel) + 1,
            message: message.clone(),
            submitted_at_epoch_secs: now_epoch_secs(),
        };
        let mut q = lock_or_recover(&self.guidance);
        if q.len() >= 128 {
            q.pop_front();
        }
        q.push_back(msg.clone());
        drop(q);
        self.emit_event(
            "guidance_injected",
            json!({ "id": msg.id, "message": message }),
        );
        Ok(msg)
    }

    /// Records a HITL `approve` or `deny` decision for a `WaitingApproval` node.
    pub fn decide_hitl(&self, node_id: &str, approve: bool, reason: &str) -> Result<CollabEvent> {
        let mut plan_guard = lock_or_recover(&self.plan);
        let graph = plan_guard
            .as_mut()
            .ok_or_else(|| OmegaError::Config("no active PlanGraph loaded".into()))?;
        let current_status = graph
            .nodes
            .get(node_id)
            .map(|n| n.status)
            .ok_or_else(|| OmegaError::Config(format!("unknown PlanNode '{node_id}'")))?;
        if current_status != PlanNodeStatus::WaitingApproval {
            return Err(OmegaError::ConstraintViolation(format!(
                "PlanNode '{node_id}' is {:?}, expected WaitingApproval",
                current_status
            )));
        }

        if approve {
            if let Some(n) = graph.nodes.get_mut(node_id) {
                n.status = PlanNodeStatus::Approved;
            }
        } else {
            let _ = graph.mark_failed(node_id)?;
        }
        if let Some(store) = &self.plan_store {
            store.save(graph)?;
        }
        drop(plan_guard);

        Ok(self.emit_event(
            "hitl_decision",
            json!({
                "node_id": node_id,
                "decision": if approve { "approved" } else { "denied" },
                "reason": reason,
            }),
        ))
    }

    /// Engages the emergency kill switch immediately and emits `kill_switch_tripped`.
    pub fn trip_kill_switch(&self, reason: impl Into<String>) -> CollabEvent {
        let reason = reason.into();
        lock_or_recover(&self.policy).trip_kill_switch(reason.clone());
        self.emit_event("kill_switch_tripped", json!({ "reason": reason }))
    }

    /// Returns all retained [`CollabEvent`]s with `id > since_id`.
    pub fn events_since(&self, since_id: u64) -> Vec<CollabEvent> {
        lock_or_recover(&self.events)
            .iter()
            .filter(|e| e.id > since_id)
            .cloned()
            .collect()
    }

    fn emit_event(&self, kind: &str, payload: Value) -> CollabEvent {
        let ev = CollabEvent {
            id: self.event_seq.fetch_add(1, Ordering::AcqRel) + 1,
            kind: kind.to_string(),
            timestamp_epoch_secs: now_epoch_secs(),
            payload,
        };
        let mut ring = lock_or_recover(&self.events);
        if ring.len() >= MAX_COLLAB_EVENT_HISTORY {
            ring.pop_front();
        }
        ring.push_back(ev.clone());
        ev
    }
}

/// Running background handle for [`CollabServer`].
pub struct CollabServerHandle {
    local_addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl CollabServerHandle {
    /// Bound socket address (useful when binding `127.0.0.1:0` in tests).
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Signals the server loop to stop and joins its listener thread.
    pub fn shutdown(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // Wake blocking accept loop cleanly.
        let _ = TcpStream::connect_timeout(&self.local_addr, Duration::from_millis(200));
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CollabServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Minimal zero-dependency authenticated HTTP/SSE server exposing [`CollabHub`].
pub struct CollabServer;

impl CollabServer {
    /// Binds the TCP listener and spawns a background accept loop returning [`CollabServerHandle`].
    pub fn start(config: CollabServerConfig, hub: Arc<CollabHub>) -> Result<CollabServerHandle> {
        if config.bearer_token.trim().is_empty() {
            return Err(OmegaError::Config(
                "CollabServer requires a non-empty bearer_token".into(),
            ));
        }
        let listener = TcpListener::bind(&config.bind_addr).map_err(|err| {
            OmegaError::ExecutionBlocked(format!(
                "CollabServer failed to bind '{}': {err}",
                config.bind_addr
            ))
        })?;
        let local_addr = listener.local_addr().map_err(|err| {
            OmegaError::ExecutionBlocked(format!("CollabServer local_addr failed: {err}"))
        })?;
        listener.set_nonblocking(true).map_err(|err| {
            OmegaError::ExecutionBlocked(format!("set_nonblocking failed: {err}"))
        })?;

        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_flag = shutdown.clone();
        let mut config = config;
        config.bind_addr = local_addr.to_string();
        let cfg = Arc::new(config);
        let active_conns = Arc::new(AtomicUsize::new(0));

        let join = thread::spawn(move || {
            while !shutdown_flag.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _peer)) => {
                        if shutdown_flag.load(Ordering::Acquire) {
                            break;
                        }
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(cfg.io_timeout));
                        let _ = stream.set_write_timeout(Some(cfg.io_timeout));

                        // H-3: Bounded concurrent connection pool prevents single slow client
                        // from stalling /api/v6/kill-switch or /api/v6/approve.
                        let current = active_conns.fetch_add(1, Ordering::AcqRel);
                        if current >= MAX_COLLAB_CONCURRENT_CONNS {
                            active_conns.fetch_sub(1, Ordering::AcqRel);
                            let _ = write_json_response(
                                &mut stream,
                                503,
                                "Service Unavailable",
                                &json!({ "ok": false, "error": "server concurrency limit reached" }),
                            );
                            continue;
                        }

                        let cfg_clone = cfg.clone();
                        let hub_clone = hub.clone();
                        let counter_clone = active_conns.clone();
                        let _ = thread::spawn(move || {
                            struct ConnGuard(Arc<AtomicUsize>);
                            impl Drop for ConnGuard {
                                fn drop(&mut self) {
                                    self.0.fetch_sub(1, Ordering::AcqRel);
                                }
                            }
                            let _guard = ConnGuard(counter_clone);
                            handle_connection(&mut stream, &cfg_clone, &hub_clone);
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(CollabServerHandle {
            local_addr,
            shutdown,
            join: Some(join),
        })
    }
}

struct ParsedHttpRequest {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

const SINGLETON_SECURITY_HEADERS: &[&str] = &[
    "content-length",
    "authorization",
    "origin",
    "host",
    "sec-fetch-site",
];

fn read_http_request(
    stream: &mut TcpStream,
    total_timeout: Duration,
) -> std::result::Result<ParsedHttpRequest, (u16, &'static str)> {
    let deadline = Instant::now() + total_timeout;
    let mut raw = Vec::with_capacity(1024);
    let mut buf = [0u8; 1024];
    let header_end = loop {
        if let Some(pos) = find_header_end(&raw) {
            break pos;
        }
        if raw.len() >= MAX_COLLAB_HEADER_BYTES {
            return Err((431, "Request Header Fields Too Large"));
        }
        let Some(remaining_time) = deadline.checked_duration_since(Instant::now()) else {
            return Err((408, "Request Timeout"));
        };
        if remaining_time.is_zero() {
            return Err((408, "Request Timeout"));
        }
        let _ = stream.set_read_timeout(Some(remaining_time));
        let n = stream.read(&mut buf).map_err(|err| {
            if matches!(
                err.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                (408, "Request Timeout")
            } else {
                (400, "Bad Request")
            }
        })?;
        if n == 0 {
            return Err((400, "Bad Request"));
        }
        raw.extend_from_slice(&buf[..n]);
    };

    let header_bytes = &raw[..header_end];
    let header_str = std::str::from_utf8(header_bytes).map_err(|_| (400, "Bad Request"))?;
    let mut lines = header_str.split("\r\n");
    let req_line = lines.next().ok_or((400, "Bad Request"))?;
    if req_line.contains('\n') || req_line.contains('\r') {
        return Err((400, "Bad Request"));
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() != 3 || !matches!(parts[2], "HTTP/1.1" | "HTTP/1.0") {
        return Err((400, "Malformed Request Line"));
    }
    let method = parts[0].to_string();
    let target = parts[1].to_string();

    let mut headers = BTreeMap::new();
    for line in lines {
        // Reject bare LF/CR smuggling inside headers.
        if line.contains('\n') || line.contains('\r') {
            return Err((400, "Malformed Header Line"));
        }
        let Some((k, v)) = line.split_once(':') else {
            return Err((400, "Malformed Header"));
        };
        let key = k.trim().to_ascii_lowercase();
        if key.is_empty() || key.chars().any(char::is_whitespace) {
            return Err((400, "Malformed Header Name"));
        }
        if key == "transfer-encoding" {
            return Err((501, "Transfer-Encoding Not Supported"));
        }
        if SINGLETON_SECURITY_HEADERS.contains(&key.as_str()) && headers.contains_key(&key) {
            return Err((400, "Duplicate Sensitive Header"));
        }
        headers.insert(key, v.trim().to_string());
    }

    let content_length: usize = match headers.get("content-length") {
        None => 0,
        Some(raw_len) => {
            let parsed = raw_len
                .parse::<usize>()
                .map_err(|_| (400, "Invalid Content-Length"))?;
            if parsed > MAX_COLLAB_BODY_BYTES {
                return Err((413, "Payload Too Large"));
            }
            parsed
        }
    };

    let mut body = raw[header_end + 4..].to_vec();
    while body.len() < content_length {
        let Some(remaining_time) = deadline.checked_duration_since(Instant::now()) else {
            return Err((408, "Request Timeout"));
        };
        if remaining_time.is_zero() {
            return Err((408, "Request Timeout"));
        }
        let _ = stream.set_read_timeout(Some(remaining_time));
        let remaining = content_length - body.len();
        let to_read = remaining.min(buf.len());
        let n = stream.read(&mut buf[..to_read]).map_err(|err| {
            if matches!(
                err.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) {
                (408, "Request Timeout")
            } else {
                (400, "Incomplete Request Body")
            }
        })?;
        if n == 0 {
            return Err((400, "Incomplete Request Body"));
        }
        body.extend_from_slice(&buf[..n]);
    }
    body.truncate(content_length);

    Ok(ParsedHttpRequest {
        method,
        target,
        headers,
        body,
    })
}

fn handle_connection(stream: &mut TcpStream, cfg: &CollabServerConfig, hub: &CollabHub) {
    let req = match read_http_request(stream, cfg.io_timeout) {
        Ok(r) => r,
        Err((status, msg)) => {
            let _ = write_json_response(stream, status, msg, &json!({ "ok": false, "error": msg }));
            return;
        }
    };

    let (path, query) = req
        .target
        .split_once('?')
        .unwrap_or((req.target.as_str(), ""));

    if req.method == "GET" && path == "/healthz" {
        let _ = write_json_response(
            stream,
            200,
            "OK",
            &json!({ "ok": true, "series": "v6", "a2a": "/.well-known/agent.json" }),
        );
        return;
    }

    if req.method == "GET" && path == "/.well-known/agent.json" {
        let snap = hub.snapshot();
        let card_opts = crate::a2a::A2aCardOptions {
            service_url: format!("http://{}", cfg.bind_addr),
            autonomy_level: snap.autonomy_level,
            allow_insecure_http: true,
            ..crate::a2a::A2aCardOptions::default()
        };
        match crate::a2a::build_omega_agent_card(&card_opts)
            .and_then(|c| serde_json::to_value(&c).map_err(|e| OmegaError::Persist(e.to_string())))
        {
            Ok(val) => {
                let _ = write_json_response(stream, 200, "OK", &val);
            }
            Err(err) => {
                let _ = write_json_response(
                    stream,
                    500,
                    "Internal Server Error",
                    &json!({ "ok": false, "error": err.to_string() }),
                );
            }
        }
        return;
    }

    // Constant-time fixed-length (SHA-256) Bearer token check so token length never leaks.
    let expected_digest = sha256(cfg.bearer_token.as_bytes());
    let authorized = req
        .headers
        .get("authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|tok| {
            let provided_digest = sha256(tok.as_bytes());
            ct_eq(&provided_digest, &expected_digest)
        });
    if !authorized {
        let _ = write_json_response(
            stream,
            401,
            "Unauthorized",
            &json!({ "ok": false, "error": "missing or invalid bearer token" }),
        );
        return;
    }

    // CSRF protection on mutating POST endpoints (Origin + Sec-Fetch-Site).
    if req.method == "POST" {
        if let Some(sfs) = req.headers.get("sec-fetch-site") {
            if sfs.eq_ignore_ascii_case("cross-site") {
                let _ = write_json_response(
                    stream,
                    403,
                    "Forbidden",
                    &json!({ "ok": false, "error": "cross-site POST blocked by Sec-Fetch-Site policy" }),
                );
                return;
            }
        }
        if let Some(origin) = req.headers.get("origin") {
            if !origin_is_allowed(origin, &cfg.allowed_origins) {
                let _ = write_json_response(
                    stream,
                    403,
                    "Forbidden",
                    &json!({ "ok": false, "error": "cross-origin POST blocked by CSRF policy" }),
                );
                return;
            }
        }
    }

    match (req.method.as_str(), path) {
        ("GET", "/api/v6/status") => {
            let snap = hub.snapshot();
            let _ = write_json_response(stream, 200, "OK", &json!({ "ok": true, "status": snap }));
        }
        ("GET", "/api/v6/events") => {
            // `?since=` wins; otherwise honour the standard SSE `Last-Event-ID` header.
            let since = if query.split('&').any(|p| p.starts_with("since=")) {
                parse_since_query(query)
            } else {
                req.headers
                    .get("last-event-id")
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .unwrap_or(0)
            };
            let events = hub.events_since(since);
            let _ = write_sse_response(stream, &events);
        }
        ("POST", "/api/v6/plan") => match serde_json::from_slice::<PlanGraph>(&req.body) {
            Ok(graph) => match hub.submit_plan(graph) {
                Ok(ev) => {
                    let _ =
                        write_json_response(stream, 200, "OK", &json!({ "ok": true, "event": ev }));
                }
                Err(err) => {
                    let _ = write_json_response(
                        stream,
                        400,
                        "Bad Request",
                        &json!({ "ok": false, "error": err.to_string() }),
                    );
                }
            },
            Err(err) => {
                let _ = write_json_response(
                    stream,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": format!("invalid PlanGraph JSON: {err}") }),
                );
            }
        },
        ("POST", "/api/v6/guidance") => match serde_json::from_slice::<Value>(&req.body) {
            Ok(val) => {
                let message = val.get("message").and_then(Value::as_str).unwrap_or("");
                match hub.inject_guidance(message) {
                    Ok(g) => {
                        let _ = write_json_response(
                            stream,
                            200,
                            "OK",
                            &json!({ "ok": true, "guidance": g }),
                        );
                    }
                    Err(err) => {
                        let _ = write_json_response(
                            stream,
                            400,
                            "Bad Request",
                            &json!({ "ok": false, "error": err.to_string() }),
                        );
                    }
                }
            }
            Err(err) => {
                let _ = write_json_response(
                    stream,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": format!("invalid JSON: {err}") }),
                );
            }
        },
        ("POST", "/api/v6/approve") => match serde_json::from_slice::<Value>(&req.body) {
            Ok(val) => {
                let node_id = val.get("node_id").and_then(Value::as_str).unwrap_or("");
                let decision = val.get("decision").and_then(Value::as_str).unwrap_or("");
                let reason = val
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or("operator decision");
                let approve = match decision {
                    "approve" => true,
                    "deny" => false,
                    _ => {
                        let _ = write_json_response(
                            stream,
                            400,
                            "Bad Request",
                            &json!({ "ok": false, "error": "decision must be 'approve' or 'deny'" }),
                        );
                        return;
                    }
                };
                match hub.decide_hitl(node_id, approve, reason) {
                    Ok(ev) => {
                        let _ = write_json_response(
                            stream,
                            200,
                            "OK",
                            &json!({ "ok": true, "event": ev }),
                        );
                    }
                    Err(err) => {
                        let _ = write_json_response(
                            stream,
                            400,
                            "Bad Request",
                            &json!({ "ok": false, "error": err.to_string() }),
                        );
                    }
                }
            }
            Err(err) => {
                let _ = write_json_response(
                    stream,
                    400,
                    "Bad Request",
                    &json!({ "ok": false, "error": format!("invalid JSON: {err}") }),
                );
            }
        },
        ("POST", "/a2a") | ("POST", "/") => {
            let reply = crate::a2a_server::dispatch_a2a_jsonrpc(hub, &req.body);
            crate::a2a_server::write_a2a_http_reply(stream, &reply);
        }
        ("POST", "/api/v6/kill-switch") => {
            let reason = serde_json::from_slice::<Value>(&req.body)
                .ok()
                .and_then(|v| v.get("reason").and_then(Value::as_str).map(String::from))
                .unwrap_or_else(|| "operator emergency halt".into());
            let ev = hub.trip_kill_switch(reason);
            let _ = write_json_response(stream, 200, "OK", &json!({ "ok": true, "event": ev }));
        }
        _ => {
            if crate::control_tower::handle_control_tower_route(
                stream,
                hub,
                req.method.as_str(),
                path,
                query,
                &req.body,
            ) {
                return;
            }
            let _ = write_json_response(
                stream,
                404,
                "Not Found",
                &json!({ "ok": false, "error": "unknown endpoint" }),
            );
        }
    }
}

fn origin_is_allowed(origin: &str, allowed_origins: &[String]) -> bool {
    if allowed_origins.iter().any(|a| a == origin) {
        return true;
    }
    let lowered = origin.to_ascii_lowercase();
    let Some(rest) = lowered
        .strip_prefix("http://")
        .or_else(|| lowered.strip_prefix("https://"))
    else {
        return false;
    };
    // Reject userinfo (`@`), paths (`/`), queries (`?`), fragments (`#`), or whitespace.
    if rest.is_empty()
        || rest.contains('@')
        || rest.contains('/')
        || rest.contains('?')
        || rest.contains('#')
        || rest.chars().any(char::is_whitespace)
    {
        return false;
    }
    // Parse exact loopback host (`localhost`, `127.0.0.1`, or `[::1]`) with optional `:port`.
    let (host, port_opt) = if let Some(after_v6) = rest.strip_prefix("[::1]") {
        if after_v6.is_empty() {
            ("[::1]", None)
        } else if let Some(p) = after_v6.strip_prefix(':') {
            ("[::1]", Some(p))
        } else {
            return false;
        }
    } else if let Some((h, p)) = rest.split_once(':') {
        (h, Some(p))
    } else {
        (rest, None)
    };

    if !matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
        return false;
    }
    match port_opt {
        None => true,
        Some(p) => {
            !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) && p.parse::<u16>().is_ok()
        }
    }
}

fn parse_since_query(query: &str) -> u64 {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "since" {
                if let Ok(parsed) = v.parse::<u64>() {
                    return parsed;
                }
            }
        }
    }
    0
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn write_json_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    payload: &Value,
) -> std::io::Result<()> {
    let body = serde_json::to_vec(payload).unwrap_or_else(|_| b"{}".to_vec());
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

/// Writes a bounded SSE snapshot-poll response honoring `?since=<id>` / `Last-Event-ID`
/// with an explicit `retry:` directive so browser `EventSource` clients avoid tight reconnect loops.
fn write_sse_response(stream: &mut TcpStream, events: &[CollabEvent]) -> std::io::Result<()> {
    let mut body = String::from("retry: 2000\n");
    if events.is_empty() {
        body.push_str(": no new events\n\n");
    } else {
        for ev in events {
            let data = serde_json::to_string(ev).unwrap_or_else(|_| "{}".into());
            body.push_str(&format!(
                "id: {}\nevent: {}\ndata: {}\n\n",
                ev.id, ev.kind, data
            ));
        }
    }
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-cache\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body.as_bytes())?;
    stream.flush()
}

fn lock_or_recover<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(g) => g,
        Err(p) => p.into_inner(),
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
