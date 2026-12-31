//! Federated A2A `v0.2.5` Multi-Agent Discovery & Governance-Verified Router (`v8.0` Phase 2).
//!
//! Enables an Omega orchestrator to discover remote A2A peer agents via
//! `GET /.well-known/agent.json`, enforce minimum cryptographic & governance invariants
//! fail-closed before admitting any peer, and route `tasks/send` workloads by skill with
//! mandatory SHA-256 transition-chain verification and automatic peer failover.
//!
//! Security invariants:
//! - **Zero plaintext secrets**: [`FederatedPeerSpec`] accepts only an environment variable
//!   name (`bearer_token_env`) and rejects raw tokens or invalid identifiers fail-closed.
//! - **Fail-closed transport**: enforces `https://` for non-loopback peers, blocks userinfo
//!   `@` / query `?`, disables HTTP redirects (`max_redirects = 0`), and caps payloads at
//!   [`MAX_FEDERATION_RESPONSE_BYTES`].
//! - **Governance gate**: remote Agent Cards failing [`crate::a2a::validate_agent_card`] or the local
//!   [`FederatedGovernancePolicy`] (e.g., missing `forbidUnsafeCode` or `lifoRollback`) are
//!   marked [`FederatedPeerHealth::RejectedPolicy`] and never receive tasks.
//! - **Tamper-evident responses**: every returned [`A2aTask`] is verified with
//!   [`verify_a2a_task_chain`]; tampered replies are rejected fail-closed.

#[cfg(test)]
mod tests;
pub mod types;

pub use types::{
    FederatedDispatchAttempt, FederatedDispatchReport, FederatedDispatchRequest,
    FederatedGovernancePolicy, FederatedPeerHealth, FederatedPeerRecord, FederatedPeerSpec,
    MAX_FEDERATED_PEERS, MAX_FEDERATION_RESPONSE_BYTES, MAX_FEDERATION_STORE_BYTES,
};

use crate::a2a::A2aAgentCard;
use crate::a2a_server::{verify_a2a_task_chain, A2aTask, MAX_A2A_TEXT_BYTES};
use omega_core::{OmegaError, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use types::{validate_ascii_id, validate_peer_base_url};

/// Transport abstraction for A2A peer discovery and JSON-RPC `tasks/send`.
pub trait FederatedTransport: Send + Sync {
    /// Fetches `GET <base_url>/.well-known/agent.json`.
    fn fetch_agent_card(&self, spec: &FederatedPeerSpec) -> Result<A2aAgentCard>;
    /// Sends `POST <base_url>/a2a` with a JSON-RPC 2.0 body and returns the parsed JSON body.
    fn send_a2a_rpc(&self, spec: &FederatedPeerSpec, body: &Value) -> Result<Value>;
}

/// Hardened `ureq` HTTP transport for live federated A2A peers.
#[cfg(feature = "http-llm")]
#[derive(Debug, Default, Clone)]
pub struct HttpFederatedTransport;

#[cfg(feature = "http-llm")]
impl HttpFederatedTransport {
    fn build_agent(timeout_secs: u64) -> ureq::Agent {
        let timeout = timeout_secs.clamp(2, 60);
        ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(timeout)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into()
    }

    fn read_bounded_body(
        mut resp: ureq::http::Response<ureq::Body>,
        ctx: &str,
    ) -> Result<(u16, String)> {
        use std::io::Read;
        let status = resp.status().as_u16();
        let mut raw = Vec::new();
        resp.body_mut()
            .as_reader()
            .take((MAX_FEDERATION_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut raw)
            .map_err(|e| OmegaError::ExecutionBlocked(format!("{ctx}: read body failed: {e}")))?;
        if raw.len() > MAX_FEDERATION_RESPONSE_BYTES {
            return Err(OmegaError::SandboxRejection(format!(
                "{ctx}: response exceeded {MAX_FEDERATION_RESPONSE_BYTES} bytes"
            )));
        }
        Ok((status, String::from_utf8_lossy(&raw).into_owned()))
    }
}

#[cfg(feature = "http-llm")]
impl FederatedTransport for HttpFederatedTransport {
    fn fetch_agent_card(&self, spec: &FederatedPeerSpec) -> Result<A2aAgentCard> {
        spec.validate()?;
        let url = format!("{}/.well-known/agent.json", spec.normalized_base_url());
        let agent = Self::build_agent(spec.timeout_secs);
        let resp = agent
            .get(&url)
            .header("Accept", "application/json")
            .call()
            .map_err(|e| {
                OmegaError::ExecutionBlocked(format!(
                    "federation discovery GET '{url}' failed: {e}"
                ))
            })?;
        let (status, text) = Self::read_bounded_body(resp, &format!("GET {url}"))?;
        if !(200..300).contains(&status) {
            return Err(OmegaError::ExecutionBlocked(format!(
                "federation discovery '{url}' returned HTTP {status}: {}",
                truncate_detail(&text, 200)
            )));
        }
        serde_json::from_str::<A2aAgentCard>(&text).map_err(|e| {
            OmegaError::SandboxRejection(format!("invalid A2A Agent Card JSON from '{url}': {e}"))
        })
    }

    fn send_a2a_rpc(&self, spec: &FederatedPeerSpec, body: &Value) -> Result<Value> {
        spec.validate()?;
        let url = format!("{}/a2a", spec.normalized_base_url());
        let token = spec.resolve_bearer_token()?;
        let payload = serde_json::to_string(body)
            .map_err(|e| OmegaError::Config(format!("serialize A2A RPC request: {e}")))?;
        let agent = Self::build_agent(spec.timeout_secs);
        let mut req = agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json");
        if let Some(tok) = token {
            req = req.header("Authorization", &format!("Bearer {tok}"));
        }
        let resp = req.send(payload.as_str()).map_err(|e| {
            OmegaError::ExecutionBlocked(format!("federation RPC POST '{url}' failed: {e}"))
        })?;
        let (status, text) = Self::read_bounded_body(resp, &format!("POST {url}"))?;
        if status == 401 || status == 403 {
            return Err(OmegaError::ExecutionBlocked(format!(
                "federated peer '{}' rejected credentials (HTTP {status})",
                spec.peer_id
            )));
        }
        let parsed: Value = serde_json::from_str(&text).map_err(|e| {
            OmegaError::SandboxRejection(format!(
                "non-JSON A2A response from '{}' (HTTP {status}): {e}",
                spec.peer_id
            ))
        })?;
        if !(200..300).contains(&status) && parsed.get("error").is_none() {
            return Err(OmegaError::ExecutionBlocked(format!(
                "federated peer '{}' returned HTTP {status}: {}",
                spec.peer_id,
                truncate_detail(&text, 200)
            )));
        }
        Ok(parsed)
    }
}

/// Thread-safe federated A2A peer registry & governance-verified multi-agent router.
pub struct FederatedAgentRegistry {
    policy: FederatedGovernancePolicy,
    peers: Mutex<BTreeMap<String, FederatedPeerRecord>>,
}

impl FederatedAgentRegistry {
    /// Creates an empty registry enforcing `policy`.
    pub fn new(policy: FederatedGovernancePolicy) -> Self {
        Self {
            policy,
            peers: Mutex::new(BTreeMap::new()),
        }
    }

    /// Returns the active [`FederatedGovernancePolicy`].
    pub fn policy(&self) -> &FederatedGovernancePolicy {
        &self.policy
    }

    /// Registers a peer specification fail-closed (validates ID, URL, env-var token hygiene, and capacity).
    pub fn register_peer(&self, spec: FederatedPeerSpec) -> Result<FederatedPeerRecord> {
        spec.validate()?;
        if !self.policy.allow_insecure_http {
            validate_peer_base_url(&spec.base_url, false)?;
        }
        let mut guard = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        if guard.contains_key(&spec.peer_id) {
            return Err(OmegaError::Config(format!(
                "duplicate federated peer_id '{}'",
                spec.peer_id
            )));
        }
        if guard.len() >= MAX_FEDERATED_PEERS {
            return Err(OmegaError::ConstraintViolation(format!(
                "federated peer registry reached capacity ({MAX_FEDERATED_PEERS})"
            )));
        }
        let rec = FederatedPeerRecord {
            spec: spec.clone(),
            health: FederatedPeerHealth::Unknown,
            card: None,
            last_checked_secs: None,
            last_error: None,
            successful_dispatches: 0,
            failed_dispatches: 0,
        };
        guard.insert(spec.peer_id, rec.clone());
        Ok(rec)
    }

    /// Removes a peer from the registry by ID.
    pub fn remove_peer(&self, peer_id: &str) -> bool {
        self.peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(peer_id)
            .is_some()
    }

    /// Fetches a snapshot of a single peer record.
    pub fn get_peer(&self, peer_id: &str) -> Option<FederatedPeerRecord> {
        self.peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(peer_id)
            .cloned()
    }

    /// Lists all registered peers ordered by priority descending, then `peer_id`.
    pub fn list_peers(&self) -> Vec<FederatedPeerRecord> {
        let mut list: Vec<FederatedPeerRecord> = self
            .peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        list.sort_by(|a, b| {
            b.spec
                .priority
                .cmp(&a.spec.priority)
                .then_with(|| a.spec.peer_id.cmp(&b.spec.peer_id))
        });
        list
    }

    /// Discovers one peer via `transport`, evaluates its Agent Card against `policy`, and updates state.
    pub fn discover_peer_with_transport(
        &self,
        peer_id: &str,
        transport: &dyn FederatedTransport,
    ) -> Result<FederatedPeerRecord> {
        let spec = self
            .get_peer(peer_id)
            .map(|r| r.spec)
            .ok_or_else(|| OmegaError::Config(format!("federated peer '{peer_id}' not found")))?;
        let now = now_epoch_secs();
        let (health, card, err_msg) = match transport.fetch_agent_card(&spec) {
            Ok(fetched) => match self.policy.evaluate_card(&fetched) {
                Ok(()) => (FederatedPeerHealth::Healthy, Some(fetched), None),
                Err(policy_err) => (
                    FederatedPeerHealth::RejectedPolicy,
                    Some(fetched),
                    Some(policy_err.to_string()),
                ),
            },
            Err(net_err) => (
                FederatedPeerHealth::Unreachable,
                None,
                Some(net_err.to_string()),
            ),
        };
        let mut guard = self.peers.lock().unwrap_or_else(|e| e.into_inner());
        let rec = guard
            .get_mut(peer_id)
            .ok_or_else(|| OmegaError::Config(format!("federated peer '{peer_id}' not found")))?;
        rec.health = health;
        rec.card = card;
        rec.last_checked_secs = Some(now);
        rec.last_error = err_msg;
        Ok(rec.clone())
    }

    /// Discovers all registered peers using `transport`.
    pub fn discover_all_with_transport(
        &self,
        transport: &dyn FederatedTransport,
    ) -> Vec<FederatedPeerRecord> {
        let ids: Vec<String> = self
            .list_peers()
            .into_iter()
            .map(|r| r.spec.peer_id)
            .collect();
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Ok(rec) = self.discover_peer_with_transport(&id, transport) {
                out.push(rec);
            }
        }
        out
    }

    /// Routes an A2A `tasks/send` request to the highest-priority compliant peer supporting
    /// `req.skill_id`, verifies the returned SHA-256 transition chain fail-closed, and fails over
    /// automatically when `req.allow_failover` is `true`.
    pub fn dispatch_task_with_transport(
        &self,
        req: &FederatedDispatchRequest,
        transport: &dyn FederatedTransport,
    ) -> Result<FederatedDispatchReport> {
        validate_ascii_id(&req.task_id, "task_id")?;
        if req.prompt.trim().is_empty() || req.prompt.len() > MAX_A2A_TEXT_BYTES {
            return Err(OmegaError::Config(format!(
                "federated prompt must be 1..={MAX_A2A_TEXT_BYTES} bytes"
            )));
        }

        let mut candidates: Vec<FederatedPeerRecord> = self
            .list_peers()
            .into_iter()
            .filter(|r| r.supports_skill(req.skill_id.as_deref()))
            .collect();
        if let Some(ref preferred) = req.preferred_peer_id {
            candidates.sort_by_key(|r| {
                if r.spec.peer_id == *preferred {
                    0u8
                } else {
                    1u8
                }
            });
        }
        if candidates.is_empty() {
            return Err(OmegaError::ExecutionBlocked(format!(
                "no healthy governance-compliant federated peer available for skill '{}'",
                req.skill_id.as_deref().unwrap_or("*")
            )));
        }
        if !req.allow_failover {
            candidates.truncate(1);
        }

        let mut rpc_params = json!({
            "id": req.task_id,
            "message": {
                "role": "user",
                "parts": [{ "type": "text", "text": req.prompt }]
            }
        });
        if let Some(ref sid) = req.session_id {
            rpc_params["sessionId"] = Value::String(sid.clone());
        }
        if let Some(ref sk) = req.skill_id {
            rpc_params["skillId"] = Value::String(sk.clone());
        }
        let rpc_body = json!({
            "jsonrpc": "2.0",
            "id": req.task_id,
            "method": "tasks/send",
            "params": rpc_params,
        });

        let mut attempts = Vec::with_capacity(candidates.len());
        let mut last_err = String::from("no candidate succeeded");

        for peer in candidates {
            let pid = peer.spec.peer_id.clone();
            let base = peer.spec.normalized_base_url();
            match transport.send_a2a_rpc(&peer.spec, &rpc_body) {
                Ok(resp) => {
                    if let Some(err_obj) = resp.get("error") {
                        let code = err_obj
                            .get("code")
                            .and_then(Value::as_i64)
                            .unwrap_or(-32000);
                        let msg = err_obj
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("remote A2A error");
                        let detail = format!("A2A JSON-RPC error {code}: {msg}");
                        let new_health = if code == -32003 {
                            FederatedPeerHealth::KillSwitched
                        } else {
                            FederatedPeerHealth::Healthy
                        };
                        self.record_dispatch_failure(&pid, new_health, &detail);
                        attempts.push(FederatedDispatchAttempt {
                            peer_id: pid,
                            base_url: base,
                            succeeded: false,
                            error: Some(detail.clone()),
                        });
                        last_err = detail;
                        continue;
                    }
                    let Some(result_val) = resp.get("result") else {
                        let detail = "remote A2A response missing 'result' object".to_string();
                        self.record_dispatch_failure(
                            &pid,
                            FederatedPeerHealth::Unreachable,
                            &detail,
                        );
                        attempts.push(FederatedDispatchAttempt {
                            peer_id: pid,
                            base_url: base,
                            succeeded: false,
                            error: Some(detail.clone()),
                        });
                        last_err = detail;
                        continue;
                    };
                    match serde_json::from_value::<A2aTask>(result_val.clone()) {
                        Ok(task) => {
                            if !verify_a2a_task_chain(&task) {
                                let detail = format!(
                                    "remote peer '{pid}' returned A2aTask with invalid SHA-256 transition hash chain"
                                );
                                self.record_dispatch_failure(
                                    &pid,
                                    FederatedPeerHealth::RejectedPolicy,
                                    &detail,
                                );
                                attempts.push(FederatedDispatchAttempt {
                                    peer_id: pid,
                                    base_url: base,
                                    succeeded: false,
                                    error: Some(detail.clone()),
                                });
                                last_err = detail;
                                continue;
                            }
                            self.record_dispatch_success(&pid);
                            attempts.push(FederatedDispatchAttempt {
                                peer_id: pid.clone(),
                                base_url: base.clone(),
                                succeeded: true,
                                error: None,
                            });
                            return Ok(FederatedDispatchReport {
                                selected_peer_id: pid,
                                selected_peer_url: base,
                                task,
                                audit_chain_verified: true,
                                attempts,
                            });
                        }
                        Err(parse_err) => {
                            let detail =
                                format!("invalid A2aTask payload from '{pid}': {parse_err}");
                            self.record_dispatch_failure(
                                &pid,
                                FederatedPeerHealth::RejectedPolicy,
                                &detail,
                            );
                            attempts.push(FederatedDispatchAttempt {
                                peer_id: pid,
                                base_url: base,
                                succeeded: false,
                                error: Some(detail.clone()),
                            });
                            last_err = detail;
                        }
                    }
                }
                Err(net_err) => {
                    let detail = net_err.to_string();
                    self.record_dispatch_failure(&pid, FederatedPeerHealth::Unreachable, &detail);
                    attempts.push(FederatedDispatchAttempt {
                        peer_id: pid,
                        base_url: base,
                        succeeded: false,
                        error: Some(detail.clone()),
                    });
                    last_err = detail;
                }
            }
        }

        Err(OmegaError::ExecutionBlocked(format!(
            "all federated peer attempts failed: {last_err}"
        )))
    }

    /// Discovers one peer over live HTTP (`http-llm` feature).
    pub fn discover_peer(&self, peer_id: &str) -> Result<FederatedPeerRecord> {
        #[cfg(feature = "http-llm")]
        {
            self.discover_peer_with_transport(peer_id, &HttpFederatedTransport)
        }
        #[cfg(not(feature = "http-llm"))]
        {
            let _ = peer_id;
            Err(OmegaError::Config(
                "live federated A2A HTTP transport requires the 'http-llm' feature".into(),
            ))
        }
    }

    /// Discovers all peers over live HTTP (`http-llm` feature).
    pub fn discover_all(&self) -> Result<Vec<FederatedPeerRecord>> {
        #[cfg(feature = "http-llm")]
        {
            Ok(self.discover_all_with_transport(&HttpFederatedTransport))
        }
        #[cfg(not(feature = "http-llm"))]
        {
            Err(OmegaError::Config(
                "live federated A2A HTTP transport requires the 'http-llm' feature".into(),
            ))
        }
    }

    /// Dispatches a federated task over live HTTP (`http-llm` feature).
    pub fn dispatch_task(&self, req: &FederatedDispatchRequest) -> Result<FederatedDispatchReport> {
        #[cfg(feature = "http-llm")]
        {
            self.dispatch_task_with_transport(req, &HttpFederatedTransport)
        }
        #[cfg(not(feature = "http-llm"))]
        {
            struct UnsupportedHttpTransport;
            impl FederatedTransport for UnsupportedHttpTransport {
                fn fetch_agent_card(&self, _spec: &FederatedPeerSpec) -> Result<A2aAgentCard> {
                    Err(OmegaError::Config(
                        "live federated A2A HTTP transport requires the 'http-llm' feature".into(),
                    ))
                }

                fn send_a2a_rpc(&self, _spec: &FederatedPeerSpec, _body: &Value) -> Result<Value> {
                    Err(OmegaError::Config(
                        "live federated A2A HTTP transport requires the 'http-llm' feature".into(),
                    ))
                }
            }
            self.dispatch_task_with_transport(req, &UnsupportedHttpTransport)
        }
    }

    /// Persists peer specifications (never raw tokens) atomically (`0o600` on Unix).
    pub fn save_peers_file(&self, path: &Path) -> Result<()> {
        let specs: Vec<FederatedPeerSpec> = self.list_peers().into_iter().map(|r| r.spec).collect();
        for s in &specs {
            s.validate()?;
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| OmegaError::Persist(format!("create federation dir: {e}")))?;
            }
        }
        let json = serde_json::to_vec_pretty(&specs)
            .map_err(|e| OmegaError::Persist(format!("serialize federation peers: {e}")))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, &json)
            .map_err(|e| OmegaError::Persist(format!("write federation peers temp: {e}")))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, path)
            .map_err(|e| OmegaError::Persist(format!("rename federation peers file: {e}")))?;
        Ok(())
    }

    /// Loads and validates peer specifications from disk fail-closed.
    pub fn load_peers_file(&self, path: &Path) -> Result<usize> {
        if !path.exists() {
            return Ok(0);
        }
        let meta = fs::metadata(path)
            .map_err(|e| OmegaError::Persist(format!("stat federation peers file: {e}")))?;
        if meta.len() > MAX_FEDERATION_STORE_BYTES {
            return Err(OmegaError::ConstraintViolation(format!(
                "federation peers file exceeds {MAX_FEDERATION_STORE_BYTES} bytes"
            )));
        }
        let raw = fs::read_to_string(path)
            .map_err(|e| OmegaError::Persist(format!("read federation peers file: {e}")))?;
        let specs: Vec<FederatedPeerSpec> = serde_json::from_str(&raw)
            .map_err(|e| OmegaError::Config(format!("invalid federation peers JSON: {e}")))?;
        let mut loaded = 0usize;
        for spec in specs {
            self.register_peer(spec)?;
            loaded += 1;
        }
        Ok(loaded)
    }

    fn record_dispatch_success(&self, peer_id: &str) {
        if let Some(rec) = self
            .peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(peer_id)
        {
            rec.successful_dispatches += 1;
            rec.last_checked_secs = Some(now_epoch_secs());
            rec.last_error = None;
        }
    }

    fn record_dispatch_failure(&self, peer_id: &str, health: FederatedPeerHealth, reason: &str) {
        if let Some(rec) = self
            .peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(peer_id)
        {
            rec.failed_dispatches += 1;
            rec.health = health;
            rec.last_checked_secs = Some(now_epoch_secs());
            rec.last_error = Some(reason.to_string());
        }
    }
}

#[cfg(feature = "http-llm")]
fn truncate_detail(raw: &str, max_chars: usize) -> String {
    let mut s: String = raw.chars().take(max_chars).collect();
    if raw.chars().count() > max_chars {
        s.push_str("...");
    }
    s
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
