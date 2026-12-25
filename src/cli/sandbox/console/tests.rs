use super::html::render_console_html;
use super::http::*;
use super::*;
use std::io::{Read, Write};
use std::net::TcpStream;

#[test]
fn exposure_detection_classifies_bind_hosts() {
    for exposed in [
        "0.0.0.0",
        "::",
        "8.8.8.8",
        "203.0.113.5",
        "2001:4860:4860::8888",
        "example.com",
    ] {
        assert!(
            host_is_publicly_exposed(exposed),
            "{exposed} should be exposed"
        );
    }
    for private in [
        "127.0.0.1",
        "::1",
        "[::1]",
        "localhost",
        "10.1.2.3",
        "192.168.0.7",
        "172.16.0.1",
        "169.254.1.1",
        "100.64.0.1",
        "100.100.100.100",
        "100.127.255.255",
        "fd7a:115c:a1e0::1",
        "fe80::1",
    ] {
        assert!(
            !host_is_publicly_exposed(private),
            "{private} should not be exposed"
        );
    }
    assert!(host_is_publicly_exposed("100.128.0.1"));
    assert!(host_is_publicly_exposed("100.63.255.255"));
}

fn http_request_with_headers(
    port: u16,
    method: &str,
    path: &str,
    extra_headers: &str,
) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect test server");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n{extra_headers}Connection: close\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).expect("write request");
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read response");
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((&raw, ""));
    let code = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (code, head.to_string(), body.to_string())
}

fn http_request(port: u16, method: &str, path: &str) -> (u16, String) {
    let extra = if method == "POST" {
        "X-Omega-Console: 1\r\n"
    } else {
        ""
    };
    let (code, _head, body) = http_request_with_headers(port, method, path, extra);
    (code, body)
}

#[test]
fn safe_resolve_blocks_traversal_hidden_and_disallowed_extensions() {
    let root = std::env::temp_dir().join(format!(
        "omega-console-safe-{}",
        omega_cognitive_kernel::new_uuid()
    ));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("bracket.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    fs::write(root.join(".secret.json"), b"{}").unwrap();
    fs::write(root.join("run.sh"), b"echo hi").unwrap();

    assert!(safe_resolve_artifact(&root, "bracket.png").is_some());
    assert!(safe_resolve_artifact(&root, "../etc/passwd").is_none());
    assert!(safe_resolve_artifact(&root, "sub/bracket.png").is_none());
    assert!(safe_resolve_artifact(&root, ".secret.json").is_none());
    assert!(safe_resolve_artifact(&root, "run.sh").is_none());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn resolve_bind_host_never_defaults_to_wildcard() {
    let (host, source) = resolve_bind_host("auto");
    assert_ne!(host, "0.0.0.0");
    assert_ne!(host, "::");
    assert!(matches!(source, "tailscale" | "loopback-fallback"));
}

#[test]
fn embedded_http_console_handles_gallery_kill_switch_and_hitl_approvals() {
    let base = std::env::temp_dir().join(format!(
        "omega-console-http-{}",
        omega_cognitive_kernel::new_uuid()
    ));
    let artifacts = base.join("artifacts");
    let state_dir = base.join("runtime");
    fs::create_dir_all(&artifacts).unwrap();
    fs::create_dir_all(&state_dir).unwrap();
    fs::write(artifacts.join("led_demo.svg"), b"<svg><rect/></svg>").unwrap();

    let store = ApprovalStore::open(state_dir.join("approvals.json")).unwrap();
    let ticket = store
        .create_ticket(
            omega_cognitive_kernel::new_uuid(),
            omega_cognitive_kernel::new_uuid(),
            "sandbox-mcp",
            "sandbox_gui_action",
            json!({"key": "ctrl+alt+del"}),
            "Destructive key requires HITL",
            600,
        )
        .unwrap();

    let cfg = Arc::new(ConsoleConfig {
        artifact_dir: artifacts.clone(),
        state_dir: state_dir.clone(),
        kill_switch_path: state_dir.join("KILL_SWITCH"),
        fleet_manifest: base.join("fleet.json"),
        bind: "127.0.0.1".to_string(),
        port: 0,
        dry_run: false,
    });

    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv_cfg = Arc::clone(&cfg);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            handle_connection(stream, &srv_cfg, "127.0.0.1", port, "loopback-fallback");
        }
    });

    let (code, html) = http_request(port, "GET", "/");
    assert_eq!(code, 200);
    assert!(html.contains("led_demo.svg"));
    assert!(html.contains("sandbox-mcp/sandbox_gui_action"));

    let (code, body) = http_request(port, "POST", "/api/kill-switch/trip");
    assert_eq!(code, 200);
    assert!(serde_json::from_str::<Value>(&body).unwrap()["active"] == json!(true));
    assert!(cfg.kill_switch_path.exists());

    let (code, body) = http_request(port, "POST", "/api/kill-switch/clear");
    assert_eq!(code, 200);
    assert!(serde_json::from_str::<Value>(&body).unwrap()["active"] == json!(false));

    let approve_path = format!("/api/approvals/{}/approve", ticket.ticket_id);
    let (code, body) = http_request(port, "POST", &approve_path);
    assert_eq!(code, 200);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["ticket"]["status"],
        json!("approved")
    );

    // Replay must return 409 Conflict.
    let (code, _) = http_request(port, "POST", &approve_path);
    assert_eq!(code, 409);

    let (code, _) = http_request(port, "GET", "/files/..%2Fetc%2Fpasswd");
    assert_eq!(code, 404);

    // CSRF protection: POST without X-Omega-Console: 1 or with Sec-Fetch-Site: cross-site must fail with 403.
    let (code, _, _) = http_request_with_headers(port, "POST", "/api/kill-switch/trip", "");
    assert_eq!(code, 403);
    let (code, _, _) = http_request_with_headers(
        port,
        "POST",
        "/api/kill-switch/trip",
        "X-Omega-Console: 1\r\nSec-Fetch-Site: cross-site\r\n",
    );
    assert_eq!(code, 403);

    // Oversized header line must be rejected with 431.
    let huge = format!("X-Pad: {}\r\n", "a".repeat(MAX_HEADER_LINE_BYTES + 64));
    let (code, _, _) = http_request_with_headers(port, "GET", "/api/status", &huge);
    assert_eq!(code, 431);

    // /files/* must emit CSP sandbox + nosniff headers.
    let (code, head, svg) = http_request_with_headers(port, "GET", "/files/led_demo.svg", "");
    assert_eq!(code, 200);
    assert!(svg.contains("<svg>"));
    assert!(head.contains("Content-Security-Policy: default-src 'none'; sandbox"));
    assert!(head.contains("X-Content-Type-Options: nosniff"));

    assert_eq!(
        sanitize_disposition_filename("bad\"name\r\n.svg"),
        "badname.svg"
    );

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn console_html_avoids_inline_js_string_injection_on_artifact_names() {
    let base = std::env::temp_dir().join(format!("omega-console-xss-{}", std::process::id()));
    let artifacts = base.join("artifacts");
    let state = base.join("state");
    fs::create_dir_all(&artifacts).unwrap();
    fs::create_dir_all(&state).unwrap();

    let payload_name = "a'),alert(1),('b.png";
    fs::write(artifacts.join(payload_name), b"png-bytes").unwrap();

    let cfg = ConsoleConfig {
        artifact_dir: artifacts,
        state_dir: state.clone(),
        kill_switch_path: state.join("KILL_SWITCH"),
        fleet_manifest: state.join("fleet.json"),
        bind: "127.0.0.1".into(),
        port: 18799,
        dry_run: true,
    };
    let html = render_console_html(&cfg, "127.0.0.1", 18799, "explicit");
    assert!(
        !html.contains("onclick=\"openLightbox("),
        "filename must never be interpolated into inline JS onclick"
    );
    assert!(html.contains("onclick=\"openLightboxEl(this)\""));
    assert!(html.contains("data-name=\"a&#39;),alert(1),(&#39;b.png\""));

    let _ = fs::remove_dir_all(&base);
}
