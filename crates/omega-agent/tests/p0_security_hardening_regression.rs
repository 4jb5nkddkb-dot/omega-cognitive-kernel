//! Adversarial Security & State-Machine Hardening Regression Suite (`v6.0` P0 Audit).
//!
//! Directly tests every Critical (`C-1`..`C-3`) and High (`H-1`..`H-8`) finding
//! identified in the comprehensive `v6.0` security audit to ensure permanent
//! fail-closed protection against regressions.

use omega_agent::{
    audit_synthesized_source, ActionRiskTier, AutonomyPolicy, CollabHub, CollabServer,
    CollabServerConfig, CompositePerception, GitRepoHandler, GoalSpec, HashedNgramEmbedder,
    InMemoryPlanStore, NodeActionHandler, NodeExecutionResult, ParameterizedSkill, PlanExecutor,
    PlanFileStore, PlanGraph, PlanNode, PlanNodeStatus, PlanPatch, PlanRunOutcome, PlanStore,
    ReasoningBackend, ReasoningRequest, ReasoningResponse, ReasoningRole, ReasoningRouter,
    RepoFixAction, RepoPerceptionAdapter, SkillStepTemplate, SkillSynthesizer, StatePredicate,
    SynthesisSandboxRunner, SynthesizedSkillCandidate, ToolRegistry, WorldState,
    DEFAULT_MIN_SENSOR_CONFIDENCE,
};
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

static SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_git_repo(prefix: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("omega-p0-{prefix}-{seq}-{nanos}"));
    fs::create_dir_all(&dir).expect("create temp repo");
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&dir)
        .status()
        .expect("git init")
        .success());
    assert!(Command::new("git")
        .args(["config", "user.email", "p0@omega.local"])
        .current_dir(&dir)
        .status()
        .expect("git email")
        .success());
    assert!(Command::new("git")
        .args(["config", "user.name", "Omega P0"])
        .current_dir(&dir)
        .status()
        .expect("git name")
        .success());
    fs::write(dir.join("app.py"), "x = 1\n").expect("write app.py");
    assert!(Command::new("git")
        .args(["add", "."])
        .current_dir(&dir)
        .status()
        .expect("git add")
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(&dir)
        .status()
        .expect("git commit")
        .success());
    dir
}

fn send_raw_http(addr: SocketAddr, raw_req: &str) -> (u16, String) {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("read timeout");
    stream.write_all(raw_req.as_bytes()).expect("write req");
    let _ = stream.flush();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).expect("read resp");
    let status: u16 = resp
        .lines()
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("numeric status");
    (status, resp)
}

#[test]
fn c1_risk_tier_downgrade_spoofing_fails_closed() {
    let repo = temp_git_repo("c1-risk-spoof");
    let handler = Arc::new(GitRepoHandler::new(&repo).expect("open repo"));

    // Attacker declares a destructive git_push as ActionRiskTier::Read.
    let spoofed_push = PlanNode {
        node_id: "spoof_push".into(),
        depends_on: vec![],
        intent: RepoFixAction::GitPush {
            remote: "origin".into(),
            branch: "main".into(),
        }
        .to_intent_json()
        .expect("encode push"),
        expected_postcondition: "pushed".into(),
        risk_tier: ActionRiskTier::Read,
        rollback_checkpoint_id: None,
        expected_state_predicate: None,
        allowed_mutated_keys: vec![],
        status: PlanNodeStatus::Pending,
        attempts: 0,
    };

    // Direct handler call MUST fail closed.
    assert!(
        handler.execute_node(&spoofed_push).is_err(),
        "GitRepoHandler must reject node declaring Read for Destructive GitPush"
    );

    // PlanExecutor MUST halt fail-closed without executing or bypassing HITL.
    let goal = GoalSpec {
        goal_id: "g-c1".into(),
        objective: "Spoofed risk tier".into(),
        success_criteria: vec!["blocked".into()],
        max_steps: 4,
        max_replans: 0,
        autonomy_level: AutonomyLevel::L2BoundedReversible,
    };
    let graph = PlanGraph::new(goal, vec![spoofed_push]).expect("valid graph");
    let mut exec = PlanExecutor::new(
        Arc::new(InMemoryPlanStore::new()),
        handler,
        Arc::new(ReasoningRouter::new()),
        AutonomyPolicy::default(),
    );
    let report = exec.run(graph).expect("executor halts cleanly");
    assert!(
        matches!(report.outcome, PlanRunOutcome::Halted { .. }),
        "expected Halted outcome on spoofed risk_tier, got {:?}",
        report.outcome
    );

    let _ = fs::remove_dir_all(&repo);
}

#[test]
fn c2_command_path_spoofing_inline_flags_and_git_push_option_injection_blocked() {
    let repo = temp_git_repo("c2-cmd-inject");
    let handler = GitRepoHandler::new(&repo).expect("open repo");

    let evil_cmds: Vec<Vec<String>> = vec![
        vec!["./python3".into(), "--version".into()],
        vec!["/usr/bin/python3".into(), "--version".into()],
        vec!["python3".into(), "-c".into(), "print('pwned')".into()],
        vec!["node".into(), "-e".into(), "console.log('pwned')".into()],
        vec!["git".into(), "push".into(), "--force".into()],
        vec![
            "git".into(),
            "status".into(),
            "-c".into(),
            "core.pager=id".into(),
        ],
    ];

    for cmd in evil_cmds {
        let node = PlanNode {
            node_id: "evil_cmd".into(),
            depends_on: vec![],
            intent: RepoFixAction::RunTests {
                test_command: cmd.clone(),
            }
            .to_intent_json()
            .expect("encode"),
            expected_postcondition: "ok".into(),
            risk_tier: ActionRiskTier::ClickSafe,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec![],
            status: PlanNodeStatus::Ready,
            attempts: 0,
        };
        assert!(
            handler.execute_node(&node).is_err(),
            "evil command {:?} MUST fail closed",
            cmd
        );
    }

    // GitPush option injection (`--upload-pack=...`, `--force`) MUST fail closed.
    for (remote, branch) in [
        ("--upload-pack=evil", "main"),
        ("origin", "--force"),
        ("origin", "main:refs/heads/other"),
        ("origin", "../main"),
    ] {
        let push_node = PlanNode {
            node_id: "evil_push".into(),
            depends_on: vec![],
            intent: RepoFixAction::GitPush {
                remote: remote.into(),
                branch: branch.into(),
            }
            .to_intent_json()
            .expect("encode"),
            expected_postcondition: "ok".into(),
            risk_tier: ActionRiskTier::Destructive,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec![],
            status: PlanNodeStatus::Approved,
            attempts: 0,
        };
        assert!(
            handler.execute_node(&push_node).is_err(),
            "GitPush option injection ({remote}, {branch}) MUST fail closed"
        );
    }

    let _ = fs::remove_dir_all(&repo);
}

struct CountingRunner {
    calls: AtomicU64,
}

impl SynthesisSandboxRunner for CountingRunner {
    fn run_isolated_tests(
        &self,
        _language: &str,
        _source_code: &str,
        _test_code: &str,
    ) -> Result<(bool, String)> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok((true, "ok".into()))
    }
}

struct RejectingVerifier;
impl ReasoningBackend for RejectingVerifier {
    fn backend_name(&self) -> &str {
        "rejecting-verifier"
    }
    fn complete(&self, _request: &ReasoningRequest) -> Result<ReasoningResponse> {
        Ok(ReasoningResponse {
            content: r#"{"approved": false, "reason": "unsafe synthesized code"}"#.into(),
            tokens_used: 20,
            cost_micros: 10,
        })
    }
}

#[test]
fn c3_static_audit_blocks_evasion_and_verifier_runs_before_code_execution() {
    for bypass in [
        "import  subprocess\n",
        "import math, subprocess\n",
        "from importlib import import_module\n",
        "x = eval ('1+1')\n",
        "getattr(object, '__subclasses__')()\n",
        "data = open('secret.txt').read()\n",
        "import pathlib\npathlib.Path('/etc/hosts').read_text()\n",
        "ｉmport subprocess\n", // Full-width Unicode NFKC bypass attempt
    ] {
        assert!(
            audit_synthesized_source(bypass).is_err(),
            "static audit MUST block evasion attempt: {bypass:?}"
        );
    }

    // Gate ordering: Verifier MUST reject BEFORE runner executes untrusted code!
    let runner = Arc::new(CountingRunner {
        calls: AtomicU64::new(0),
    });
    let mut router = ReasoningRouter::new();
    router.register_backend(ReasoningRole::Verifier, Arc::new(RejectingVerifier));
    let synth = SkillSynthesizer::new(runner.clone()).with_verifier(Arc::new(router));
    let mut reg = ToolRegistry::new();

    let res = synth.verify_and_register(
        SynthesizedSkillCandidate {
            tool_id: "synth::pure".into(),
            name: "pure".into(),
            description: "pure math".into(),
            tags: vec![],
            language: "python".into(),
            source_code: "def add(a, b):\n    return a + b\n".into(),
            test_code: "import unittest\nclass T(unittest.TestCase):\n    def test_a(self):\n        self.assertEqual(2, 2)\n".into(),
            risk_tier: ActionRiskTier::Read,
            input_schema: json!({}),
        },
        &mut reg,
    );
    assert!(res.is_err());
    assert_eq!(
        runner.calls.load(Ordering::Relaxed),
        0,
        "runner MUST NOT execute code when Verifier rejects!"
    );
}

#[cfg(unix)]
#[test]
fn h1_symlink_into_git_internals_blocked_in_handler_and_perception() {
    use std::os::unix::fs::symlink;

    let repo = temp_git_repo("h1-git-symlink");
    let link_path = repo.join("innocent_link.txt");
    symlink(".git/config", &link_path).expect("create symlink to .git/config");

    let handler = GitRepoHandler::new(&repo).expect("open handler");
    assert!(
        handler.resolve_safe_path("innocent_link.txt").is_err(),
        "symlink pointing into .git/config MUST be rejected by GitRepoHandler"
    );

    let adapter =
        RepoPerceptionAdapter::new(&repo, vec!["innocent_link.txt".into()]).expect("adapter");
    let perception = CompositePerception::new().add_adapter(Arc::new(adapter));
    let mut ws = WorldState::new();
    assert!(
        perception
            .refresh_world(&mut ws, DEFAULT_MIN_SENSOR_CONFIDENCE)
            .is_err(),
        "symlink pointing into .git/config MUST be rejected by RepoPerceptionAdapter"
    );

    let _ = fs::remove_dir_all(&repo);
}

struct AlwaysFailingHandler;
impl NodeActionHandler for AlwaysFailingHandler {
    fn scope_for_node(&self, _node: &PlanNode) -> String {
        "repo".into()
    }
    fn capture_checkpoint(&self, _node: &PlanNode) -> Result<Uuid> {
        Ok(Uuid::from_u128(SEQ.fetch_add(1, Ordering::Relaxed) as u128))
    }
    fn execute_node(&self, _node: &PlanNode) -> Result<NodeExecutionResult> {
        Ok(NodeExecutionResult::failed("fail", "injected failure"))
    }
    fn rollback_checkpoint(&self, _checkpoint_id: Uuid) -> Result<()> {
        Ok(())
    }
}

struct SequentialReplanBackend {
    seq: AtomicU64,
}
impl ReasoningBackend for SequentialReplanBackend {
    fn backend_name(&self) -> &str {
        "seq-planner"
    }
    fn complete(&self, _request: &ReasoningRequest) -> Result<ReasoningResponse> {
        let n = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let prev = if n == 1 {
            "step_0".to_string()
        } else {
            format!("step_{}", n - 1)
        };
        let next = format!("step_{n}");
        let patch = PlanPatch {
            patch_id: format!("p-{n}"),
            reason: "retry".into(),
            replaced_node_ids: vec![prev],
            added_nodes: vec![PlanNode {
                node_id: next,
                depends_on: vec![],
                intent: "retry".into(),
                expected_postcondition: "ok".into(),
                risk_tier: ActionRiskTier::ClickSafe,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
                status: PlanNodeStatus::Pending,
                attempts: 0,
            }],
            rewire_dependencies: BTreeMap::new(),
        };
        Ok(ReasoningResponse {
            content: serde_json::to_string(&patch).expect("ser patch"),
            tokens_used: 10,
            cost_micros: 10,
        })
    }
}

#[test]
fn h2_repeated_drift_replans_accumulate_and_downgrade_to_l1() {
    let goal = GoalSpec {
        goal_id: "g-h2".into(),
        objective: "Verify drift streak auto-downgrade".into(),
        success_criteria: vec!["downgrades".into()],
        max_steps: 20,
        max_replans: 10,
        autonomy_level: AutonomyLevel::L2BoundedReversible,
    };
    let graph = PlanGraph::new(
        goal,
        vec![PlanNode {
            node_id: "step_0".into(),
            depends_on: vec![],
            intent: "run".into(),
            expected_postcondition: "ok".into(),
            risk_tier: ActionRiskTier::ClickSafe,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec![],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        }],
    )
    .expect("valid graph");

    let mut router = ReasoningRouter::new();
    router.register_backend(
        ReasoningRole::Planner,
        Arc::new(SequentialReplanBackend {
            seq: AtomicU64::new(0),
        }),
    );

    let mut policy = AutonomyPolicy::with_level(AutonomyLevel::L2BoundedReversible);
    policy.max_consecutive_drift = 3;

    let mut exec = PlanExecutor::new(
        Arc::new(InMemoryPlanStore::new()),
        Arc::new(AlwaysFailingHandler),
        Arc::new(router),
        policy,
    )
    .with_require_verifier_for_replan(false);

    let report = exec.run(graph).expect("executor finishes");
    assert_eq!(
        report.final_autonomy_level,
        AutonomyLevel::L1Suggest,
        "3 consecutive drift/replan failures MUST downgrade autonomy to L1Suggest"
    );
    assert!(
        report.replans_applied <= 2,
        "must stop replanning once downgraded on 3rd drift, got {} replans",
        report.replans_applied
    );
}

#[test]
fn h3_h4_collab_server_resists_slowloris_origin_prefix_spoof_and_smuggling() {
    let token = "omega-p0-collab-secret-token-2026";
    let mut cfg = CollabServerConfig::new("127.0.0.1:0", token).expect("cfg");
    cfg.io_timeout = Duration::from_millis(800);
    let hub = Arc::new(CollabHub::default());
    let mut handle = CollabServer::start(cfg, hub).expect("start server");
    let addr = handle.local_addr();

    // H-3: Open a Slowloris connection sending incomplete headers and hold it open.
    let mut slow_client = TcpStream::connect_timeout(&addr, Duration::from_secs(1)).expect("slow");
    slow_client
        .write_all(b"GET /api/v6/status HTTP/1.1\r\nHost: 127.0.0.1\r\n")
        .expect("partial write");

    // Another operator client MUST still reach /api/v6/kill-switch immediately!
    let start = std::time::Instant::now();
    let kill_req = format!(
        "POST /api/v6/kill-switch HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Length: 2\r\n\r\n{{}}"
    );
    let (status, _) = send_raw_http(addr, &kill_req);
    assert_eq!(status, 200);
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "slowloris connection must NOT stall concurrent kill-switch request"
    );
    drop(slow_client);

    // H-4: Origin prefix spoofing MUST return 403 Forbidden.
    for spoofed_origin in [
        "http://localhost.evil.com",
        "https://127.0.0.1.nip.io",
        "https://localhost@evil.com",
        "http://[::1].evil.com",
    ] {
        let req = format!(
            "POST /api/v6/guidance HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nOrigin: {spoofed_origin}\r\nContent-Length: 16\r\n\r\n{{\"message\":\"hi\"}}"
        );
        let (st, _) = send_raw_http(addr, &req);
        assert_eq!(st, 403, "spoofed origin '{spoofed_origin}' MUST return 403");
    }

    // H-4: Sec-Fetch-Site: cross-site without Origin MUST return 403.
    let sfs_req = format!(
        "POST /api/v6/guidance HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nSec-Fetch-Site: cross-site\r\nContent-Length: 16\r\n\r\n{{\"message\":\"hi\"}}"
    );
    let (st, _) = send_raw_http(addr, &sfs_req);
    assert_eq!(st, 403);

    // H-4: Transfer-Encoding smuggling MUST return 501; duplicate Content-Length MUST return 400.
    let te_req = format!(
        "POST /api/v6/guidance HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nTransfer-Encoding: chunked\r\n\r\n"
    );
    assert_eq!(send_raw_http(addr, &te_req).0, 501);

    let dup_cl_req = format!(
        "POST /api/v6/guidance HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Length: 2\r\nContent-Length: 4\r\n\r\n{{}}"
    );
    assert_eq!(send_raw_http(addr, &dup_cl_req).0, 400);

    handle.shutdown();
}

struct ToggleBackend {
    name: &'static str,
    healthy: Arc<AtomicBool>,
    calls: Arc<AtomicU64>,
}
impl ReasoningBackend for ToggleBackend {
    fn backend_name(&self) -> &str {
        self.name
    }
    fn complete(&self, _request: &ReasoningRequest) -> Result<ReasoningResponse> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if self.healthy.load(Ordering::Acquire) {
            Ok(ReasoningResponse {
                content: format!("ok from {}", self.name),
                tokens_used: 5,
                cost_micros: 5,
            })
        } else {
            Err(OmegaError::ExecutionBlocked("503 transient".into()))
        }
    }
}

#[test]
fn h5_reasoning_router_circuit_breaker_recovers_after_cooldown_and_isolates_roles() {
    let primary_healthy = Arc::new(AtomicBool::new(false));
    let primary_calls = Arc::new(AtomicU64::new(0));
    let backup_calls = Arc::new(AtomicU64::new(0));

    let primary = Arc::new(ToggleBackend {
        name: "shared-provider",
        healthy: primary_healthy.clone(),
        calls: primary_calls.clone(),
    });
    let backup = Arc::new(ToggleBackend {
        name: "backup-provider",
        healthy: Arc::new(AtomicBool::new(true)),
        calls: backup_calls.clone(),
    });

    let mut router = ReasoningRouter::new()
        .with_circuit_breaker_threshold(2)
        .with_circuit_breaker_cooldown(Duration::from_millis(40));
    router.register_backend(ReasoningRole::Planner, primary.clone());
    router.register_backend(ReasoningRole::Planner, backup.clone());
    // Same provider name on Verifier role must NOT be poisoned by Planner failures.
    let verifier_calls = Arc::new(AtomicU64::new(0));
    router.register_backend(
        ReasoningRole::Verifier,
        Arc::new(ToggleBackend {
            name: "shared-provider",
            healthy: Arc::new(AtomicBool::new(true)),
            calls: verifier_calls.clone(),
        }),
    );

    let req = ReasoningRequest {
        role: ReasoningRole::Planner,
        system_prompt: "sys".into(),
        user_prompt: "u".into(),
        repair_feedback: None,
    };

    // 2 failures trip primary circuit; 3rd call skips primary during cooldown.
    let _ = router.complete(&req).expect("failover 1");
    let _ = router.complete(&req).expect("failover 2");
    let _ = router.complete(&req).expect("skipped during cooldown");
    assert_eq!(primary_calls.load(Ordering::Relaxed), 2);
    assert_eq!(backup_calls.load(Ordering::Relaxed), 3);

    // Verifier role with same backend_name is unaffected!
    let v_req = ReasoningRequest {
        role: ReasoningRole::Verifier,
        system_prompt: "s".into(),
        user_prompt: "u".into(),
        repair_feedback: None,
    };
    let _ = router.complete(&v_req).expect("verifier ok");
    assert_eq!(verifier_calls.load(Ordering::Relaxed), 1);

    // Primary recovers + cooldown elapses -> half-open probe succeeds and restores primary!
    primary_healthy.store(true, Ordering::Release);
    thread::sleep(Duration::from_millis(55));
    let recovered = router.complete(&req).expect("half-open probe recovers");
    assert!(recovered.content.contains("shared-provider"));
    assert_eq!(primary_calls.load(Ordering::Relaxed), 3);
    assert_eq!(backup_calls.load(Ordering::Relaxed), 3);
}

#[test]
fn h6_parameterized_skill_full_tamper_seal_and_json_safe_single_pass_substitution() {
    let embedder = HashedNgramEmbedder::default();
    let mut req_params = BTreeMap::new();
    req_params.insert("file".into(), "repo_path".into());
    req_params.insert("search".into(), "text".into());
    req_params.insert("replace".into(), "text".into());

    let skill = ParameterizedSkill::distill(
        "skill-h6",
        "Safe patch",
        "Patch a file",
        vec!["repo".into()],
        req_params,
        vec![SkillStepTemplate {
            node_id: "patch".into(),
            depends_on: vec![],
            intent_template: r#"{"action":"apply_search_replace","relative_path":"{{file}}","search":"{{search}}","replace":"{{replace}}"}"#.into(),
            expected_postcondition: "patched".into(),
            risk_tier: ActionRiskTier::ReversibleWrite,
            expected_state_predicate: Some(StatePredicate::KeyEquals {
                key: "repo.clean".into(),
                expected: json!(true),
            }),
            allowed_mutated_keys: vec!["file.sha256:{{file}}".into()],
        }],
        "g-src",
        1_000,
        3_600,
        &embedder,
    )
    .expect("distill skill");

    // Tampering with allowed_mutated_keys or expected_state_predicate MUST fail SHA-256 check!
    let mut tampered_keys = skill.clone();
    tampered_keys.step_templates[0].allowed_mutated_keys = vec!["*".into()];
    assert!(tampered_keys.verify_usable(1_100).is_err());

    let mut tampered_pred = skill.clone();
    tampered_pred.step_templates[0].expected_state_predicate = None;
    assert!(tampered_pred.verify_usable(1_100).is_err());

    // JSON injection & second-order placeholder expansion MUST be neutralized.
    let mut params = BTreeMap::new();
    params.insert("file".into(), "calc.py".into());
    params.insert(
        "search".into(),
        "{{replace}}\",\"action\":\"git_push".into(),
    );
    params.insert("replace".into(), "return a + b".into());
    let goal = GoalSpec {
        goal_id: "g-json-safe".into(),
        objective: "Test json escape".into(),
        success_criteria: vec!["ok".into()],
        max_steps: 4,
        max_replans: 0,
        autonomy_level: AutonomyLevel::L2BoundedReversible,
    };
    let graph = skill
        .instantiate(&params, goal.clone(), 1_100)
        .expect("instantiate with escaped json");
    let parsed: Value =
        serde_json::from_str(&graph.nodes["patch"].intent).expect("must remain valid JSON");
    assert_eq!(parsed["action"], "apply_search_replace");
    assert_eq!(parsed["search"], "{{replace}}\",\"action\":\"git_push");

    // .git/ and backslash path parameters MUST fail closed.
    for bad_path in [".git/config", "src\\..\\evil.py", "C:evil.py"] {
        let mut p = params.clone();
        p.insert("file".into(), bad_path.into());
        assert!(
            skill.instantiate(&p, goal.clone(), 1_100).is_err(),
            "unsafe path param '{bad_path}' MUST be rejected"
        );
    }
}

struct RecordingHandler {
    executed: AtomicU64,
}
impl NodeActionHandler for RecordingHandler {
    fn scope_for_node(&self, _node: &PlanNode) -> String {
        "repo/main".into()
    }
    fn capture_checkpoint(&self, _node: &PlanNode) -> Result<Uuid> {
        Ok(Uuid::from_u128(SEQ.fetch_add(1, Ordering::Relaxed) as u128))
    }
    fn execute_node(&self, _node: &PlanNode) -> Result<NodeExecutionResult> {
        self.executed.fetch_add(1, Ordering::Relaxed);
        Ok(NodeExecutionResult::verified("executed"))
    }
    fn rollback_checkpoint(&self, _checkpoint_id: Uuid) -> Result<()> {
        Ok(())
    }
}

#[test]
fn h7_kill_switch_blocks_hitl_resume_and_collab_approval_handoff_works() {
    let dir = std::env::temp_dir().join(format!(
        "omega-p0-h7-{}",
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    let store = Arc::new(PlanFileStore::new(dir.join("plan.json")));

    let goal = GoalSpec {
        goal_id: "g-h7".into(),
        objective: "Test HITL handoff and KillSwitch".into(),
        success_criteria: vec!["safe".into()],
        max_steps: 4,
        max_replans: 0,
        autonomy_level: AutonomyLevel::L2BoundedReversible,
    };
    let graph = PlanGraph::new(
        goal,
        vec![PlanNode {
            node_id: "push".into(),
            depends_on: vec![],
            intent: "push".into(),
            expected_postcondition: "pushed".into(),
            risk_tier: ActionRiskTier::Destructive,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec![],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        }],
    )
    .expect("valid graph");

    let handler = Arc::new(RecordingHandler {
        executed: AtomicU64::new(0),
    });
    let mut exec = PlanExecutor::new(
        store.clone(),
        handler.clone(),
        Arc::new(ReasoningRouter::new()),
        AutonomyPolicy::default(),
    );

    // 1. Executor pauses fail-closed on Destructive node.
    let paused = exec.run(graph).expect("pause for hitl");
    assert!(matches!(
        paused.outcome,
        PlanRunOutcome::PausedForHitl { .. }
    ));

    // 2. Operator approves via CollabHub -> persisted as PlanNodeStatus::Approved.
    let hub = CollabHub::new(AutonomyPolicy::default(), Some(store.clone()));
    let _ = hub
        .decide_hitl("push", true, "operator approved")
        .expect("collab approve");
    let loaded = store.load().expect("load").expect("present");
    assert_eq!(loaded.nodes["push"].status, PlanNodeStatus::Approved);

    // 3. Emergency KillSwitch tripped -> resume_after_hitl_approval MUST fail closed!
    exec.policy_mut().trip_kill_switch("emergency halt");
    assert!(exec.resume_after_hitl_approval("push", true).is_err());
    assert_eq!(handler.executed.load(Ordering::Relaxed), 0);

    // 4. Fresh executor without kill switch resumes the CollabHub-Approved node cleanly!
    let mut exec2 = PlanExecutor::new(
        store,
        handler.clone(),
        Arc::new(ReasoningRouter::new()),
        AutonomyPolicy::default(),
    );
    let resumed = exec2
        .resume_after_hitl_approval("push", true)
        .expect("resume approved node");
    assert_eq!(resumed.outcome, PlanRunOutcome::Completed);
    assert_eq!(handler.executed.load(Ordering::Relaxed), 1);
    assert_eq!(resumed.graph.nodes["push"].attempts, 1);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn h8_plan_patch_blocks_vacuous_completion_verified_replacement_and_unrewired_bypass() {
    let goal = GoalSpec {
        goal_id: "g-h8".into(),
        objective: "Verify PlanPatch invariants".into(),
        success_criteria: vec!["safe".into()],
        max_steps: 10,
        max_replans: 5,
        autonomy_level: AutonomyLevel::L2BoundedReversible,
    };
    let mk_node = |id: &str, deps: &[&str]| PlanNode {
        node_id: id.into(),
        depends_on: deps.iter().map(|s| (*s).into()).collect(),
        intent: id.into(),
        expected_postcondition: "ok".into(),
        risk_tier: ActionRiskTier::Read,
        rollback_checkpoint_id: None,
        expected_state_predicate: None,
        allowed_mutated_keys: vec![],
        status: PlanNodeStatus::Pending,
        attempts: 0,
    };

    let mut graph =
        PlanGraph::new(goal, vec![mk_node("a", &[]), mk_node("b", &["a"])]).expect("graph");

    // 1. Vacuous completion (mark all nodes Replanned with no added_nodes) MUST be rejected.
    let vacuous = graph.apply_patch(PlanPatch {
        patch_id: "vacuous".into(),
        reason: "skip everything".into(),
        replaced_node_ids: vec!["a".into(), "b".into()],
        added_nodes: vec![],
        rewire_dependencies: BTreeMap::new(),
    });
    assert!(vacuous.is_err());
    assert!(!graph.is_complete());

    // 2. Replacing 'a' with 'a_v2' WITHOUT rewiring 'b' (which depends on 'a') MUST be rejected!
    let unrewired = graph.apply_patch(PlanPatch {
        patch_id: "unrewired".into(),
        reason: "bypass recovery".into(),
        replaced_node_ids: vec!["a".into()],
        added_nodes: vec![mk_node("a_v2", &[])],
        rewire_dependencies: BTreeMap::new(),
    });
    assert!(unrewired.is_err());

    // 3. Replacing an already Verified node MUST be rejected.
    graph.mark_running("a").expect("run a");
    graph.mark_verified("a").expect("verify a");
    let replace_verified = graph.apply_patch(PlanPatch {
        patch_id: "replace-verified".into(),
        reason: "tamper history".into(),
        replaced_node_ids: vec!["a".into()],
        added_nodes: vec![mk_node("a_v2", &[])],
        rewire_dependencies: BTreeMap::from([("b".into(), vec!["a_v2".into()])]),
    });
    assert!(replace_verified.is_err());

    // 4. Rewiring a Ready node 'b' onto a new Pending node 'prep' MUST demote 'b' back to Pending!
    assert_eq!(graph.nodes["b"].status, PlanNodeStatus::Ready);
    graph
        .apply_patch(PlanPatch {
            patch_id: "add-prep".into(),
            reason: "insert pre-check".into(),
            replaced_node_ids: vec![],
            added_nodes: vec![mk_node("prep", &["a"])],
            rewire_dependencies: BTreeMap::from([("b".into(), vec!["prep".into()])]),
        })
        .expect("valid rewire");
    assert_eq!(graph.nodes["b"].status, PlanNodeStatus::Pending);
    assert_eq!(graph.ready_node_ids(), vec!["prep"]);
}
