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

mod http;

pub use http::{CollabServer, CollabServerHandle};

use crate::autonomy::AutonomyPolicy;
use crate::plan_store::PlanStore;
use crate::planner::{PlanGraph, PlanNodeStatus};
use crate::world::WorldState;
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
