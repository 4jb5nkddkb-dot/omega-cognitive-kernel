//! HTTP/1.1 + Server-Sent Events (SSE) transport and authentication server for [`CollabHub`].

use super::{
    CollabEvent, CollabHub, CollabServerConfig, MAX_COLLAB_BODY_BYTES, MAX_COLLAB_CONCURRENT_CONNS,
    MAX_COLLAB_HEADER_BYTES,
};
use crate::planner::PlanGraph;
use omega_core::safety::crypto::{ct_eq, sha256};
use omega_core::{OmegaError, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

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
