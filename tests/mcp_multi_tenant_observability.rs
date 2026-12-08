#![cfg(all(feature = "cli", feature = "toml"))]

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

fn temp_dir(prefix: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_mcp_session(args: &[&str], requests: &[Value]) -> Vec<Value> {
    let bin = env!("CARGO_BIN_EXE_omega-kernel");
    let mut child = Command::new(bin)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn omega-kernel");
    {
        let mut stdin = child.stdin.take().expect("stdin");
        for req in requests {
            writeln!(stdin, "{}", serde_json::to_string(req).expect("json")).expect("write");
        }
        stdin.flush().expect("flush");
    }
    let out = child.wait_with_output().expect("wait");
    assert!(
        out.status.success(),
        "command {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid JSON-RPC line"))
        .collect()
}

#[test]
fn mcp_serve_isolates_state_by_team_project_env() {
    let dir = temp_dir("omega-tenant-serve");
    let state_dir = dir.join("shared-state");
    let sdir = state_dir.to_str().expect("state dir");

    // Team Alpha writes a route scope `gateway` with baseline 10.0 in prod.
    let alpha_resps = run_mcp_session(
        &[
            "mcp-serve",
            "--state-dir",
            sdir,
            "--team",
            "alpha",
            "--project",
            "checkout",
            "--env",
            "prod",
            "--mode",
            "active",
        ],
        &[
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "omega_guard_register_scope",
                    "arguments": {
                        "scope": "gateway",
                        "mode": "active",
                        "baseline_params": {"max_concurrency": 10.0}
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {"name": "omega_guard_scopes", "arguments": {}}
            }),
        ],
    );
    assert_eq!(alpha_resps.len(), 2);
    assert_eq!(alpha_resps[1]["result"]["isError"], json!(false));

    // Team Beta on the exact same --state-dir must NOT see Team Alpha's `gateway` scope.
    let beta_resps = run_mcp_session(
        &[
            "mcp-serve",
            "--state-dir",
            sdir,
            "--team",
            "beta",
            "--project",
            "checkout",
            "--env",
            "prod",
            "--mode",
            "shadow",
        ],
        &[json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "omega_guard_scopes", "arguments": {}}
        })],
    );
    let scopes_json: Value = serde_json::from_str(
        beta_resps[0]["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("json");
    assert_eq!(scopes_json["scopes"], json!([]));
    assert!(state_dir.join("tenants/alpha/checkout/prod").is_dir());
    assert!(state_dir.join("tenants/beta/checkout/prod").is_dir());

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn mcp_proxy_multi_tenant_quotas_metrics_and_audit_query_export() {
    let dir = temp_dir("omega-tenant-proxy");
    let bin = env!("CARGO_BIN_EXE_omega-kernel");
    let upstream_state = dir.join("upstream.json");
    let shared_audit = dir.join("shared-audit.jsonl");
    let alpha_metrics = dir.join("alpha.prom");
    let beta_metrics = dir.join("beta.prom");
    let upstream_cmd = format!(
        "\"{bin}\" --state \"{}\" mcp-serve --template api-gateway --mode shadow",
        upstream_state.display()
    );

    let two_calls = vec![
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": "omega_guard_status", "arguments": {}}
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {"name": "omega_guard_status", "arguments": {}}
        }),
    ];

    // Team Alpha has quota=1/min -> 1st allowed, 2nd blocked with `quota_exceeded`.
    let alpha_resps = run_mcp_session(
        &[
            "mcp-proxy",
            "--upstream",
            &upstream_cmd,
            "--mode",
            "active",
            "--team",
            "alpha",
            "--project",
            "billing",
            "--env",
            "prod",
            "--tenant-max-calls-per-minute",
            "1",
            "--audit-log",
            shared_audit.to_str().expect("audit"),
            "--metrics-out",
            alpha_metrics.to_str().expect("metrics"),
        ],
        &two_calls,
    );
    assert_eq!(alpha_resps[0]["result"]["isError"], json!(false));
    assert_eq!(alpha_resps[1]["result"]["isError"], json!(true));

    // Team Beta has quota=5/min -> both calls allowed independently.
    let beta_resps = run_mcp_session(
        &[
            "mcp-proxy",
            "--upstream",
            &upstream_cmd,
            "--mode",
            "active",
            "--team",
            "beta",
            "--project",
            "billing",
            "--env",
            "prod",
            "--tenant-max-calls-per-minute",
            "5",
            "--audit-log",
            shared_audit.to_str().expect("audit"),
            "--metrics-out",
            beta_metrics.to_str().expect("metrics"),
        ],
        &two_calls,
    );
    assert_eq!(beta_resps[0]["result"]["isError"], json!(false));
    assert_eq!(beta_resps[1]["result"]["isError"], json!(false));

    // Verify Prometheus metrics output for Team Alpha.
    let prom_alpha = std::fs::read_to_string(&alpha_metrics).expect("read alpha prom");
    assert!(prom_alpha.contains(
        r#"omega_mcp_proxy_calls_total{team="alpha",project="billing",env="prod",mode="active",decision="allow"} 1"#
    ));
    assert!(prom_alpha.contains(
        r#"omega_mcp_proxy_calls_total{team="alpha",project="billing",env="prod",mode="active",decision="quota_exceeded"} 1"#
    ));
    assert!(prom_alpha.contains(
        r#"omega_mcp_proxy_tenant_quota_limit{team="alpha",project="billing",env="prod"} 1"#
    ));

    // Verify `omega-kernel mcp-audit` query & CSV export filtering by team and decision.
    let csv_out = dir.join("alpha-blocked.csv");
    let audit_cmd = Command::new(bin)
        .args([
            "mcp-audit",
            "--file",
            shared_audit.to_str().expect("audit"),
            "--team",
            "alpha",
            "--decision",
            "quota_exceeded",
            "--format",
            "csv",
            "--out",
            csv_out.to_str().expect("csv out"),
        ])
        .output()
        .expect("run mcp-audit");
    assert!(audit_cmd.status.success());
    let csv_text = std::fs::read_to_string(&csv_out).expect("read csv");
    let data_lines: Vec<&str> = csv_text.lines().skip(1).collect();
    assert_eq!(data_lines.len(), 1);
    assert!(data_lines[0].contains("alpha,billing,prod,active,omega_guard_status,quota_exceeded"));

    // Verify Grafana dashboard JSON is valid and references our Prometheus metrics.
    let dash_path =
        std::path::Path::new("examples/observability/grafana/dashboards/omega-mcp-guard.json");
    let dash: Value =
        serde_json::from_str(&std::fs::read_to_string(dash_path).expect("read dashboard"))
            .expect("valid Grafana dashboard JSON");
    assert_eq!(dash["uid"], json!("omega-mcp-guard-v1"));
    assert!(dash["panels"].as_array().is_some_and(|p| p.len() >= 4));

    let _ = std::fs::remove_dir_all(dir);
}
