//! CLI library helpers for the `v6.x` `omega-agent` binary.
//!
//! Delegates all core execution, `--goal` planning, HITL resume, and formatting
//! logic to [`omega_agent::runner`] so `omega-agent` and `omega-kernel agent`
//! share one single source of truth with zero duplicated business logic.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

use anyhow::Result;
use omega_agent::{ActionRiskTier, AutonomyDecision, CollabServerHandle, PlanGraph, PlanRunReport};
use omega_core::AutonomyLevel;
use std::path::Path;

pub use omega_agent::eval::{
    builtin_eval_suite, compare_eval_reports, load_eval_report_file, render_eval_report_markdown,
    render_leaderboard_markdown, run_eval_suite, EvalEngineMode, EvalLeaderboardReport,
    EvalRunOptions, EvalSuiteReport, EvalSuiteSpec,
};
pub use omega_agent::reasoning::LlmApiProtocol;
pub use omega_agent::repo_config::{
    inspect_repo_ecosystem_json, load_repo_ecosystem_config, RepoEcosystemConfig,
};
pub use omega_agent::repo_map::{
    build_repo_map, RepoFileSummary, RepoMap, RepoMapOptions, RepoSymbol, RepoSymbolKind,
    DEFAULT_REPO_MAP_MAX_BYTES, DEFAULT_REPO_MAP_MAX_FILES, DEFAULT_REPO_MAP_MAX_SYMBOLS_PER_FILE,
};
pub use omega_agent::runner::{
    build_pr_summary_markdown, collect_follow_up_context, create_github_pr, init_git_repository,
    resolve_cli_fast_tier_options, resolve_cli_llm_options, resolve_llm_protocol,
    run_repo_fix_react, GitHubPrCreateOptions, GitHubPrCreateReport, GoalFixOptions,
    LlmTierEndpoint, McpDiscoverOptions, McpDiscoveredToolReport, McpDiscoveryReport,
    McpServerAttachment, ReactFixOptions, ReactRunOutcome, ReactRunReport, RepoFixLlmOptions,
    RepoFixOptions, DEFAULT_REACT_MAX_TURNS, DEFAULT_REACT_MAX_WRITES,
};
pub use omega_agent::sandbox::{
    CommandSandbox, SandboxBackendKind, SandboxConfig, SandboxMode, SandboxProbeReport,
    DEFAULT_SANDBOX_DOCKER_IMAGE,
};

/// Probes available OS/container hard-sandbox backends on this host and returns pretty JSON.
pub fn probe_sandboxes_json() -> Result<String> {
    omega_agent::runner::probe_sandboxes_json().map_err(|e| anyhow::anyhow!("{e}"))
}

/// Discovers and classifies tools from an external MCP server (`stdio` or HTTP JSON-RPC) fail-closed.
pub fn discover_mcp_tools_json(opts: &McpDiscoverOptions) -> Result<String> {
    omega_agent::runner::discover_mcp_tools_json(opts).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Parses a `snake_case` [`AutonomyLevel`] string from CLI flags.
pub fn parse_autonomy_level(raw: &str) -> Result<AutonomyLevel> {
    omega_agent::runner::parse_autonomy_level(raw).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Parses a `snake_case` [`ActionRiskTier`] string from CLI flags.
pub fn parse_risk_tier(raw: &str) -> Result<ActionRiskTier> {
    omega_agent::runner::parse_risk_tier(raw).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Evaluates an action against [`omega_agent::AutonomyPolicy`] and returns the decision.
pub fn evaluate_autonomy(
    level: AutonomyLevel,
    tier: ActionRiskTier,
    scope: &str,
    has_checkpoint: bool,
    in_hard_sandbox: bool,
    kill_switch_tripped: bool,
) -> AutonomyDecision {
    omega_agent::runner::evaluate_autonomy(
        level,
        tier,
        scope,
        has_checkpoint,
        in_hard_sandbox,
        kill_switch_tripped,
    )
}

/// Loads and validates a [`PlanGraph`] JSON file, returning `(topological_order, ready_nodes)`.
pub fn validate_plan_file(path: &Path) -> Result<(Vec<String>, Vec<String>)> {
    omega_agent::runner::validate_plan_file(path).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Executes a serialized [`PlanGraph`] against a real Git repository on disk using
/// [`omega_agent::PlanExecutor`] + [`omega_agent::GitRepoHandler`] + [`omega_agent::RepoPerceptionAdapter`].
pub fn run_repo_fix_plan(
    repo_root: &Path,
    plan_path: &Path,
    state_path: &Path,
    level: AutonomyLevel,
) -> Result<PlanRunReport> {
    run_repo_fix_plan_with_options(
        repo_root,
        plan_path,
        state_path,
        &RepoFixOptions {
            level,
            ..RepoFixOptions::default()
        },
    )
}

/// Executes a serialized [`PlanGraph`] against a real Git repository with optional
/// [`omega_agent::HybridMemoryStore`] persistence and OpenAI-compatible HTTP LLM routing.
pub fn run_repo_fix_plan_with_options(
    repo_root: &Path,
    plan_path: &Path,
    state_path: &Path,
    options: &RepoFixOptions,
) -> Result<PlanRunReport> {
    omega_agent::runner::run_repo_fix_plan_with_options(repo_root, plan_path, state_path, options)
        .map_err(|e| anyhow::anyhow!("{e}"))
}

/// Runs the zero-boilerplate natural-language `--goal` repository bug-fixing loop.
pub fn run_repo_fix_goal(
    repo_root: &Path,
    state_path: &Path,
    options: &GoalFixOptions,
) -> Result<PlanRunReport> {
    omega_agent::runner::run_repo_fix_goal(repo_root, state_path, options)
        .map_err(|e| anyhow::anyhow!("{e}"))
}

/// Resumes a persisted [`PlanGraph`] paused at a `WaitingApproval` HITL node after approval.
pub fn resume_repo_fix_hitl(
    repo_root: &Path,
    state_path: &Path,
    approve_node_id: &str,
    options: &RepoFixOptions,
) -> Result<PlanRunReport> {
    omega_agent::runner::resume_repo_fix_hitl(repo_root, state_path, approve_node_id, options)
        .map_err(|e| anyhow::anyhow!("{e}"))
}

/// Explicitly denies a persisted `WaitingApproval` HITL node without executing it.
pub fn deny_repo_fix_hitl(
    state_path: &Path,
    deny_node_id: &str,
    reason: &str,
) -> Result<PlanRunReport> {
    omega_agent::runner::deny_repo_fix_hitl(state_path, deny_node_id, reason)
        .map_err(|e| anyhow::anyhow!("{e}"))
}

/// Captures a live [`omega_agent::WorldState`] snapshot and SHA-256 fingerprint for a Git repository.
pub fn inspect_repo_world_json(repo_root: &Path, watched_files: Vec<String>) -> Result<String> {
    omega_agent::runner::inspect_repo_world_json(repo_root, watched_files)
        .map_err(|e| anyhow::anyhow!("{e}"))
}

/// Runs offline sleep-phase consolidation on a persisted [`omega_agent::HybridMemoryStore`] file.
pub fn consolidate_memory_file(path: &Path) -> Result<String> {
    omega_agent::runner::consolidate_memory_file(path).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Renders a human-readable ASCII DAG overview of a [`PlanGraph`] for `omega-agent top`.
pub fn render_plan_dag_ascii(
    graph: &PlanGraph,
    level: AutonomyLevel,
    world_fingerprint: Option<&str>,
) -> String {
    omega_agent::runner::render_plan_dag_ascii(graph, level, world_fingerprint)
}

/// Loads persisted plan state from `state_path` and renders the `omega-agent top` ASCII view.
pub fn render_top_view(state_path: &Path, repo_root: Option<&Path>) -> Result<String> {
    omega_agent::runner::render_top_view(state_path, repo_root).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Starts the authenticated HTTP + SSE [`omega_agent::CollabServer`] reading its Bearer token
/// from environment variable `token_env` (fail-closed if unset or blank).
pub fn start_collab_server(
    bind_addr: &str,
    token_env: &str,
    state_path: &Path,
    level: AutonomyLevel,
) -> Result<CollabServerHandle> {
    omega_agent::runner::start_collab_server(bind_addr, token_env, state_path, level)
        .map_err(|e| anyhow::anyhow!("{e}"))
}

/// Returns the current [`omega_core::V6ContractManifest`] as pretty JSON.
pub fn render_v6_contract_json() -> Result<String> {
    omega_agent::runner::render_v6_contract_json().map_err(|e| anyhow::anyhow!("{e}"))
}

/// Normalizes `--test-cmd` CLI arguments, accepting either multiple tokens or a single
/// whitespace-delimited command string (never passed through a shell).
pub fn normalize_test_command(raw_args: &[String]) -> Vec<String> {
    if raw_args.len() == 1 {
        raw_args[0]
            .split_whitespace()
            .map(ToString::to_string)
            .collect()
    } else {
        raw_args.to_vec()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_agent::{GoalSpec, HybridMemoryStore, PlanNode, PlanNodeStatus, RepoFixAction};
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn cli_autonomy_evaluation_matches_default_l2_invariants() {
        assert_eq!(
            evaluate_autonomy(
                AutonomyLevel::default(),
                ActionRiskTier::ReversibleWrite,
                "repo/src/lib.rs",
                true,
                false,
                false,
            ),
            AutonomyDecision::Allow
        );
        assert!(matches!(
            evaluate_autonomy(
                AutonomyLevel::default(),
                ActionRiskTier::Destructive,
                "repo/main",
                true,
                true,
                false,
            ),
            AutonomyDecision::RequireHitl { .. }
        ));
    }

    #[test]
    fn contract_json_reports_v6_and_default_l2() {
        let json = render_v6_contract_json().expect("render contract json");
        let value: serde_json::Value = serde_json::from_str(&json).expect("parse json");
        assert_eq!(value["series"], "v6");
        assert_eq!(value["default_autonomy_level"], "l2_bounded_reversible");
    }

    #[test]
    fn render_plan_dag_ascii_displays_goal_autonomy_world_fp_and_nodes() {
        let goal = GoalSpec {
            goal_id: "goal-top-1".into(),
            objective: "Fix off-by-one bug".into(),
            success_criteria: vec!["tests pass".into()],
            max_steps: 10,
            max_replans: 2,
            autonomy_level: AutonomyLevel::L2BoundedReversible,
        };
        let nodes = vec![
            PlanNode {
                node_id: "read_bug".into(),
                depends_on: vec![],
                intent: "Inspect failing test".into(),
                expected_postcondition: "bug located".into(),
                risk_tier: ActionRiskTier::Read,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
                status: PlanNodeStatus::Verified,
                attempts: 1,
            },
            PlanNode {
                node_id: "patch_file".into(),
                depends_on: vec!["read_bug".into()],
                intent: "Apply reversible patch".into(),
                expected_postcondition: "tests pass".into(),
                risk_tier: ActionRiskTier::ReversibleWrite,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
                status: PlanNodeStatus::WaitingApproval,
                attempts: 0,
            },
        ];
        let graph = PlanGraph::new(goal, nodes).expect("valid plan graph");
        let rendered = render_plan_dag_ascii(
            &graph,
            AutonomyLevel::L2BoundedReversible,
            Some("0123456789abcdef99999999"),
        );
        assert!(rendered.contains("goal-top-1"));
        assert!(rendered.contains("l2_bounded_reversible"));
        assert!(rendered.contains("0123456789abcdef"));
        assert!(rendered.contains("[OK]"));
        assert!(rendered.contains("[WAIT-HITL]"));
        assert!(rendered.contains("deps=[read_bug]"));
    }

    #[test]
    fn repo_fix_with_http_llm_replan_and_memory_persistence() {
        use omega_agent::{build_repo_bugfix_plan, PlanPatch, PlanRunOutcome};
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::process::Command;
        use std::thread;
        use std::time::Duration;

        let tmp = std::env::temp_dir().join(format!(
            "omega-cli-llm-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let repo = tmp.join("repo");
        std::fs::create_dir_all(&repo).expect("create repo dir");

        std::fs::write(repo.join("calc.py"), "def add_one(x):\n    return x + 2\n")
            .expect("write buggy calc.py");
        std::fs::write(
            repo.join("test_calc.py"),
            "import unittest\nfrom calc import add_one\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add_one(3), 4)\n\nif __name__ == '__main__':\n    unittest.main()\n",
        )
        .expect("write test_calc.py");

        for args in [
            vec!["init", "-q"],
            vec!["config", "user.email", "bench@example.com"],
            vec!["config", "user.name", "Omega Bench"],
            vec!["add", "."],
            vec!["commit", "-q", "-m", "initial buggy repo"],
        ] {
            let status = Command::new("git")
                .args(&args)
                .current_dir(&repo)
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?} failed");
        }

        let plan = build_repo_bugfix_plan(
            "goal-cli-http-1",
            "Fix add_one off-by-one bug",
            "calc.py",
            "return x + 2",
            "return x + 3",
            vec![
                "python3".into(),
                "-B".into(),
                "-m".into(),
                "unittest".into(),
                "test_calc.py".into(),
            ],
            2,
        )
        .expect("build plan");
        let plan_path = tmp.join("plan.json");
        std::fs::write(
            &plan_path,
            serde_json::to_string_pretty(&plan).expect("serialize plan"),
        )
        .expect("write plan");

        let mut rewire = std::collections::BTreeMap::new();
        rewire.insert("git_push".into(), vec!["verify_tests_v2".into()]);
        let fix_patch = PlanPatch {
            patch_id: "replan-http-1".into(),
            reason: "Replace broken +3 patch with +1 fix".into(),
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
                    expected_postcondition: "patched add_one to return x + 1".into(),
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
        let replan_body = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": serde_json::to_string(&fix_patch).expect("serialize patch")
                }
            }],
            "usage": {"prompt_tokens": 240, "completion_tokens": 90, "total_tokens": 330}
        })
        .to_string();
        let verifier_body = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": r#"{"approved": true, "reason": "bounded fix within calc.py"}"#
                }
            }],
            "usage": {"prompt_tokens": 120, "completion_tokens": 30, "total_tokens": 150}
        })
        .to_string();

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = thread::spawn(move || {
            for body in [replan_body, verifier_body] {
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
                            let header_str = String::from_utf8_lossy(&raw[..pos]);
                            let cl = header_str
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
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let state_path = tmp.join("state.json");
        let memory_path = tmp.join("memory.json");
        let report = run_repo_fix_plan_with_options(
            &repo,
            &plan_path,
            &state_path,
            &RepoFixOptions {
                level: AutonomyLevel::L2BoundedReversible,
                memory_path: Some(memory_path.clone()),
                llm: Some(RepoFixLlmOptions::new(
                    format!("http://{addr}/v1"),
                    "mock-coder",
                )),
                skip_verifier: false,
                sandbox: SandboxConfig::host(),
            },
        )
        .expect("run repo fix");

        server.join().expect("server thread");

        assert!(matches!(
            report.outcome,
            PlanRunOutcome::PausedForHitl { ref node_id, .. } if node_id == "git_push"
        ));
        assert_eq!(report.rollbacks_performed, 1);
        assert_eq!(report.replans_applied, 1);
        assert_eq!(report.reasoning_ledger.total_tokens, 480);

        let fixed_src = std::fs::read_to_string(repo.join("calc.py")).expect("read fixed calc.py");
        assert!(fixed_src.contains("return x + 1"));

        let saved_mem = HybridMemoryStore::load_from(&memory_path).expect("load persisted memory");
        assert!(!saved_mem.negative_constraints.is_empty());

        // Exercise HITL denial path on the paused `git_push` node.
        let denied = deny_repo_fix_hitl(&state_path, "git_push", "hold push for manual review")
            .expect("deny HITL node");
        assert!(matches!(
            denied.outcome,
            PlanRunOutcome::Halted { ref node_id, .. } if node_id == "git_push"
        ));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
