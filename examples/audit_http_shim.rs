//! Minimal **localhost** read-only audit + status HTTP shim.
//!
//! Not a product gateway. Proves an external process can pull
//! `AuditSummary` and `KernelStatus` over HTTP without Axum/auth/multi-tenant.
//!
//! ```bash
//! # terminal 1 — leave running
//! cargo run --example audit_http_shim -- ./path/to/state.json
//! # or generate a short demo trail then serve:
//! cargo run --example audit_http_shim
//!
//! # terminal 2
//! curl -s http://127.0.0.1:8787/health
//! curl -s http://127.0.0.1:8787/status
//! curl -s http://127.0.0.1:8787/audit/summary | head
//! ```
//!
//! Bind: `127.0.0.1` only. No TLS, no auth — demo use only.
use omega_cognitive_kernel::audit::AuditLog;
use omega_cognitive_kernel::{Kernel, Result};
use std::env;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

const DEFAULT_PORT: u16 = 8787;
const CLIENT_READ_TIMEOUT: Duration = Duration::from_millis(250);
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_AUDIT_TAIL_ROWS: usize = 100;
const MAX_RESPONSE_BODY_BYTES: usize = 64 * 1024;

fn main() -> Result<()> {
    let state = resolve_state_path()?;
    let audit = AuditLog::beside_state(&state);
    let port: u16 = env::var("OMEGA_AUDIT_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_PORT);
    let addr = format!("127.0.0.1:{port}");

    println!("╔══════════════════════════════════════════════════╗");
    println!("║  Omega audit HTTP shim (localhost, read-only)    ║");
    println!("╚══════════════════════════════════════════════════╝");
    println!("state : {}", state.display());
    println!("audit : {}", audit.path.display());
    println!("listen: http://{addr}");
    println!("routes: GET /health  GET /status  GET /audit/summary  GET /audit/tail?n=20");
    println!("(Ctrl+C to stop)\n");

    let listener = TcpListener::bind(&addr)
        .map_err(|e| omega_cognitive_kernel::OmegaError::Persist(format!("bind {addr}: {e}")))?;

    for conn in listener.incoming() {
        match conn {
            Ok(stream) => handle_connection(stream, &state, &audit),
            Err(e) => eprintln!("accept error: {e}"),
        }
    }
    Ok(())
}

fn handle_connection(mut stream: TcpStream, state: &Path, audit: &AuditLog) {
    if let Err(e) = stream.set_read_timeout(Some(CLIENT_READ_TIMEOUT)) {
        eprintln!("set read timeout error: {e}");
        return;
    }
    if let Err(e) = stream.set_write_timeout(Some(CLIENT_WRITE_TIMEOUT)) {
        eprintln!("set write timeout error: {e}");
        return;
    }

    let mut buf = [0u8; 4096];
    let n = match stream.read(&mut buf) {
        Ok(0) => return,
        Ok(n) => n,
        Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => return,
        Err(e) => {
            eprintln!("read request error: {e}");
            return;
        }
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let line = req.lines().next().unwrap_or("");
    let (method, path) = parse_request_line(line);

    let (status, content_type, body) = match (method.as_str(), path.as_str()) {
        ("GET", "/health") => (
            200,
            "application/json",
            r#"{"ok":true,"service":"omega-audit-shim"}"#.to_string(),
        ),
        ("GET", p) if p == "/status" || p.starts_with("/status?") => {
            match load_status(state) {
                Ok(j) => (200, "application/json", j),
                Err(e) => (500, "text/plain", format!("status: {e}")),
            }
        }
        ("GET", p) if p == "/audit/summary" || p.starts_with("/audit/summary?") => {
            match audit.summarize() {
                Ok(s) => match serde_json::to_string_pretty(&s) {
                    Ok(j) => (200, "application/json", j),
                    Err(e) => (500, "text/plain", format!("serialize: {e}")),
                },
                Err(e) => (500, "text/plain", format!("summarize: {e}")),
            }
        }
        ("GET", p) if p.starts_with("/audit/tail") => {
            let n = cap_audit_tail_rows(
                query_param(p, "n")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(20),
            );
            match audit.tail(n) {
                Ok(rows) => match serde_json::to_string_pretty(&rows) {
                    Ok(j) => (200, "application/json", j),
                    Err(e) => (500, "text/plain", format!("serialize: {e}")),
                },
                Err(e) => (500, "text/plain", format!("tail: {e}")),
            }
        }
        ("GET", "/") => (
            200,
            "text/plain",
            "omega audit shim\nGET /health\nGET /status\nGET /audit/summary\nGET /audit/tail?n=20\n"
                .into(),
        ),
        _ => (404, "text/plain", "not found\n".into()),
    };
    let (status, content_type, body) = enforce_response_body_limit(status, content_type, body);

    let resp = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        reason(status),
        body.len(),
    );
    if let Err(e) = stream.write_all(resp.as_bytes()) {
        eprintln!("write response error: {e}");
    }
}

fn enforce_response_body_limit(
    status: u16,
    content_type: &'static str,
    body: String,
) -> (u16, &'static str, String) {
    if body.len() <= MAX_RESPONSE_BODY_BYTES {
        (status, content_type, body)
    } else {
        (
            413,
            "text/plain",
            format!(
                "response exceeds the {} byte limit\n",
                MAX_RESPONSE_BODY_BYTES
            ),
        )
    }
}

fn cap_audit_tail_rows(requested: usize) -> usize {
    requested.min(MAX_AUDIT_TAIL_ROWS)
}

fn load_status(state: &Path) -> std::result::Result<String, String> {
    let path_str = state.to_string_lossy().to_string();
    let k = Kernel::open(Some(&path_str)).map_err(|e| e.to_string())?;
    let st = k.status();
    serde_json::to_string_pretty(&st).map_err(|e| e.to_string())
}

fn resolve_state_path() -> Result<PathBuf> {
    if let Some(p) = env::args().nth(1) {
        return Ok(PathBuf::from(p));
    }
    // Generate a short trail so /audit/summary and /status are non-empty out of the box.
    let path = env::temp_dir().join(format!(
        "omega-shim-state-{}.json",
        omega_cognitive_kernel::new_uuid()
    ));
    let mut k = Kernel::with_state_path(&path);
    k.set_autosave(true);
    k.set_auto_checkpoint_on_patch(true);
    let _ = k.run("shim demo trail", 5)?;
    k.save()?;
    println!("(no state arg — wrote demo trail at {})", path.display());
    Ok(path)
}

fn parse_request_line(line: &str) -> (String, String) {
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let path = parts.next().unwrap_or("/").to_string();
    (method, path)
}

fn query_param<'a>(path: &'a str, key: &str) -> Option<&'a str> {
    let q = path.split_once('?')?.1;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v);
            }
        }
    }
    None
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        404 => "Not Found",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        _ => "OK",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    #[test]
    fn idle_client_does_not_block_the_next_request() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test listener");
        let addr = listener.local_addr().expect("listener address");
        let state = env::temp_dir().join(format!(
            "omega-shim-idle-test-{}-{}.json",
            std::process::id(),
            omega_cognitive_kernel::new_uuid()
        ));
        let audit = AuditLog::beside_state(&state);
        let (accepted_tx, accepted_rx) = mpsc::channel();

        let server = thread::spawn(move || {
            let (idle_stream, _) = listener.accept().expect("accept idle connection");
            accepted_tx
                .send(())
                .expect("notify idle connection accepted");
            handle_connection(idle_stream, &state, &audit);

            let (request_stream, _) = listener.accept().expect("accept health request");
            handle_connection(request_stream, &state, &audit);
        });

        let idle_client = TcpStream::connect(addr).expect("connect idle client");
        accepted_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("server should accept the idle connection first");

        let started = Instant::now();
        let mut client = TcpStream::connect(addr).expect("connect health client");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set health client read timeout");
        client
            .write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .expect("send health request");
        let mut response = String::new();
        let read_result = client.read_to_string(&mut response);

        // If the server is still blocked, closing this socket lets the test thread terminate.
        drop(idle_client);
        server.join().expect("server thread should finish");
        read_result.expect("health request should receive a response");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "health request took too long: {:?}",
            started.elapsed()
        );
        assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
        assert!(
            response.ends_with(r#"{"ok":true,"service":"omega-audit-shim"}"#),
            "{response}"
        );
    }

    #[test]
    fn oversized_audit_tail_request_is_capped() {
        let requested = usize::MAX;
        assert_eq!(cap_audit_tail_rows(requested), MAX_AUDIT_TAIL_ROWS);
        assert_eq!(cap_audit_tail_rows(20), 20);
    }

    #[test]
    fn oversized_response_is_rejected_without_partial_json() {
        let body = "x".repeat(MAX_RESPONSE_BODY_BYTES + 1);
        let (status, content_type, response_body) =
            enforce_response_body_limit(200, "application/json", body);

        assert_eq!(status, 413);
        assert_eq!(content_type, "text/plain");
        assert!(response_body.len() <= MAX_RESPONSE_BODY_BYTES);
        assert!(response_body.contains("response exceeds"));
    }
}
