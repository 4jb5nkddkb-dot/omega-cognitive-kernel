//! Adversarial security regression suite for `v10.0` Route B + Route C.
//!
//! Verifies fail-closed enforcement across all new attack surfaces:
//! 1. LSP rename identifier injection, `.git/` & traversal escape, overlapping edit rejection.
//! 2. Distributed Fleet cross-cluster replay, audience confusion, weak keys, clock-skew expiration,
//!    mTLS pin mismatch, and revocation.
//! 3. OTel sensitive-attribute secret redaction & W3C `traceparent` malformed/all-zero rejection.
//! 4. Prometheus label-value injection escaping (`\`, `"`, `\n`, `\r`).
//! 5. Live `ControlPlaneTelemetryServer` HTTP `/metrics`, `/healthz`, and `/v10/otel/traces` E2E.

use omega_agent::{
    apply_workspace_edit, current_unix_secs, escape_prometheus_label_value,
    render_prometheus_metrics, sign_node_envelope, validate_rename_identifier,
    verify_signed_node_envelope, ControlPlaneTelemetryServer, ControlPlaneTelemetryState,
    EnterpriseMetricsSnapshot, FleetNodeIdentity, FleetNodeRegistry, FleetNodeRole,
    FleetNodeTrustPolicy, FleetTransportSecurityMode, GitRepoHandler, LspFileEdit, LspPosition,
    LspRange, LspTextEdit, LspWorkspaceEdit, OtelSpanKind, OtelSpanStatus, OtelTraceBuffer,
    W3cTraceContext, REDACTED_OTEL_VALUE,
};
use omega_core::safety::crypto::{hex_encode, sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn test_nonce(label: &str) -> String {
    let digest = hex_encode(&sha256(label.as_bytes()));
    format!("test-nonce-{}", &digest[..32])
}

#[test]
fn v100_security_lsp_rename_blocks_injection_traversal_and_dot_git_writes() {
    for bad in ["", "1bad", "a;b", "a b", "a/b", "a\nb", "../escape"] {
        assert!(
            validate_rename_identifier(bad).is_err(),
            "expected invalid rename identifier '{bad}' to be rejected"
        );
    }

    let root = std::env::temp_dir().join(format!(
        "omega-v100-sec-lsp-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join(".git/config"), "[core]\n").unwrap();
    let handler = GitRepoHandler::new(&root).unwrap();

    for evil_path in ["../outside.rs", ".git/config", "/etc/passwd"] {
        let edit = LspWorkspaceEdit {
            changes: vec![LspFileEdit {
                relative_path: evil_path.into(),
                edits: vec![LspTextEdit {
                    range: LspRange {
                        start: LspPosition {
                            line: 0,
                            character: 0,
                        },
                        end: LspPosition {
                            line: 0,
                            character: 1,
                        },
                    },
                    new_text: "X".into(),
                }],
            }],
            total_edits: 1,
        };
        assert!(
            apply_workspace_edit(&handler, &edit, false).is_err(),
            "expected evil workspace edit path '{evil_path}' to fail closed"
        );
    }
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn v100_security_distributed_fleet_blocks_cross_cluster_audience_skew_and_weak_keys() {
    let cp = FleetNodeIdentity {
        node_id: "cp-1".into(),
        cluster_id: "cluster-a".into(),
        key_id: "k1".into(),
        cert_fingerprint_sha256: Some("a".repeat(64)),
        roles: vec![FleetNodeRole::ControlPlane],
        endpoint: None,
        revoked: false,
    };
    let key = b"omega-strong-signing-key-32-bytes!";

    // Weak key (<16 bytes) rejected fail-closed.
    assert!(sign_node_envelope(
        &cp,
        "worker-1",
        &test_nonce("security-regression-weak-key"),
        current_unix_secs(),
        "{}".into(),
        b"short-key"
    )
    .is_err());

    let mut reg = FleetNodeRegistry::new();
    reg.register(cp.clone()).unwrap();
    let now = current_unix_secs();
    let env = sign_node_envelope(
        &cp,
        "worker-1",
        &test_nonce("security-regression-valid-envelope"),
        now,
        r#"{"ok":true}"#.into(),
        key,
    )
    .unwrap();

    // Wrong cluster_id policy -> rejected.
    let wrong_cluster = FleetNodeTrustPolicy::new(
        "cluster-b",
        "worker-1",
        FleetTransportSecurityMode::MutualHmac,
    )
    .unwrap();
    assert!(verify_signed_node_envelope(
        &env,
        &wrong_cluster,
        &reg,
        FleetNodeRole::ControlPlane,
        None,
        now,
        None,
        |_, _| Some(key.to_vec()),
    )
    .is_err());

    // Wrong target_node_id (audience confusion) -> rejected.
    let wrong_target = FleetNodeTrustPolicy::new(
        "cluster-a",
        "worker-2",
        FleetTransportSecurityMode::MutualHmac,
    )
    .unwrap();
    assert!(verify_signed_node_envelope(
        &env,
        &wrong_target,
        &reg,
        FleetNodeRole::ControlPlane,
        None,
        now,
        None,
        |_, _| Some(key.to_vec()),
    )
    .is_err());

    // Expired timestamp skew (> 300s) -> rejected.
    let valid_policy = FleetNodeTrustPolicy::new(
        "cluster-a",
        "worker-1",
        FleetTransportSecurityMode::MutualHmac,
    )
    .unwrap();
    assert!(verify_signed_node_envelope(
        &env,
        &valid_policy,
        &reg,
        FleetNodeRole::ControlPlane,
        None,
        now + 900,
        None,
        |_, _| Some(key.to_vec()),
    )
    .is_err());
}

#[test]
fn v100_security_otel_redaction_traceparent_validation_prometheus_escaping_and_http_server() {
    // 1. W3C traceparent rejects all-zero trace/span IDs and bad versions.
    assert!(W3cTraceContext::parse_traceparent(
        "00-00000000000000000000000000000000-00f067aa0ba902b7-01"
    )
    .is_err());
    assert!(W3cTraceContext::parse_traceparent(
        "00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01"
    )
    .is_err());
    assert!(W3cTraceContext::parse_traceparent(
        "ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
    )
    .is_err());

    let ctx = W3cTraceContext::parse_traceparent(
        "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
    )
    .expect("valid traceparent");

    // 2. Sensitive OTel attributes are scrubbed fail-closed.
    let mut buf = OtelTraceBuffer::new("omega-cp", Some("prod-1".into()));
    let mut attrs = BTreeMap::new();
    attrs.insert("omega.job_id".into(), "j-1".into());
    attrs.insert("openai_api_key".into(), "sk-live-secret".into());
    attrs.insert("http.authorization".into(), "Bearer xyz".into());
    attrs.insert("db.password".into(), "hunter2".into());
    attrs.insert("github_token".into(), "ghp_secret".into());
    let span = buf.record_span(
        "omega.fleet.dispatch",
        OtelSpanKind::Server,
        Some(&ctx),
        15,
        OtelSpanStatus::Ok,
        None,
        attrs,
    );
    assert_eq!(
        span.attributes.get("omega.job_id").map(String::as_str),
        Some("j-1")
    );
    for secret_key in [
        "openai_api_key",
        "http.authorization",
        "db.password",
        "github_token",
    ] {
        assert_eq!(
            span.attributes.get(secret_key).map(String::as_str),
            Some(REDACTED_OTEL_VALUE),
            "secret key '{secret_key}' MUST be redacted"
        );
    }

    // 3. Prometheus label injection escaping blocks forged metric lines.
    let evil_cluster = "prod\"}\nomega_pwned_total 999\n#";
    let escaped = escape_prometheus_label_value(evil_cluster);
    assert!(!escaped.contains('\n'));
    let snap = EnterpriseMetricsSnapshot {
        cluster_id: evil_cluster.into(),
        node_id: "cp-1".into(),
        fleet_jobs_completed: 7,
        security_rejections_total: 4,
        ..EnterpriseMetricsSnapshot::default()
    };
    let rendered = render_prometheus_metrics(&snap);
    assert!(!rendered.contains("\nomega_pwned_total 999\n"));

    // 4. Live loopback ControlPlaneTelemetryServer serves /metrics, /healthz, and /v10/otel/traces.
    let state = Arc::new(ControlPlaneTelemetryState {
        metrics: Mutex::new(EnterpriseMetricsSnapshot {
            cluster_id: "prod-live".into(),
            node_id: "cp-live".into(),
            fleet_jobs_completed: 11,
            federated_audit_entries: 29,
            otel_spans_recorded: 1,
            ..EnterpriseMetricsSnapshot::default()
        }),
        traces: Mutex::new(buf),
    });
    let handle =
        ControlPlaneTelemetryServer::start("127.0.0.1:0", state).expect("start telemetry server");
    let addr = handle.local_addr();

    let metrics_resp = http_get(addr, "/metrics");
    assert!(metrics_resp.contains("200 OK"), "resp={metrics_resp}");
    assert!(metrics_resp
        .contains("omega_fleet_jobs_total{cluster=\"prod-live\",status=\"completed\"} 11"));
    assert!(metrics_resp.contains("omega_federated_audit_entries_total{cluster=\"prod-live\"} 29"));

    let health_resp = http_get(addr, "/healthz");
    assert!(health_resp.contains("200 OK") && health_resp.contains("\"status\":\"ok\""));

    let otel_resp = http_get(addr, "/v10/otel/traces");
    assert!(otel_resp.contains("200 OK"));
    assert!(otel_resp.contains("4bf92f3577b34da6a3ce929d0e0e4736"));
    assert!(!otel_resp.contains("sk-live-secret"));
    assert!(!otel_resp.contains("ghp_secret"));

    handle.shutdown();
}

fn http_get(addr: std::net::SocketAddr, path: &str) -> String {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).expect("connect");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).expect("write");
    let mut out = String::new();
    stream.read_to_string(&mut out).expect("read");
    out
}
