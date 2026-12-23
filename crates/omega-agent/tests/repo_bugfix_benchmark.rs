//! v6.0 North Star Benchmark: Autonomous Code Repository Bug-Fixing
//!
//! Operates on real temporary Git repositories on disk (`git init`, real source
//! files, real `python3 -m unittest` runs) to verify the complete Phase 1 closed
//! loop under default `AutonomyLevel::L2BoundedReversible`:
//! 1. Reproduce failing test, inspect source, apply checkpointed reversible patch, fail tests, roll back bytes via checkpoint, freeze downstream `git_push`, recover via `ReasoningRouter` failover + schema repair + independent `Verifier` cross-check + local `PlanPatch` rewiring, verify real tests pass, and pause fail-closed for HITL before `git_push`.
//! 2. Crash-safe `PlanFileStore` reload & state recovery from disk.
//! 3. Path traversal / `.git/` tampering rejection and `KillSwitch` immediate halt.
//! 4. Independent `Verifier` rejection fails closed without applying unsafe patches.

use omega_agent::{
    build_repo_bugfix_plan, ActionRiskTier, AutonomyLevel, AutonomyPolicy, GitRepoHandler,
    PlanExecutor, PlanFileStore, PlanNode, PlanNodeStatus, PlanPatch, PlanRunOutcome, PlanStore,
    ReasoningBackend, ReasoningRequest, ReasoningResponse, ReasoningRole, ReasoningRouter,
    RepoFixAction,
};
use omega_core::{OmegaError, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

static BENCH_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempGitRepo {
    dir: PathBuf,
}

impl TempGitRepo {
    fn create(buggy_calc_py: &str, test_calc_py: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "omega-v6-repo-bench-{}-{}",
            std::process::id(),
            BENCH_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp repo dir");
        fs::write(dir.join("calc.py"), buggy_calc_py).expect("write calc.py");
        fs::write(dir.join("test_calc.py"), test_calc_py).expect("write test_calc.py");

        run_git(&dir, &["init"]);
        run_git(&dir, &["config", "user.email", "bench@omega.local"]);
        run_git(&dir, &["config", "user.name", "Omega Bench"]);
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-m", "initial buggy repo"]);

        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempGitRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn run_git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn python_bin() -> String {
    if Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        "python3".into()
    } else {
        "python".into()
    }
}

struct FailingBackend(&'static str);
impl ReasoningBackend for FailingBackend {
    fn backend_name(&self) -> &str {
        self.0
    }
    fn complete(&self, _request: &ReasoningRequest) -> Result<ReasoningResponse> {
        Err(OmegaError::ExecutionBlocked(
            "upstream 503 service unavailable".into(),
        ))
    }
}

struct ScriptedBackend {
    name: &'static str,
    responses: Vec<String>,
    calls: AtomicUsize,
}

impl ScriptedBackend {
    fn new(name: &'static str, responses: Vec<String>) -> Self {
        Self {
            name,
            responses,
            calls: AtomicUsize::new(0),
        }
    }
}

impl ReasoningBackend for ScriptedBackend {
    fn backend_name(&self) -> &str {
        self.name
    }

    fn complete(&self, _request: &ReasoningRequest) -> Result<ReasoningResponse> {
        let i = self.calls.fetch_add(1, Ordering::Relaxed);
        let content = self
            .responses
            .get(i)
            .or_else(|| self.responses.last())
            .cloned()
            .unwrap_or_else(|| "{}".into());
        Ok(ReasoningResponse {
            content,
            tokens_used: 240,
            cost_micros: 400,
        })
    }
}

const BUGGY_CALC: &str = "\
def safe_divide(a, b):
    # Bug: wrong operator and missing zero guard
    return a - b
";

const TEST_CALC: &str = "\
import unittest
from calc import safe_divide

class TestCalc(unittest.TestCase):
    def test_division(self):
        self.assertEqual(safe_divide(10, 2), 5)

    def test_zero_guard(self):
        self.assertIsNone(safe_divide(10, 0))

if __name__ == '__main__':
    unittest.main()
";

#[test]
fn north_star_repo_bugfix_recovers_via_rollback_failover_replan_and_halts_before_push() {
    let repo = TempGitRepo::create(BUGGY_CALC, TEST_CALC);
    let state_path = repo.path().join(".omega-plan-state.json");
    let test_cmd = vec![
        python_bin(),
        "-m".into(),
        "unittest".into(),
        "test_calc.py".into(),
    ];

    // Initial patch intentionally misses the zero guard so real tests fail on attempt 1!
    let plan = build_repo_bugfix_plan(
        "bench-bugfix-1",
        "Fix safe_divide operator and zero division guard",
        "calc.py",
        "    return a - b",
        "    return a // b",
        test_cmd.clone(),
        2,
    )
    .expect("build repo bugfix plan");

    // Build the exact recovery PlanPatch that the secondary Planner emits after schema repair.
    let mut rewire = BTreeMap::new();
    rewire.insert("git_push".into(), vec!["verify_tests_v2".into()]);
    let recovery_patch = PlanPatch {
        patch_id: "replan-zero-guard".into(),
        reason:
            "First patch rolled back after ZeroDivisionError in test_zero_guard; add zero check"
                .into(),
        replaced_node_ids: vec!["verify_tests".into()],
        added_nodes: vec![
            PlanNode {
                node_id: "patch_v2".into(),
                depends_on: vec!["inspect".into()],
                intent: RepoFixAction::ApplySearchReplace {
                    relative_path: "calc.py".into(),
                    // Proves rollback restored exact original file bytes ("return a - b")!
                    search: "    return a - b".into(),
                    replace: "    if b == 0:\n        return None\n    return a // b".into(),
                }
                .to_intent_json()
                .expect("encode patch_v2"),
                expected_postcondition: "zero guard and integer division applied".into(),
                risk_tier: ActionRiskTier::ReversibleWrite,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec!["file.sha256:calc.py".into(), "repo.dirty_files".into()],
                status: PlanNodeStatus::Pending,
                attempts: 0,
            },
            PlanNode {
                node_id: "verify_tests_v2".into(),
                depends_on: vec!["patch_v2".into()],
                intent: RepoFixAction::RunTests {
                    test_command: test_cmd,
                }
                .to_intent_json()
                .expect("encode verify_tests_v2"),
                expected_postcondition: "unittest passes".into(),
                risk_tier: ActionRiskTier::ClickSafe,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec!["tests.*".into()],
                status: PlanNodeStatus::Pending,
                attempts: 0,
            },
        ],
        rewire_dependencies: rewire,
    };
    let recovery_patch_json =
        serde_json::to_string(&recovery_patch).expect("serialize recovery patch");

    let mut router = ReasoningRouter::new();
    // Primary planner fails with 503 -> forces automatic failover to secondary.
    router.register_backend(
        ReasoningRole::Planner,
        Arc::new(FailingBackend("primary-planner")),
    );
    // Secondary planner emits malformed JSON first -> forces schema repair retry, then valid patch.
    router.register_backend(
        ReasoningRole::Planner,
        Arc::new(ScriptedBackend::new(
            "secondary-planner",
            vec!["{broken json".into(), recovery_patch_json],
        )),
    );
    // Independent Verifier approves the recovery patch.
    router.register_backend(
        ReasoningRole::Verifier,
        Arc::new(ScriptedBackend::new(
            "independent-verifier",
            vec![r#"{"approved": true, "reason": "scoped to calc.py and preserves git_push HITL gate"}"#.into()],
        )),
    );

    let store = Arc::new(PlanFileStore::new(&state_path));
    let handler = Arc::new(GitRepoHandler::new(repo.path()).expect("open git repo"));
    let policy = AutonomyPolicy::default();
    assert_eq!(policy.level, AutonomyLevel::L2BoundedReversible);

    let mut executor = PlanExecutor::new(store.clone(), handler, Arc::new(router), policy);
    let report = executor.run(plan).expect("execute repo bugfix plan");

    // Must autonomously reproduce, inspect, try patch 1, fail tests, roll back calc.py,
    // replan via failover + schema repair + verifier, apply patch 2, pass real unittest,
    // and STOP fail-closed at git_push (Destructive -> PausedForHitl)!
    assert!(
        matches!(
            &report.outcome,
            PlanRunOutcome::PausedForHitl { node_id, .. } if node_id == "git_push"
        ),
        "expected PausedForHitl at git_push, got {:?}",
        report.outcome
    );
    assert_eq!(report.rollbacks_performed, 1);
    assert_eq!(report.replans_applied, 1);
    assert_eq!(
        report.final_autonomy_level,
        AutonomyLevel::L2BoundedReversible
    );
    assert!(report.reasoning_ledger.failover_count >= 1);
    assert_eq!(report.reasoning_ledger.schema_repair_retries, 1);
    assert_eq!(
        report.graph.nodes["verify_tests_v2"].status,
        PlanNodeStatus::Verified
    );
    assert_eq!(
        report.graph.nodes["git_push"].status,
        PlanNodeStatus::WaitingApproval
    );

    // Confirm real calc.py on disk holds the fixed implementation.
    let fixed_src = fs::read_to_string(repo.path().join("calc.py")).expect("read fixed calc.py");
    assert!(fixed_src.contains("if b == 0:"));
    assert!(fixed_src.contains("return a // b"));

    // Confirm crash/restart durability via PlanFileStore reload.
    let reloaded = store
        .load()
        .expect("reload persisted plan")
        .expect("plan persisted on disk");
    assert_eq!(
        reloaded.nodes["git_push"].status,
        PlanNodeStatus::WaitingApproval
    );
    assert_eq!(reloaded.replans_used, 1);
}

#[test]
fn verifier_rejection_and_path_escape_and_kill_switch_all_fail_closed() {
    let repo = TempGitRepo::create(BUGGY_CALC, TEST_CALC);
    let handler = Arc::new(GitRepoHandler::new(repo.path()).expect("open git repo"));

    // Path traversal & .git/ tampering must fail closed.
    assert!(handler.resolve_safe_path("../escape.txt").is_err());
    assert!(handler.resolve_safe_path(".git/config").is_err());
    assert!(handler.resolve_safe_path("/etc/passwd").is_err());

    // Verifier rejection prevents applying an unverified replan patch.
    let test_cmd = vec![
        python_bin(),
        "-m".into(),
        "unittest".into(),
        "test_calc.py".into(),
    ];
    let plan = build_repo_bugfix_plan(
        "bench-verifier-reject",
        "Fix bug",
        "calc.py",
        "    return a - b",
        "    return a // b",
        test_cmd,
        1,
    )
    .expect("build plan");

    let mut router = ReasoningRouter::new();
    let dummy_patch = serde_json::json!({
        "patch_id": "unsafe-patch",
        "reason": "attempt",
        "replaced_node_ids": ["verify_tests"],
        "added_nodes": []
    })
    .to_string();
    router.register_backend(
        ReasoningRole::Planner,
        Arc::new(ScriptedBackend::new("planner", vec![dummy_patch])),
    );
    router.register_backend(
        ReasoningRole::Verifier,
        Arc::new(ScriptedBackend::new(
            "strict-verifier",
            vec![r#"{"approved": false, "reason": "patch drops verification node"}"#.into()],
        )),
    );

    let store = Arc::new(omega_agent::InMemoryPlanStore::new());
    let mut executor = PlanExecutor::new(
        store,
        handler.clone(),
        Arc::new(router),
        AutonomyPolicy::default(),
    );
    let report = executor.run(plan).expect("run plan");
    assert!(matches!(report.outcome, PlanRunOutcome::Failed { .. }));
    assert_eq!(report.rollbacks_performed, 1);
    assert_eq!(report.replans_applied, 0);
    // Original file must remain restored after rollback!
    let restored = fs::read_to_string(repo.path().join("calc.py")).expect("read restored calc.py");
    assert_eq!(restored, BUGGY_CALC);

    // KillSwitch halts immediately before executing even Read/ClickSafe steps.
    let plan2 = build_repo_bugfix_plan(
        "bench-kill-switch",
        "Should halt immediately",
        "calc.py",
        "    return a - b",
        "    return a // b",
        vec![
            python_bin(),
            "-m".into(),
            "unittest".into(),
            "test_calc.py".into(),
        ],
        1,
    )
    .expect("build plan2");
    let mut policy = AutonomyPolicy::default();
    policy.trip_kill_switch("emergency operator halt");
    let mut halted_exec = PlanExecutor::new(
        Arc::new(omega_agent::InMemoryPlanStore::new()),
        handler,
        Arc::new(ReasoningRouter::new()),
        policy,
    );
    let halted_report = halted_exec.run(plan2).expect("run halted plan");
    assert!(matches!(
        halted_report.outcome,
        PlanRunOutcome::Halted { .. }
    ));
    assert_eq!(halted_report.steps_executed, 0);
}
