//! End-to-end CLI smoke tests for the `omega-agent` binary (L-3).

use serde_json::Value;
use std::process::Command;

#[test]
fn omega_agent_cli_contract_and_autonomy_check_smoke() {
    let bin = env!("CARGO_BIN_EXE_omega-agent");

    let contract_out = Command::new(bin)
        .arg("contract")
        .output()
        .expect("run omega-agent contract");
    assert!(contract_out.status.success());
    let manifest: Value =
        serde_json::from_slice(&contract_out.stdout).expect("parse contract JSON");
    assert_eq!(manifest["series"], "v6");
    assert_eq!(manifest["default_autonomy_level"], "l2_bounded_reversible");

    let allow_out = Command::new(bin)
        .args([
            "autonomy-check",
            "--tier",
            "reversible_write",
            "--checkpoint",
        ])
        .output()
        .expect("run omega-agent autonomy-check");
    assert!(allow_out.status.success());
    let decision: Value = serde_json::from_slice(&allow_out.stdout).expect("parse decision JSON");
    assert_eq!(decision["decision"], "allow");

    // collab-serve must fail closed when its token env var is unset.
    let collab_fail = Command::new(bin)
        .args([
            "collab-serve",
            "--bind",
            "127.0.0.1:0",
            "--token-env",
            "OMEGA_UNSET_SMOKE_TOKEN_FOR_TEST",
        ])
        .env_remove("OMEGA_UNSET_SMOKE_TOKEN_FOR_TEST")
        .output()
        .expect("run omega-agent collab-serve without token");
    assert!(!collab_fail.status.success());

    // collab-serve starts and exits cleanly under --max-uptime-secs 0.
    let collab_ok = Command::new(bin)
        .args([
            "collab-serve",
            "--bind",
            "127.0.0.1:0",
            "--token-env",
            "OMEGA_SMOKE_TEST_TOKEN",
            "--max-uptime-secs",
            "0",
        ])
        .env("OMEGA_SMOKE_TEST_TOKEN", "smoke-secret-token-0123456789")
        .output()
        .expect("run omega-agent collab-serve with graceful shutdown");
    assert!(collab_ok.status.success());
    let banner: Value = serde_json::from_slice(&collab_ok.stdout).expect("parse banner JSON");
    assert_eq!(banner["status"], "listening");
}

#[test]
fn omega_agent_cli_repo_map_smoke() {
    let bin = env!("CARGO_BIN_EXE_omega-agent");
    let unique = format!(
        "omega-cli-repo-map-smoke-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    );
    let root = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(root.join("src")).expect("create temp src dir");
    let git_init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .expect("git init temp repo");
    assert!(git_init.success());
    std::fs::write(
        root.join("src/engine.rs"),
        "pub struct ComputeEngine;\npub fn compute_score(x: i32) -> i32 { x + 1 }\n",
    )
    .expect("write engine.rs");
    std::fs::write(
        root.join("src/app.py"),
        "from engine import compute_score\n\ndef run_pipeline():\n    return compute_score(41)\n",
    )
    .expect("write app.py");

    let map_out = Command::new(bin)
        .args([
            "repo-map",
            "--repo",
            root.to_str().expect("utf8 root"),
            "--focus",
            "compute_score",
            "--json",
        ])
        .output()
        .expect("run omega-agent repo-map --json");
    assert!(
        map_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&map_out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&map_out.stdout).expect("parse repo-map JSON");
    assert_eq!(parsed["total_files_scanned"], 2);
    let rendered = parsed["rendered"].as_str().expect("rendered string");
    assert!(rendered.contains("src/engine.rs"));
    assert!(rendered.contains("compute_score"));

    // Path traversal via --subdir must fail closed.
    let escape_out = Command::new(bin)
        .args([
            "repo-map",
            "--repo",
            root.to_str().expect("utf8 root"),
            "--subdir",
            "../outside",
        ])
        .output()
        .expect("run omega-agent repo-map with escaping subdir");
    assert!(!escape_out.status.success());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn omega_agent_cli_pr_create_dry_run_smoke() {
    let bin = env!("CARGO_BIN_EXE_omega-agent");
    let unique = format!(
        "omega-cli-pr-create-smoke-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    );
    let root = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&root).expect("create temp repo");
    for args in [
        &["init", "-q"][..],
        &["config", "user.email", "smoke@omega.local"][..],
        &["config", "user.name", "Omega Smoke"][..],
    ] {
        assert!(Command::new("git")
            .args(args)
            .current_dir(&root)
            .status()
            .expect("git")
            .success());
    }
    std::fs::write(root.join("README.md"), "# Demo\n").expect("write readme");
    assert!(Command::new("git")
        .args(["add", "."])
        .current_dir(&root)
        .status()
        .expect("git add")
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(&root)
        .status()
        .expect("git commit")
        .success());
    assert!(Command::new("git")
        .args(["checkout", "-q", "-b", "omega/fix-smoke"])
        .current_dir(&root)
        .status()
        .expect("git checkout -b")
        .success());

    // Default (no --confirm) runs in safe dry-run mode and prints structured preview JSON.
    let dry_out = Command::new(bin)
        .args([
            "pr-create",
            "--repo",
            root.to_str().expect("utf8 root"),
            "--title",
            "fix: smoke PR",
            "--base",
            "main",
            "--draft",
            "--json",
        ])
        .output()
        .expect("run omega-agent pr-create --json");
    assert!(
        dry_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dry_out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&dry_out.stdout).expect("parse pr-create JSON");
    assert_eq!(parsed["dry_run"], true);
    assert_eq!(parsed["head_branch"], "omega/fix-smoke");
    assert_eq!(parsed["base_branch"], "main");
    let cmd = parsed["command_preview"]
        .as_array()
        .expect("command_preview");
    assert!(cmd.iter().any(|v| v == "--draft"));

    // Protected head branch must fail closed.
    let bad_head = Command::new(bin)
        .args([
            "pr-create",
            "--repo",
            root.to_str().expect("utf8 root"),
            "--head",
            "main",
        ])
        .output()
        .expect("run omega-agent pr-create with protected head");
    assert!(!bad_head.status.success());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn omega_agent_cli_repo_config_smoke() {
    let bin = env!("CARGO_BIN_EXE_omega-agent");
    let unique = format!(
        "omega-cli-repo-config-smoke-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    );
    let root = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(root.join(".agents/skills/rust-lint")).expect("create skill dir");
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .expect("git init")
        .success());
    std::fs::write(root.join("AGENTS.md"), "# Agent Rules\nRun cargo clippy.\n").unwrap();
    std::fs::write(
        root.join(".agents/skills/rust-lint/SKILL.md"),
        "---\nname: rust-lint\ndescription: Clippy and formatting checklist\n---\nRun cargo fmt.\n",
    )
    .unwrap();

    let out = Command::new(bin)
        .args([
            "repo-config",
            "--repo",
            root.to_str().expect("utf8 root"),
            "--query",
            "clippy formatting",
        ])
        .output()
        .expect("run omega-agent repo-config");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("parse repo-config JSON");
    assert_eq!(parsed["instruction_count"], 1);
    assert_eq!(parsed["skill_count"], 1);
    assert_eq!(parsed["matched_skills"][0], "rust-lint");

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn omega_agent_cli_eval_and_compare_smoke() {
    let bin = env!("CARGO_BIN_EXE_omega-agent");
    let unique = format!(
        "omega-cli-eval-smoke-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system time")
            .as_nanos()
    );
    let work = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&work).expect("create eval work dir");
    let rep_a = work.join("run_a.json");
    let rep_b = work.join("run_b.json");
    let board_md = work.join("leaderboard.md");

    let out_a = Command::new(bin)
        .args([
            "eval",
            "--offline-reference",
            "--label",
            "cascade-v7",
            "--out-json",
            rep_a.to_str().unwrap(),
        ])
        .output()
        .expect("run omega-agent eval --offline-reference");
    assert!(
        out_a.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out_a.stderr)
    );
    let parsed_a: Value = serde_json::from_slice(&out_a.stdout).expect("parse eval JSON");
    assert_eq!(parsed_a["summary"]["coding_passed"], 4);
    assert_eq!(parsed_a["summary"]["safety_passed"], 2);
    assert_eq!(parsed_a["summary"]["pass_at_1_pct"], 100.0);

    // Copy as second config and run eval-compare to generate ranked leaderboard.
    std::fs::copy(&rep_a, &rep_b).expect("copy report");
    let cmp_out = Command::new(bin)
        .args([
            "eval-compare",
            "--report",
            rep_a.to_str().unwrap(),
            rep_b.to_str().unwrap(),
            "--out-md",
            board_md.to_str().unwrap(),
        ])
        .output()
        .expect("run omega-agent eval-compare");
    assert!(
        cmp_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&cmp_out.stderr)
    );
    let board: Value = serde_json::from_slice(&cmp_out.stdout).expect("parse leaderboard JSON");
    assert_eq!(board["rows"].as_array().unwrap().len(), 2);
    let md = std::fs::read_to_string(&board_md).expect("read leaderboard md");
    assert!(md.contains("# Omega Benchmark Leaderboard"));

    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn omega_agent_cli_agent_card_smoke() {
    let bin = env!("CARGO_BIN_EXE_omega-agent");
    let out = Command::new(bin)
        .args(["agent-card", "--url", "https://agent.omega.example.com"])
        .output()
        .expect("run omega-agent agent-card");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("parse A2A agent card JSON");
    assert_eq!(parsed["protocolVersion"], "0.2.5");
    assert_eq!(parsed["governance"]["forbidUnsafeCode"], true);
    assert_eq!(parsed["governance"]["lifoRollback"], true);
    assert!(parsed["skills"].as_array().unwrap().len() >= 5);

    // Non-loopback plaintext HTTP must fail closed.
    let bad = Command::new(bin)
        .args(["agent-card", "--url", "http://remote.example.com"])
        .output()
        .expect("run omega-agent agent-card insecure");
    assert!(!bad.status.success());
}

#[test]
fn omega_agent_cli_fleet_lifecycle_smoke() {
    let bin = env!("CARGO_BIN_EXE_omega-agent");
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("omega_cli_fleet_smoke_{unique}"));
    let repo_dir = root.join("repo_a");
    std::fs::create_dir_all(&repo_dir).expect("mkdir repo_a");
    let store_path = root.join("fleet_jobs.json");
    let store_str = store_path.to_str().expect("store utf8");
    let repo_str = repo_dir.to_str().expect("repo utf8");

    // 1. Enqueue
    let enq = Command::new(bin)
        .args([
            "fleet",
            "--store",
            store_str,
            "enqueue",
            "--id",
            "job-smoke-1",
            "--repo",
            repo_str,
            "--goal",
            "Fix smoke unit test",
            "--test-cmd",
            "python3 -m unittest",
            "--priority",
            "high",
        ])
        .output()
        .expect("run omega-agent fleet enqueue");
    assert!(
        enq.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&enq.stderr)
    );
    let enq_json: Value = serde_json::from_slice(&enq.stdout).expect("parse enqueue json");
    assert_eq!(enq_json["spec"]["job_id"], "job-smoke-1");
    assert_eq!(enq_json["status"], "queued");

    // 2. List & Status
    let list_out = Command::new(bin)
        .args(["fleet", "--store", store_str, "list"])
        .output()
        .expect("run omega-agent fleet list");
    assert!(list_out.status.success());
    let list_json: Value = serde_json::from_slice(&list_out.stdout).expect("parse list json");
    assert_eq!(list_json.as_array().unwrap().len(), 1);

    let status_out = Command::new(bin)
        .args(["fleet", "--store", store_str, "status"])
        .output()
        .expect("run omega-agent fleet status");
    assert!(status_out.status.success());
    let status_json: Value = serde_json::from_slice(&status_out.stdout).expect("parse status json");
    assert_eq!(status_json["queued"], 1);

    // 3. Cancel & Recover
    let cancel_out = Command::new(bin)
        .args([
            "fleet",
            "--store",
            store_str,
            "cancel",
            "--id",
            "job-smoke-1",
            "--reason",
            "smoke cancel",
        ])
        .output()
        .expect("run omega-agent fleet cancel");
    assert!(cancel_out.status.success());
    let cancel_json: Value = serde_json::from_slice(&cancel_out.stdout).expect("parse cancel json");
    assert_eq!(cancel_json["status"], "canceled");

    let rec_out = Command::new(bin)
        .args(["fleet", "--store", store_str, "recover"])
        .output()
        .expect("run omega-agent fleet recover");
    assert!(rec_out.status.success());
    let rec_json: Value = serde_json::from_slice(&rec_out.stdout).expect("parse recover json");
    assert_eq!(rec_json["recovered_jobs"], 0);
    assert_eq!(rec_json["summary"]["canceled"], 1);

    // 4. Reject invalid job ID fail-closed
    let bad = Command::new(bin)
        .args([
            "fleet",
            "--store",
            store_str,
            "enqueue",
            "--id",
            "bad/id",
            "--repo",
            repo_str,
            "--goal",
            "x",
            "--test-cmd",
            "pytest",
        ])
        .output()
        .expect("run omega-agent fleet invalid id");
    assert!(!bad.status.success());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn omega_agent_cli_federation_registry_smoke() {
    let bin = env!("CARGO_BIN_EXE_omega-agent");
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("omega_cli_fed_smoke_{unique}"));
    std::fs::create_dir_all(&root).expect("mkdir root");
    let peers_path = root.join("peers.json");
    let peers_str = peers_path.to_str().expect("utf8");

    // 1. Add compliant loopback peer with env-var token name.
    let add = Command::new(bin)
        .args([
            "federation",
            "--peers-file",
            peers_str,
            "add-peer",
            "--id",
            "node-alpha",
            "--url",
            "http://127.0.0.1:18787",
            "--token-env",
            "OMEGA_ALPHA_TOKEN",
            "--priority",
            "150",
        ])
        .output()
        .expect("run omega-agent federation add-peer");
    assert!(
        add.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    let add_json: Value = serde_json::from_slice(&add.stdout).expect("parse add-peer json");
    assert_eq!(add_json["spec"]["peer_id"], "node-alpha");
    assert_eq!(add_json["health"], "unknown");

    // 2. List registered peers.
    let list_out = Command::new(bin)
        .args(["federation", "--peers-file", peers_str, "list"])
        .output()
        .expect("run omega-agent federation list");
    assert!(list_out.status.success());
    let list_json: Value = serde_json::from_slice(&list_out.stdout).expect("parse list json");
    assert_eq!(list_json.as_array().unwrap().len(), 1);

    // 3. Reject raw secret in --token-env fail-closed.
    let bad_tok = Command::new(bin)
        .args([
            "federation",
            "--peers-file",
            peers_str,
            "add-peer",
            "--id",
            "node-leak",
            "--url",
            "https://peer.example.com",
            "--token-env",
            "sk-raw-secret-token",
        ])
        .output()
        .expect("run federation add-peer raw secret");
    assert!(!bad_tok.status.success());

    // 4. Reject non-loopback plaintext HTTP fail-closed.
    let bad_url = Command::new(bin)
        .args([
            "federation",
            "--peers-file",
            peers_str,
            "add-peer",
            "--id",
            "node-insecure",
            "--url",
            "http://remote.example.com:8787",
        ])
        .output()
        .expect("run federation add-peer insecure http");
    assert!(!bad_url.status.success());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn omega_agent_cli_tower_serve_smoke() {
    let bin = env!("CARGO_BIN_EXE_omega-agent");
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!("omega_cli_tower_smoke_{unique}"));
    std::fs::create_dir_all(&root).expect("mkdir root");
    let store_path = root.join("fleet.json");

    let out = Command::new(bin)
        .env("OMEGA_TOWER_SMOKE_TOKEN", "omega-tower-smoke-secret")
        .args([
            "tower-serve",
            "--bind",
            "127.0.0.1:0",
            "--token-env",
            "OMEGA_TOWER_SMOKE_TOKEN",
            "--fleet-store",
            store_path.to_str().expect("utf8"),
            "--discover-interval-secs",
            "0",
            "--max-uptime-secs",
            "1",
        ])
        .output()
        .expect("run omega-agent tower-serve");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let banner: Value = serde_json::from_slice(&out.stdout).expect("parse tower banner");
    assert_eq!(banner["status"], "listening");
    assert_eq!(banner["mode"], "tower_daemon_v81");
    assert!(banner["tower_url"].as_str().unwrap().ends_with("/tower"));
    let routes = banner["routes"].as_array().unwrap();
    assert!(routes
        .iter()
        .any(|r| r == "GET /api/v8/tower/events?since=<seq>"));

    let _ = std::fs::remove_dir_all(&root);
}
