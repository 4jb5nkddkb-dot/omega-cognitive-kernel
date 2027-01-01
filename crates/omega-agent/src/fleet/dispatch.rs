//! Distributed Remote Worker Dispatch Protocol (`v10.0` Route C).
//!
//! Pure-Rust zero-dependency HTTP/1.1 mutual-auth worker daemon & client built on `std::net`.
//! Both request (Control Plane -> Worker) and response (Worker -> Control Plane) are wrapped
//! in [`SignedNodeEnvelope`]s verified with [`verify_signed_node_envelope`], preventing
//! spoofing, replay, cross-cluster confusion, and response tampering.

use super::node_auth::{
    current_unix_secs, sign_node_envelope, verify_signed_node_envelope, FleetNodeIdentity,
    FleetNodeRegistry, FleetNodeRole, FleetNodeTrustPolicy, NonceReplayWindow, SignedNodeEnvelope,
    FLEET_PROTOCOL_VERSION,
};
use super::FleetExecutionOutput;
use omega_core::safety::crypto::{hex_encode, sha256};
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Maximum remote worker HTTP request/response body size (`256 KiB`).
pub const MAX_REMOTE_DISPATCH_BYTES: usize = 256 * 1024;
/// Default socket read/write timeout for remote worker RPCs (`10 seconds`).
pub const DEFAULT_REMOTE_DISPATCH_TIMEOUT_SECS: u64 = 10;

/// Payload dispatched from a Control Plane node to a Remote Worker node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteDispatchRequest {
    /// Unique Fleet job identifier.
    pub job_id: String,
    /// Logical repository identifier to execute against.
    pub repo_id: String,
    /// Objective prompt for the remote worker.
    pub objective: String,
    /// Optional W3C `traceparent` header propagated from the Control Plane (`v10.0` OTel).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traceparent: Option<String>,
    /// Maximum token budget delegated to this remote execution.
    #[serde(default)]
    pub max_tokens: Option<u64>,
}

/// Payload signed and returned by a Remote Worker node to the Control Plane.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteDispatchResponse {
    /// Echoed job ID.
    pub job_id: String,
    /// Worker node ID that executed the job.
    pub worker_node_id: String,
    /// Structured execution result.
    pub output: FleetExecutionOutput,
    /// Optional echoed W3C `traceparent` for end-to-end distributed tracing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub traceparent: Option<String>,
}

/// Callback executed on a [`RemoteWorkerServer`] after mutual node authentication succeeds.
pub type RemoteWorkerHandler =
    Arc<dyn Fn(&RemoteDispatchRequest) -> Result<FleetExecutionOutput> + Send + Sync>;

/// Key-resolver closure returning raw HMAC key bytes for `(node_id, key_id)`.
pub type NodeKeyResolver = Arc<dyn Fn(&str, &str) -> Option<Vec<u8>> + Send + Sync>;

/// Configuration for [`RemoteWorkerServer`].
pub struct RemoteWorkerServerConfig {
    /// Socket bind address (defaults to `127.0.0.1:0` loopback ephemeral port).
    pub bind_addr: String,
    /// Local worker node identity (used to sign outbound responses).
    pub local_identity: FleetNodeIdentity,
    /// Local worker signing key (held in memory only, never persisted).
    pub local_signing_key: Vec<u8>,
    /// Trust policy enforced on incoming Control Plane requests.
    pub trust_policy: FleetNodeTrustPolicy,
    /// Peer trust registry containing authorized Control Plane identities.
    pub registry: FleetNodeRegistry,
    /// Key resolver for authenticating peer requests.
    pub key_resolver: NodeKeyResolver,
}

/// Running handle for a background [`RemoteWorkerServer`]. Shuts down cleanly on [`Drop`].
pub struct RemoteWorkerServerHandle {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accepted: Arc<AtomicU64>,
    rejected: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl RemoteWorkerServerHandle {
    /// Returns the bound local [`SocketAddr`].
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns total authenticated and dispatched requests handled so far.
    #[must_use]
    pub fn accepted_count(&self) -> u64 {
        self.accepted.load(Ordering::SeqCst)
    }

    /// Returns total authentication or protocol rejections recorded so far.
    #[must_use]
    pub fn rejected_count(&self) -> u64 {
        self.rejected.load(Ordering::SeqCst)
    }

    /// Signals graceful shutdown and joins the listener thread.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(150));
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RemoteWorkerServerHandle {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Pure-Rust mutually authenticated remote Fleet worker HTTP/1.1 server.
pub struct RemoteWorkerServer;

impl RemoteWorkerServer {
    /// Starts the remote worker HTTP listener on a dedicated background thread.
    pub fn start(
        config: RemoteWorkerServerConfig,
        handler: RemoteWorkerHandler,
    ) -> Result<RemoteWorkerServerHandle> {
        config.local_identity.validate()?;
        if config.local_signing_key.len() < 16 {
            return Err(OmegaError::Config(
                "local_signing_key must be at least 16 bytes".into(),
            ));
        }
        let listener = TcpListener::bind(&config.bind_addr).map_err(|e| {
            OmegaError::ExecutionBlocked(format!(
                "failed binding RemoteWorkerServer on '{}': {e}",
                config.bind_addr
            ))
        })?;
        let addr = listener.local_addr().map_err(|e| {
            OmegaError::ExecutionBlocked(format!("failed reading worker local_addr: {e}"))
        })?;
        listener
            .set_nonblocking(false)
            .map_err(|e| OmegaError::ExecutionBlocked(format!("set_nonblocking failed: {e}")))?;

        let stop = Arc::new(AtomicBool::new(false));
        let accepted = Arc::new(AtomicU64::new(0));
        let rejected = Arc::new(AtomicU64::new(0));
        let replay = Arc::new(Mutex::new(NonceReplayWindow::new()));
        let nonce_seq = Arc::new(AtomicU64::new(1));

        let stop_bg = stop.clone();
        let accepted_bg = accepted.clone();
        let rejected_bg = rejected.clone();

        let thread = thread::Builder::new()
            .name(format!("omega-worker-{}", config.local_identity.node_id))
            .spawn(move || {
                for incoming in listener.incoming() {
                    if stop_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = incoming else {
                        continue;
                    };
                    if stop_bg.load(Ordering::SeqCst) {
                        break;
                    }
                    let _ = handle_worker_connection(
                        stream,
                        &config,
                        &handler,
                        &replay,
                        &accepted_bg,
                        &rejected_bg,
                        &nonce_seq,
                    );
                }
            })
            .map_err(|e| {
                OmegaError::ExecutionBlocked(format!("failed spawning worker thread: {e}"))
            })?;

        Ok(RemoteWorkerServerHandle {
            addr,
            stop,
            accepted,
            rejected,
            thread: Some(thread),
        })
    }
}

fn handle_worker_connection(
    mut stream: TcpStream,
    config: &RemoteWorkerServerConfig,
    handler: &RemoteWorkerHandler,
    replay: &Arc<Mutex<NonceReplayWindow>>,
    accepted: &Arc<AtomicU64>,
    rejected: &Arc<AtomicU64>,
    nonce_seq: &Arc<AtomicU64>,
) -> Result<()> {
    let timeout = Duration::from_secs(DEFAULT_REMOTE_DISPATCH_TIMEOUT_SECS);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let (method, path, headers, body) = match read_http_request(&mut stream) {
        Ok(req) => req,
        Err(e) => {
            rejected.fetch_add(1, Ordering::SeqCst);
            let _ = write_http_json(
                &mut stream,
                400,
                "Bad Request",
                &serde_json::json!({ "error": e.to_string() }).to_string(),
            );
            return Ok(());
        }
    };

    if method == "GET" && path == "/healthz" {
        let payload = serde_json::json!({
            "status": "ok",
            "protocol_version": FLEET_PROTOCOL_VERSION,
            "node_id": config.local_identity.node_id,
            "cluster_id": config.local_identity.cluster_id,
            "accepted": accepted.load(Ordering::SeqCst),
            "rejected": rejected.load(Ordering::SeqCst),
        });
        let _ = write_http_json(&mut stream, 200, "OK", &payload.to_string());
        return Ok(());
    }

    if method != "POST" || path != "/v10/fleet/dispatch" {
        let _ = write_http_json(
            &mut stream,
            404,
            "Not Found",
            r#"{"error":"route not found"}"#,
        );
        return Ok(());
    }

    let envelope: SignedNodeEnvelope = match serde_json::from_slice(&body) {
        Ok(env) => env,
        Err(e) => {
            rejected.fetch_add(1, Ordering::SeqCst);
            let _ = write_http_json(
                &mut stream,
                400,
                "Bad Request",
                &serde_json::json!({ "error": format!("invalid envelope JSON: {e}") }).to_string(),
            );
            return Ok(());
        }
    };

    let observed_cert_fp = headers
        .get("x-omega-client-cert-sha256")
        .map(String::as_str);

    let auth_res = {
        let mut replay_guard = replay
            .lock()
            .map_err(|_| OmegaError::ExecutionBlocked("replay mutex poisoned".into()))?;
        verify_signed_node_envelope(
            &envelope,
            &config.trust_policy,
            &config.registry,
            FleetNodeRole::ControlPlane,
            observed_cert_fp,
            current_unix_secs(),
            Some(&mut *replay_guard),
            |node_id, key_id| (config.key_resolver)(node_id, key_id),
        )
    };

    let receipt = match auth_res {
        Ok(r) => r,
        Err(e) => {
            rejected.fetch_add(1, Ordering::SeqCst);
            let _ = write_http_json(
                &mut stream,
                403,
                "Forbidden",
                &serde_json::json!({ "error": e.to_string() }).to_string(),
            );
            return Ok(());
        }
    };

    let req: RemoteDispatchRequest = match serde_json::from_str(&envelope.payload_json) {
        Ok(r) => r,
        Err(e) => {
            rejected.fetch_add(1, Ordering::SeqCst);
            let _ = write_http_json(
                &mut stream,
                400,
                "Bad Request",
                &serde_json::json!({ "error": format!("invalid dispatch payload: {e}") })
                    .to_string(),
            );
            return Ok(());
        }
    };

    let output = match (handler)(&req) {
        Ok(out) => out,
        Err(e) => FleetExecutionOutput {
            succeeded: false,
            tokens_used: 0,
            cost_micros: 0,
            audit_chain_hash: None,
            summary: format!(
                "remote worker execution failed on '{}'",
                config.local_identity.node_id
            ),
            error: Some(e.to_string()),
        },
    };
    accepted.fetch_add(1, Ordering::SeqCst);

    let resp_payload = RemoteDispatchResponse {
        job_id: req.job_id,
        worker_node_id: config.local_identity.node_id.clone(),
        output,
        traceparent: req.traceparent,
    };
    let resp_json = serde_json::to_string(&resp_payload)
        .map_err(|e| OmegaError::Config(format!("failed serializing response: {e}")))?;
    let seq = nonce_seq.fetch_add(1, Ordering::SeqCst);
    let nonce = derive_deterministic_nonce(&config.local_identity.node_id, seq);
    let signed_resp = sign_node_envelope(
        &config.local_identity,
        &receipt.sender_node_id,
        &nonce,
        current_unix_secs(),
        resp_json,
        &config.local_signing_key,
    )?;
    let wire = serde_json::to_string(&signed_resp)
        .map_err(|e| OmegaError::Config(format!("failed serializing signed response: {e}")))?;
    let _ = write_http_json(&mut stream, 200, "OK", &wire);
    Ok(())
}

/// Pure-Rust mutually authenticated Control Plane client for [`RemoteWorkerServer`].
pub struct RemoteWorkerClient {
    local_identity: FleetNodeIdentity,
    local_signing_key: Vec<u8>,
    trust_policy: FleetNodeTrustPolicy,
    registry: FleetNodeRegistry,
    key_resolver: NodeKeyResolver,
    replay_window: Mutex<NonceReplayWindow>,
    nonce_seq: AtomicU64,
}

impl RemoteWorkerClient {
    /// Creates a new mutually authenticated Control Plane dispatch client.
    pub fn new(
        local_identity: FleetNodeIdentity,
        local_signing_key: Vec<u8>,
        trust_policy: FleetNodeTrustPolicy,
        registry: FleetNodeRegistry,
        key_resolver: NodeKeyResolver,
    ) -> Result<Self> {
        local_identity.validate()?;
        if local_signing_key.len() < 16 {
            return Err(OmegaError::Config(
                "local_signing_key must be at least 16 bytes".into(),
            ));
        }
        Ok(Self {
            local_identity,
            local_signing_key,
            trust_policy,
            registry,
            key_resolver,
            replay_window: Mutex::new(NonceReplayWindow::new()),
            nonce_seq: AtomicU64::new(1),
        })
    }

    /// Dispatches a signed [`RemoteDispatchRequest`] to `worker_addr` and verifies the worker's
    /// mutually signed [`RemoteDispatchResponse`] envelope fail-closed.
    pub fn dispatch(
        &self,
        worker_addr: SocketAddr,
        worker_node_id: &str,
        request: &RemoteDispatchRequest,
    ) -> Result<RemoteDispatchResponse> {
        let payload_json = serde_json::to_string(request)
            .map_err(|e| OmegaError::Config(format!("serialize RemoteDispatchRequest: {e}")))?;
        let seq = self.nonce_seq.fetch_add(1, Ordering::SeqCst);
        let nonce = derive_deterministic_nonce(&self.local_identity.node_id, seq);
        let signed_req = sign_node_envelope(
            &self.local_identity,
            worker_node_id,
            &nonce,
            current_unix_secs(),
            payload_json,
            &self.local_signing_key,
        )?;
        self.send_signed_envelope(worker_addr, &signed_req)
    }

    /// Sends a pre-signed [`SignedNodeEnvelope`] directly (useful for replay & security regression tests).
    pub fn send_signed_envelope(
        &self,
        worker_addr: SocketAddr,
        signed_req: &SignedNodeEnvelope,
    ) -> Result<RemoteDispatchResponse> {
        let body = serde_json::to_vec(signed_req)
            .map_err(|e| OmegaError::Config(format!("serialize SignedNodeEnvelope: {e}")))?;
        if body.len() > MAX_REMOTE_DISPATCH_BYTES {
            return Err(OmegaError::ConstraintViolation(
                "signed dispatch request exceeds MAX_REMOTE_DISPATCH_BYTES".into(),
            ));
        }
        let timeout = Duration::from_secs(DEFAULT_REMOTE_DISPATCH_TIMEOUT_SECS);
        let mut stream = TcpStream::connect_timeout(&worker_addr, timeout).map_err(|e| {
            OmegaError::ExecutionBlocked(format!("failed connecting to worker {worker_addr}: {e}"))
        })?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let mut req_head = format!(
            "POST /v10/fleet/dispatch HTTP/1.1\r\nHost: {worker_addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        if let Some(fp) = &signed_req.cert_fingerprint_sha256 {
            req_head.push_str(&format!("X-Omega-Client-Cert-SHA256: {fp}\r\n"));
        }
        req_head.push_str("\r\n");
        stream
            .write_all(req_head.as_bytes())
            .and_then(|()| stream.write_all(&body))
            .and_then(|()| stream.flush())
            .map_err(|e| OmegaError::ExecutionBlocked(format!("worker TCP write failed: {e}")))?;

        let (status, resp_body) = read_http_response(&mut stream)?;
        if status != 200 {
            let msg = String::from_utf8_lossy(&resp_body);
            return Err(OmegaError::SandboxRejection(format!(
                "remote worker rejected dispatch with HTTP {status}: {msg}"
            )));
        }
        let signed_resp: SignedNodeEnvelope = serde_json::from_slice(&resp_body).map_err(|e| {
            OmegaError::ConstraintViolation(format!("invalid signed worker response: {e}"))
        })?;

        let observed_worker_fp = signed_resp.cert_fingerprint_sha256.as_deref();
        let mut replay_guard = self
            .replay_window
            .lock()
            .map_err(|_| OmegaError::ExecutionBlocked("client replay mutex poisoned".into()))?;
        verify_signed_node_envelope(
            &signed_resp,
            &self.trust_policy,
            &self.registry,
            FleetNodeRole::Worker,
            observed_worker_fp,
            current_unix_secs(),
            Some(&mut *replay_guard),
            |node_id, key_id| (self.key_resolver)(node_id, key_id),
        )?;

        serde_json::from_str(&signed_resp.payload_json).map_err(|e| {
            OmegaError::ConstraintViolation(format!("invalid RemoteDispatchResponse JSON: {e}"))
        })
    }
}

fn derive_deterministic_nonce(node_id: &str, seq: u64) -> String {
    let seed = format!(
        "omega-nonce-v10|{}|{}|{}|{}",
        node_id,
        std::process::id(),
        current_unix_secs(),
        seq
    );
    hex_encode(&sha256(seed.as_bytes()))[..32].to_string()
}

type ParsedHttpRequest = (String, String, BTreeMap<String, String>, Vec<u8>);

fn read_http_request(stream: &mut TcpStream) -> Result<ParsedHttpRequest> {
    let mut reader = BufReader::new(stream);
    let mut req_line = String::new();
    let n = reader
        .read_line(&mut req_line)
        .map_err(|e| OmegaError::ExecutionBlocked(format!("HTTP read failed: {e}")))?;
    if n == 0 {
        return Err(OmegaError::ExecutionBlocked("empty HTTP connection".into()));
    }
    let mut parts = req_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| OmegaError::ConstraintViolation("missing HTTP method".into()))?
        .to_string();
    let path = parts
        .next()
        .ok_or_else(|| OmegaError::ConstraintViolation("missing HTTP path".into()))?
        .to_string();

    let mut headers = BTreeMap::new();
    let mut content_len = 0usize;
    let mut count = 0usize;
    loop {
        let mut line = String::new();
        let bytes = reader
            .read_line(&mut line)
            .map_err(|e| OmegaError::ExecutionBlocked(format!("HTTP header read failed: {e}")))?;
        if bytes == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        count += 1;
        if count > 64 {
            return Err(OmegaError::ConstraintViolation(
                "HTTP request exceeded 64 headers".into(),
            ));
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_len = val.parse::<usize>().map_err(|_| {
                    OmegaError::ConstraintViolation("invalid Content-Length header".into())
                })?;
                if content_len > MAX_REMOTE_DISPATCH_BYTES {
                    return Err(OmegaError::ConstraintViolation(format!(
                        "HTTP body {content_len} exceeds MAX_REMOTE_DISPATCH_BYTES ({MAX_REMOTE_DISPATCH_BYTES})"
                    )));
                }
            }
            headers.insert(key, val);
        }
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|e| OmegaError::ExecutionBlocked(format!("HTTP body read failed: {e}")))?;
    }
    Ok((method, path, headers, body))
}

fn read_http_response(stream: &mut TcpStream) -> Result<(u16, Vec<u8>)> {
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader
        .read_line(&mut status_line)
        .map_err(|e| OmegaError::ExecutionBlocked(format!("HTTP response read failed: {e}")))?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| OmegaError::ConstraintViolation("malformed HTTP status line".into()))?;
    let mut content_len: Option<usize> = None;
    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| OmegaError::ExecutionBlocked(format!("HTTP resp header failed: {e}")))?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                let parsed = v.trim().parse::<usize>().map_err(|_| {
                    OmegaError::ConstraintViolation("invalid response Content-Length".into())
                })?;
                if parsed > MAX_REMOTE_DISPATCH_BYTES {
                    return Err(OmegaError::ConstraintViolation(
                        "HTTP response exceeds MAX_REMOTE_DISPATCH_BYTES".into(),
                    ));
                }
                content_len = Some(parsed);
            }
        }
    }
    let mut body = Vec::new();
    if let Some(len) = content_len {
        body.resize(len, 0);
        reader
            .read_exact(&mut body)
            .map_err(|e| OmegaError::ExecutionBlocked(format!("HTTP resp body failed: {e}")))?;
    } else {
        reader
            .take((MAX_REMOTE_DISPATCH_BYTES + 1) as u64)
            .read_to_end(&mut body)
            .map_err(|e| OmegaError::ExecutionBlocked(format!("HTTP resp EOF read failed: {e}")))?;
        if body.len() > MAX_REMOTE_DISPATCH_BYTES {
            return Err(OmegaError::ConstraintViolation(
                "HTTP response exceeded MAX_REMOTE_DISPATCH_BYTES".into(),
            ));
        }
    }
    Ok((status, body))
}

fn write_http_json(stream: &mut TcpStream, code: u16, reason: &str, body: &str) -> Result<()> {
    let bytes = body.as_bytes();
    let header = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|()| stream.write_all(bytes))
        .and_then(|()| stream.flush())
        .map_err(|e| OmegaError::ExecutionBlocked(format!("HTTP write failed: {e}")))
}
