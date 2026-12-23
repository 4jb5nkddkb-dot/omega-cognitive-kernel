//! v6.0 Phase 2 Exit Gate Benchmark: Explicit WorldState, Multimodal Perception,
//! Mid-Run External Workspace Tampering Detection & StateDelta-Driven Replanning.

use omega_agent::{
    build_repo_bugfix_plan, ActionRiskTier, AutonomyLevel, AutonomyPolicy, CompositePerception,
    GitRepoHandler, InMemoryPlanStore, Modality, MultimodalSnapshot, MultimodalSummaryAdapter,
    NodeActionHandler, NodeExecutionResult, PlanExecutor, PlanNode, PlanNodeStatus, PlanPatch,
    PlanRunOutcome, ReasoningBackend, ReasoningRequest, ReasoningResponse, ReasoningRole,
    ReasoningRouter, RepoFixAction, RepoPerceptionAdapter, StatePredicate,
};
use omega_core::Result;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

static DRIFT_BENCH_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempGitRepo {
    dir: PathBuf,
}

impl TempGitRepo {
    fn create(calc_py: &str, test_py: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "omega-v6-world-drift-{}-{}",
            std::process::id(),
            DRIFT_BENCH_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp repo");
        fs::write(dir.join(".gitignore"), "__pycache__/\n*.pyc\n").expect("write .gitignore");
        fs::write(dir.join("calc.py"), calc_py).expect("write calc.py");
        fs::write(dir.join("test_calc.py"), test_py).expect("write test_calc.py");
        run_git(&dir, &["init"]);
        run_git(&dir, &["config", "user.email", "bench@omega.local"]);
        run_git(&dir, &["config", "user.name", "Omega Bench"]);
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-m", "initial commit"]);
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

/// Wraps `GitRepoHandler` and flips `inspect_done` once `inspect` finishes executing.
struct InspectSignalHandler {
    inner: GitRepoHandler,
    inspect_done: Arc<AtomicBool>,
}

impl NodeActionHandler for InspectSignalHandler {
    fn scope_for_node(&self, node: &PlanNode) -> String {
        self.inner.scope_for_node(node)
    }

    fn capture_checkpoint(&self, node: &PlanNode) -> Result<Uuid> {
        self.inner.capture_checkpoint(node)
    }

    fn execute_node(&self, node: &PlanNode) -> Result<NodeExecutionResult> {
        let res = self.inner.execute_node(node)?;
        if node.node_id == "inspect" {
            self.inspect_done.store(true, Ordering::SeqCst);
        }
        Ok(res)
    }

    fn rollback_checkpoint(&self, checkpoint_id: Uuid) -> Result<()> {
        self.inner.rollback_checkpoint(checkpoint_id)
    }
}

/// Wraps `RepoPerceptionAdapter` and simulates an external process modifying `calc.py`
/// between `inspect`'s post-step verification and `patch`'s pre-step perception.
struct MidRunTamperingPerception {
    inner: RepoPerceptionAdapter,
    repo_root: PathBuf,
    inspect_done: Arc<AtomicBool>,
    post_inspect_polls: AtomicU64,
}

impl omega_agent::PerceptionAdapter for MidRunTamperingPerception {
    fn adapter_name(&self) -> &str {
        self.inner.adapter_name()
    }

    fn modality(&self) -> Modality {
        self.inner.modality()
    }

    fn observe(&self) -> Result<omega_agent::WorldObservation> {
        if self.inspect_done.load(Ordering::SeqCst) {
            // Poll 0 is `inspect` post-step (clean -> `inspect` becomes Verified).
            // Poll 1 is `patch` pre-step -> external actor tampers with `calc.py`!
            let poll = self.post_inspect_polls.fetch_add(1, Ordering::SeqCst);
            if poll == 1 {
                fs::write(
                    self.repo_root.join("calc.py"),
                    "def safe_divide(a, b):\n    # Externally modified mid-run\n    return a * b\n",
                )
                .expect("simulate external tampering");
            }
        }
        self.inner.observe()
    }
}

struct DriftAwarePlanner {
    captured_prompts: Arc<Mutex<Vec<String>>>,
    patch_json: String,
}

impl ReasoningBackend for DriftAwarePlanner {
    fn backend_name(&self) -> &str {
        "drift-aware-planner"
    }

    fn complete(&self, request: &ReasoningRequest) -> Result<ReasoningResponse> {
        self.captured_prompts
            .lock()
            .expect("lock prompts")
            .push(request.user_prompt.clone());
        Ok(ReasoningResponse {
            content: self.patch_json.clone(),
            tokens_used: 310,
            cost_micros: 500,
        })
    }
}

struct ApprovingVerifier;
impl ReasoningBackend for ApprovingVerifier {
    fn backend_name(&self) -> &str {
        "strict-verifier"
    }
    fn complete(&self, _request: &ReasoningRequest) -> Result<ReasoningResponse> {
        Ok(ReasoningResponse {
            content:
                r#"{"approved": true, "reason": "replan accounts for external calc.py tamper"}"#
                    .into(),
            tokens_used: 90,
            cost_micros: 150,
        })
    }
}

const INITIAL_CALC: &str = "\
def safe_divide(a, b):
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
fn detects_mid_run_external_file_tampering_via_state_delta_and_replans_cleanly() {
    let repo = TempGitRepo::create(INITIAL_CALC, TEST_CALC);
    let test_cmd = vec![
        python_bin(),
        "-m".into(),
        "unittest".into(),
        "test_calc.py".into(),
    ];

    let mut plan = build_repo_bugfix_plan(
        "world-drift-bench-1",
        "Fix safe_divide under external workspace drift",
        "calc.py",
        "    return a - b",
        "    if b == 0:\n        return None\n    return a // b",
        test_cmd.clone(),
        2,
    )
    .expect("build plan");

    // Attach a declarative StatePredicate on verify_tests proving WorldState reflects dirty calc.py.
    if let Some(verify_node) = plan.nodes.get_mut("verify_tests") {
        verify_node.expected_state_predicate = Some(StatePredicate::KeyEquals {
            key: "repo.dirty_files".into(),
            expected: json!(["calc.py"]),
        });
    }

    // Build the drift-adapted PlanPatch targeting the externally tampered `return a * b`.
    let mut rewire = BTreeMap::new();
    rewire.insert("verify_tests".into(), vec!["patch_after_drift".into()]);
    let drift_patch = PlanPatch {
        patch_id: "replan-external-tamper".into(),
        reason:
            "Observed external StateDelta on file.sha256:calc.py; adapt search block to new content"
                .into(),
        replaced_node_ids: vec!["patch".into()],
        added_nodes: vec![PlanNode {
            node_id: "patch_after_drift".into(),
            depends_on: vec!["inspect".into()],
            intent: RepoFixAction::ApplySearchReplace {
                relative_path: "calc.py".into(),
                search: "    return a * b".into(),
                replace: "    if b == 0:\n        return None\n    return a // b".into(),
            }
            .to_intent_json()
            .expect("encode drift patch"),
            expected_postcondition: "patched externally modified calc.py".into(),
            risk_tier: ActionRiskTier::ReversibleWrite,
            rollback_checkpoint_id: None,
            expected_state_predicate: Some(StatePredicate::KeyEquals {
                key: "repo.dirty_files".into(),
                expected: json!(["calc.py"]),
            }),
            allowed_mutated_keys: vec!["file.sha256:calc.py".into(), "repo.dirty_files".into()],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        }],
        rewire_dependencies: rewire,
    };

    let captured_prompts = Arc::new(Mutex::new(Vec::new()));
    let mut router = ReasoningRouter::new();
    router.register_backend(
        ReasoningRole::Planner,
        Arc::new(DriftAwarePlanner {
            captured_prompts: captured_prompts.clone(),
            patch_json: serde_json::to_string(&drift_patch).expect("serialize drift patch"),
        }),
    );
    router.register_backend(ReasoningRole::Verifier, Arc::new(ApprovingVerifier));

    let inspect_done = Arc::new(AtomicBool::new(false));
    let repo_perception = RepoPerceptionAdapter::new(repo.path(), vec!["calc.py".into()])
        .expect("init repo perception");
    let tampering_perception = MidRunTamperingPerception {
        inner: repo_perception,
        repo_root: repo.path().to_path_buf(),
        inspect_done: inspect_done.clone(),
        post_inspect_polls: AtomicU64::new(0),
    };
    let composite =
        Arc::new(CompositePerception::new().add_adapter(Arc::new(tampering_perception)));

    let handler = Arc::new(InspectSignalHandler {
        inner: GitRepoHandler::new(repo.path()).expect("open git repo"),
        inspect_done,
    });

    let mut executor = PlanExecutor::new(
        Arc::new(InMemoryPlanStore::new()),
        handler,
        Arc::new(router),
        AutonomyPolicy::default(),
    )
    .with_perception(composite);

    let report = executor.run(plan).expect("execute drift-aware plan");

    assert!(
        matches!(
            &report.outcome,
            PlanRunOutcome::PausedForHitl { node_id, .. } if node_id == "git_push"
        ),
        "expected PausedForHitl at git_push, got {:?}",
        report.outcome
    );
    assert_eq!(report.world_drift_events, 1);
    assert_eq!(report.replans_applied, 1);
    assert!(report.world_state_revision >= 4);
    assert!(!report.world_state_fingerprint.is_empty());
    assert_eq!(
        report.final_autonomy_level,
        AutonomyLevel::L2BoundedReversible
    );
    assert!(
        report.trace.iter().any(|e| e.event == "world_drift"),
        "trace must record world_drift event"
    );

    // Verify Planner prompt received the structured WorldDriftReport containing file.sha256:calc.py!
    let prompts = captured_prompts.lock().expect("lock prompts");
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("WorldDriftReport"));
    assert!(prompts[0].contains("environment_tampered"));
    assert!(prompts[0].contains("file.sha256:calc.py"));
}

#[test]
fn multimodal_sensor_degradation_fails_closed_without_mutating_repository() {
    let repo = TempGitRepo::create(INITIAL_CALC, TEST_CALC);
    let plan = build_repo_bugfix_plan(
        "sensor-degraded-bench",
        "Halt safely when VLM perception is blurry",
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
    .expect("build plan");

    let repo_adapter =
        RepoPerceptionAdapter::new(repo.path(), vec!["calc.py".into()]).expect("repo perception");
    let vision_adapter = MultimodalSummaryAdapter::new(
        "vlm-screen",
        Modality::VisionSummary,
        Some(MultimodalSnapshot {
            modality: Modality::VisionSummary,
            url: None,
            title: Some("Occluded frame".into()),
            artifact_sha256: Some("blur-hash".into()),
            anchors: vec!["unreadable".into()],
            confidence: 0.12,
        }),
    );

    let perception = Arc::new(
        CompositePerception::new()
            .add_adapter(Arc::new(repo_adapter))
            .add_adapter(Arc::new(vision_adapter)),
    );

    let mut executor = PlanExecutor::new(
        Arc::new(InMemoryPlanStore::new()),
        Arc::new(GitRepoHandler::new(repo.path()).expect("open repo")),
        Arc::new(ReasoningRouter::new()),
        AutonomyPolicy::default(),
    )
    .with_perception(perception);

    let report = executor.run(plan).expect("run with degraded sensor");
    assert!(matches!(report.outcome, PlanRunOutcome::Failed { .. }));
    assert_eq!(report.steps_executed, 0);
    assert_eq!(report.world_drift_events, 1);
    assert!(report.trace.iter().any(|e| e.event == "sensor_degraded"));
    assert_eq!(
        fs::read_to_string(repo.path().join("calc.py")).expect("read calc.py"),
        INITIAL_CALC
    );
}
