#![cfg(feature = "cli")]

use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn omega_bin() -> &'static str {
    env!("CARGO_BIN_EXE_omega-kernel")
}

#[test]
fn cli_sandbox_fleet_dry_run_subcommands_emit_hardened_json() {
    let up = Command::new(omega_bin())
        .args(["sandbox", "up", "--workers", "2", "--dry-run"])
        .output()
        .expect("run sandbox up --dry-run");
    assert!(
        up.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&up.stderr)
    );
    let parsed: Value = serde_json::from_slice(&up.stdout).expect("parse up json");
    assert_eq!(parsed["ok"], json!(true));
    assert_eq!(parsed["dry_run"], json!(true));
    let workers = parsed["fleet"]["workers"]
        .as_array()
        .expect("workers array");
    assert_eq!(workers.len(), 2);
    let cmd = workers[0]["command"].as_array().expect("command array");
    assert!(cmd.iter().any(|v| v == "--cap-drop=ALL"));
    assert!(cmd.iter().any(|v| v == "--read-only"));

    let run = Command::new(omega_bin())
        .args(["sandbox", "run", "--workers", "2", "--dry-run"])
        .output()
        .expect("run sandbox run --dry-run");
    assert!(run.status.success());
    let run_json: Value = serde_json::from_slice(&run.stdout).expect("parse run json");
    assert_eq!(run_json["ok"], json!(true));
    assert_eq!(run_json["total_tasks"], json!(2));

    let status = Command::new(omega_bin())
        .args(["sandbox", "status", "--dry-run"])
        .output()
        .expect("run sandbox status --dry-run");
    assert!(status.status.success());

    let down = Command::new(omega_bin())
        .args(["sandbox", "down", "--dry-run"])
        .output()
        .expect("run sandbox down --dry-run");
    assert!(down.status.success());
}

#[test]
fn cli_sandbox_mcp_list_tools_preset_and_stdio_roundtrip() {
    let list = Command::new(omega_bin())
        .args(["sandbox", "mcp", "--list-tools"])
        .output()
        .expect("run sandbox mcp --list-tools");
    assert!(list.status.success());
    let list_json: Value = serde_json::from_slice(&list.stdout).expect("parse tools json");
    assert_eq!(list_json["ok"], json!(true));
    assert_eq!(list_json["tools"].as_array().unwrap().len(), 6);

    let preset = Command::new(omega_bin())
        .args([
            "sandbox",
            "mcp",
            "--run-preset",
            "cad_bracket_3d",
            "--provider",
            "mock",
            "--dry-run",
        ])
        .output()
        .expect("run sandbox mcp --run-preset");
    assert!(preset.status.success());
    let preset_json: Value = serde_json::from_slice(&preset.stdout).expect("parse preset json");
    assert_eq!(preset_json["ok"], json!(true));
    assert_eq!(preset_json["preset"], json!("cad_bracket_3d"));

    // Pipe JSON-RPC 2.0 initialize + tools/list + dry-run tools/call over stdio.
    let mut child = Command::new(omega_bin())
        .args(["sandbox", "mcp", "--serve-stdio"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn sandbox mcp --serve-stdio");
    {
        let mut stdin = child.stdin.take().expect("stdin");
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"})
        )
        .unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "sandbox_list_workers",
                    "arguments": { "dry_run": true }
                }
            })
        )
        .unwrap();
    }
    let output = child.wait_with_output().expect("wait mcp stdio");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lines: Vec<Value> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("parse jsonrpc line"))
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(
        lines[0]["result"]["serverInfo"]["v5_contract"]["mcp_sandbox_gateway_version"],
        json!(5)
    );
    assert_eq!(lines[1]["result"]["isError"], json!(false));
}

#[test]
fn cli_sandbox_console_dry_run_works_standalone_outside_repo() {
    let isolated_dir = std::env::temp_dir().join(format!(
        "omega-console-standalone-test-{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&isolated_dir);

    let out = Command::new(omega_bin())
        .current_dir(&isolated_dir)
        .args(["sandbox", "console", "--dry-run"])
        .output()
        .expect("run sandbox console --dry-run");
    let _ = std::fs::remove_dir_all(&isolated_dir);

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("parse console json");
    assert_eq!(parsed["ok"], json!(true));
    assert_eq!(parsed["engine"], json!("rust-native"));
    assert_eq!(parsed["public_exposure"], json!(false));
    assert!(parsed.get("kill_switch_active").is_some());
    assert!(parsed.get("pending_approvals").is_some());
}

#[test]
fn cli_sandbox_build_reports_embedded_fallback_and_preset_honors_default_kill_switch() {
    let isolated_dir =
        std::env::temp_dir().join(format!("omega-v502-standalone-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&isolated_dir);
    std::fs::create_dir_all(&isolated_dir).unwrap();

    // 1. Standalone `sandbox build --dry-run` outside repo flags embedded_fallback = true.
    let build = Command::new(omega_bin())
        .current_dir(&isolated_dir)
        .args(["sandbox", "build", "--profile", "desktop-eng", "--dry-run"])
        .output()
        .expect("run sandbox build --dry-run");
    assert!(
        build.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let build_json: Value = serde_json::from_slice(&build.stdout).expect("parse build json");
    assert_eq!(build_json["ok"], json!(true));
    assert_eq!(build_json["embedded_fallback"], json!(true));

    // 2. Tripping default `.omega-runtime/KILL_SWITCH` blocks `sandbox mcp --run-preset`.
    let state_dir = isolated_dir.join(".omega-runtime");
    std::fs::create_dir_all(&state_dir).unwrap();
    std::fs::write(
        state_dir.join("KILL_SWITCH"),
        "TRIPPED by test
",
    )
    .unwrap();

    let blocked = Command::new(omega_bin())
        .current_dir(&isolated_dir)
        .args([
            "sandbox",
            "mcp",
            "--run-preset",
            "cad_bracket_3d",
            "--provider",
            "mock",
        ])
        .output()
        .expect("run sandbox mcp preset under kill switch");
    let _ = std::fs::remove_dir_all(&isolated_dir);

    assert!(!blocked.status.success());
    let stderr = String::from_utf8_lossy(&blocked.stderr);
    assert!(
        stderr.contains("emergency kill switch active"),
        "expected kill switch refusal, got: {stderr}"
    );
}
