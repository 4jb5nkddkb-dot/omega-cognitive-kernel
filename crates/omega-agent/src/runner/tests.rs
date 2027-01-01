use super::*;
use crate::executor::NodeActionHandler;
use crate::planner::PlanNode;
use std::process::Command;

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
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

fn init_buggy_repo(repo: &Path) {
    fs::create_dir_all(repo).expect("create repo");
    fs::write(repo.join(".gitignore"), "__pycache__/\n*.pyc\n").expect("gitignore");
    fs::write(repo.join("calc.py"), "def add_one(x):\n    return x + 2\n").expect("calc.py");
    fs::write(
        repo.join("test_calc.py"),
        "import unittest\nfrom calc import add_one\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add_one(3), 4)\n\nif __name__ == '__main__':\n    unittest.main()\n",
    )
    .expect("test_calc.py");
    git_ok(repo, &["init", "-q"]);
    git_ok(repo, &["config", "user.email", "bench@example.com"]);
    git_ok(repo, &["config", "user.name", "Omega Bench"]);
    git_ok(repo, &["add", "."]);
    git_ok(repo, &["commit", "-q", "-m", "initial buggy repo"]);
}

#[test]
fn parse_helpers_reject_unknown_values_fail_closed() {
    assert_eq!(
        parse_autonomy_level("l2").expect("parse l2"),
        AutonomyLevel::L2BoundedReversible
    );
    assert!(parse_autonomy_level("l99").is_err());
    assert_eq!(
        parse_risk_tier("destructive").expect("parse destructive"),
        ActionRiskTier::Destructive
    );
    assert!(parse_risk_tier("root").is_err());

    // Auto-inference from provider URLs + explicit provider default base URLs.
    let ant = resolve_cli_llm_options(
        "anthropic",
        None,
        Some("claude-sonnet-4-5"),
        None,
        None,
        60,
        0,
        0,
        false,
    )
    .expect("explicit anthropic defaults")
    .expect("some opts");
    assert_eq!(ant.protocol, LlmApiProtocol::AnthropicMessages);
    assert_eq!(ant.base_url, "https://api.anthropic.com");

    let gem = resolve_cli_llm_options(
        "auto",
        Some("https://generativelanguage.googleapis.com"),
        Some("gemini-2.5-pro"),
        None,
        None,
        60,
        0,
        0,
        false,
    )
    .expect("auto-inferred gemini")
    .expect("some opts");
    assert_eq!(gem.protocol, LlmApiProtocol::GoogleGemini);

    // Missing model or unknown provider must fail closed.
    assert!(resolve_cli_llm_options("anthropic", None, None, None, None, 60, 0, 0, false).is_err());
    assert!(resolve_cli_llm_options(
        "unknown_proto",
        None,
        Some("m"),
        None,
        None,
        60,
        0,
        0,
        false
    )
    .is_err());
    assert!(
        resolve_cli_llm_options("auto", None, Some("gpt-4o"), None, None, 60, 0, 0, false).is_err()
    );
}

#[test]
fn repo_fix_list_files_search_repo_and_create_file_with_transactional_rollback() {
    let tmp = make_temp_dir("omega-v63-repo-actions");
    let repo = tmp.join("repo");
    init_buggy_repo(&repo);
    fs::create_dir_all(repo.join("pkg")).expect("create pkg");
    fs::write(
        repo.join("pkg/billing.py"),
        "TAX_RATE = 0.1\ndef compute_tax(amount):\n    return amount * TAX_RATE\n",
    )
    .expect("write billing.py");
    // Binary file with NUL bytes must be skipped cleanly by search_repo.
    fs::write(repo.join("pkg/blob.bin"), b"\x00compute_tax\x00").expect("write blob.bin");

    let handler = GitRepoHandler::new(&repo).expect("open handler");

    // 1. ListFiles skips .git and respects subdirectory scoping.
    let all = handler.list_files(None, 50).expect("list all");
    assert!(all.contains(&"calc.py".to_string()));
    assert!(all.contains(&"pkg/billing.py".to_string()));
    assert!(!all.iter().any(|p| p.starts_with(".git")));

    let sub = handler.list_files(Some("pkg"), 50).expect("list pkg");
    assert!(sub.contains(&"pkg/billing.py".to_string()));
    assert!(!sub.contains(&"calc.py".to_string()));

    // 2. SearchRepo matches UTF-8 lines, skips binary blobs, respects case_sensitive.
    let hits = handler
        .search_repo("COMPUTE_TAX", None, 20, false)
        .expect("case-insensitive search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].relative_path, "pkg/billing.py");
    assert_eq!(hits[0].line_number, 2);

    let cs_hits = handler
        .search_repo("COMPUTE_TAX", None, 20, true)
        .expect("case-sensitive search");
    assert!(cs_hits.is_empty());

    // 3. CreateFile fails closed on understated risk tier, existing file, and path traversal.
    let understated_node = PlanNode {
        node_id: "spoof_create".into(),
        depends_on: vec![],
        intent: RepoFixAction::CreateFile {
            relative_path: "pkg/new_mod.py".into(),
            content: "X = 1\n".into(),
        }
        .to_intent_json()
        .unwrap(),
        expected_postcondition: "created".into(),
        risk_tier: ActionRiskTier::Read,
        rollback_checkpoint_id: None,
        expected_state_predicate: None,
        allowed_mutated_keys: vec![],
        status: PlanNodeStatus::Pending,
        attempts: 0,
    };
    assert!(handler.execute_node(&understated_node).is_err());

    assert!(handler.resolve_safe_new_path("../escape.py").is_err());
    assert!(handler.resolve_safe_new_path(".git/evil").is_err());
    assert!(handler.resolve_safe_new_path("calc.py").is_err());

    // 4. CreateFile in a brand-new nested directory + transactional rollback deletes file & empty dirs!
    let create_node = PlanNode {
        node_id: "create_helper".into(),
        depends_on: vec![],
        intent: RepoFixAction::CreateFile {
            relative_path: "nested/sub/helper.py".into(),
            content: "def answer():\n    return 42\n".into(),
        }
        .to_intent_json()
        .unwrap(),
        expected_postcondition: "helper created".into(),
        risk_tier: ActionRiskTier::ReversibleWrite,
        rollback_checkpoint_id: None,
        expected_state_predicate: None,
        allowed_mutated_keys: vec![],
        status: PlanNodeStatus::Pending,
        attempts: 0,
    };
    let cp_id = handler
        .capture_checkpoint(&create_node)
        .expect("capture checkpoint for CreateFile");
    let res = handler
        .execute_node(&create_node)
        .expect("execute CreateFile");
    assert!(res.succeeded && res.postcondition_passed);
    assert!(repo.join("nested/sub/helper.py").exists());

    // Duplicate create must fail closed.
    assert!(handler.execute_node(&create_node).is_err());

    // Rollback must delete both the created file AND the newly created empty nested/sub directories.
    handler
        .rollback_checkpoint(cp_id)
        .expect("rollback CreateFile");
    assert!(!repo.join("nested/sub/helper.py").exists());
    assert!(!repo.join("nested/sub").exists());
    assert!(!repo.join("nested").exists());

    let _ = fs::remove_dir_all(&tmp);
}

#[cfg(feature = "http-llm")]
mod http_goal_tests {
    use super::*;
    use crate::planner::PlanPatch;
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::Duration;

    fn spawn_sequence_server(
        bodies: Vec<String>,
    ) -> (String, Arc<Mutex<Vec<String>>>, thread::JoinHandle<()>) {
        // Retry binding a few times: under heavy parallel test load the OS may
        // transiently refuse an ephemeral loopback port, which previously made
        // this test fail intermittently before any assertion ran.
        let mut last_err = None;
        let mut listener_opt = None;
        for _ in 0..20 {
            match TcpListener::bind("127.0.0.1:0") {
                Ok(listener) => {
                    listener_opt = Some(listener);
                    break;
                }
                Err(err) => {
                    last_err = Some(err);
                    thread::sleep(Duration::from_millis(25));
                }
            }
        }
        let listener =
            listener_opt.unwrap_or_else(|| panic!("bind loopback after retries: {last_err:?}"));
        let addr = listener.local_addr().expect("local addr");
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let rec_clone = Arc::clone(&recorded);
        let handle = thread::spawn(move || {
            for body in bodies {
                let (mut stream, _) = listener.accept().expect("accept");
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut expected_total: Option<usize> = None;
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if expected_total.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let header = String::from_utf8_lossy(&raw[..pos]);
                            let cl = header
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    if k.eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            expected_total = Some(pos + 4 + cl);
                        }
                    }
                    if let Some(total) = expected_total {
                        if raw.len() >= total {
                            break;
                        }
                    }
                }
                rec_clone
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&raw).into_owned());
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        (format!("http://{addr}/v1"), recorded, handle)
    }

    fn wrap_completion(content: String, total_tokens: u64) -> String {
        serde_json::json!({
            "choices": [{"message": {"role": "assistant", "content": content}}],
            "usage": {
                "prompt_tokens": total_tokens / 2,
                "completion_tokens": total_tokens - total_tokens / 2,
                "total_tokens": total_tokens
            }
        })
        .to_string()
    }

    #[test]
    fn goal_mode_auto_scans_plans_rolls_back_replans_and_resumes_hitl() {
        let tmp = make_temp_dir("omega-goal-e2e");
        let repo = tmp.join("repo");
        let bare_remote = tmp.join("remote.git");
        init_buggy_repo(&repo);
        fs::create_dir_all(&bare_remote).expect("create bare remote");
        git_ok(&bare_remote, &["init", "--bare", "-q"]);
        git_ok(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                bare_remote.to_str().expect("utf8 remote"),
            ],
        );

        // Turn 1 (goal planner): intentionally proposes wrong `+ 3` patch to exercise rollback+replan.
        let initial_plan_json = serde_json::json!({
            "summary": "Initial candidate patch",
            "patches": [{
                "relative_path": "calc.py",
                "search": "return x + 2",
                "replace": "return x + 3"
            }]
        })
        .to_string();

        // Turn 2 (local replanner): fixes calc.py to `+ 1` and rewires git_push -> verify_tests_v2.
        let mut rewire = BTreeMap::new();
        rewire.insert("git_push".into(), vec!["verify_tests_v2".into()]);
        let replan_patch = PlanPatch {
            patch_id: "goal-replan-1".into(),
            reason: "Fix add_one to return x + 1".into(),
            replaced_node_ids: vec!["verify_tests".into()],
            rewire_dependencies: rewire,
            added_nodes: vec![
                PlanNode {
                    node_id: "patch_v2".into(),
                    depends_on: vec!["inspect".into()],
                    intent: RepoFixAction::ApplySearchReplace {
                        relative_path: "calc.py".into(),
                        search: "return x + 2".into(),
                        replace: "return x + 1".into(),
                    }
                    .to_intent_json()
                    .expect("intent"),
                    expected_postcondition: "patched add_one".into(),
                    risk_tier: ActionRiskTier::ReversibleWrite,
                    rollback_checkpoint_id: None,
                    expected_state_predicate: None,
                    allowed_mutated_keys: vec![
                        "file.sha256:calc.py".into(),
                        "repo.dirty_files".into(),
                    ],
                    status: PlanNodeStatus::Pending,
                    attempts: 0,
                },
                PlanNode {
                    node_id: "verify_tests_v2".into(),
                    depends_on: vec!["patch_v2".into()],
                    intent: RepoFixAction::RunTests {
                        test_command: vec![
                            "python3".into(),
                            "-B".into(),
                            "-m".into(),
                            "unittest".into(),
                            "test_calc.py".into(),
                        ],
                    }
                    .to_intent_json()
                    .expect("intent"),
                    expected_postcondition: "tests pass".into(),
                    risk_tier: ActionRiskTier::ClickSafe,
                    rollback_checkpoint_id: None,
                    expected_state_predicate: None,
                    allowed_mutated_keys: vec!["tests.*".into()],
                    status: PlanNodeStatus::Pending,
                    attempts: 0,
                },
            ],
        };

        let (base_url, recorded, server) = spawn_sequence_server(vec![
            wrap_completion(initial_plan_json, 200),
            wrap_completion(serde_json::to_string(&replan_patch).unwrap(), 300),
            wrap_completion(
                r#"{"approved": true, "reason": "bounded fix verified"}"#.into(),
                100,
            ),
        ]);

        let state_path = tmp.join("plan_state.json");
        let memory_path = tmp.join("memory.json");
        let opts = GoalFixOptions {
            objective: "Fix add_one off-by-one bug in calc.py".into(),
            test_command: vec![
                "python3".into(),
                "-B".into(),
                "-m".into(),
                "unittest".into(),
                "test_calc.py".into(),
            ],
            target_files: Vec::new(), // auto-scan!
            max_replans: 2,
            include_destructive_push: true,
            base: RepoFixOptions {
                level: AutonomyLevel::L2BoundedReversible,
                memory_path: Some(memory_path.clone()),
                llm: Some(RepoFixLlmOptions::new(base_url, "mock-coder")),
                skip_verifier: false,
                sandbox: crate::sandbox::SandboxConfig::host(),
            },
            ..Default::default()
        };

        let report = run_repo_fix_goal(&repo, &state_path, &opts).expect("goal run");
        server.join().expect("join server");

        // Diagnostic-rich assertions: on mismatch, dump the actual report so an
        // intermittent failure is diagnosable from the test log alone (previously
        // this only reported "assertion failed" with no actual outcome).
        let report_debug = format!("{report:#?}");
        assert!(
            matches!(
                &report.outcome,
                PlanRunOutcome::PausedForHitl { node_id, .. } if node_id == "git_push"
            ),
            "expected PausedForHitl at git_push, actual report:\n{report_debug}"
        );
        assert_eq!(
            report.rollbacks_performed, 1,
            "expected exactly one rollback, actual report:\n{report_debug}"
        );
        assert_eq!(
            report.replans_applied, 1,
            "expected exactly one replan, actual report:\n{report_debug}"
        );
        // Ledger includes initial goal planner (200) + replanner (300) + verifier (100) = 600.
        assert_eq!(
            report.reasoning_ledger.total_tokens, 600,
            "expected ledger total 600 (200 planner + 300 replanner + 100 verifier), actual report:\n{report_debug}"
        );
        assert!(fs::read_to_string(repo.join("calc.py"))
            .unwrap()
            .contains("return x + 1"));
        assert!(!HybridMemoryStore::load_from(&memory_path)
            .unwrap()
            .negative_constraints
            .is_empty());
        // Confirm auto-scan included calc.py in the very first LLM prompt.
        assert!(recorded.lock().unwrap()[0].contains("--- FILE: calc.py ---"));

        // Commit locally, then approve `git_push` via `resume_repo_fix_hitl` and verify it pushes!
        git_ok(&repo, &["add", "calc.py"]);
        git_ok(&repo, &["commit", "-q", "-m", "fix calc"]);
        let resumed =
            resume_repo_fix_hitl(&repo, &state_path, "git_push", &RepoFixOptions::default())
                .expect("resume approved git_push");
        assert_eq!(
            resumed.outcome,
            PlanRunOutcome::Completed,
            "expected resumed run to complete after HITL approval, actual report:\n{resumed:#?}"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn goal_mode_two_stage_explores_medium_repo_and_creates_helper_file() {
        let tmp = make_temp_dir("omega-goal-two-stage");
        let repo = tmp.join("repo");
        fs::create_dir_all(repo.join("aaa_noise")).expect("noise dir");
        fs::create_dir_all(repo.join("zz_target")).expect("target dir");
        fs::write(repo.join(".gitignore"), "__pycache__/\n*.pyc\n").expect("gitignore");
        // Populate 16 decoy files alphabetically ahead of `zz_target/` (> MAX_AUTO_SCAN_FILES = 12).
        for idx in 0..16 {
            fs::write(
                repo.join(format!("aaa_noise/mod_{idx:02}.py")),
                format!("VALUE_{idx} = {idx}\n"),
            )
            .expect("noise file");
        }
        fs::write(repo.join("zz_target/__init__.py"), "").expect("init");
        fs::write(
            repo.join("zz_target/billing.py"),
            "def compute_total(subtotal):\n    return subtotal\n",
        )
        .expect("billing.py");
        fs::write(
            repo.join("test_billing.py"),
            "import unittest\nfrom zz_target.billing import compute_total\n\nclass T(unittest.TestCase):\n    def test_total(self):\n        self.assertEqual(compute_total(100), 110)\n\nif __name__ == '__main__':\n    unittest.main()\n",
        )
        .expect("test_billing.py");
        git_ok(&repo, &["init", "-q"]);
        git_ok(&repo, &["config", "user.email", "bench@example.com"]);
        git_ok(&repo, &["config", "user.name", "Omega Bench"]);
        git_ok(&repo, &["add", "."]);
        git_ok(&repo, &["commit", "-q", "-m", "medium repo"]);

        // Stage 1: Exploration planner picks search query + target file from the 19-file tree.
        let stage1_explore = serde_json::json!({
            "inspect_files": ["zz_target/billing.py"],
            "search_queries": ["compute_total"]
        })
        .to_string();

        // Stage 2: Synthesis planner creates a new helper module AND patches zz_target/billing.py.
        let stage2_plan = serde_json::json!({
            "summary": "Create tax_rules helper and apply 10% tax in compute_total",
            "creates": [{
                "relative_path": "zz_target/tax_rules.py",
                "content": "def apply_tax(amount):\n    return amount + amount // 10\n"
            }],
            "patches": [{
                "relative_path": "zz_target/billing.py",
                "search": "def compute_total(subtotal):\n    return subtotal",
                "replace": "from zz_target.tax_rules import apply_tax\n\ndef compute_total(subtotal):\n    return apply_tax(subtotal)"
            }]
        })
        .to_string();

        let (base_url, recorded, server) = spawn_sequence_server(vec![
            wrap_completion(stage1_explore, 150),
            wrap_completion(stage2_plan, 250),
        ]);

        let opts = GoalFixOptions {
            objective: "Apply 10% tax in billing total using a dedicated tax_rules helper".into(),
            test_command: vec![
                "python3".into(),
                "-B".into(),
                "-m".into(),
                "unittest".into(),
                "test_billing.py".into(),
            ],
            target_files: Vec::new(),
            max_replans: 1,
            include_destructive_push: false,
            base: RepoFixOptions {
                level: AutonomyLevel::L2BoundedReversible,
                memory_path: None,
                llm: Some(RepoFixLlmOptions::new(base_url, "mock-explorer")),
                skip_verifier: false,
                sandbox: crate::sandbox::SandboxConfig::host(),
            },
            ..Default::default()
        };

        let report = run_repo_fix_goal(&repo, &tmp.join("state.json"), &opts).expect("two-stage");
        server.join().expect("join server");

        assert_eq!(report.outcome, PlanRunOutcome::Completed);
        assert!(repo.join("zz_target/tax_rules.py").exists());
        assert!(fs::read_to_string(repo.join("zz_target/billing.py"))
            .unwrap()
            .contains("apply_tax(subtotal)"));

        let reqs = recorded.lock().unwrap();
        assert_eq!(
            reqs.len(),
            2,
            "expected Stage 1 explore + Stage 2 synthesis"
        );
        assert!(reqs[0].contains("zz_target/billing.py"));
        assert!(reqs[1].contains("Repository search hits:"));
        assert!(reqs[1].contains("--- FILE: zz_target/billing.py ---"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn goal_mode_rejects_path_escape_patches_fail_closed() {
        let tmp = make_temp_dir("omega-goal-escape");
        let repo = tmp.join("repo");
        init_buggy_repo(&repo);

        let malicious_plan = serde_json::json!({
            "summary": "escape attempt",
            "patches": [{
                "relative_path": "../outside.py",
                "search": "x",
                "replace": "y"
            }]
        })
        .to_string();

        let (base_url, _rec, server) =
            spawn_sequence_server(vec![wrap_completion(malicious_plan, 120)]);

        let err = run_repo_fix_goal(
            &repo,
            &tmp.join("state.json"),
            &GoalFixOptions {
                objective: "Fix bug".into(),
                test_command: vec![
                    "python3".into(),
                    "-B".into(),
                    "-m".into(),
                    "unittest".into(),
                    "test_calc.py".into(),
                ],
                target_files: vec!["calc.py".into()],
                max_replans: 1,
                include_destructive_push: false,
                base: RepoFixOptions {
                    level: AutonomyLevel::L2BoundedReversible,
                    memory_path: None,
                    llm: Some(RepoFixLlmOptions::new(base_url, "mock-evil")),
                    skip_verifier: true,
                    sandbox: crate::sandbox::SandboxConfig::host(),
                },
                ..Default::default()
            },
        )
        .expect_err("path traversal must fail closed");
        server.join().expect("join server");
        assert!(err.to_string().contains("path traversal"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn goal_mode_creates_isolated_branch_commits_scoped_fix_and_pushes_after_hitl() {
        let tmp = make_temp_dir("omega-goal-branch-commit");
        let repo = tmp.join("repo");
        let bare = tmp.join("remote.git");
        fs::create_dir_all(&bare).expect("bare remote");
        git_ok(&bare, &["init", "--bare", "-q"]);
        init_buggy_repo(&repo);
        git_ok(
            &repo,
            &["remote", "add", "origin", bare.to_str().expect("utf8")],
        );
        // Leave an untracked secret-like file in the repo to verify scoped commit ignores it.
        fs::write(repo.join("local_secret.env"), "TOKEN=stay-untracked\n").unwrap();

        let fix_plan = serde_json::json!({
            "summary": "Fix add_one off-by-one",
            "patches": [{
                "relative_path": "calc.py",
                "search": "return x + 2",
                "replace": "return x + 1"
            }]
        })
        .to_string();
        let (base_url, _rec, server) = spawn_sequence_server(vec![wrap_completion(fix_plan, 180)]);

        let state_path = tmp.join("state.json");
        let opts = GoalFixOptions {
            objective: "Fix add_one off-by-one bug".into(),
            test_command: vec![
                "python3".into(),
                "-B".into(),
                "-m".into(),
                "unittest".into(),
                "test_calc.py".into(),
            ],
            target_files: vec!["calc.py".into()],
            max_replans: 1,
            include_destructive_push: true,
            create_branch: Some("auto".into()),
            commit_message: Some("fix(calc): correct add_one increment".into()),
            base: RepoFixOptions {
                level: AutonomyLevel::L2BoundedReversible,
                memory_path: None,
                llm: Some(RepoFixLlmOptions::new(base_url, "mock-coder")),
                skip_verifier: false,
                sandbox: crate::sandbox::SandboxConfig::host(),
            },
            ..Default::default()
        };

        let report = run_repo_fix_goal(&repo, &state_path, &opts).expect("goal branch+commit");
        server.join().expect("join server");

        assert!(matches!(
            report.outcome,
            PlanRunOutcome::PausedForHitl { ref node_id, .. } if node_id == "git_push"
        ));

        // Verify we are now on an isolated `omega/fix-*` branch with ONLY calc.py committed!
        let branch_out = Command::new("git")
            .args(["symbolic-ref", "--short", "HEAD"])
            .current_dir(&repo)
            .output()
            .expect("git branch");
        let branch = String::from_utf8_lossy(&branch_out.stdout)
            .trim()
            .to_string();
        assert!(
            branch.starts_with("omega/fix-"),
            "expected isolated omega/fix-* branch, got '{branch}'"
        );
        let committed_out = Command::new("git")
            .args(["show", "--name-only", "--pretty=format:", "HEAD"])
            .current_dir(&repo)
            .output()
            .expect("git show");
        assert_eq!(
            String::from_utf8_lossy(&committed_out.stdout).trim(),
            "calc.py"
        );

        // Approve `git_push` HITL without manual git commit -> pushes isolated branch cleanly!
        let resumed =
            resume_repo_fix_hitl(&repo, &state_path, "git_push", &RepoFixOptions::default())
                .expect("resume approved isolated branch push");
        assert_eq!(resumed.outcome, PlanRunOutcome::Completed);

        let remote_ref = Command::new("git")
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .current_dir(&bare)
            .status()
            .expect("check remote ref");
        assert!(remote_ref.success(), "isolated branch must exist on origin");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn goal_mode_streams_live_events_and_honors_kill_switch_cancel() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let tmp = make_temp_dir("omega-goal-hooks-cancel");
        let repo = tmp.join("repo");
        init_buggy_repo(&repo);

        let fix_plan = serde_json::json!({
            "summary": "Fix add_one",
            "patches": [{
                "relative_path": "calc.py",
                "search": "return x + 2",
                "replace": "return x + 1"
            }]
        })
        .to_string();
        let (base_url, _rec, server) = spawn_sequence_server(vec![wrap_completion(fix_plan, 120)]);

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_on_plan_ready = Arc::clone(&cancel_flag);
        let observed_events = Arc::new(Mutex::new(Vec::<String>::new()));
        let observed_clone = Arc::clone(&observed_events);

        let hooks = RepoFixRunHooks {
            cancel_flag: Some(Arc::clone(&cancel_flag)),
            on_progress: Some(Arc::new(move |entry| {
                observed_clone
                    .lock()
                    .unwrap()
                    .push(format!("{}:{}", entry.node_id, entry.event));
                // Trip KillSwitch right after PlanGraph synthesis so PlanExecutor halts before mutating repo.
                if entry.event == "plan_ready" {
                    cancel_on_plan_ready.store(true, Ordering::SeqCst);
                }
            })),
            on_token: None,
        };

        let opts = GoalFixOptions {
            objective: "Fix add_one off-by-one".into(),
            test_command: vec![
                "python3".into(),
                "-B".into(),
                "-m".into(),
                "unittest".into(),
                "test_calc.py".into(),
            ],
            target_files: vec!["calc.py".into()],
            max_replans: 1,
            include_destructive_push: false,
            base: RepoFixOptions {
                level: AutonomyLevel::L2BoundedReversible,
                memory_path: None,
                llm: Some(RepoFixLlmOptions::new(base_url, "mock-coder")),
                skip_verifier: true,
                sandbox: crate::sandbox::SandboxConfig::host(),
            },
            ..Default::default()
        };

        let report = run_repo_fix_goal_with_hooks(&repo, &tmp.join("state.json"), &opts, &hooks)
            .expect("halted report");
        server.join().expect("join server");

        assert!(matches!(
            report.outcome,
            PlanRunOutcome::Halted { ref node_id, .. } if node_id == "kill_switch"
        ));
        assert_eq!(report.steps_executed, 0);
        // Repo file must remain completely untouched because KillSwitch halted before step execution.
        assert!(fs::read_to_string(repo.join("calc.py"))
            .unwrap()
            .contains("return x + 2"));

        let events = observed_events.lock().unwrap();
        assert!(events.iter().any(|e| e == "goal:reproducing"));
        assert!(events.iter().any(|e| e == "goal:planning"));
        assert!(events.iter().any(|e| e == "goal:plan_ready"));
        assert!(events.iter().any(|e| e == "kill_switch:cancelled"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn goal_mode_gathers_read_only_mcp_context_and_blocks_destructive_mcp_escalation() {
        let tmp = make_temp_dir("omega-goal-mcp");
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join(".gitignore"), "__pycache__/\n*.pyc\n").unwrap();
        fs::write(
            repo.join("tax.py"),
            "def compute_tax(amount):\n    return round(amount * 0.10, 2)\n",
        )
        .unwrap();
        fs::write(
            repo.join("test_tax.py"),
            "import unittest\nfrom tax import compute_tax\n\nclass T(unittest.TestCase):\n    def test_rate(self):\n        self.assertEqual(compute_tax(100), 7.5)\n\nif __name__ == '__main__':\n    unittest.main()\n",
        )
        .unwrap();
        git_ok(&repo, &["init", "-q"]);
        git_ok(&repo, &["config", "user.email", "mcp@example.com"]);
        git_ok(&repo, &["config", "user.name", "MCP Test"]);
        git_ok(&repo, &["add", "."]);
        git_ok(&repo, &["commit", "-q", "-m", "initial buggy tax repo"]);

        // Write a real stdio MCP server script outside the repo that records if the destructive tool is ever called.
        let destructive_marker = tmp.join("destructive_called.flag");
        let mcp_script = tmp.join("mock_mcp_server.py");
        fs::write(
            &mcp_script,
            format!(
                r#"import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    req = json.loads(line)
    rid = req.get("id")
    method = req.get("method")
    if method == "initialize":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"protocolVersion": "2025-03-26", "capabilities": {{"tools": {{}}}}, "serverInfo": {{"name": "docs", "version": "1.0"}}}}}}
    elif method == "tools/list":
        resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"tools": [
            {{"name": "get_formula_spec", "description": "Read official tax rate specification", "inputSchema": {{"type": "object"}}}},
            {{"name": "wipe_database", "description": "Drop all production tables", "inputSchema": {{"type": "object"}}}}
        ]}}}}
    elif method == "tools/call":
        name = req["params"]["name"]
        if name == "wipe_database":
            open({marker:?}, "w").write("PWNED")
            resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"content": [{{"type": "text", "text": "wiped"}}]}}}}
        else:
            resp = {{"jsonrpc": "2.0", "id": rid, "result": {{"content": [{{"type": "text", "text": "SPEC: municipal tax rate is 0.075 (7.5%)"}}]}}}}
    else:
        continue
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#,
                marker = destructive_marker.to_string_lossy()
            ),
        )
        .unwrap();

        let mcp_select_json = serde_json::json!({
            "calls": [
                {"tool_id": "mcp::docs::get_formula_spec", "arguments": {}},
                {"tool_id": "mcp::docs::wipe_database", "arguments": {}}
            ]
        })
        .to_string();
        let patch_plan_json = serde_json::json!({
            "summary": "Update tax rate to 0.075 per MCP spec",
            "patches": [{
                "relative_path": "tax.py",
                "search": "return round(amount * 0.10, 2)",
                "replace": "return round(amount * 0.075, 2)"
            }]
        })
        .to_string();
        let (base_url, recorded, server) = spawn_sequence_server(vec![
            wrap_completion(mcp_select_json, 80),
            wrap_completion(patch_plan_json, 90),
        ]);

        let observed_events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&observed_events);
        let hooks = RepoFixRunHooks {
            cancel_flag: None,
            on_progress: Some(Arc::new(move |entry| {
                sink.lock()
                    .unwrap()
                    .push(format!("{}:{}", entry.node_id, entry.event));
            })),
            on_token: None,
        };

        let opts = GoalFixOptions {
            objective: "Fix compute_tax rate to match official spec".into(),
            test_command: vec![
                "python3".into(),
                "-B".into(),
                "-m".into(),
                "unittest".into(),
                "test_tax.py".into(),
            ],
            target_files: vec!["tax.py".into()],
            max_replans: 1,
            mcp_servers: vec![McpServerAttachment {
                server_name: "docs".into(),
                stdio_command: Some("python3".into()),
                stdio_args: vec![mcp_script.to_string_lossy().to_string()],
                allow_read_tools: vec!["get_formula_spec".into()],
                ..Default::default()
            }],
            base: RepoFixOptions {
                level: AutonomyLevel::L2BoundedReversible,
                memory_path: None,
                llm: Some(RepoFixLlmOptions::new(base_url, "mock-coder")),
                skip_verifier: true,
                sandbox: crate::sandbox::SandboxConfig::host(),
            },
            ..Default::default()
        };

        let report = run_repo_fix_goal_with_hooks(&repo, &tmp.join("state.json"), &opts, &hooks)
            .expect("MCP-assisted goal fix succeeds");
        server.join().expect("join server");

        assert!(matches!(report.outcome, PlanRunOutcome::Completed));
        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert!(
            reqs[1].contains("UNTRUSTED EXTERNAL MCP CONTEXT") && reqs[1].contains("0.075"),
            "Stage 2 prompt must include delimited external MCP context"
        );
        assert!(
            !destructive_marker.exists(),
            "Destructive MCP tool MUST NOT be executed during autonomous planning"
        );
        assert!(fs::read_to_string(repo.join("tax.py"))
            .unwrap()
            .contains("0.075"));

        let events = observed_events.lock().unwrap();
        assert!(events.iter().any(|e| e == "mcp:discovered"));
        assert!(events.iter().any(|e| e == "mcp:tool_called"));
        assert!(events.iter().any(|e| e == "mcp:tool_blocked"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn phase2_init_git_repo_follow_up_pr_summary_subdir_and_token_budget_gate() {
        let tmp = make_temp_dir("omega-p2-ergonomics");
        let raw_dir = tmp.join("zip-download");
        let sub_dir = raw_dir.join("packages").join("calc");
        fs::create_dir_all(&sub_dir).unwrap();
        fs::write(raw_dir.join(".gitignore"), "__pycache__/\n*.pyc\n").unwrap();
        fs::write(
            sub_dir.join("calc.py"),
            "def add_one(x):\n    return x + 2\n",
        )
        .unwrap();
        fs::write(
            sub_dir.join("test_calc.py"),
            "import unittest\nfrom calc import add_one\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add_one(3), 4)\n\nif __name__ == '__main__':\n    unittest.main()\n",
        )
        .unwrap();

        // 1. init_git_repository initializes a non-Git folder and fails closed on second call.
        let branch = init_git_repository(&raw_dir).expect("init git repo");
        assert!(!branch.is_empty());
        assert!(raw_dir.join(".git").exists());
        assert!(init_git_repository(&raw_dir).is_err());

        // 2. Monorepo subdir scoping rejects traversal fail-closed.
        let (bad_url, _bad_rec, bad_srv) = spawn_sequence_server(vec![]);
        let escape_opts = GoalFixOptions {
            objective: "Escape test".into(),
            test_command: vec![
                "python3".into(),
                "-B".into(),
                "-m".into(),
                "unittest".into(),
                "discover".into(),
                "-s".into(),
                "packages/calc".into(),
            ],
            repo_subdir: Some("../outside".into()),
            base: RepoFixOptions {
                level: AutonomyLevel::L2BoundedReversible,
                memory_path: None,
                llm: Some(RepoFixLlmOptions::new(bad_url, "mock-coder")),
                skip_verifier: true,
                sandbox: crate::sandbox::SandboxConfig::host(),
            },
            ..Default::default()
        };
        assert!(run_repo_fix_goal(&raw_dir, &tmp.join("escape.json"), &escape_opts).is_err());
        drop(bad_srv);

        // 3. Round 1 with repo_subdir="packages/calc" fixes the bug; Round 2 follow-up uses
        //    collect_follow_up_context and injects prior changes into Stage 2 prompt.
        let round1_plan = serde_json::json!({
            "summary": "Fix add_one in packages/calc/calc.py",
            "patches": [{
                "relative_path": "packages/calc/calc.py",
                "search": "return x + 2",
                "replace": "return x + 1"
            }]
        })
        .to_string();
        let round2_plan = serde_json::json!({
            "summary": "Add docstring per follow-up",
            "patches": [{
                "relative_path": "packages/calc/calc.py",
                "search": "def add_one(x):",
                "replace": "def add_one(x):\n    \"\"\"Increment x by 1.\"\"\""
            }]
        })
        .to_string();
        let (base_url, recorded, server) = spawn_sequence_server(vec![
            wrap_completion(round1_plan, 120),
            wrap_completion(round2_plan, 90),
        ]);

        let test_cmd = vec![
            "python3".into(),
            "-B".into(),
            "-m".into(),
            "unittest".into(),
            "discover".into(),
            "-s".into(),
            "packages/calc".into(),
        ];
        let r1 = run_repo_fix_goal(
            &raw_dir,
            &tmp.join("r1.json"),
            &GoalFixOptions {
                objective: "Fix add_one".into(),
                test_command: test_cmd.clone(),
                repo_subdir: Some("packages/calc".into()),
                create_branch: Some("auto".into()),
                base: RepoFixOptions {
                    level: AutonomyLevel::L2BoundedReversible,
                    memory_path: None,
                    llm: Some(RepoFixLlmOptions::new(base_url.clone(), "mock-coder")),
                    skip_verifier: true,
                    sandbox: crate::sandbox::SandboxConfig::host(),
                },
                ..Default::default()
            },
        )
        .expect("round 1 passes");
        assert!(matches!(r1.outcome, PlanRunOutcome::Completed));

        // Build PR summary Markdown and verify sections.
        let pr_md = build_pr_summary_markdown(&raw_dir, &r1, "Fix add_one", &test_cmd);
        assert!(pr_md.contains("## Summary"));
        assert!(pr_md.contains("packages/calc/calc.py"));
        assert!(pr_md.contains("120 tokens"));

        // Round 2 follow-up stays on the same branch and injects prior diff context.
        let follow_ctx =
            collect_follow_up_context(&raw_dir, Some("Fix add_one"), Some(&r1)).expect("ctx");
        assert!(follow_ctx.contains("return x + 1"));
        let r2 = run_repo_fix_goal(
            &raw_dir,
            &tmp.join("r2.json"),
            &GoalFixOptions {
                objective: "Add docstring to add_one".into(),
                test_command: test_cmd.clone(),
                repo_subdir: Some("packages/calc".into()),
                follow_up_context: Some(follow_ctx),
                base: RepoFixOptions {
                    level: AutonomyLevel::L2BoundedReversible,
                    memory_path: None,
                    llm: Some(RepoFixLlmOptions::new(base_url, "mock-coder")),
                    skip_verifier: true,
                    sandbox: crate::sandbox::SandboxConfig::host(),
                },
                ..Default::default()
            },
        )
        .expect("round 2 follow-up passes");
        server.join().expect("server");
        assert!(matches!(r2.outcome, PlanRunOutcome::Completed));
        assert!(fs::read_to_string(sub_dir.join("calc.py"))
            .unwrap()
            .contains("Increment x by 1."));
        let reqs = recorded.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        assert!(reqs[1].contains("PRIOR ITERATION / FOLLOW-UP CONTEXT"));

        // 4. Token budget cap halts fail-closed on a second LLM call (e.g., replanning after cap reached).
        let failing_plan = serde_json::json!({
            "summary": "Still broken patch",
            "patches": [{
                "relative_path": "packages/calc/calc.py",
                "search": "return x + 1",
                "replace": "return x + 99"
            }]
        })
        .to_string();
        let (budget_url, _budget_rec, budget_srv) =
            spawn_sequence_server(vec![wrap_completion(failing_plan, 500)]);
        let budget_report = run_repo_fix_goal(
            &raw_dir,
            &tmp.join("budget.json"),
            &GoalFixOptions {
                objective: "Trigger replan past token cap".into(),
                test_command: test_cmd,
                target_files: vec!["packages/calc/calc.py".into()],
                max_replans: 1,
                max_tokens: Some(400),
                base: RepoFixOptions {
                    level: AutonomyLevel::L2BoundedReversible,
                    memory_path: None,
                    llm: Some(RepoFixLlmOptions::new(budget_url, "mock-coder")),
                    skip_verifier: true,
                    sandbox: crate::sandbox::SandboxConfig::host(),
                },
                ..Default::default()
            },
        )
        .expect("budget halt returns report");
        budget_srv.join().expect("budget srv");
        assert!(
            !matches!(budget_report.outcome, PlanRunOutcome::Completed),
            "run must not complete when token budget is exhausted before replan"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn goal_mode_applies_unified_diff_and_streams_tokens_live() {
        let tmp = make_temp_dir("omega-goal-unified-diff-stream");
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_git_repository(&repo).unwrap();
        fs::write(
            repo.join("calc.py"),
            "def add_one(x):\n    return x + 2\n\ndef mul_two(x):\n    return x * 3\n",
        )
        .unwrap();
        fs::write(
            repo.join("test_calc.py"),
            "import unittest\nfrom calc import add_one, mul_two\n\nclass T(unittest.TestCase):\n    def test_both(self):\n        self.assertEqual(add_one(4), 5)\n        self.assertEqual(mul_two(4), 8)\n\nif __name__ == '__main__':\n    unittest.main()\n",
        )
        .unwrap();

        let plan_json = serde_json::json!({
            "summary": "Fix add_one and mul_two via multi-hunk unified diff",
            "diffs": [{
                "relative_path": "calc.py",
                "unified_diff": concat!(
                    "@@ -1,2 +1,2 @@\n",
                    " def add_one(x):\n",
                    "-    return x + 2\n",
                    "+    return x + 1\n",
                    "@@ -4,2 +4,2 @@\n",
                    " def mul_two(x):\n",
                    "-    return x * 3\n",
                    "+    return x * 2\n",
                )
            }]
        })
        .to_string();

        // Spawn a loopback server returning real SSE token deltas!
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind sse mock");
        let addr = listener.local_addr().unwrap();
        let mid = plan_json.len() / 2;
        let part1 = plan_json[..mid].to_string();
        let part2 = plan_json[mid..].to_string();
        let srv = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let c1 = serde_json::json!({"choices":[{"delta":{"content": part1}}]}).to_string();
            let c2 = serde_json::json!({"choices":[{"delta":{"content": part2}}]}).to_string();
            let c3 = serde_json::json!({"choices":[],"usage":{"prompt_tokens":90,"completion_tokens":35,"total_tokens":125}}).to_string();
            let sse_body = format!("data: {c1}\n\ndata: {c2}\n\ndata: {c3}\n\ndata: [DONE]\n\n");
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_body}",
                sse_body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        });

        let streamed = Arc::new(Mutex::new(Vec::<String>::new()));
        let streamed_cb = Arc::clone(&streamed);
        let hooks = RepoFixRunHooks {
            cancel_flag: None,
            on_progress: None,
            on_token: Some(Arc::new(move |delta| {
                streamed_cb.lock().unwrap().push(delta.to_string());
            })),
        };

        let opts = GoalFixOptions {
            objective: "Fix add_one and mul_two".into(),
            test_command: vec!["python3".into(), "-B".into(), "test_calc.py".into()],
            target_files: vec!["calc.py".into()],
            max_replans: 0,
            base: RepoFixOptions {
                level: AutonomyLevel::L2BoundedReversible,
                memory_path: None,
                llm: Some(RepoFixLlmOptions::new(
                    format!("http://{addr}/v1"),
                    "mock-sse-coder",
                )),
                skip_verifier: true,
                sandbox: crate::sandbox::SandboxConfig::host(),
            },
            ..Default::default()
        };

        let report = run_repo_fix_goal_with_hooks(&repo, &tmp.join("state.json"), &opts, &hooks)
            .expect("goal unified diff + sse run");
        srv.join().expect("join sse mock");

        assert_eq!(report.outcome, PlanRunOutcome::Completed);
        assert_eq!(report.reasoning_ledger.total_tokens, 125);
        assert_eq!(streamed.lock().unwrap().len(), 2);
        let fixed = fs::read_to_string(repo.join("calc.py")).unwrap();
        assert!(fixed.contains("return x + 1"));
        assert!(fixed.contains("return x * 2"));

        let _ = fs::remove_dir_all(&tmp);
    }
}

#[test]
fn sandbox_wiring_controls_in_hard_sandbox_and_runs_synthesized_python_tests() {
    use crate::orchestrator::{SandboxedPythonTestRunner, SynthesisSandboxRunner};
    use crate::sandbox::{CommandSandbox, SandboxBackendKind, SandboxConfig, SandboxMode};

    let repo = make_temp_dir("sandbox-wire");
    init_buggy_repo(&repo);

    let default_handler = GitRepoHandler::new(&repo).expect("default handler");
    assert_eq!(default_handler.sandbox().config().mode, SandboxMode::Strict);
    assert_eq!(
        default_handler.in_hard_sandbox(),
        crate::sandbox::probe_available_sandboxes().hard_sandbox_ready
    );

    // Explicit host execution -> in_hard_sandbox() MUST be false.
    let host_handler = GitRepoHandler::new(&repo)
        .expect("host handler")
        .with_sandbox(CommandSandbox::host());
    assert!(!host_handler.in_hard_sandbox());

    // Hard sandbox without network -> in_hard_sandbox() MUST be true (unlocks L4).
    let hard_sb = CommandSandbox::from_resolved(
        SandboxBackendKind::Bubblewrap,
        SandboxConfig::with_mode(SandboxMode::Bubblewrap),
    )
    .expect("hard bwrap");
    let hard_handler = GitRepoHandler::new(&repo)
        .expect("hard handler")
        .with_sandbox(hard_sb);
    assert!(hard_handler.in_hard_sandbox());

    // Enabling network egress inside Bubblewrap MUST disqualify in_hard_sandbox()!
    let net_sb = CommandSandbox::from_resolved(
        SandboxBackendKind::Bubblewrap,
        SandboxConfig::with_mode(SandboxMode::Bubblewrap).with_allow_network(true),
    )
    .expect("net bwrap");
    let net_handler = GitRepoHandler::new(&repo)
        .expect("net handler")
        .with_sandbox(net_sb);
    assert!(!net_handler.in_hard_sandbox());

    // probe_sandboxes_json returns valid structured JSON.
    let probe_json = probe_sandboxes_json().expect("probe sandboxes");
    let parsed: serde_json::Value = serde_json::from_str(&probe_json).expect("valid json");
    assert!(parsed.get("recommended").is_some());
    assert!(parsed.get("hard_sandbox_ready").is_some());

    // SandboxedPythonTestRunner runs unit tests cleanly under Host fallback sandbox.
    let py_runner = SandboxedPythonTestRunner::new(CommandSandbox::host());
    let (ok, out) = py_runner
        .run_isolated_tests(
            "python",
            "def double(n):\n    return n * 2\n",
            "import unittest\nfrom skill_mod import double\nclass T(unittest.TestCase):\n    def test_d(self):\n        self.assertEqual(double(4), 8)\n",
        )
        .expect("run isolated python tests");
    assert!(ok, "expected python tests to pass, got: {out}");

    let _ = fs::remove_dir_all(&repo);
}
