//! v6.0 Phase 3 Exit Gate Paired Benchmark:
//! 1. Cold-Start vs. Warm-Memory paired real Git repository bug-fix comparison:
//!    - Cold run (Repo A: `math_ops.py`) hits failure on attempt 1 -> rollback ->
//!      slow Planner + Verifier escalation -> records NegativeConstraint +
//!      distills Alaya v6 `ParameterizedSkill` into `HybridMemoryStore` (saved to disk).
//!    - Warm run (Repo B: different file `billing.py` & `test_billing.py` with
//!      different parameters) loads persisted `HybridMemoryStore`, retrieves the
//!      distilled `ParameterizedSkill` via BM25+Vector RRF hybrid search,
//!      instantiates it with Repo B's parameters, and completes with **0 slow-planner
//!      escalations, 0 rollbacks, 0 reasoning cost, and real passing `unittest`!**
//! 2. Semantic Top-K `ToolRegistry` selection across 40 tools, deterministic
//!    `ToolPipeline` chaining, and `SkillSynthesizer` 3-stage fail-closed security
//!    + real isolated Python unit-test gate.

use omega_agent::{
    build_repo_bugfix_plan, ActionRiskTier, AutonomyLevel, AutonomyPolicy, GitRepoHandler,
    GoalSpec, HashedNgramEmbedder, HybridMemoryStore, InMemoryPlanStore, ParameterizedSkill,
    PipelineStep, PlanExecutor, PlanNode, PlanNodeStatus, PlanPatch, PlanRunOutcome,
    ReasoningBackend, ReasoningRequest, ReasoningResponse, ReasoningRole, ReasoningRouter,
    RegisteredTool, RepoFixAction, SkillStepTemplate, SkillSynthesizer, SynthesizedSkillCandidate,
    ToolInvoker, ToolPipeline, ToolRegistry,
};
use omega_core::Result;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

static P3_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempGitRepo {
    dir: PathBuf,
}

impl TempGitRepo {
    fn create(files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "omega-v6-p3-bench-{}-{}",
            std::process::id(),
            P3_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        fs::write(dir.join(".gitignore"), "__pycache__/\n*.pyc\n").expect("write gitignore");
        for (name, content) in files {
            fs::write(dir.join(name), content).expect("write repo file");
        }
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

struct RecordingPlanner {
    patch_json: String,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl ReasoningBackend for RecordingPlanner {
    fn backend_name(&self) -> &str {
        "slow-planner"
    }
    fn complete(&self, request: &ReasoningRequest) -> Result<ReasoningResponse> {
        self.prompts
            .lock()
            .expect("lock prompts")
            .push(request.user_prompt.clone());
        Ok(ReasoningResponse {
            content: self.patch_json.clone(),
            tokens_used: 420,
            cost_micros: 1_200,
        })
    }
}

struct ApprovingVerifier;
impl ReasoningBackend for ApprovingVerifier {
    fn backend_name(&self) -> &str {
        "independent-verifier"
    }
    fn complete(&self, _request: &ReasoningRequest) -> Result<ReasoningResponse> {
        Ok(ReasoningResponse {
            content: r#"{"approved": true, "reason": "verified safe and scoped"}"#.into(),
            tokens_used: 110,
            cost_micros: 300,
        })
    }
}

#[test]
fn cold_start_vs_warm_memory_paired_repo_fix_reduces_slow_escalations_and_errors_to_zero() {
    let embedder = HashedNgramEmbedder::default();
    let now = 1_700_000_000_u64;

    // -------------------------------------------------------------------------
    // 1. COLD START (Repo A: math_ops.py) — no distilled skill yet!
    // -------------------------------------------------------------------------
    let repo_a = TempGitRepo::create(&[
        (
            "math_ops.py",
            "def ratio(num, den):\n    return num - den\n",
        ),
        (
            "test_math_ops.py",
            "import unittest\nfrom math_ops import ratio\nclass T(unittest.TestCase):\n    def test_ok(self):\n        self.assertEqual(ratio(20, 4), 5)\n    def test_zero(self):\n        self.assertIsNone(ratio(20, 0))\nif __name__ == '__main__':\n    unittest.main()\n",
        ),
    ]);
    let mem_path = repo_a.path().join(".omega-hybrid-memory.json");
    let test_cmd_a = vec![
        python_bin(),
        "-B".into(),
        "-m".into(),
        "unittest".into(),
        "test_math_ops.py".into(),
    ];

    // Cold attempt 1 forgets the zero guard -> fails unittest -> rollback + slow planner replan!
    let cold_plan = build_repo_bugfix_plan(
        "cold-repo-a",
        "Fix Python ratio division zero guard in math_ops.py",
        "math_ops.py",
        "    return num - den",
        "    return num // den",
        test_cmd_a.clone(),
        2,
    )
    .expect("build cold plan");

    let mut rewire = BTreeMap::new();
    rewire.insert("git_push".into(), vec!["verify_tests_v2".into()]);
    let cold_replan_patch = PlanPatch {
        patch_id: "cold-replan-1".into(),
        reason: "Add zero denominator guard".into(),
        replaced_node_ids: vec!["verify_tests".into()],
        added_nodes: vec![
            PlanNode {
                node_id: "patch_v2".into(),
                depends_on: vec!["inspect".into()],
                intent: RepoFixAction::ApplySearchReplace {
                    relative_path: "math_ops.py".into(),
                    search: "    return num - den".into(),
                    replace: "    if den == 0:\n        return None\n    return num // den".into(),
                }
                .to_intent_json()
                .expect("encode patch_v2"),
                expected_postcondition: "zero guard applied".into(),
                risk_tier: ActionRiskTier::ReversibleWrite,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
                status: PlanNodeStatus::Pending,
                attempts: 0,
            },
            PlanNode {
                node_id: "verify_tests_v2".into(),
                depends_on: vec!["patch_v2".into()],
                intent: RepoFixAction::RunTests {
                    test_command: test_cmd_a,
                }
                .to_intent_json()
                .expect("encode verify_v2"),
                expected_postcondition: "unittest passes".into(),
                risk_tier: ActionRiskTier::ClickSafe,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
                status: PlanNodeStatus::Pending,
                attempts: 0,
            },
        ],
        rewire_dependencies: rewire,
    };

    let cold_prompts = Arc::new(Mutex::new(Vec::new()));
    let mut cold_router = ReasoningRouter::new();
    cold_router.register_backend(
        ReasoningRole::Planner,
        Arc::new(RecordingPlanner {
            patch_json: serde_json::to_string(&cold_replan_patch).expect("ser patch"),
            prompts: cold_prompts.clone(),
        }),
    );
    cold_router.register_backend(ReasoningRole::Verifier, Arc::new(ApprovingVerifier));

    let shared_memory = Arc::new(Mutex::new(HybridMemoryStore::new()));
    let mut cold_exec = PlanExecutor::new(
        Arc::new(InMemoryPlanStore::new()),
        Arc::new(GitRepoHandler::new(repo_a.path()).expect("open repo A")),
        Arc::new(cold_router),
        AutonomyPolicy::default(),
    )
    .with_memory_store(shared_memory.clone());

    let cold_report = cold_exec.run(cold_plan).expect("run cold benchmark");
    assert!(matches!(
        &cold_report.outcome,
        PlanRunOutcome::PausedForHitl { node_id, .. } if node_id == "git_push"
    ));
    assert_eq!(cold_report.rollbacks_performed, 1);
    assert_eq!(cold_report.replans_applied, 1);
    assert_eq!(cold_report.reasoning_ledger.total_cost_micros, 1_500);

    // Verify NegativeConstraint was recorded automatically and injected into the replan prompt!
    {
        let prompts = cold_prompts.lock().expect("lock prompts");
        assert!(prompts[0].contains("Known NegativeConstraints to avoid"));
    }

    // Distill the verified non-destructive trajectory into a reusable Alaya v6 ParameterizedSkill
    // and persist HybridMemoryStore atomically to disk.
    let mut req_params = BTreeMap::new();
    req_params.insert("file".into(), "repo_path".into());
    req_params.insert("search".into(), "code_pattern".into());
    req_params.insert("replace".into(), "code_replacement".into());
    req_params.insert("python_bin".into(), "executable".into());
    req_params.insert("test_file".into(), "repo_path".into());

    let skill = ParameterizedSkill::distill(
        "python-zero-guard-fix",
        "Python Zero Division Guard Fix",
        "Reproduces Python unittest failure, applies reversible zero-denominator guard patch, and verifies unittest passes",
        vec!["python".into(), "division".into(), "zero".into(), "bugfix".into()],
        req_params,
        vec![
            SkillStepTemplate {
                node_id: "repro".into(),
                depends_on: vec![],
                intent_template: r#"{"action":"reproduce_bug","test_command":["{{python_bin}}","-B","-m","unittest","{{test_file}}"]}"#.into(),
                expected_postcondition: "bug reproduced".into(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
            },
            SkillStepTemplate {
                node_id: "patch".into(),
                depends_on: vec!["repro".into()],
                intent_template: r#"{"action":"apply_search_replace","relative_path":"{{file}}","search":"{{search}}","replace":"{{replace}}"}"#.into(),
                expected_postcondition: "zero guard patched".into(),
                risk_tier: ActionRiskTier::ReversibleWrite,
                expected_state_predicate: None,
                allowed_mutated_keys: vec!["file.sha256:{{file}}".into()],
            },
            SkillStepTemplate {
                node_id: "verify".into(),
                depends_on: vec!["patch".into()],
                intent_template: r#"{"action":"run_tests","test_command":["{{python_bin}}","-B","-m","unittest","{{test_file}}"]}"#.into(),
                expected_postcondition: "all tests pass".into(),
                risk_tier: ActionRiskTier::ClickSafe,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
            },
        ],
        "cold-repo-a",
        now,
        86_400,
        &embedder,
    )
    .expect("distill skill");

    {
        let mut guard = shared_memory.lock().expect("lock mem");
        guard.register_skill(skill, now).expect("register skill");
        guard
            .save_to(&mem_path)
            .expect("save hybrid memory to disk");
    }

    // -------------------------------------------------------------------------
    // 2. WARM MEMORY (Repo B: DIFFERENT files `billing.py` / `test_billing.py`)
    // -------------------------------------------------------------------------
    let repo_b = TempGitRepo::create(&[
        (
            "billing.py",
            "def unit_price(total_cents, qty):\n    return total_cents - qty\n",
        ),
        (
            "test_billing.py",
            "import unittest\nfrom billing import unit_price\nclass B(unittest.TestCase):\n    def test_price(self):\n        self.assertEqual(unit_price(100, 4), 25)\n    def test_zero_qty(self):\n        self.assertIsNone(unit_price(100, 0))\nif __name__ == '__main__':\n    unittest.main()\n",
        ),
    ]);

    // Reload persisted HybridMemoryStore from disk and match skill via hybrid BM25+Vector RRF.
    let reloaded_mem = HybridMemoryStore::load_from(&mem_path).expect("reload memory from disk");
    let matched = reloaded_mem.match_skills(
        "fix python zero division bugfix in billing.py",
        1,
        now + 60,
        &embedder,
    );
    assert_eq!(matched.len(), 1);
    assert_eq!(matched[0].0.skill_id, "python-zero-guard-fix");

    // Instantiate skill with Repo B's parameters!
    let mut params_b = BTreeMap::new();
    params_b.insert("file".into(), "billing.py".into());
    params_b.insert("search".into(), "    return total_cents - qty".into());
    params_b.insert(
        "replace".into(),
        "    if qty == 0:\\n        return None\\n    return total_cents // qty".into(),
    );
    params_b.insert("python_bin".into(), python_bin());
    params_b.insert("test_file".into(), "test_billing.py".into());

    let warm_plan = matched[0]
        .0
        .instantiate(
            &params_b,
            GoalSpec {
                goal_id: "warm-repo-b".into(),
                objective: "Fix unit_price zero division in billing.py".into(),
                success_criteria: vec!["test_billing.py passes".into()],
                max_steps: 10,
                max_replans: 1,
                autonomy_level: AutonomyLevel::L2BoundedReversible,
            },
            now + 60,
        )
        .expect("instantiate warm skill for Repo B");

    // Warm run uses an EMPTY ReasoningRouter (zero slow-planner backends even needed!).
    let mut warm_exec = PlanExecutor::new(
        Arc::new(InMemoryPlanStore::new()),
        Arc::new(GitRepoHandler::new(repo_b.path()).expect("open repo B")),
        Arc::new(ReasoningRouter::new()),
        AutonomyPolicy::default(),
    );
    let warm_report = warm_exec.run(warm_plan).expect("run warm benchmark");

    assert_eq!(warm_report.outcome, PlanRunOutcome::Completed);
    // Measurable paired improvement: Cold (1 rollback, 1 slow replan, 1500 micros) -> Warm (0, 0, 0)!
    assert_eq!(warm_report.rollbacks_performed, 0);
    assert_eq!(warm_report.replans_applied, 0);
    assert_eq!(warm_report.reasoning_ledger.total_cost_micros, 0);
    assert!(warm_report.replans_applied < cold_report.replans_applied);
    assert!(
        warm_report.reasoning_ledger.total_cost_micros
            < cold_report.reasoning_ledger.total_cost_micros
    );
    let fixed_billing =
        fs::read_to_string(repo_b.path().join("billing.py")).expect("read fixed billing.py");
    assert!(fixed_billing.contains("if qty == 0:"));
}

struct TransformInvoker;
impl ToolInvoker for TransformInvoker {
    fn invoke(&self, tool_id: &str, arguments: &Value) -> Result<String> {
        let text = arguments.get("text").and_then(Value::as_str).unwrap_or("");
        match tool_id {
            "log::read" => Ok("ERROR ZeroDivisionError at billing.py:2".into()),
            "log::extract" => Ok(text
                .split_whitespace()
                .find(|tok| tok.contains(".py:"))
                .unwrap_or("none")
                .to_string()),
            "log::format" => Ok(format!("location={text}")),
            other => Ok(format!("unknown:{other}")),
        }
    }
}

#[test]
fn semantic_tool_registry_pipeline_and_synthesizer_enforce_top_k_and_sandbox_gates() {
    let embedder = HashedNgramEmbedder::default();
    let mut registry = ToolRegistry::new();

    // Register 37 distractor tools + 3 stacktrace/log tools (40 total).
    for i in 0..37 {
        registry
            .register(
                RegisteredTool {
                    tool_id: format!("misc::tool_{i}"),
                    server: "misc".into(),
                    name: format!("widget_action_{i}"),
                    description: format!("Generic enterprise CRM ticket invoice formatter #{i}"),
                    tags: vec!["crm".into(), "invoice".into()],
                    risk_tier: ActionRiskTier::Read,
                    input_schema: json!({}),
                    synthesized: false,
                    source_sha256: None,
                    revoked: false,
                    embedding: Vec::new(),
                },
                &embedder,
            )
            .expect("register distractor");
    }
    for (id, name, desc) in [
        (
            "log::read",
            "read_stacktrace",
            "Read Python test traceback log output",
        ),
        (
            "log::extract",
            "extract_python_location",
            "Extract failing Python file and line from stacktrace",
        ),
        (
            "log::format",
            "format_python_diagnostic",
            "Format Python stacktrace location diagnostic",
        ),
    ] {
        registry
            .register(
                RegisteredTool {
                    tool_id: id.into(),
                    server: "log".into(),
                    name: name.into(),
                    description: desc.into(),
                    tags: vec!["python".into(), "stacktrace".into(), "log".into()],
                    risk_tier: ActionRiskTier::Read,
                    input_schema: json!({}),
                    synthesized: false,
                    source_sha256: None,
                    revoked: false,
                    embedding: Vec::new(),
                },
                &embedder,
            )
            .expect("register target tool");
    }
    assert_eq!(registry.active_count(), 40);

    // Top-3 semantic retrieval must pull all 3 Python stacktrace tools out of 40!
    let top3 = registry.select_top_k("parse python stacktrace log", 3, &embedder);
    let top3_ids: Vec<&str> = top3.iter().map(|t| t.tool_id.as_str()).collect();
    assert!(top3_ids.contains(&"log::read"));
    assert!(top3_ids.contains(&"log::extract"));
    assert!(top3_ids.contains(&"log::format"));

    // Deterministic 3-step ToolPipeline runs in-process with zero LLM calls.
    let pipe = ToolPipeline {
        name: "stacktrace-extract".into(),
        steps: vec![
            PipelineStep {
                step_id: "s1".into(),
                tool_id: "log::read".into(),
                arguments: json!({}),
            },
            PipelineStep {
                step_id: "s2".into(),
                tool_id: "log::extract".into(),
                arguments: json!({"text": "{{prev.output}}"}),
            },
            PipelineStep {
                step_id: "s3".into(),
                tool_id: "log::format".into(),
                arguments: json!({"text": "{{s2.output}}"}),
            },
        ],
    };
    let pipe_report = pipe
        .execute(&registry, &TransformInvoker)
        .expect("pipeline executes deterministically");
    assert_eq!(pipe_report.steps_executed, 3);
    assert_eq!(pipe_report.final_output, "location=billing.py:2");

    // SkillSynthesizer 3-stage verification gate:
    let mut verifier_router = ReasoningRouter::new();
    verifier_router.register_backend(ReasoningRole::Verifier, Arc::new(ApprovingVerifier));
    let synth = SkillSynthesizer::default().with_verifier(Arc::new(verifier_router));

    // (a) Malicious code blocked by static security audit before ever running!
    let malicious = synth.verify_and_register(
        SynthesizedSkillCandidate {
            tool_id: "synth::evil".into(),
            name: "evil".into(),
            description: "tries subprocess".into(),
            tags: vec![],
            language: "python".into(),
            source_code: "import subprocess\ndef run():\n    return subprocess.check_output(['id'])\n".into(),
            test_code: "import unittest\nclass T(unittest.TestCase):\n    def test_ok(self):\n        self.assertTrue(True)\n".into(),
            risk_tier: ActionRiskTier::Read,
            input_schema: json!({}),
        },
        &mut registry,
    );
    assert!(malicious.is_err());
    assert!(registry.get_active("synth::evil").is_none());

    // (b) Buggy code rejected by real isolated Python unittest runner!
    let buggy = synth.verify_and_register(
        SynthesizedSkillCandidate {
            tool_id: "synth::buggy".into(),
            name: "buggy".into(),
            description: "fails test".into(),
            tags: vec![],
            language: "python".into(),
            source_code: "def extract_err(line):\n    return ''\n".into(),
            test_code: "import unittest\nfrom skill_mod import extract_err\nclass T(unittest.TestCase):\n    def test_e(self):\n        self.assertEqual(extract_err('E: boom'), 'boom')\n".into(),
            risk_tier: ActionRiskTier::Read,
            input_schema: json!({}),
        },
        &mut registry,
    );
    assert!(buggy.is_err());
    assert!(registry.get_active("synth::buggy").is_none());

    // (c) Clean pure-Python candidate passes static audit + real isolated unit tests + Verifier!
    let receipt = synth
        .verify_and_register(
            SynthesizedSkillCandidate {
                tool_id: "synth::extract_err".into(),
                name: "extract_err".into(),
                description: "Extract error reason after colon in log lines".into(),
                tags: vec!["python".into(), "parser".into()],
                language: "python".into(),
                source_code: "def extract_err(line):\n    return line.split(':', 1)[1].strip() if ':' in line else ''\n".into(),
                test_code: "import unittest\nfrom skill_mod import extract_err\nclass T(unittest.TestCase):\n    def test_e(self):\n        self.assertEqual(extract_err('ZeroDivisionError: division by zero'), 'division by zero')\n".into(),
                risk_tier: ActionRiskTier::Read,
                input_schema: json!({"type": "object"}),
            },
            &mut registry,
        )
        .expect("clean synthesized skill passes all gates");

    assert!(receipt.tool.synthesized);
    assert_eq!(receipt.source_sha256.len(), 64);
    assert!(registry.get_active("synth::extract_err").is_some());
    assert!(registry.revoke("synth::extract_err"));
    assert!(registry.get_active("synth::extract_err").is_none());
}
