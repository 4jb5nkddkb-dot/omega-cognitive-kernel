use super::*;
use omega_cognitive_kernel::agent::{LlmApiProtocol, PlanRunOutcome};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

fn make_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "{prefix}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn git_ok(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("spawn git");
    assert!(status.success(), "git {args:?} failed");
}

#[test]
fn detects_project_test_commands_and_places_state_outside_repo() {
    let tmp = make_temp_dir("omega-studio-detect");
    let rust_dir = tmp.join("my_rust_app");
    let py_dir = tmp.join("my_py_app");
    let node_dir = tmp.join("my_node_app");
    let go_dir = tmp.join("my_go_app");
    for d in [&rust_dir, &py_dir, &node_dir, &go_dir] {
        fs::create_dir_all(d).unwrap();
    }
    fs::write(rust_dir.join("Cargo.toml"), "[package]\nname=\"x\"\n").unwrap();
    fs::write(py_dir.join("test_math.py"), "import unittest\n").unwrap();
    fs::write(node_dir.join("package.json"), "{}").unwrap();
    fs::write(go_dir.join("go.mod"), "module x\n").unwrap();

    assert_eq!(detect_default_test_command(&rust_dir).1, "cargo test");
    assert_eq!(
        detect_default_test_command(&py_dir).1,
        "python3 -B -m unittest"
    );
    assert_eq!(detect_default_test_command(&node_dir).1, "npm test");
    assert_eq!(detect_default_test_command(&go_dir).1, "go test ./...");

    let (state_p, mem_p) = default_artifact_paths_for_repo(&rust_dir);
    assert!(!state_p.starts_with(&rust_dir));
    assert!(!mem_p.starts_with(&rust_dir));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn studio_presets_and_validation_enforce_protocols_fail_closed() {
    let tmp = make_temp_dir("omega-studio-presets");
    let repo = tmp.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git_ok(&repo, &["init", "-q"]);

    let mut studio = StudioPanelState::default();
    // Empty repo fails closed.
    assert!(studio.build_goal_request().is_err());

    studio.set_repo_path(&repo);
    studio.objective = "Fix failing test".into();
    studio.test_cmd = "cargo test".into();

    studio.apply_preset(ProviderPreset::Anthropic);
    let (_, _, ant_opts) = studio.build_goal_request().expect("anthropic request");
    assert_eq!(
        ant_opts.base.llm.as_ref().unwrap().protocol,
        LlmApiProtocol::AnthropicMessages
    );

    studio.apply_preset(ProviderPreset::Gemini);
    let (_, _, gem_opts) = studio.build_goal_request().expect("gemini request");
    assert_eq!(
        gem_opts.base.llm.as_ref().unwrap().protocol,
        LlmApiProtocol::GoogleGemini
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn studio_background_worker_runs_goal_fix_and_returns_hitl_report() {
    let tmp = make_temp_dir("omega-studio-bg");
    let repo = tmp.join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join(".gitignore"), "__pycache__/\n*.pyc\n").unwrap();
    fs::write(repo.join("calc.py"), "def add_one(x):\n    return x + 2\n").unwrap();
    fs::write(
        repo.join("test_calc.py"),
        "import unittest\nfrom calc import add_one\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add_one(3), 4)\n\nif __name__ == '__main__':\n    unittest.main()\n",
    )
    .unwrap();
    git_ok(&repo, &["init", "-q"]);
    git_ok(&repo, &["config", "user.email", "studio@example.com"]);
    git_ok(&repo, &["config", "user.name", "Omega Studio"]);
    git_ok(&repo, &["add", "."]);
    git_ok(&repo, &["commit", "-q", "-m", "initial buggy repo"]);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    let completion = serde_json::json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": serde_json::json!({
                    "summary": "Fix add_one",
                    "patches": [{
                        "relative_path": "calc.py",
                        "search": "return x + 2",
                        "replace": "return x + 1"
                    }]
                }).to_string()
            }
        }],
        "usage": {"prompt_tokens": 80, "completion_tokens": 40, "total_tokens": 120}
    })
    .to_string();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{completion}",
            completion.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
    });

    let mut studio = StudioPanelState::default();
    studio.set_repo_path(&repo);
    studio.objective = "Fix add_one off-by-one bug".into();
    studio.test_cmd = "python3 -B -m unittest test_calc.py".into();
    studio.base_url = format!("http://{addr}/v1");
    studio.model = "mock-studio".into();
    studio.include_git_push = true;
    studio.auto_commit_verified = true;
    studio.use_memory = false;

    studio
        .start_background_run()
        .expect("launch background job");
    assert!(studio.is_running());

    let deadline = Instant::now() + Duration::from_secs(15);
    let completed = loop {
        if let Some(done) = studio.poll_job() {
            break done;
        }
        assert!(Instant::now() < deadline, "background job timed out");
        thread::sleep(Duration::from_millis(25));
    };
    server.join().expect("server");

    assert!(!studio.is_running());
    assert!(matches!(
        completed.2.outcome,
        PlanRunOutcome::PausedForHitl { ref node_id, .. } if node_id == "git_push"
    ));
    assert!(fs::read_to_string(repo.join("calc.py"))
        .unwrap()
        .contains("return x + 1"));
    // Verify Studio streamed live progress events and isolated onto an `omega/fix-*` branch.
    assert!(studio.live_log.iter().any(|e| e.event == "planning"));
    assert!(studio.live_log.iter().any(|e| e.event == "plan_ready"));
    assert!(studio.live_log.iter().any(|e| e.event == "node_started"));
    assert!(studio.live_log.iter().any(|e| e.event == "paused_hitl"));
    assert!(studio
        .repo_summary
        .as_ref()
        .is_some_and(|s| s.branch.starts_with("omega/fix-")));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn studio_cancel_kill_switch_halts_background_run_fail_closed() {
    let tmp = make_temp_dir("omega-studio-cancel");
    let repo = tmp.join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join(".gitignore"), "__pycache__/\n*.pyc\n").unwrap();
    fs::write(repo.join("calc.py"), "def add_one(x):\n    return x + 2\n").unwrap();
    fs::write(
        repo.join("test_calc.py"),
        "import unittest\nfrom calc import add_one\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add_one(3), 4)\n\nif __name__ == '__main__':\n    unittest.main()\n",
    )
    .unwrap();
    git_ok(&repo, &["init", "-q"]);
    git_ok(&repo, &["config", "user.email", "studio@example.com"]);
    git_ok(&repo, &["config", "user.name", "Omega Studio"]);
    git_ok(&repo, &["add", "."]);
    git_ok(&repo, &["commit", "-q", "-m", "initial buggy repo"]);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("addr");
    let completion = serde_json::json!({
        "choices": [{
            "message": {
                "role": "assistant",
                "content": serde_json::json!({
                    "summary": "Fix add_one",
                    "patches": [{
                        "relative_path": "calc.py",
                        "search": "return x + 2",
                        "replace": "return x + 1"
                    }]
                }).to_string()
            }
        }],
        "usage": {"prompt_tokens": 20, "completion_tokens": 20, "total_tokens": 40}
    })
    .to_string();

    // Delay response slightly so Studio can trigger Cancel / KillSwitch while worker is in-flight.
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        thread::sleep(Duration::from_millis(250));
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{completion}",
            completion.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
    });

    let mut studio = StudioPanelState::default();
    studio.set_repo_path(&repo);
    studio.objective = "Fix add_one".into();
    studio.test_cmd = "python3 -B -m unittest test_calc.py".into();
    studio.base_url = format!("http://{addr}/v1");
    studio.model = "mock-slow".into();
    studio.use_memory = false;

    studio.start_background_run().expect("start slow job");
    // Wait until the worker reaches the planning stage, then trip KillSwitch.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut cancelled = false;
    while studio.is_running() && Instant::now() < deadline {
        let _ = studio.poll_job();
        if !cancelled && studio.live_log.iter().any(|e| e.event == "planning") {
            assert!(studio.cancel_active_run());
            assert!(!studio.cancel_active_run(), "second cancel must be no-op");
            cancelled = true;
        }
        thread::sleep(Duration::from_millis(15));
    }
    server.join().expect("server");

    assert!(cancelled, "expected to trip KillSwitch during planning");
    assert!(!studio.is_running());
    assert!(studio
        .last_error
        .as_deref()
        .unwrap_or_default()
        .contains("cancelled by operator KillSwitch"));
    // Original buggy file must remain untouched!
    assert!(fs::read_to_string(repo.join("calc.py"))
        .unwrap()
        .contains("return x + 2"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn studio_session_key_and_keyring_enforce_precedence_isolation_and_no_disk_leaks() {
    use crate::keyring_store::test_support::MockSecretVault;

    let tmp = make_temp_dir("omega-studio-keyring");
    let repo = tmp.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git_ok(&repo, &["init", "-q"]);

    let vault = MockSecretVault::new();
    let mut studio = StudioPanelState::default().with_secret_vault(vault.clone());
    studio.set_repo_path(&repo);
    studio.objective = "Fix bug".into();
    studio.test_cmd = "cargo test".into();

    // 1. Custom provider: save key to OS Keyring -> plaintext session buffer cleared,
    //    status becomes Saved, and build_goal_request injects the keyring secret.
    studio.apply_preset(ProviderPreset::CustomOpenAi);
    studio.api_key_env = "OMEGA_TEST_NONEXISTENT_KEY_ENV".into();
    studio.session_api_key = "sk-keyring-custom-123".into();
    studio
        .save_session_key_to_keyring()
        .expect("save to mock keyring");
    assert!(
        studio.session_api_key.is_empty(),
        "plaintext UI buffer must be wiped after saving to OS keyring"
    );
    assert_eq!(studio.keyring_status, KeyringSlotState::Saved);

    let (_, _, custom_opts) = studio.build_goal_request().expect("custom goal request");
    assert_eq!(
        custom_opts
            .base
            .llm
            .as_ref()
            .and_then(|l| l.api_key.as_deref()),
        Some("sk-keyring-custom-123")
    );

    // 2. Session memory key overrides OS Keyring without modifying vault.
    studio.session_api_key = "sk-session-override-456".into();
    let (_, _, override_opts) = studio.build_goal_request().expect("override goal request");
    assert_eq!(
        override_opts
            .base
            .llm
            .as_ref()
            .and_then(|l| l.api_key.as_deref()),
        Some("sk-session-override-456")
    );

    // 3. Exported preferences MUST NEVER contain the session or keyring secret.
    let exported = studio.export_prefs(&crate::prefs::StudioPrefs::default());
    let json = serde_json::to_string(&exported).expect("serialize prefs");
    assert!(!json.contains("sk-keyring-custom-123"));
    assert!(!json.contains("sk-session-override-456"));

    // 4. Provider isolation: switching to OpenAI does NOT inherit Custom's keyring slot.
    studio.apply_preset(ProviderPreset::OpenAi);
    assert!(studio.session_api_key.is_empty());
    assert_eq!(studio.keyring_status, KeyringSlotState::NotSaved);
    assert_eq!(studio.resolve_direct_api_key().unwrap(), None);

    // 5. Switch back to Custom with same env slot -> Saved detected automatically, then delete.
    studio.apply_preset(ProviderPreset::CustomOpenAi);
    studio.api_key_env = "OMEGA_TEST_NONEXISTENT_KEY_ENV".into();
    studio.sync_keyring_for_current_provider();
    assert_eq!(studio.keyring_status, KeyringSlotState::Saved);
    assert!(studio.delete_current_keyring_entry().unwrap());
    assert_eq!(studio.keyring_status, KeyringSlotState::NotSaved);
    assert_eq!(studio.resolve_direct_api_key().unwrap(), None);

    // 6. Unavailable OS keyring degrades gracefully while session memory still works.
    let broken_vault = MockSecretVault::unavailable("no dbus session");
    let mut fallback_studio = StudioPanelState::default().with_secret_vault(broken_vault);
    fallback_studio.set_repo_path(&repo);
    fallback_studio.objective = "Fix bug".into();
    fallback_studio.test_cmd = "cargo test".into();
    fallback_studio.apply_preset(ProviderPreset::Anthropic);
    assert!(matches!(
        fallback_studio.keyring_status,
        KeyringSlotState::Unavailable(_)
    ));
    fallback_studio.session_api_key = "sk-ant-memory-only".into();
    let (_, _, ant_opts) = fallback_studio
        .build_goal_request()
        .expect("session key works without keyring");
    assert_eq!(
        ant_opts
            .base
            .llm
            .as_ref()
            .and_then(|l| l.api_key.as_deref()),
        Some("sk-ant-memory-only")
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn studio_phase2_init_git_follow_up_budget_and_pr_summary() {
    let tmp = make_temp_dir("omega-studio-p2");
    let raw_dir = tmp.join("raw-project");
    fs::create_dir_all(raw_dir.join("svc")).unwrap();
    fs::write(
        raw_dir.join("svc").join("app.py"),
        "def ok():\n    return 1\n",
    )
    .unwrap();

    let mut studio = StudioPanelState::default();
    studio.set_repo_path(&raw_dir);
    assert!(studio.repo_summary.as_ref().is_some_and(|s| !s.is_git_repo));

    // 1. One-click Init Git Repo converts raw directory into a Git repo ready for rollback.
    let branch = studio
        .init_git_repo_from_studio()
        .expect("init git repo from studio");
    assert!(!branch.is_empty());
    assert!(studio.repo_summary.as_ref().is_some_and(|s| s.is_git_repo));

    // 2. Budget & monorepo subdir flow into GoalFixOptions and follow-up stays on current branch.
    studio.objective = "Initial fix".into();
    studio.test_cmd = "pytest".into();
    studio.repo_subdir = "svc".into();
    studio.max_tokens_budget = 25_000;
    studio.max_cost_cents = 150;
    studio.create_isolated_branch = true;
    studio.follow_up_input = "Add negative input edge-case test".into();

    let (_, _, follow_opts) = studio
        .build_follow_up_request()
        .expect("build follow-up request");
    assert_eq!(follow_opts.objective, "Add negative input edge-case test");
    assert_eq!(follow_opts.create_branch, None);
    assert_eq!(follow_opts.repo_subdir.as_deref(), Some("svc"));
    assert_eq!(follow_opts.max_tokens, Some(25_000));
    assert_eq!(follow_opts.max_cost_micros, Some(1_500_000));
    assert!(follow_opts
        .follow_up_context
        .as_deref()
        .unwrap_or_default()
        .contains("Current branch:"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn studio_sandbox_prefs_roundtrip_and_rejects_unsafe_docker_image() {
    let work = make_temp_dir("studio-sandbox");
    let repo = work.join("repo");
    fs::create_dir_all(&repo).expect("create repo");
    fs::write(repo.join("calc.py"), "x = 1\n").expect("write calc");
    git_ok(&repo, &["init", "-q"]);
    git_ok(&repo, &["config", "user.email", "t@omega.local"]);
    git_ok(&repo, &["config", "user.name", "T"]);
    git_ok(&repo, &["add", "."]);
    git_ok(&repo, &["commit", "-q", "-m", "init"]);

    let mut studio = StudioPanelState::default();
    studio.set_repo_path(&repo);
    studio.objective = "Fix bug".into();
    studio.test_cmd = "python3 -B -m unittest".into();
    studio.sandbox_mode = SandboxMode::Docker;
    studio.sandbox_image = "--privileged".into();
    assert!(
        studio.build_goal_request().is_err(),
        "unsafe docker image flag must fail closed in Studio"
    );

    studio.sandbox_image = "python:3.12-slim".into();
    let (_, _, goal_opts) = studio.build_goal_request().expect("valid docker sandbox");
    assert_eq!(goal_opts.base.sandbox.mode, SandboxMode::Docker);
    assert_eq!(goal_opts.base.sandbox.docker_image, "python:3.12-slim");

    let exported = studio.export_prefs(&crate::prefs::StudioPrefs::default());
    assert_eq!(exported.sandbox_mode, "docker");
    assert_eq!(exported.sandbox_image, "python:3.12-slim");

    let mut restored = StudioPanelState::default();
    restored.apply_prefs(&exported);
    assert_eq!(restored.sandbox_mode, SandboxMode::Docker);
    assert_eq!(restored.sandbox_image, "python:3.12-slim");

    let _ = fs::remove_dir_all(&work);
}

#[test]
fn studio_live_token_stream_cap_cjk_safe_and_telemetry_hud_parsing() {
    let mut studio = StudioPanelState::default();
    assert_eq!(studio.live_phase, "idle");

    // Push > 16 KiB of multi-byte CJK chunks and verify valid UTF-8 rolling tail cap.
    let cjk_chunk = "修复统一差异补丁中文字节边界测试".repeat(30);
    for _ in 0..20 {
        studio.push_live_token_chunk(&cjk_chunk);
    }
    assert_eq!(studio.live_stream_chunks, 20);
    assert!(studio.live_token_stream.len() <= MAX_LIVE_TOKEN_STREAM_BYTES);
    assert!(studio.live_token_stream.ends_with("边界测试"));

    // Telemetry ingestion updates phase and live token/cost counters cleanly.
    studio.ingest_live_progress_telemetry(&PlanExecutionTraceEntry {
        node_id: "goal".into(),
        event: "planning".into(),
        detail: "calling LLM planner".into(),
    });
    assert_eq!(studio.live_phase, "goal:planning");

    studio.ingest_live_progress_telemetry(&PlanExecutionTraceEntry {
        node_id: "budget".into(),
        event: "usage".into(),
        detail: "tokens=1234, cost=$0.0456".into(),
    });
    assert_eq!(studio.live_tokens_reported, 1234);
    assert_eq!(studio.live_cost_micros_reported, 45_600);
    // Budget usage updates must not clobber the active phase label.
    assert_eq!(studio.live_phase, "goal:planning");
}

#[test]
fn studio_v7_cascade_prefs_roundtrip_and_sanitizes_fast_url() {
    let mut studio = StudioPanelState::default();
    studio.v7_cascade.execution_mode = super::v7_cascade::StudioExecutionMode::ReactMultiTurn;
    studio.v7_cascade.react_max_turns = 12;
    studio.v7_cascade.cascade_enabled = true;
    studio.v7_cascade.fast_base_url = "https://user:secret@fast.example.com/v1?api_key=leak".into();
    studio.v7_cascade.fast_model = "qwen2.5-coder:7b".into();

    let exported = studio.export_prefs(&crate::prefs::StudioPrefs::default());
    assert_eq!(exported.execution_mode, "react");
    assert_eq!(exported.react_max_turns, 12);
    assert!(exported.cascade_enabled);
    assert_eq!(exported.fast_base_url, "https://fast.example.com/v1");
    assert!(!exported.fast_base_url.contains("secret"));
    assert!(!exported.fast_base_url.contains("leak"));

    let mut restored = StudioPanelState::default();
    restored.apply_prefs(&exported);
    assert_eq!(
        restored.v7_cascade.execution_mode,
        super::v7_cascade::StudioExecutionMode::ReactMultiTurn
    );
    assert_eq!(restored.v7_cascade.react_max_turns, 12);
    assert!(restored.v7_cascade.cascade_enabled);
    assert_eq!(restored.v7_cascade.fast_model, "qwen2.5-coder:7b");
}
