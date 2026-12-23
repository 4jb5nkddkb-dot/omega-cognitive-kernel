//! Persistent Human-in-the-Loop (HITL) approval store, TTL expiration, webhook notifications,
//! and single-use approval grants for destructive MCP tool calls (`v2.4.0` Phase 2).

use crate::error::{OmegaError, Result};
use crate::{new_uuid, now_utc};
#[cfg(not(target_arch = "wasm32"))]
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use uuid::Uuid;

/// Default Time-To-Live for pending HITL approval tickets (15 minutes).
pub const DEFAULT_APPROVAL_TTL_SECS: u64 = 900;

/// Lifecycle state of a single HITL approval ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    /// Awaiting explicit human decision (`approve` or `deny`).
    Pending,
    /// Explicitly approved by an operator and eligible for single-use execution.
    Approved,
    /// Explicitly denied by an operator; execution is permanently blocked.
    Denied,
    /// Exceeded its TTL without a decision; automatically treated as denied and audited.
    Expired,
}

impl ApprovalStatus {
    /// Canonical lowercase snake_case label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Denied => "denied",
            Self::Expired => "expired",
        }
    }

    /// Parse a CLI or API status filter string.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pending" => Some(Self::Pending),
            "approved" => Some(Self::Approved),
            "denied" => Some(Self::Denied),
            "expired" => Some(Self::Expired),
            _ => None,
        }
    }
}

/// Persistent approval ticket created whenever a runtime task requests a `destructive` tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalTicket {
    /// Unique approval ticket identifier.
    pub ticket_id: Uuid,
    /// Causal trace identifier of the suspended task.
    pub trace_id: Uuid,
    /// Suspended runtime task identifier.
    pub task_id: Uuid,
    /// Target MCP server name.
    pub server: String,
    /// Target destructive tool name.
    pub tool: String,
    /// Tool call arguments shown to the operator for review.
    pub arguments: Value,
    /// Human-readable reason explaining why approval is required.
    pub reason: String,
    /// Current lifecycle status.
    pub status: ApprovalStatus,
    /// UTC creation timestamp in milliseconds since Unix epoch.
    pub created_at_ms: i64,
    /// UTC expiration deadline in milliseconds since Unix epoch.
    pub expires_at_ms: i64,
    /// UTC timestamp when the ticket was approved, denied, or expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_at_ms: Option<i64>,
    /// Operator identity that approved/denied the ticket (or `"system:ttl"` on expiry).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    /// Optional operator review note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_note: Option<String>,
    /// Single-use flag set to `true` once the approved tool call has consumed this grant.
    #[serde(default)]
    pub consumed: bool,
}

/// Notification hook invoked when a new [`ApprovalTicket`] is created.
pub trait ApprovalNotifier: Send + Sync {
    /// Deliver an out-of-band notification (e.g. Webhook, Slack, email) for `ticket`.
    fn notify(&self, ticket: &ApprovalTicket) -> Result<()>;
}

/// HTTP Webhook [`ApprovalNotifier`] using `ureq`.
#[cfg(feature = "ureq")]
#[derive(Clone)]
pub struct HttpApprovalNotifier {
    url: String,
    authorization: Option<String>,
    timeout_secs: u64,
}

#[cfg(feature = "ureq")]
impl std::fmt::Debug for HttpApprovalNotifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpApprovalNotifier")
            .field("url", &self.url)
            .field(
                "authorization",
                &self.authorization.as_ref().map(|_| "<redacted>"),
            )
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

#[cfg(feature = "ureq")]
impl HttpApprovalNotifier {
    /// Create a webhook notifier posting JSON tickets to `url`.
    pub fn new(url: impl Into<String>, authorization: Option<String>, timeout_secs: u64) -> Self {
        Self {
            url: url.into(),
            authorization,
            timeout_secs: timeout_secs.max(1),
        }
    }
}

#[cfg(feature = "ureq")]
impl ApprovalNotifier for HttpApprovalNotifier {
    fn notify(&self, ticket: &ApprovalTicket) -> Result<()> {
        let parsed = url::Url::parse(self.url.trim()).map_err(|_| {
            OmegaError::Config(
                "HttpApprovalNotifier URL must be a valid http:// or https:// URL".into(),
            )
        })?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err(OmegaError::Config(
                "HttpApprovalNotifier URL must use http:// or https:// with a host".into(),
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(OmegaError::Config(
                "HttpApprovalNotifier URL must not embed credentials in userinfo".into(),
            ));
        }
        let is_https = parsed.scheme() == "https";
        crate::ensure_ureq_tls_provider();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(self.timeout_secs)))
            .https_only(is_https)
            .max_redirects(0)
            .build()
            .new_agent();
        let mut req = agent
            .post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json");
        if let Some(auth) = &self.authorization {
            req = req.header("Authorization", auth);
        }
        let body = serde_json::to_string(&json!({
            "event": "omega.approval_required",
            "ticket": ticket,
        }))
        .map_err(|error| {
            OmegaError::Other(anyhow::anyhow!(
                "failed to serialize approval notification: {error}"
            ))
        })?;
        let _ = req.send(body.as_str()).map_err(|error| {
            OmegaError::Other(anyhow::anyhow!(
                "approval webhook POST to {} failed: {error}",
                self.url
            ))
        })?;
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ApprovalStoreFile {
    tickets: BTreeMap<Uuid, ApprovalTicket>,
}

/// Durable file-backed HITL approval store with `fsync` audit trail and TTL expiry.
pub struct ApprovalStore {
    state_path: PathBuf,
    audit_path: PathBuf,
    lock_path: PathBuf,
    io_lock: Mutex<()>,
    notifier: Option<Arc<dyn ApprovalNotifier>>,
}

struct ApprovalLockGuard<'a> {
    _mutex_guard: MutexGuard<'a, ()>,
    _lock_file: std::fs::File,
}

impl ApprovalStore {
    /// Open or initialize an [`ApprovalStore`] persisted at `state_path` (e.g. `<state-dir>/approvals.json`).
    pub fn open(state_path: impl Into<PathBuf>) -> Result<Self> {
        let state_path = state_path.into();
        if let Some(parent) = state_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            crate::private_fs::create_dir_all(parent).map_err(|error| {
                OmegaError::Persist(format!("create approval store dir: {error}"))
            })?;
        }
        let audit_path = state_path.with_file_name("approvals-audit.jsonl");
        let lock_path = state_path.with_extension("lock");
        Ok(Self {
            state_path,
            audit_path,
            lock_path,
            io_lock: Mutex::new(()),
            notifier: None,
        })
    }

    /// Attach an [`ApprovalNotifier`] to push alerts whenever a destructive tool is suspended.
    pub fn with_notifier(mut self, notifier: Arc<dyn ApprovalNotifier>) -> Self {
        self.notifier = Some(notifier);
        self
    }

    fn acquire_io_lock(&self) -> Result<ApprovalLockGuard<'_>> {
        let mutex_guard = self
            .io_lock
            .lock()
            .map_err(|_| OmegaError::Persist("approval store lock poisoned".into()))?;
        let lock_file = crate::private_fs::open_options()
            .create(true)
            .read(true)
            .write(true)
            .open(&self.lock_path)
            .map_err(|error| OmegaError::Persist(format!("open approval lock file: {error}")))?;
        #[cfg(not(target_arch = "wasm32"))]
        lock_file
            .lock_exclusive()
            .map_err(|error| OmegaError::Persist(format!("lock approval store: {error}")))?;
        Ok(ApprovalLockGuard {
            _mutex_guard: mutex_guard,
            _lock_file: lock_file,
        })
    }

    /// Path to the JSON state file storing approval tickets.
    pub fn state_path(&self) -> &Path {
        &self.state_path
    }

    /// Path to the append-only `fsync` audit trail for approval lifecycle transitions.
    pub fn audit_path(&self) -> &Path {
        &self.audit_path
    }

    fn load_unlocked(&self) -> Result<ApprovalStoreFile> {
        if !self.state_path.exists() {
            return Ok(ApprovalStoreFile::default());
        }
        let raw = std::fs::read_to_string(&self.state_path)
            .map_err(|error| OmegaError::Persist(format!("read approvals state: {error}")))?;
        if raw.trim().is_empty() {
            return Ok(ApprovalStoreFile::default());
        }
        serde_json::from_str(&raw)
            .map_err(|error| OmegaError::Persist(format!("parse approvals state: {error}")))
    }

    fn save_unlocked(&self, data: &ApprovalStoreFile) -> Result<()> {
        let tmp_path = self
            .state_path
            .with_extension(format!("json.tmp.{}", new_uuid()));
        let bytes = serde_json::to_vec_pretty(data)
            .map_err(|error| OmegaError::Persist(format!("serialize approvals state: {error}")))?;
        {
            let mut file = crate::private_fs::open_options()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&tmp_path)
                .map_err(|error| OmegaError::Persist(format!("open temp approvals: {error}")))?;
            file.write_all(&bytes)
                .map_err(|error| OmegaError::Persist(format!("write temp approvals: {error}")))?;
            file.sync_all()
                .map_err(|error| OmegaError::Persist(format!("fsync temp approvals: {error}")))?;
        }
        std::fs::rename(&tmp_path, &self.state_path)
            .map_err(|error| OmegaError::Persist(format!("replace approvals state: {error}")))?;
        Ok(())
    }

    fn append_audit_unlocked(
        &self,
        action: &str,
        ticket: &ApprovalTicket,
        note: Option<&str>,
    ) -> Result<()> {
        const MAX_APPROVAL_AUDIT_BYTES: u64 = 8 * 1024 * 1024;
        if let Ok(meta) = std::fs::metadata(&self.audit_path) {
            if meta.len() >= MAX_APPROVAL_AUDIT_BYTES {
                let backup = self.audit_path.with_extension("jsonl.1");
                let _ = std::fs::remove_file(&backup);
                let _ = std::fs::rename(&self.audit_path, &backup);
            }
        }
        let mut file = crate::private_fs::open_options()
            .create(true)
            .append(true)
            .open(&self.audit_path)
            .map_err(|error| OmegaError::Persist(format!("open approvals audit log: {error}")))?;
        let line = serde_json::to_string(&json!({
            "ts_ms": now_utc().timestamp_millis(),
            "action": action,
            "ticket_id": ticket.ticket_id,
            "trace_id": ticket.trace_id,
            "task_id": ticket.task_id,
            "server": ticket.server,
            "tool": ticket.tool,
            "status": ticket.status.as_str(),
            "decided_by": ticket.decided_by,
            "note": note.or(ticket.decision_note.as_deref()),
        }))
        .map_err(|error| OmegaError::Persist(format!("serialize approval audit: {error}")))?;
        writeln!(file, "{line}")
            .map_err(|error| OmegaError::Persist(format!("write approval audit: {error}")))?;
        file.sync_all()
            .map_err(|error| OmegaError::Persist(format!("fsync approval audit: {error}")))?;
        Ok(())
    }

    fn expire_stale_unlocked(&self, data: &mut ApprovalStoreFile) -> Result<Vec<ApprovalTicket>> {
        let now_ms = now_utc().timestamp_millis();
        let mut expired = Vec::new();
        for ticket in data.tickets.values_mut() {
            if ticket.status == ApprovalStatus::Pending && now_ms >= ticket.expires_at_ms {
                ticket.status = ApprovalStatus::Expired;
                ticket.decided_at_ms = Some(now_ms);
                ticket.decided_by = Some("system:ttl".into());
                ticket.decision_note =
                    Some("approval TTL elapsed; automatically treated as denied".into());
                expired.push(ticket.clone());
            }
        }
        if !expired.is_empty() {
            self.save_unlocked(data)?;
            for ticket in &expired {
                self.append_audit_unlocked("expired_denied", ticket, None)?;
            }
        }
        Ok(expired)
    }

    /// Create a new `Pending` approval ticket with TTL `ttl_secs`, persist it, audit it,
    /// and trigger the optional [`ApprovalNotifier`].
    #[allow(clippy::too_many_arguments)]
    pub fn create_ticket(
        &self,
        trace_id: Uuid,
        task_id: Uuid,
        server: impl Into<String>,
        tool: impl Into<String>,
        arguments: Value,
        reason: impl Into<String>,
        ttl_secs: u64,
    ) -> Result<ApprovalTicket> {
        let now_ms = now_utc().timestamp_millis();
        let ttl_ms = i64::try_from(ttl_secs.max(1).saturating_mul(1_000)).unwrap_or(i64::MAX);
        let ticket = ApprovalTicket {
            ticket_id: new_uuid(),
            trace_id,
            task_id,
            server: server.into(),
            tool: tool.into(),
            arguments,
            reason: reason.into(),
            status: ApprovalStatus::Pending,
            created_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(ttl_ms),
            decided_at_ms: None,
            decided_by: None,
            decision_note: None,
            consumed: false,
        };

        {
            let _guard = self.acquire_io_lock()?;
            let mut data = self.load_unlocked()?;
            let _ = self.expire_stale_unlocked(&mut data)?;
            data.tickets.insert(ticket.ticket_id, ticket.clone());
            self.save_unlocked(&data)?;
            self.append_audit_unlocked("created", &ticket, None)?;
        }

        if let Some(notifier) = &self.notifier {
            let _ = notifier.notify(&ticket);
        }
        Ok(ticket)
    }

    /// Sweep all `Pending` tickets past their TTL, mark them `Expired` (auto-denied),
    /// and record audit entries.
    pub fn expire_stale(&self) -> Result<Vec<ApprovalTicket>> {
        let _guard = self.acquire_io_lock()?;
        let mut data = self.load_unlocked()?;
        self.expire_stale_unlocked(&mut data)
    }

    /// List tickets (optionally filtered by [`ApprovalStatus`]), ordered newest first.
    pub fn list(&self, status_filter: Option<ApprovalStatus>) -> Result<Vec<ApprovalTicket>> {
        let _guard = self.acquire_io_lock()?;
        let mut data = self.load_unlocked()?;
        let _ = self.expire_stale_unlocked(&mut data)?;
        let mut out: Vec<ApprovalTicket> = data
            .tickets
            .into_values()
            .filter(|t| status_filter.is_none_or(|want| t.status == want))
            .collect();
        out.sort_by(|a, b| {
            b.created_at_ms
                .cmp(&a.created_at_ms)
                .then_with(|| a.ticket_id.cmp(&b.ticket_id))
        });
        Ok(out)
    }

    /// Fetch a single ticket by ID (after sweeping stale TTLs).
    pub fn get(&self, ticket_id: Uuid) -> Result<Option<ApprovalTicket>> {
        let _guard = self.acquire_io_lock()?;
        let mut data = self.load_unlocked()?;
        let _ = self.expire_stale_unlocked(&mut data)?;
        Ok(data.tickets.get(&ticket_id).cloned())
    }

    /// Explicitly approve a `Pending` ticket. Fails closed if already decided or expired.
    pub fn approve(
        &self,
        ticket_id: Uuid,
        actor: impl Into<String>,
        note: Option<String>,
    ) -> Result<ApprovalTicket> {
        let _guard = self.acquire_io_lock()?;
        let mut data = self.load_unlocked()?;
        let _ = self.expire_stale_unlocked(&mut data)?;
        let ticket = data
            .tickets
            .get_mut(&ticket_id)
            .ok_or_else(|| OmegaError::Config(format!("approval ticket {ticket_id} not found")))?;
        if ticket.status != ApprovalStatus::Pending {
            return Err(OmegaError::ExecutionBlocked(format!(
                "cannot approve ticket {ticket_id}: current status is '{}'",
                ticket.status.as_str()
            )));
        }
        ticket.status = ApprovalStatus::Approved;
        ticket.decided_at_ms = Some(now_utc().timestamp_millis());
        ticket.decided_by = Some(actor.into());
        ticket.decision_note = note;
        let updated = ticket.clone();
        self.save_unlocked(&data)?;
        self.append_audit_unlocked("approved", &updated, None)?;
        Ok(updated)
    }

    /// Explicitly deny a `Pending` ticket. Fails closed if already decided or expired.
    pub fn deny(
        &self,
        ticket_id: Uuid,
        actor: impl Into<String>,
        note: Option<String>,
    ) -> Result<ApprovalTicket> {
        let _guard = self.acquire_io_lock()?;
        let mut data = self.load_unlocked()?;
        let _ = self.expire_stale_unlocked(&mut data)?;
        let ticket = data
            .tickets
            .get_mut(&ticket_id)
            .ok_or_else(|| OmegaError::Config(format!("approval ticket {ticket_id} not found")))?;
        if ticket.status != ApprovalStatus::Pending {
            return Err(OmegaError::ExecutionBlocked(format!(
                "cannot deny ticket {ticket_id}: current status is '{}'",
                ticket.status.as_str()
            )));
        }
        ticket.status = ApprovalStatus::Denied;
        ticket.decided_at_ms = Some(now_utc().timestamp_millis());
        ticket.decided_by = Some(actor.into());
        ticket.decision_note = note;
        let updated = ticket.clone();
        self.save_unlocked(&data)?;
        self.append_audit_unlocked("denied", &updated, None)?;
        Ok(updated)
    }

    /// Atomically consume a single-use `Approved` ticket matching `(task_id, server, tool)`.
    pub fn consume_approved_for_call(
        &self,
        task_id: Uuid,
        server: &str,
        tool: &str,
    ) -> Result<Option<ApprovalTicket>> {
        let _guard = self.acquire_io_lock()?;
        let mut data = self.load_unlocked()?;
        let _ = self.expire_stale_unlocked(&mut data)?;

        let matched_id = data
            .tickets
            .values()
            .find(|t| {
                t.task_id == task_id
                    && t.server == server
                    && t.tool == tool
                    && t.status == ApprovalStatus::Approved
                    && !t.consumed
            })
            .map(|t| t.ticket_id);

        let Some(ticket_id) = matched_id else {
            return Ok(None);
        };
        let ticket = data
            .tickets
            .get_mut(&ticket_id)
            .ok_or_else(|| OmegaError::Persist(format!("approval ticket {ticket_id} vanished")))?;
        ticket.consumed = true;
        let consumed_ticket = ticket.clone();
        self.save_unlocked(&data)?;
        self.append_audit_unlocked("consumed", &consumed_ticket, None)?;
        Ok(Some(consumed_ticket))
    }

    /// Prune older terminal (`consumed approved`, `denied`, `expired`) tickets from
    /// `approvals.json`, keeping `Pending`, unconsumed `Approved`, and up to `retain_recent`
    /// most-recent terminal tickets so 7x24 state stays bounded.
    pub fn prune_terminal_tickets(&self, retain_recent: usize) -> Result<usize> {
        let _guard = self.acquire_io_lock()?;
        let mut data = self.load_unlocked()?;
        let mut terminal_ids: Vec<(i64, Uuid)> = data
            .tickets
            .values()
            .filter(|t| {
                matches!(t.status, ApprovalStatus::Denied | ApprovalStatus::Expired)
                    || (t.status == ApprovalStatus::Approved && t.consumed)
            })
            .map(|t| (t.created_at_ms, t.ticket_id))
            .collect();
        if terminal_ids.len() <= retain_recent {
            return Ok(0);
        }
        terminal_ids.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        let mut pruned = 0usize;
        for (_, id) in terminal_ids.into_iter().skip(retain_recent) {
            if data.tickets.remove(&id).is_some() {
                pruned += 1;
            }
        }
        if pruned > 0 {
            self.save_unlocked(&data)?;
        }
        Ok(pruned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingNotifier(AtomicUsize);

    impl ApprovalNotifier for CountingNotifier {
        fn notify(&self, _ticket: &ApprovalTicket) -> Result<()> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    #[test]
    fn approval_store_supports_create_notify_approve_consume_and_ttl_expiry() {
        let dir = std::env::temp_dir().join(format!("omega_approvals_test_{}", new_uuid()));
        let _ = std::fs::remove_dir_all(&dir);
        let notifier = Arc::new(CountingNotifier(AtomicUsize::new(0)));
        let store = ApprovalStore::open(dir.join("approvals.json"))
            .expect("open store")
            .with_notifier(Arc::clone(&notifier) as Arc<dyn ApprovalNotifier>);

        let trace_id = new_uuid();
        let task_id = new_uuid();
        let t1 = store
            .create_ticket(
                trace_id,
                task_id,
                "github",
                "delete_branch",
                json!({"branch": "old-exp"}),
                "destructive branch deletion",
                60,
            )
            .expect("create t1");
        assert_eq!(notifier.0.load(Ordering::SeqCst), 1);
        assert_eq!(t1.status, ApprovalStatus::Pending);

        // Not approved yet -> cannot consume
        assert!(store
            .consume_approved_for_call(task_id, "github", "delete_branch")
            .expect("consume")
            .is_none());

        // Approve -> single-use consume succeeds once, then returns None
        let approved = store
            .approve(t1.ticket_id, "operator-alice", Some("looks safe".into()))
            .expect("approve");
        assert_eq!(approved.status, ApprovalStatus::Approved);

        let consumed = store
            .consume_approved_for_call(task_id, "github", "delete_branch")
            .expect("consume 1")
            .expect("should consume");
        assert!(consumed.consumed);
        assert!(store
            .consume_approved_for_call(task_id, "github", "delete_branch")
            .expect("consume 2")
            .is_none());

        // Expired ticket cannot be approved and is audited as expired_denied
        let t2 = store
            .create_ticket(
                trace_id,
                task_id,
                "prod_db",
                "drop_table",
                json!({}),
                "destructive sql",
                1,
            )
            .expect("create t2");
        // Force expires_at_ms into the past on disk to test deterministic expiry without sleeping
        {
            let mut raw: Value =
                serde_json::from_str(&std::fs::read_to_string(store.state_path()).expect("read"))
                    .expect("parse");
            raw["tickets"][t2.ticket_id.to_string()]["expires_at_ms"] = json!(1);
            std::fs::write(
                store.state_path(),
                serde_json::to_vec_pretty(&raw).expect("ser"),
            )
            .expect("write");
        }
        let err = store
            .approve(t2.ticket_id, "operator-bob", None)
            .expect_err("expired ticket must not be approved");
        assert!(err.to_string().contains("expired"));

        let audit_text = std::fs::read_to_string(store.audit_path()).expect("read audit");
        assert!(audit_text.contains("expired_denied"));
        assert!(audit_text.contains("approved"));
        assert!(audit_text.contains("consumed"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approval_store_concurrent_instances_do_not_lose_updates() {
        let dir = std::env::temp_dir().join(format!("omega_app_conc_{}", new_uuid()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("approvals.json");

        let mut handles = Vec::new();
        for i in 0..8 {
            let p = path.clone();
            handles.push(std::thread::spawn(move || {
                // Separate ApprovalStore instances simulate separate OS processes sharing approvals.json.
                let store = ApprovalStore::open(p).expect("open store");
                let t = store
                    .create_ticket(
                        new_uuid(),
                        new_uuid(),
                        "srv",
                        format!("tool_{i}"),
                        json!({"i": i}),
                        "test",
                        60,
                    )
                    .expect("create");
                store.approve(t.ticket_id, "op", None).expect("approve");
            }));
        }
        for h in handles {
            h.join().expect("join");
        }
        let store = ApprovalStore::open(&path).expect("reopen");
        let all = store.list(Some(ApprovalStatus::Approved)).expect("list");
        assert_eq!(all.len(), 8);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn approval_store_prunes_old_terminal_tickets_while_preserving_active_ones() {
        let dir = std::env::temp_dir().join(format!("omega_app_prune_{}", new_uuid()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ApprovalStore::open(dir.join("approvals.json")).expect("open");

        let pending = store
            .create_ticket(
                new_uuid(),
                new_uuid(),
                "fs",
                "write",
                serde_json::json!({}),
                "pending",
                60,
            )
            .expect("pending");
        let unconsumed = store
            .create_ticket(
                new_uuid(),
                new_uuid(),
                "fs",
                "write",
                serde_json::json!({}),
                "unconsumed",
                60,
            )
            .expect("unconsumed");
        store
            .approve(unconsumed.ticket_id, "op", None)
            .expect("approve unconsumed");

        for _ in 0..3 {
            let t = store
                .create_ticket(
                    new_uuid(),
                    new_uuid(),
                    "fs",
                    "delete",
                    serde_json::json!({}),
                    "deny",
                    60,
                )
                .expect("deny candidate");
            store.deny(t.ticket_id, "op", None).expect("deny");
        }
        let task_id = new_uuid();
        let consumed = store
            .create_ticket(
                new_uuid(),
                task_id,
                "fs",
                "move",
                serde_json::json!({}),
                "move",
                60,
            )
            .expect("consumed candidate");
        store
            .approve(consumed.ticket_id, "op", None)
            .expect("approve");
        store
            .consume_approved_for_call(task_id, "fs", "move")
            .expect("consume")
            .expect("was consumed");

        let pruned = store.prune_terminal_tickets(2).expect("prune");
        assert_eq!(pruned, 2);

        let remaining = store.list(None).expect("list");
        assert_eq!(remaining.len(), 4);
        assert!(remaining.iter().any(|t| t.ticket_id == pending.ticket_id));
        assert!(remaining
            .iter()
            .any(|t| t.ticket_id == unconsumed.ticket_id));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
