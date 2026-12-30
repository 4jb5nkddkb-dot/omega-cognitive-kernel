//! Adversarial security regression suite for `v6.9.0` Route A:
//! 1. Unified Diff smuggling, binary patch, oversize, symlink escape, and transactional rollback
//! 2. Repo Map symlink/subdir traversal blocking and CJK/UTF-8 byte-cap invariants
//! 3. Bounded SSE token streaming oversized-line DoS, malformed JSON, and invalid UTF-8 rejection
//! 4. Fail-closed GitHub PR creation HITL gating, protected branch blocking, and flag-injection defense

use omega_agent::{
    apply_unified_diff, build_repo_map, create_github_pr, ActionRiskTier, GitHubPrCreateOptions,
    GitRepoHandler, NodeActionHandler, PlanNode, PlanNodeStatus, RepoFixAction, RepoMapOptions,
    MAX_PR_BODY_BYTES, MAX_PR_TITLE_BYTES, MAX_UNIFIED_DIFF_BYTES, MAX_UNIFIED_DIFF_HUNKS,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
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
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_test_repo(dir: &Path) {
    fs::create_dir_all(dir).expect("create repo dir");
    git_ok(dir, &["init", "-q"]);
    git_ok(dir, &["config", "user.email", "sec@omega.local"]);
    git_ok(dir, &["config", "user.name", "Omega Sec"]);
    git_ok(dir, &["checkout", "-q", "-b", "main"]);
    fs::write(dir.join("app.py"), "def add(x):\n    return x + 2\n").unwrap();
    git_ok(dir, &["add", "."]);
    git_ok(dir, &["commit", "-q", "-m", "init"]);
}

fn node_for(id: &str, action: &RepoFixAction) -> PlanNode {
    PlanNode {
        node_id: id.into(),
        depends_on: Vec::new(),
        intent: action.to_intent_json().expect("serialize action"),
        expected_postcondition: "ok".into(),
        risk_tier: action.risk_tier(),
        rollback_checkpoint_id: None,
        expected_state_predicate: None,
        allowed_mutated_keys: Vec::new(),
        status: PlanNodeStatus::Pending,
        attempts: 0,
    }
}

#[test]
fn unified_diff_blocks_smuggling_oversize_binary_symlink_escape_and_rolls_back() {
    let tmp = make_temp_dir("omega-v69-diff-sec");
    let repo = tmp.join("repo");
    init_test_repo(&repo);
    let outside = tmp.join("outside_secret.txt");
    fs::write(&outside, "TOP_SECRET=original\n").unwrap();

    // 1) Pure parser rejects oversize payload (> 256 KiB), hunk overflow, binary, NUL, smuggling.
    let huge = format!(
        "@@ -1,1 +1,1 @@\n-a\n+{}\n",
        "X".repeat(MAX_UNIFIED_DIFF_BYTES)
    );
    assert!(apply_unified_diff("a\n", &huge).is_err());

    let mut too_many_hunks = String::new();
    for i in 1..=(MAX_UNIFIED_DIFF_HUNKS + 2) {
        too_many_hunks.push_str(&format!("@@ -{i},1 +{i},1 @@\n-a\n+b\n"));
    }
    assert!(
        apply_unified_diff(&"a\n".repeat(MAX_UNIFIED_DIFF_HUNKS + 5), &too_many_hunks).is_err()
    );

    assert!(apply_unified_diff("a\n", "Binary files a/x and b/x differ\n").is_err());
    assert!(apply_unified_diff("a\n", "GIT binary patch\nliteral 1\n").is_err());
    assert!(apply_unified_diff("a\n", "@@ -1,1 +1,1 @@\n-a\n+b\0c\n").is_err());
    assert!(apply_unified_diff(
        "a\nb\n",
        "@@ -1,1 +1,1 @@\n-a\n+A\n--- a/other.py\n+++ b/other.py\n@@ -1,1 +1,1 @@\n-b\n+B\n"
    )
    .is_err());

    // 2) Handler blocks traversal, `.git/config`, and symlink escapes fail-closed.
    let handler = GitRepoHandler::new(&repo).expect("open handler");
    for bad_path in ["../outside_secret.txt", ".git/config", "/etc/passwd"] {
        let node = node_for(
            "bad_path",
            &RepoFixAction::ApplyUnifiedDiff {
                relative_path: bad_path.into(),
                unified_diff: "@@ -1,1 +1,1 @@\n-a\n+b\n".into(),
            },
        );
        assert!(
            handler.execute_node(&node).is_err(),
            "expected '{bad_path}' to fail closed"
        );
    }

    #[cfg(unix)]
    {
        let link = repo.join("evil_link.txt");
        std::os::unix::fs::symlink(&outside, &link).expect("create symlink");
        let sym_node = node_for(
            "symlink_diff",
            &RepoFixAction::ApplyUnifiedDiff {
                relative_path: "evil_link.txt".into(),
                unified_diff: "@@ -1,1 +1,1 @@\n-TOP_SECRET=original\n+HACKED\n".into(),
            },
        );
        assert!(handler.execute_node(&sym_node).is_err());
        assert_eq!(
            fs::read_to_string(&outside).unwrap(),
            "TOP_SECRET=original\n"
        );
    }

    // 3) Risk-tier downgrade spoofing (`Read` declared on `ApplyUnifiedDiff`) fails closed.
    let mut spoofed = node_for(
        "spoofed",
        &RepoFixAction::ApplyUnifiedDiff {
            relative_path: "app.py".into(),
            unified_diff: "@@ -1,2 +1,2 @@\n def add(x):\n-    return x + 2\n+    return x + 1\n"
                .into(),
        },
    );
    spoofed.risk_tier = ActionRiskTier::Read;
    assert!(handler.execute_node(&spoofed).is_err());

    // 4) Transactional apply + exact rollback preserves original bytes verbatim.
    let orig_bytes = fs::read(repo.join("app.py")).unwrap();
    let good = node_for(
        "good_diff",
        &RepoFixAction::ApplyUnifiedDiff {
            relative_path: "app.py".into(),
            unified_diff: "@@ -1,2 +1,2 @@\n def add(x):\n-    return x + 2\n+    return x + 1\n"
                .into(),
        },
    );
    let ckpt = handler.capture_checkpoint(&good).expect("checkpoint");
    let res = handler.execute_node(&good).expect("execute");
    assert!(res.succeeded);
    assert_ne!(fs::read(repo.join("app.py")).unwrap(), orig_bytes);
    handler.rollback_checkpoint(ckpt).expect("rollback");
    assert_eq!(fs::read(repo.join("app.py")).unwrap(), orig_bytes);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn repo_map_blocks_symlink_and_subdir_escape_and_enforces_cjk_byte_bounds() {
    let tmp = make_temp_dir("omega-v69-repomap-sec");
    let repo = tmp.join("repo");
    init_test_repo(&repo);
    let outside = tmp.join("outside.rs");
    fs::write(&outside, "pub fn leaked_outside_symbol() {}\n").unwrap();

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, repo.join("linked_outside.rs")).expect("symlink");
    }

    // Create a file packed with multi-byte CJK comments & identifiers.
    fs::write(
        repo.join("unicode_mod.rs"),
        "// 中文注释校验边界\npub fn 处理核心数据(输入: &str) -> usize { 输入.len() } // 行尾中文注释\n",
    )
    .unwrap();

    // Subdir traversal must fail closed.
    assert!(build_repo_map(
        &repo,
        &RepoMapOptions {
            subdir: Some("../".into()),
            ..RepoMapOptions::default()
        }
    )
    .is_err());

    // Symlinked outside file must NEVER appear in repo map; strict byte cap enforced on CJK output.
    let map = build_repo_map(
        &repo,
        &RepoMapOptions {
            focus_text: Some("处理核心数据".into()),
            max_bytes: 180,
            ..RepoMapOptions::default()
        },
    )
    .expect("build repo map");
    assert!(!map.rendered.contains("leaked_outside_symbol"));
    assert!(
        map.rendered.len() <= 180,
        "rendered len {} exceeded cap 180",
        map.rendered.len()
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[cfg(feature = "http-llm")]
#[test]
fn sse_streaming_blocks_oversized_line_dos_malformed_json_and_invalid_utf8() {
    use omega_agent::{
        HttpLlmBackend, HttpLlmConfig, ReasoningBackend, ReasoningRequest, ReasoningRole,
        MAX_SSE_LINE_BYTES,
    };
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::thread;
    use std::time::Duration;

    fn serve_once_bytes(
        content_type: &'static str,
        body: Vec<u8>,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();
        let h = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        });
        (format!("http://{addr}/v1"), h)
    }

    let req = ReasoningRequest {
        role: ReasoningRole::Planner,
        system_prompt: "sys".into(),
        user_prompt: "hi".into(),
        repair_feedback: None,
    };

    // 1) Oversized single SSE line without newline fails closed immediately.
    let huge = format!("data: {}", "A".repeat(MAX_SSE_LINE_BYTES + 64)).into_bytes();
    let (u1, h1) = serve_once_bytes("text/event-stream", huge);
    let b1 = HttpLlmBackend::new(
        HttpLlmConfig::new(u1, "gpt-4o-mini")
            .with_retries(0, 0)
            .with_stream_callback(Arc::new(|_| {})),
    )
    .unwrap();
    assert!(b1.complete(&req).is_err());
    h1.join().unwrap();

    // 2) Malformed SSE JSON fails closed.
    let bad_json = b"data: {not-json}\n\n".to_vec();
    let (u2, h2) = serve_once_bytes("text/event-stream", bad_json);
    let b2 = HttpLlmBackend::new(
        HttpLlmConfig::new(u2, "gpt-4o-mini")
            .with_retries(0, 0)
            .with_stream_callback(Arc::new(|_| {})),
    )
    .unwrap();
    assert!(b2.complete(&req).is_err());
    h2.join().unwrap();

    // 3) Invalid UTF-8 bytes in SSE stream fail closed.
    let bad_utf8 = vec![b'd', b'a', b't', b'a', b':', b' ', 0xFF, 0xFE, b'\n'];
    let (u3, h3) = serve_once_bytes("text/event-stream", bad_utf8);
    let b3 = HttpLlmBackend::new(
        HttpLlmConfig::new(u3, "gpt-4o-mini")
            .with_retries(0, 0)
            .with_stream_callback(Arc::new(|_| {})),
    )
    .unwrap();
    assert!(b3.complete(&req).is_err());
    h3.join().unwrap();
}

#[test]
fn github_pr_create_enforces_hitl_confirmation_blocks_protected_refs_and_neutralizes_flag_injection(
) {
    let tmp = make_temp_dir("omega-v69-pr-sec");
    let repo = tmp.join("repo");
    init_test_repo(&repo);

    // 1) Refuses creating PR directly from protected `main` branch.
    assert!(create_github_pr(&repo, &GitHubPrCreateOptions::default()).is_err());

    // Switch to an isolated feature branch.
    git_ok(&repo, &["checkout", "-q", "-b", "omega/fix-sec-test"]);

    // 2) Refuses live execution without explicit `confirmed: true`.
    let err = create_github_pr(
        &repo,
        &GitHubPrCreateOptions {
            dry_run: false,
            confirmed: false,
            ..Default::default()
        },
    )
    .expect_err("unconfirmed live PR create must fail closed");
    assert!(err.to_string().contains("confirmation"));

    // 3) Rejects flag injection & traversal in `base` and `head`.
    for evil_ref in [
        "--repo=evil/pwn",
        "-B",
        "../secret",
        "a..b",
        "a;rm -rf /",
        "foo\nbar",
    ] {
        assert!(
            create_github_pr(
                &repo,
                &GitHubPrCreateOptions {
                    base: Some(evil_ref.into()),
                    ..Default::default()
                }
            )
            .is_err(),
            "evil base '{evil_ref}' must fail closed"
        );
        assert!(
            create_github_pr(
                &repo,
                &GitHubPrCreateOptions {
                    head: Some(evil_ref.into()),
                    ..Default::default()
                }
            )
            .is_err(),
            "evil head '{evil_ref}' must fail closed"
        );
    }

    // 4) Rejects oversize/control-char titles and oversize/NUL bodies.
    assert!(create_github_pr(
        &repo,
        &GitHubPrCreateOptions {
            title: Some("x".repeat(MAX_PR_TITLE_BYTES + 1)),
            ..Default::default()
        }
    )
    .is_err());
    assert!(create_github_pr(
        &repo,
        &GitHubPrCreateOptions {
            title: Some("bad\r\ninjected".into()),
            ..Default::default()
        }
    )
    .is_err());
    assert!(create_github_pr(
        &repo,
        &GitHubPrCreateOptions {
            body: Some("x".repeat(MAX_PR_BODY_BYTES + 1)),
            ..Default::default()
        }
    )
    .is_err());
    assert!(create_github_pr(
        &repo,
        &GitHubPrCreateOptions {
            body: Some("ok\0nul".into()),
            ..Default::default()
        }
    )
    .is_err());

    // 5) Leading-dash PR title is safely bound inside `--title=...` direct argv (never parsed as a separate CLI flag).
    let preview = create_github_pr(
        &repo,
        &GitHubPrCreateOptions {
            title: Some("--not-a-flag title".into()),
            body: Some("## Summary\n\nSafe body.".into()),
            base: Some("main".into()),
            head: None,
            draft: true,
            dry_run: true,
            confirmed: false,
        },
    )
    .expect("leading-dash title bound via --title=");
    assert!(preview
        .command_preview
        .iter()
        .any(|arg| arg == "--title=--not-a-flag title"));
    assert!(preview
        .command_preview
        .iter()
        .any(|arg| arg == "--body-file=-"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn failed_later_write_node_rolls_back_all_upstream_writes_cleanly_in_lifo_order() {
    use omega_agent::{
        AutonomyLevel, AutonomyPolicy, GoalSpec, InMemoryPlanStore, PlanExecutor, PlanGraph,
        PlanRunOutcome, ReasoningRouter,
    };
    use std::sync::Arc;

    let tmp = make_temp_dir("omega-v691-transitive-write-rollback");
    let repo = tmp.join("repo");
    init_test_repo(&repo);
    let orig = "def add(x):\n    return x + 2\n";
    assert_eq!(fs::read_to_string(repo.join("app.py")).unwrap(), orig);

    let handler = Arc::new(GitRepoHandler::new(&repo).expect("handler"));
    let goal = GoalSpec {
        goal_id: "v691-rollback-chain".into(),
        objective: "Verify multi-write failure unwinds earlier writes".into(),
        success_criteria: vec!["clean rollback".into()],
        max_steps: 10,
        max_replans: 0,
        autonomy_level: AutonomyLevel::L2BoundedReversible,
    };
    let mut patch_1 = node_for(
        "patch_1",
        &RepoFixAction::ApplySearchReplace {
            relative_path: "app.py".into(),
            search: "x + 2".into(),
            replace: "x + 3".into(),
        },
    );
    patch_1.allowed_mutated_keys = vec!["file.sha256:app.py".into(), "repo.dirty_files".into()];

    let mut patch_2 = node_for(
        "patch_2",
        &RepoFixAction::ApplySearchReplace {
            relative_path: "app.py".into(),
            search: "x + 3".into(),
            replace: "x + 4".into(),
        },
    );
    patch_2.depends_on = vec!["patch_1".into()];
    patch_2.allowed_mutated_keys = vec!["file.sha256:app.py".into(), "repo.dirty_files".into()];

    let mut bad_diff = node_for(
        "diff",
        &RepoFixAction::ApplyUnifiedDiff {
            relative_path: "app.py".into(),
            unified_diff: "@@ -1,2 +1,2 @@\n def add(x):\n-    return x + 999\n+    return x + 1\n"
                .into(),
        },
    );
    bad_diff.depends_on = vec!["patch_2".into()];
    bad_diff.allowed_mutated_keys = vec!["file.sha256:app.py".into(), "repo.dirty_files".into()];

    let graph = PlanGraph::new(goal, vec![patch_1, patch_2, bad_diff]).expect("valid graph");
    let store = Arc::new(InMemoryPlanStore::new());
    let mut executor = PlanExecutor::new(
        store,
        handler,
        Arc::new(ReasoningRouter::new()),
        AutonomyPolicy::default(),
    );
    let report = executor.run(graph).expect("execute chain");
    assert!(matches!(report.outcome, PlanRunOutcome::Failed { .. }));
    // All 3 write checkpoints (diff -> patch_2 -> patch_1) must be unwound in LIFO order.
    assert_eq!(report.rollbacks_performed, 3);
    assert_eq!(
        fs::read_to_string(repo.join("app.py")).unwrap(),
        orig,
        "working tree file must be restored byte-for-byte after multi-write failure"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[cfg(feature = "http-llm")]
#[test]
fn goal_mode_deduplicates_same_file_diff_when_patches_already_target_same_file() {
    use omega_agent::{
        run_repo_fix_goal_with_hooks, AutonomyLevel, GoalFixOptions, PlanRunOutcome,
        RepoFixLlmOptions, RepoFixOptions, RepoFixRunHooks, SandboxConfig,
    };
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    let tmp = make_temp_dir("omega-v691-dedup-diff");
    let repo = tmp.join("repo");
    init_test_repo(&repo);
    fs::write(
        repo.join("test_app.py"),
        "import unittest\nfrom app import add\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add(4), 5)\n\nif __name__ == '__main__':\n    unittest.main()\n",
    )
    .unwrap();
    git_ok(&repo, &["add", "."]);
    git_ok(&repo, &["commit", "-q", "-m", "add test"]);

    // Mock small LLM that emits BOTH `patches` AND a redundant `diffs` for the same file `app.py`.
    let plan_content = serde_json::json!({
        "summary": "Fix add(x) off-by-one",
        "patches": [{
            "relative_path": "app.py",
            "search": "return x + 2",
            "replace": "return x + 1"
        }],
        "diffs": [{
            "relative_path": "app.py",
            "unified_diff": "@@ -1,2 +1,2 @@\n def add(x):\n-    return x + 2\n+    return x + 1\n"
        }]
    })
    .to_string();
    let resp_body = serde_json::json!({
        "choices": [{"message": {"role": "assistant", "content": plan_content}}],
        "usage": {"prompt_tokens": 50, "completion_tokens": 30, "total_tokens": 80}
    })
    .to_string();

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock");
    let addr = listener.local_addr().unwrap();
    let srv = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf);
        let http = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
            resp_body.len()
        );
        let _ = stream.write_all(http.as_bytes());
        let _ = stream.flush();
    });

    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let events_cb = Arc::clone(&events);
    let hooks = RepoFixRunHooks {
        cancel_flag: None,
        on_progress: Some(Arc::new(move |entry| {
            events_cb.lock().unwrap().push(entry.event.clone());
        })),
        on_token: None,
    };

    let report = run_repo_fix_goal_with_hooks(
        &repo,
        &tmp.join("state.json"),
        &GoalFixOptions {
            objective: "Fix add off-by-one".into(),
            test_command: vec!["python3".into(), "-B".into(), "test_app.py".into()],
            target_files: vec!["app.py".into()],
            max_replans: 0,
            base: RepoFixOptions {
                level: AutonomyLevel::L2BoundedReversible,
                memory_path: None,
                llm: Some(RepoFixLlmOptions::new(
                    format!("http://{addr}/v1"),
                    "mock-small",
                )),
                skip_verifier: true,
                sandbox: SandboxConfig::host(),
            },
            ..Default::default()
        },
        &hooks,
    )
    .expect("goal dedup run");
    srv.join().expect("join mock");

    assert_eq!(report.outcome, PlanRunOutcome::Completed);
    assert!(events.lock().unwrap().iter().any(|e| e == "dedup_diff"));
    assert_eq!(
        fs::read_to_string(repo.join("app.py")).unwrap(),
        "def add(x):\n    return x + 1\n"
    );

    let _ = fs::remove_dir_all(&tmp);
}
