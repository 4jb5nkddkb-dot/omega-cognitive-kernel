use super::*;

#[test]
fn container_name_and_command_audit_fail_closed() {
    assert!(validate_container_name("omega-sandbox-w1-19222").is_ok());
    assert!(validate_container_name("other-container").is_err());
    assert!(validate_container_name("omega-sandbox-").is_err());
    assert!(validate_container_name("omega-sandbox-..").is_err());
    assert!(validate_container_name("omega-sandbox-w1;rm -rf /").is_err());

    assert!(audit_container_command(&["openscad".into(), "--version".into()]).is_ok());
    assert!(audit_container_command(&["/usr/bin/python3".into(), "--version".into()]).is_ok());
    assert!(audit_container_command(&["/tmp/evil/python3".into(), "--version".into()]).is_err());
    assert!(audit_container_command(&["bash".into(), "-c".into(), "id".into()]).is_err());
    assert!(audit_container_command(&[
        "python3".into(),
        "-c".into(),
        "print(OPENAI_API_KEY)".into()
    ])
    .is_err());
    assert!(audit_container_command(&[
        "python3".into(),
        "-c".into(),
        "print(OMEGA_STATE_KEY)".into()
    ])
    .is_err());
    assert!(
        audit_container_command(&["python3".into(), "-c".into(), "sudo whoami".into()]).is_err()
    );
    for dangerous in [
        "rm -fr /",
        "rm -r -f /tmp/work",
        "rm --recursive --force /",
        "chmod -R 0777 /tmp/work",
        "chmod a+rwx /tmp/work",
    ] {
        assert!(
            audit_container_command(&["python3".into(), "-c".into(), dangerous.into()]).is_err(),
            "expected blocked pattern: {dangerous}"
        );
    }
}

#[test]
fn default_config_uses_ephemeral_secret_and_redacts_debug() {
    let a = SandboxMcpConfig::default();
    let b = SandboxMcpConfig::default();
    assert!(a.token_secret.len() >= 16);
    assert_ne!(a.token_secret, b"omega-sandbox-v5-default-hitl-key");
    if std::env::var("OMEGA_SANDBOX_TOKEN_SECRET")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .is_none()
    {
        assert_ne!(a.token_secret, b.token_secret);
    }
    let dbg = format!("{a:?}");
    assert!(dbg.contains("<redacted>"));
    assert!(!dbg.contains("omega-sandbox-v5-default-hitl-key"));
}

#[test]
fn mcp_gateway_initialize_and_tools_list_carry_v5_contract() {
    let mut gw = SandboxMcpGateway::new(SandboxMcpConfig::default());
    let init = gw
        .handle_request(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}))
        .expect("init response");
    assert_eq!(
        init["result"]["serverInfo"]["v5_contract"]["mcp_sandbox_gateway_version"],
        json!(5)
    );

    let list = gw
        .handle_request(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}))
        .expect("tools/list response");
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 6);
}

#[test]
fn gui_action_requires_single_use_token_and_rejects_replay() {
    let cfg = SandboxMcpConfig {
        require_hitl_token: true,
        ..Default::default()
    };
    let mut gw = SandboxMcpGateway::new(cfg);

    // High-risk key fails closed even if legacy `approved: true` is passed.
    let denied = gw
        .handle_request(&json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "sandbox_gui_action",
                "arguments": {
                    "container": "omega-sandbox-w1-19222",
                    "action": "key",
                    "value": "ctrl+alt+del",
                    "approved": true,
                    "dry_run": true
                }
            }
        }))
        .expect("denied response");
    assert_eq!(denied["result"]["isError"], json!(true));

    // Issue a single-use TokenBook token bound to this exact action.
    let tok = gw.issue_gui_approval_token(
        "operator",
        "omega-sandbox-w1-19222",
        "key",
        "ctrl+alt+del",
        5,
    );

    let allowed = gw
        .handle_request(&json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "sandbox_gui_action",
                "arguments": {
                    "container": "omega-sandbox-w1-19222",
                    "action": "key",
                    "value": "ctrl+alt+del",
                    "approval_token": tok.token_id,
                    "approval_owner": "operator",
                    "dry_run": true
                }
            }
        }))
        .expect("allowed response");
    assert_eq!(allowed["result"]["isError"], json!(false));

    // Replaying the same single-use token MUST fail closed.
    let replay = gw
        .handle_request(&json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "sandbox_gui_action",
                "arguments": {
                    "container": "omega-sandbox-w1-19222",
                    "action": "key",
                    "value": "ctrl+alt+del",
                    "approval_token": tok.token_id,
                    "approval_owner": "operator",
                    "dry_run": true
                }
            }
        }))
        .expect("replay response");
    assert_eq!(replay["result"]["isError"], json!(true));
}

#[test]
fn kill_switch_and_akashic_audit_chain_work_end_to_end() {
    let tmp = std::env::temp_dir().join(format!(
        "omega-sandbox-mcp-test-{}",
        omega_cognitive_kernel::new_uuid()
    ));
    fs::create_dir_all(&tmp).expect("create temp dir");
    let audit_path = tmp.join("sandbox-audit.jsonl");
    let ks_path = tmp.join("KILL_SWITCH");

    let cfg = SandboxMcpConfig {
        audit_log: Some(audit_path.clone()),
        kill_switch_path: Some(ks_path.clone()),
        ..Default::default()
    };
    let mut gw = SandboxMcpGateway::new(cfg);

    // Normal dry-run call succeeds and writes audit entry 1.
    let ok_resp = gw
        .handle_request(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "sandbox_run_engineering_task",
                "arguments": { "preset": "cad_bracket_3d", "dry_run": true }
            }
        }))
        .expect("ok response");
    assert_eq!(ok_resp["result"]["isError"], json!(false));

    // Activate kill switch -> next call MUST fail closed and chain audit entry 2.
    fs::write(&ks_path, b"HALT").expect("write kill switch");
    let halted = gw
        .handle_request(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "sandbox_list_workers",
                "arguments": { "dry_run": true }
            }
        }))
        .expect("halted response");
    assert_eq!(halted["result"]["isError"], json!(true));

    let lines: Vec<Value> = fs::read_to_string(&audit_path)
        .expect("read audit log")
        .lines()
        .map(|l| serde_json::from_str(l).expect("parse audit row"))
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["ok"], json!(true));
    assert_eq!(lines[1]["ok"], json!(false));
    assert_eq!(lines[1]["prev_hash"], lines[0]["entry_hash"]);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn gui_action_creates_and_consumes_persistent_mobile_console_approval_ticket() {
    let tmp = std::env::temp_dir().join(format!(
        "omega-mcp-hitl-store-{}",
        omega_cognitive_kernel::new_uuid()
    ));
    fs::create_dir_all(&tmp).unwrap();
    let mut gw = SandboxMcpGateway::new(SandboxMcpConfig {
        state_dir: tmp.clone(),
        kill_switch_path: Some(tmp.join("KILL_SWITCH")),
        require_hitl_token: true,
        ..Default::default()
    });

    let blocked = gw
        .tool_sandbox_gui_action(
            "omega-sandbox-w1-9222",
            "key",
            "ctrl+alt+del",
            false,
            None,
            "owner",
            true,
        )
        .unwrap();
    assert_eq!(blocked["ok"], json!(false));
    assert_eq!(blocked["approval_required"], json!(true));
    let ticket_id = blocked["approval_ticket_id"]
        .as_str()
        .expect("approval_ticket_id must be created")
        .to_string();

    let store = ApprovalStore::open(tmp.join("approvals.json")).unwrap();
    store
        .approve(
            Uuid::parse_str(&ticket_id).unwrap(),
            "mobile-console",
            Some("approved on iPhone".to_string()),
        )
        .unwrap();

    let allowed = gw
        .tool_sandbox_gui_action(
            "omega-sandbox-w1-9222",
            "key",
            "ctrl+alt+del",
            false,
            Some(&ticket_id),
            "owner",
            true,
        )
        .unwrap();
    assert_eq!(allowed["ok"], json!(true));

    let replay = gw
        .tool_sandbox_gui_action(
            "omega-sandbox-w1-9222",
            "key",
            "ctrl+alt+del",
            false,
            Some(&ticket_id),
            "owner",
            true,
        )
        .unwrap();
    assert_eq!(replay["ok"], json!(false));
    assert_eq!(replay["approval_required"], json!(true));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn high_risk_gui_action_deduplicates_pending_hitl_tickets() {
    let dir = std::env::temp_dir().join(format!(
        "omega-mcp-dedup-{}",
        omega_cognitive_kernel::new_uuid()
    ));
    fs::create_dir_all(&dir).unwrap();
    let mut gw = SandboxMcpGateway::new(SandboxMcpConfig {
        state_dir: dir.clone(),
        kill_switch_path: Some(dir.join("KILL_SWITCH")),
        ..SandboxMcpConfig::default()
    });
    let r1 = gw
        .tool_sandbox_gui_action(
            "omega-sandbox-w1",
            "key",
            "ctrl+alt+del",
            false,
            None,
            "tester",
            true,
        )
        .unwrap();
    let r2 = gw
        .tool_sandbox_gui_action(
            "omega-sandbox-w1",
            "key",
            "ctrl+alt+del",
            false,
            None,
            "tester",
            true,
        )
        .unwrap();
    assert_eq!(r1["approval_required"], json!(true));
    assert_eq!(r2["approval_required"], json!(true));
    assert!(r1["approval_ticket_id"].as_str().is_some());
    assert_eq!(r1["approval_ticket_id"], r2["approval_ticket_id"]);

    let store = ApprovalStore::open(dir.join("approvals.json")).unwrap();
    let pending = store.list(Some(ApprovalStatus::Pending)).unwrap();
    assert_eq!(pending.len(), 1);
    let _ = fs::remove_dir_all(&dir);
}
