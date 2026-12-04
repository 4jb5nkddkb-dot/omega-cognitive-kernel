use std::process::Command;

#[test]
fn demo_honors_explicit_state_for_status_and_audit() {
    let dir = std::env::temp_dir().join(format!(
        "omega-cli-demo-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create test directory");
    let state = dir.join("state.json");
    let binary = omega_kernel_binary();
    let state_arg = state.to_str().expect("UTF-8 state path");

    let demo = Command::new(&binary)
        .args(["--state", state_arg, "demo", "--steps", "3"])
        .output()
        .expect("run demo");
    assert!(
        demo.status.success(),
        "demo failed: {}",
        String::from_utf8_lossy(&demo.stderr)
    );
    assert!(state.is_file(), "demo did not save the requested state");

    let status = Command::new(&binary)
        .args(["--state", state_arg, "status", "--json"])
        .output()
        .expect("run status");
    assert!(status.status.success());
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).expect("status JSON");
    assert_eq!(status["total_steps"], 3);
    assert_eq!(
        status["schema_version"],
        omega_cognitive_kernel::persist::CURRENT_SCHEMA_VERSION
    );
    assert_eq!(status["l2_gate_state"], "DORMANT");
    assert!(status["last_l2_decision"].is_null());

    let audit = Command::new(&binary)
        .args(["--state", state_arg, "audit", "--summary"])
        .output()
        .expect("run audit");
    assert!(audit.status.success());
    let audit = String::from_utf8(audit.stdout).expect("audit UTF-8");
    assert!(audit.contains("steps              : 3"), "{audit}");

    let _ = std::fs::remove_dir_all(dir);
}

fn omega_kernel_binary() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("CARGO_BIN_EXE_omega-kernel") {
        return path.into();
    }

    // Older Cargo versions may not expose this variable to integration tests.
    // The harness lives under <target-profile>/deps; the CLI is under <target-profile>.
    let test_executable =
        std::env::current_exe().expect("integration test executable should have a path");
    let profile_dir = test_executable
        .parent()
        .and_then(std::path::Path::parent)
        .expect("integration test executable should live in <target-profile>/deps");
    let binary = profile_dir.join(format!("omega-kernel{}", std::env::consts::EXE_SUFFIX));
    assert!(
        binary.is_file(),
        "Cargo did not set CARGO_BIN_EXE_omega-kernel and the CLI binary was not found at {}",
        binary.display()
    );
    binary
}

#[test]
#[cfg(feature = "toml")]
fn config_selects_and_loads_the_configured_state_before_override() {
    let dir = std::env::temp_dir().join(format!(
        "omega-cli-config-test-{}-{}",
        std::process::id(),
        omega_cognitive_kernel::new_uuid()
    ));
    std::fs::create_dir_all(&dir).expect("create test directory");
    let state = dir.join("configured.json");
    let override_state = dir.join("override.json");
    let config = dir.join("omega.toml");
    std::fs::write(
        &config,
        format!(
            "state_path = {:?}\nautosave = false\ndump_trajectory = false\n",
            state.to_string_lossy()
        ),
    )
    .expect("write config");

    let binary = omega_kernel_binary();
    let status = Command::new(&binary)
        .args(["--config", config.to_str().unwrap(), "run", "--steps", "2"])
        .output()
        .expect("run with configured state");
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let snapshot: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    assert_eq!(snapshot["total_steps"], 2);

    let status = Command::new(&binary)
        .args([
            "--config",
            config.to_str().unwrap(),
            "--state",
            override_state.to_str().unwrap(),
            "run",
            "--steps",
            "3",
        ])
        .output()
        .expect("run with state override");
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let snapshot: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&override_state).unwrap()).unwrap();
    assert_eq!(snapshot["total_steps"], 3);
    let original: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    assert_eq!(original["total_steps"], 2);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn benchmark_spectral_intervention_is_explicitly_opt_in() {
    let binary = omega_kernel_binary();
    let run = |extra: &[&str]| {
        let output = Command::new(&binary)
            .args([
                "benchmark-l2",
                "--scenario",
                "regime_shift",
                "--runs",
                "1",
                "--episodes",
                "2",
                "--steps",
                "4",
                "--seed",
                "20261115",
                "--json",
            ])
            .args(extra)
            .output()
            .expect("run benchmark");
        assert!(
            output.status.success(),
            "benchmark failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&output.stdout).expect("benchmark JSON")
    };

    let default = run(&[]);
    assert!(default["paired_runs"][0]["treatment"]["experiment"].is_null());
    let diagnostics = run(&["--diagnostics"]);
    assert_eq!(
        diagnostics["paired_runs"][0]["treatment"]["experiment"]["spectral_control"],
        false
    );
    let treatment = run(&["--spectral-control"]);
    assert_eq!(
        treatment["paired_runs"][0]["treatment"]["experiment"]["spectral_control"],
        true
    );

    let rejected = Command::new(&binary)
        .args(["benchmark-l2", "--no-purity-prior", "--json"])
        .output()
        .expect("reject orphan ablation");
    assert!(!rejected.status.success());
}
#[test]
fn benchmark_l2_gain_smoke_is_complete_and_deterministic() {
    let binary = omega_kernel_binary();
    let run = || {
        let output = Command::new(&binary)
            .args(["benchmark-l2-gain", "--smoke", "--json"])
            .output()
            .expect("run L2 gain matrix");
        assert!(
            output.status.success(),
            "gain matrix failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let first = run();
    let second = run();
    assert_eq!(first, second);
    let report: serde_json::Value = serde_json::from_slice(&first).expect("gain matrix JSON");
    assert_eq!(report["schema_version"], 1);
    assert_eq!(
        report["design"],
        "paired_l1_l2_factorial_discovery_validation_v1"
    );
    assert_eq!(report["runs_per_scenario"], 2);
    assert_eq!(report["kernel_runs"], 64);
    assert_eq!(report["decision_steps"], 4096);
    assert_eq!(report["reports"].as_array().unwrap().len(), 8);
    assert!(report["assessment"]["reproducible_gain"].is_boolean());
    assert!(report["assessment"]["conclusion"].is_string());

    let invalid = Command::new(&binary)
        .args(["benchmark-l2-gain", "--runs", "1", "--json"])
        .output()
        .expect("reject underpowered gain matrix");
    assert!(!invalid.status.success());
}

#[test]
fn cli_checkpoint_and_rollback_restores_prior_state() {
    let dir = std::env::temp_dir().join(format!(
        "omega-cli-rollback-test-{}-{}",
        std::process::id(),
        omega_cognitive_kernel::new_uuid()
    ));
    std::fs::create_dir_all(&dir).expect("create test directory");
    let state = dir.join("state.json");
    let binary = omega_kernel_binary();
    let state_arg = state.to_str().expect("UTF-8 state path");

    let run1 = Command::new(&binary)
        .args(["--state", state_arg, "run", "--steps", "3"])
        .output()
        .expect("run initial steps");
    assert!(
        run1.status.success(),
        "initial run failed: {}",
        String::from_utf8_lossy(&run1.stderr)
    );

    let cp = Command::new(&binary)
        .args([
            "--state",
            state_arg,
            "checkpoint",
            "--label",
            "pre-mutation",
        ])
        .output()
        .expect("create checkpoint");
    assert!(
        cp.status.success(),
        "checkpoint failed: {}",
        String::from_utf8_lossy(&cp.stderr)
    );
    let cp_stdout = String::from_utf8(cp.stdout).expect("checkpoint UTF-8");
    assert!(cp_stdout.contains("(step=3)"), "{cp_stdout}");
    let cp_id = cp_stdout
        .split("checkpoint created:")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .expect("checkpoint uuid in stdout")
        .to_string();

    let list = Command::new(&binary)
        .args(["--state", state_arg, "checkpoints"])
        .output()
        .expect("list checkpoints");
    assert!(list.status.success());
    let list_stdout = String::from_utf8(list.stdout).expect("checkpoints UTF-8");
    assert!(list_stdout.contains(&cp_id), "{list_stdout}");
    assert!(list_stdout.contains("pre-mutation"), "{list_stdout}");

    let run2 = Command::new(&binary)
        .args(["--state", state_arg, "run", "--steps", "4"])
        .output()
        .expect("run additional steps");
    assert!(
        run2.status.success(),
        "second run failed: {}",
        String::from_utf8_lossy(&run2.stderr)
    );

    let mid_status = Command::new(&binary)
        .args(["--state", state_arg, "status", "--json"])
        .output()
        .expect("read mid status");
    assert!(mid_status.status.success());
    let mid_json: serde_json::Value =
        serde_json::from_slice(&mid_status.stdout).expect("mid status JSON");
    assert_eq!(mid_json["total_steps"], 7);

    let rb = Command::new(&binary)
        .args(["--state", state_arg, "rollback", &cp_id])
        .output()
        .expect("run rollback");
    assert!(
        rb.status.success(),
        "rollback failed: {}",
        String::from_utf8_lossy(&rb.stderr)
    );
    let rb_stdout = String::from_utf8(rb.stdout).expect("rollback UTF-8");
    assert!(rb_stdout.contains("rolled back to"), "{rb_stdout}");
    assert!(rb_stdout.contains("now at step 3"), "{rb_stdout}");

    let after_status = Command::new(&binary)
        .args(["--state", state_arg, "status", "--json"])
        .output()
        .expect("read after-rollback status");
    assert!(after_status.status.success());
    let after_json: serde_json::Value =
        serde_json::from_slice(&after_status.stdout).expect("after status JSON");
    assert_eq!(after_json["total_steps"], 3);

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cli_adaptive_eval_json_succeeds() {
    let binary = omega_kernel_binary();
    let out = Command::new(&binary)
        .args(["adaptive-eval", "--json"])
        .output()
        .expect("run omega-kernel adaptive-eval --json");
    assert!(
        out.status.success(),
        "adaptive-eval failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("parse adaptive-eval JSON");
    assert_eq!(report["protocol"], "adaptive-v1-phase3-gateway-eval");
    assert_eq!(report["overall_passed"], true);
}

#[test]
fn adaptive_status_and_recover_cli_inspect_persisted_session() {
    use omega_cognitive_kernel::adaptive::{
        AdaptiveConfig, AdaptiveMode, DurableAdaptiveSession, ExecutionReceipt, PolicySnapshot,
        ProposalRequest,
    };
    use omega_cognitive_kernel::persist::FileStateStore;
    use std::collections::BTreeMap;

    let tmp = std::env::temp_dir().join(format!(
        "omega-cli-adaptive-ops-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp).expect("temp dir");
    let state_path = tmp.join("adaptive.json");

    let baseline = BTreeMap::from([("max_concurrency".to_string(), 4.0)]);
    let candidate = BTreeMap::from([("max_concurrency".to_string(), 2.0)]);
    let mut sess = DurableAdaptiveSession::open_active(
        Box::new(FileStateStore::new(state_path.clone())),
        AdaptiveConfig::default(),
        PolicySnapshot::new(0, baseline).expect("baseline"),
    )
    .expect("open active");
    let resp = sess
        .propose(ProposalRequest {
            request_id: "cli-req-1".to_string(),
            proposal_id: "cli-prop-1".to_string(),
            request_digest: "cli-digest-1".to_string(),
            requested_mode: AdaptiveMode::Active,
            candidate_params: Some(candidate.clone()),
        })
        .expect("propose");
    sess.acknowledge_applied(ExecutionReceipt {
        proposal_id: resp.proposal_id.expect("proposal_id"),
        execution_id: "cli-exec-1".to_string(),
        applied_params: candidate,
    })
    .expect("ack");

    let status_out = std::process::Command::new(env!("CARGO_BIN_EXE_omega-kernel"))
        .args([
            "--state",
            state_path.to_str().expect("utf8 path"),
            "adaptive-status",
            "--json",
        ])
        .output()
        .expect("run adaptive-status");
    assert!(
        status_out.status.success(),
        "adaptive-status failed: {}",
        String::from_utf8_lossy(&status_out.stderr)
    );
    let status_json: serde_json::Value =
        serde_json::from_slice(&status_out.stdout).expect("valid status json");
    assert_eq!(status_json["has_adaptive_state"], true);
    assert_eq!(status_json["confirmed_policy"]["version"], 1);
    assert_eq!(
        status_json["confirmed_policy"]["params"]["max_concurrency"],
        2.0
    );

    let recover_out = std::process::Command::new(env!("CARGO_BIN_EXE_omega-kernel"))
        .args([
            "--state",
            state_path.to_str().expect("utf8 path"),
            "adaptive-recover",
            "--params-json",
            r#"{"max_concurrency":4.0}"#,
            "--json",
        ])
        .output()
        .expect("run adaptive-recover");
    assert!(
        recover_out.status.success(),
        "adaptive-recover failed: {}",
        String::from_utf8_lossy(&recover_out.stderr)
    );
    let rec_json: serde_json::Value =
        serde_json::from_slice(&recover_out.stdout).expect("valid recover json");
    assert_eq!(rec_json["next_candidate_version"], 2);
    assert_eq!(rec_json["recovery_params"]["max_concurrency"], 4.0);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn native_mcp_serve_handles_jsonrpc_bounds_and_metrics_over_stdio() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let tmp = std::env::temp_dir().join(format!(
        "omega-cli-mcp-serve-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp).expect("temp dir");
    let state_path = tmp.join("mcp.json");

    let mut child = Command::new(env!("CARGO_BIN_EXE_omega-kernel"))
        .args([
            "--state",
            state_path.to_str().expect("utf8 path"),
            "mcp-serve",
            "--mode",
            "active",
            "--baseline-json",
            r#"{"max_concurrency":4.0,"retry_backoff_ms":40.0}"#,
            "--bounds-json",
            r#"{"max_concurrency":{"min":1.0,"max":8.0,"max_step_delta":2.0}}"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn omega-kernel mcp-serve");

    {
        let stdin = child.stdin.as_mut().expect("stdin");
        let requests = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"omega_guard_propose","arguments":{"candidate_params":{"max_concurrency":99.0,"retry_backoff_ms":40.0}}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"omega_guard_propose","arguments":{"candidate_params":{"max_concurrency":2.0,"retry_backoff_ms":65.0}}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"omega_guard_metrics","arguments":{}}}"#,
        ];
        for line in requests {
            writeln!(stdin, "{line}").expect("write jsonrpc");
        }
    }

    let output = child.wait_with_output().expect("wait mcp-serve");
    assert!(
        output.status.success(),
        "mcp-serve exited non-zero: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let responses: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid jsonrpc response"))
        .collect();
    assert_eq!(responses.len(), 5);
    assert_eq!(
        responses[0]["result"]["serverInfo"]["name"],
        "omega-cognitive-kernel"
    );
    assert_eq!(
        responses[1]["result"]["tools"]
            .as_array()
            .expect("tools")
            .len(),
        8
    );
    // Out-of-bounds proposal rejected with JSON-RPC error
    assert!(responses[2]["error"]["message"]
        .as_str()
        .expect("err msg")
        .contains("safety bounds"));
    // In-bounds proposal applied
    let prop_text = responses[3]["result"]["content"][0]["text"]
        .as_str()
        .expect("prop text");
    let prop_val: serde_json::Value = serde_json::from_str(prop_text).expect("prop json");
    assert_eq!(prop_val["applied"], true);
    assert_eq!(prop_val["params"]["max_concurrency"], 2.0);
    // Metrics response contains Prometheus exposition
    let metrics_text = responses[4]["result"]["content"][0]["text"]
        .as_str()
        .expect("metrics text");
    assert!(metrics_text.contains("omega_adaptive_confirmed_version 1"));
    assert!(metrics_text.contains(r#"omega_adaptive_param{name="max_concurrency"} 2"#));

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn native_mcp_serve_supports_optional_clamp_on_propose() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let tmp = std::env::temp_dir().join(format!(
        "omega-cli-mcp-clamp-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp).expect("temp dir");
    let state_path = tmp.join("mcp.json");

    let mut child = Command::new(env!("CARGO_BIN_EXE_omega-kernel"))
        .args([
            "--state",
            state_path.to_str().expect("utf8 path"),
            "mcp-serve",
            "--mode",
            "active",
            "--baseline-json",
            r#"{"max_concurrency":4.0,"retry_backoff_ms":40.0}"#,
            "--bounds-json",
            r#"{"max_concurrency":{"min":1.0,"max":8.0,"max_step_delta":2.0}}"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn omega-kernel mcp-serve");

    {
        let stdin = child.stdin.as_mut().expect("stdin");
        let requests = [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"omega_guard_propose","arguments":{"candidate_params":{"max_concurrency":99.0,"retry_backoff_ms":40.0},"clamp":true}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"omega_guard_record_outcome","arguments":{"proposal_id":"guard-prop-1","reward":0.8}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"omega_guard_propose","arguments":{"candidate_params":{"max_concurrency":99.0,"retry_backoff_ms":40.0},"clamp":true}}}"#,
        ];
        for line in requests {
            writeln!(stdin, "{line}").expect("write jsonrpc");
        }
    }

    let output = child.wait_with_output().expect("wait mcp-serve");
    assert!(
        output.status.success(),
        "mcp-serve exited non-zero: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let responses: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid jsonrpc response"))
        .collect();
    assert_eq!(responses.len(), 3);

    // First call: 4.0 + max_step_delta(2.0) = 6.0
    let p1: serde_json::Value = serde_json::from_str(
        responses[0]["result"]["content"][0]["text"]
            .as_str()
            .expect("p1 text"),
    )
    .expect("p1 json");
    assert_eq!(p1["applied"], true);
    assert_eq!(p1["params"]["max_concurrency"], 6.0);

    // Third call (after settling proposal 1): 6.0 + max_step_delta(2.0) = 8.0 (capped at max=8.0)
    let p2: serde_json::Value = serde_json::from_str(
        responses[2]["result"]["content"][0]["text"]
            .as_str()
            .expect("p2 text"),
    )
    .expect("p2 json");
    assert_eq!(p2["applied"], true);
    assert_eq!(p2["params"]["max_concurrency"], 8.0);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn native_mcp_serve_supports_multi_route_scoped_state_dir() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let tmp = std::env::temp_dir().join(format!(
        "omega-cli-mcp-scoped-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp).expect("temp dir");

    let mut child = Command::new(env!("CARGO_BIN_EXE_omega-kernel"))
        .args([
            "mcp-serve",
            "--state-dir",
            tmp.to_str().expect("utf8 path"),
            "--mode",
            "shadow",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn omega-kernel mcp-serve --state-dir");

    {
        let stdin = child.stdin.as_mut().expect("stdin");
        let requests = [
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"omega_guard_register_scope","arguments":{"scope":"openai","mode":"active","baseline_params":{"max_concurrency":4.0},"bounds":{"max_concurrency":{"min":1.0,"max":8.0,"max_step_delta":2.0}}}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"omega_guard_register_scope","arguments":{"scope":"github_api","mode":"shadow","baseline_params":{"max_concurrency":6.0}}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"omega_guard_propose","arguments":{"scope":"openai","candidate_params":{"max_concurrency":99.0},"clamp":true}}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"omega_guard_record_outcome","arguments":{"scope":"openai","proposal_id":"guard-prop-1","reward":0.9}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"omega_guard_propose","arguments":{"scope":"github_api","candidate_params":{"max_concurrency":2.0}}}}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"omega_guard_scopes","arguments":{}}}"#,
            r#"{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"omega_guard_metrics","arguments":{}}}"#,
        ];
        for line in requests {
            writeln!(stdin, "{line}").expect("write jsonrpc");
        }
    }

    let output = child.wait_with_output().expect("wait mcp-serve");
    assert!(
        output.status.success(),
        "mcp-serve --state-dir failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let lines: Vec<serde_json::Value> = stdout
        .lines()
        .map(|l| serde_json::from_str(l).expect("jsonrpc response"))
        .collect();
    assert_eq!(lines.len(), 7);

    let prop_text = lines[2]["result"]["content"][0]["text"]
        .as_str()
        .expect("propose text");
    let prop_json: serde_json::Value = serde_json::from_str(prop_text).expect("propose json");
    assert_eq!(prop_json["applied"], true);
    assert_eq!(prop_json["params"]["max_concurrency"], 6.0);

    let gh_text = lines[4]["result"]["content"][0]["text"]
        .as_str()
        .expect("gh propose text");
    let gh_json: serde_json::Value = serde_json::from_str(gh_text).expect("gh propose json");
    assert_eq!(gh_json["applied"], false);
    assert_eq!(gh_json["params"]["max_concurrency"], 6.0);

    let scopes_text = lines[5]["result"]["content"][0]["text"]
        .as_str()
        .expect("scopes text");
    let scopes_json: serde_json::Value = serde_json::from_str(scopes_text).expect("scopes json");
    assert_eq!(
        scopes_json["scopes"],
        serde_json::json!(["github_api", "openai"])
    );

    let metrics_text = lines[6]["result"]["content"][0]["text"]
        .as_str()
        .expect("metrics text");
    assert!(
        metrics_text.contains(r#"omega_adaptive_param{scope="openai",name="max_concurrency"} 6"#)
    );
    assert!(metrics_text
        .contains(r#"omega_adaptive_param{scope="github_api",name="max_concurrency"} 6"#));
    assert_eq!(
        metrics_text
            .matches("# TYPE omega_adaptive_confirmed_version gauge")
            .count(),
        1
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
