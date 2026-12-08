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

fn run_cli(args: &[&str]) -> String {
    let bin = env!("CARGO_BIN_EXE_omega-kernel");
    let out = Command::new(bin)
        .args(args)
        .output()
        .expect("run omega-kernel");
    assert!(
        out.status.success(),
        "command {:?} failed with {:?}\nstderr: {}",
        args,
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn mcp_policy_cli_import_diff_rollback_export_audit_and_proxy_integration() {
    let dir = temp_dir("omega-mcp-policy-cli");
    let policy_dir = dir.join("policies");
    let pdir = policy_dir.to_str().expect("policy dir");

    let v1_toml = dir.join("v1.toml");
    std::fs::write(
        &v1_toml,
        r#"
default_action = "allow"
deny_tools = ["omega_guard_recommend_recovery"]
max_calls_per_minute = 20
"#,
    )
    .expect("write v1");

    let v2_json = dir.join("v2.json");
    std::fs::write(
        &v2_json,
        r#"{
  "default_action": "allow",
  "deny_tools": ["omega_guard_recommend_recovery", "omega_guard_status"],
  "max_calls_per_minute": 5
}"#,
    )
    .expect("write v2");

    // 1. Import v1 (TOML) and v2 (JSON).
    let out1 = run_cli(&[
        "mcp-policy",
        "import",
        "--name",
        "prod-guard",
        "--file",
        v1_toml.to_str().expect("v1"),
        "--policy-dir",
        pdir,
        "--actor",
        "alice",
        "--note",
        "baseline",
    ]);
    assert!(out1.contains("v1"));

    let out2 = run_cli(&[
        "mcp-policy",
        "import",
        "--name",
        "prod-guard",
        "--file",
        v2_json.to_str().expect("v2"),
        "--policy-dir",
        pdir,
        "--actor",
        "alice",
        "--note",
        "block status temporarily",
    ]);
    assert!(out2.contains("v2"));

    // 2. Diff v1 -> v2.
    let diff = run_cli(&[
        "mcp-policy",
        "diff",
        "--name",
        "prod-guard",
        "--from",
        "1",
        "--to",
        "2",
        "--policy-dir",
        pdir,
    ]);
    assert!(diff.contains("-   \"max_calls_per_minute\": 20"));
    assert!(diff.contains("+   \"max_calls_per_minute\": 5"));
    assert!(diff.contains("+     \"omega_guard_status\""));

    // 3. Roll back to v1 -> creates v3 preserving full history.
    let rb = run_cli(&[
        "mcp-policy",
        "rollback",
        "--name",
        "prod-guard",
        "--to",
        "1",
        "--policy-dir",
        pdir,
        "--actor",
        "bob",
        "--note",
        "restore status tool",
    ]);
    assert!(rb.contains("new active v3"));

    // 4. History shows v1, v2, * v3.
    let hist = run_cli(&[
        "mcp-policy",
        "history",
        "--name",
        "prod-guard",
        "--policy-dir",
        pdir,
    ]);
    assert!(hist.contains("* v3"));
    assert!(hist.contains("(rollback from v1)"));

    // 5. Export active policy (v3) to TOML file.
    let exported_file = dir.join("exported.toml");
    run_cli(&[
        "mcp-policy",
        "export",
        "--name",
        "prod-guard",
        "--format",
        "toml",
        "--out",
        exported_file.to_str().expect("export path"),
        "--policy-dir",
        pdir,
    ]);
    let exported_text = std::fs::read_to_string(&exported_file).expect("read exported");
    assert!(exported_text.contains("max_calls_per_minute = 20"));
    assert!(!exported_text.contains("omega_guard_status"));

    // 6. Export chronological audit log filtered by policy name.
    let audit_out = dir.join("prod-audit.jsonl");
    run_cli(&[
        "mcp-policy",
        "audit",
        "--name",
        "prod-guard",
        "--out",
        audit_out.to_str().expect("audit out"),
        "--policy-dir",
        pdir,
    ]);
    let audit_lines: Vec<Value> = std::fs::read_to_string(&audit_out)
        .expect("read audit")
        .lines()
        .map(|l| serde_json::from_str(l).expect("json"))
        .collect();
    assert_eq!(audit_lines.len(), 3);
    assert_eq!(audit_lines[0]["action"], json!("import"));
    assert_eq!(audit_lines[1]["action"], json!("import"));
    assert_eq!(audit_lines[2]["action"], json!("rollback"));
    assert_eq!(audit_lines[2]["to_version"], json!(3));

    // 7. Run `mcp-proxy --policy-name prod-guard` using the rolled-back v3 policy:
    //    `omega_guard_status` is allowed again, `omega_guard_recommend_recovery` is blocked.
    let bin = env!("CARGO_BIN_EXE_omega-kernel");
    let upstream_state = dir.join("upstream.json");
    let upstream_cmd = format!(
        "\"{bin}\" --state \"{}\" mcp-serve --template api-gateway --mode shadow",
        upstream_state.display()
    );
    let mut child = Command::new(bin)
        .args([
            "mcp-proxy",
            "--upstream",
            &upstream_cmd,
            "--mode",
            "active",
            "--policy-name",
            "prod-guard",
            "--policy-dir",
            pdir,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn proxy");
    {
        let mut stdin = child.stdin.take().expect("stdin");
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {"name": "omega_guard_status", "arguments": {}}
            })
        )
        .expect("write");
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {"name": "omega_guard_recommend_recovery", "arguments": {}}
            })
        )
        .expect("write");
        stdin.flush().expect("flush");
    }
    let output = child.wait_with_output().expect("wait");
    assert!(output.status.success());
    let resps: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("json"))
        .collect();
    assert_eq!(resps.len(), 2);
    assert_eq!(resps[0]["result"]["isError"], json!(false));
    assert_eq!(resps[1]["result"]["isError"], json!(true));

    let _ = std::fs::remove_dir_all(dir);
}
