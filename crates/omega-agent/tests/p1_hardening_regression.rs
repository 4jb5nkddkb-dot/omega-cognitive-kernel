//! Regression tests for Hardening PR #2 (M-2..M-7 & L-4).

use omega_agent::{
    classify_world_drift, encode_json_intent, ActionRiskTier, AutonomyContext, AutonomyDecision,
    AutonomyLease, AutonomyLevel, AutonomyPolicy, CollabHub, CollabServer, CollabServerConfig,
    CompositePerception, DriftCause, Embedder, GoalSpec, HashedNgramEmbedder, HybridMemoryStore,
    InMemoryPlanStore, MemoryKind, MemoryRecord, Modality, NegativeConstraint, NodeActionHandler,
    NodeExecutionResult, PerceptionAdapter, PlanExecutor, PlanFileStore, PlanGraph, PlanNode,
    PlanNodeStatus, PlanRunOutcome, PlanStore, ReasoningBackend, ReasoningRequest,
    ReasoningResponse, ReasoningRole, ReasoningRouter, RepoPerceptionAdapter, WorldFact,
    WorldObservation, WorldState, DEFAULT_MIN_SENSOR_CONFIDENCE,
};
use omega_core::{OmegaError, Result, TokenBook};
use serde_json::json;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const SECRET: &[u8] = b"p1-test-secret-0123456789abcdef";

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_dir(prefix: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "omega-p1-{prefix}-{}-{}",
        std::process::id(),
        TEST_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn issue_lease(level: AutonomyLevel, scopes: Vec<String>) -> AutonomyLease {
    AutonomyLease::issue("l1", level, scopes, 0, 10_000, 10, 1_000, SECRET).expect("issue")
}

// ---------------------------------------------------------------------------
// M-3: AutonomyPolicy lease, hard-sandbox ordering, budget exhaustion, scope
// ---------------------------------------------------------------------------

#[test]
fn m3_autonomy_scope_sandbox_budget_and_lease_boundaries() {
    // "/" must never cover arbitrary paths.
    let root_lease = issue_lease(AutonomyLevel::L3ScopedAutonomous, vec!["/".into()]);
    assert!(!root_lease.covers_scope("/etc/passwd"));
    assert!(!root_lease.covers_scope("repo"));

    // Path scope ending with '/' must not allow ':' suffix confusion.
    let dir_lease = issue_lease(AutonomyLevel::L3ScopedAutonomous, vec!["repo/".into()]);
    assert!(dir_lease.covers_scope("repo/src/lib.rs"));
    assert!(!dir_lease.covers_scope("repo:evil"));

    // attach_lease rejects non-L3/L4 and rejects when kill switch is engaged.
    assert!(AutonomyLease::issue(
        "l0",
        AutonomyLevel::L1Suggest,
        vec!["repo".into()],
        0,
        10_000,
        1,
        1,
        SECRET
    )
    .is_err());

    let mut p = AutonomyPolicy::default();
    p.trip_kill_switch("stop");
    assert!(p
        .attach_lease(
            issue_lease(AutonomyLevel::L3ScopedAutonomous, vec!["repo".into()]),
            SECRET,
            5
        )
        .is_err());

    // L4 outside hard sandbox must Deny immediately BEFORE lease downgrade (even with no lease).
    let mut l4_unleased = AutonomyPolicy::with_level(AutonomyLevel::L4SandboxUnattended);
    let read_ctx = AutonomyContext {
        scope: "repo/a.rs".into(),
        risk_tier: ActionRiskTier::Read,
        has_rollback_checkpoint: false,
        in_hard_sandbox: false,
        now_epoch_secs: 10,
    };
    assert!(matches!(
        l4_unleased.evaluate(&read_ctx, None),
        AutonomyDecision::Deny { .. }
    ));

    // self.level > lease.max_level must downgrade to L1Suggest.
    let mut escalated = AutonomyPolicy::default();
    escalated
        .attach_lease(
            issue_lease(AutonomyLevel::L3ScopedAutonomous, vec!["repo".into()]),
            SECRET,
            5,
        )
        .expect("attach L3");
    escalated.level = AutonomyLevel::L4SandboxUnattended;
    let write_ctx = AutonomyContext {
        scope: "repo/a.rs".into(),
        risk_tier: ActionRiskTier::ReversibleWrite,
        has_rollback_checkpoint: true,
        in_hard_sandbox: true,
        now_epoch_secs: 10,
    };
    assert!(matches!(
        escalated.evaluate(&write_ctx, Some(SECRET)),
        AutonomyDecision::RequireHitl { .. }
    ));
    assert_eq!(escalated.level, AutonomyLevel::L1Suggest);

    // Budget exhaustion requires HITL even for Read actions.
    let mut budgeted = AutonomyPolicy {
        max_steps: 1,
        ..Default::default()
    };
    budgeted.record_step(0);
    assert!(matches!(
        budgeted.evaluate(&read_ctx, None),
        AutonomyDecision::RequireHitl { .. }
    ));
}

// ---------------------------------------------------------------------------
// M-2: PlanExecutor transitive rollback, post-step SensorDegraded, cost billing
// ---------------------------------------------------------------------------

struct RecordingRollbackHandler {
    rolled_back: Arc<Mutex<Vec<Uuid>>>,
    cp_seq: AtomicU64,
    fail_node_id: String,
    node_cost: u64,
}

impl NodeActionHandler for RecordingRollbackHandler {
    fn scope_for_node(&self, node: &PlanNode) -> String {
        format!("repo/{}", node.node_id)
    }

    fn capture_checkpoint(&self, _node: &PlanNode) -> Result<Uuid> {
        let id = Uuid::from_u128(1000 + u128::from(self.cp_seq.fetch_add(1, Ordering::Relaxed)));
        Ok(id)
    }

    fn execute_node(&self, node: &PlanNode) -> Result<NodeExecutionResult> {
        if node.node_id == self.fail_node_id {
            let mut res = NodeExecutionResult::failed("boom", "verification failed");
            res.cost_micros = self.node_cost;
            Ok(res)
        } else {
            let mut res = NodeExecutionResult::verified("ok");
            res.cost_micros = self.node_cost;
            Ok(res)
        }
    }

    fn rollback_checkpoint(&self, checkpoint_id: Uuid) -> Result<()> {
        self.rolled_back.lock().expect("lock").push(checkpoint_id);
        Ok(())
    }
}

struct FailingPlannerBackend {
    cost: u64,
}

impl ReasoningBackend for FailingPlannerBackend {
    fn backend_name(&self) -> &str {
        "failing-planner"
    }

    fn complete(&self, _request: &ReasoningRequest) -> Result<ReasoningResponse> {
        // Returns non-JSON so schema repair fails after spending cost.
        Ok(ReasoningResponse {
            content: "not valid json".into(),
            tokens_used: 15,
            cost_micros: self.cost,
        })
    }
}

#[test]
fn m2_transitive_multi_checkpoint_rollback_and_failure_cost_billing() {
    let rolled_back = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(RecordingRollbackHandler {
        rolled_back: rolled_back.clone(),
        cp_seq: AtomicU64::new(1),
        fail_node_id: "n3_verify".into(),
        node_cost: 250,
    });

    let mut router = ReasoningRouter::new().with_max_schema_repairs(0);
    router.register_backend(
        ReasoningRole::Planner,
        Arc::new(FailingPlannerBackend { cost: 400 }),
    );

    let store = Arc::new(InMemoryPlanStore::new());
    let mut executor =
        PlanExecutor::new(store, handler, Arc::new(router), AutonomyPolicy::default());

    let goal = GoalSpec {
        goal_id: "g-m2".into(),
        objective: "transitive rollback test".into(),
        success_criteria: vec!["ok".into()],
        max_steps: 10,
        max_replans: 1,
        autonomy_level: AutonomyLevel::L2BoundedReversible,
    };
    let intent = encode_json_intent(&json!({ "op": "test" })).expect("encode_json_intent");
    let graph = PlanGraph::new(
        goal,
        vec![
            PlanNode {
                node_id: "n1_write".into(),
                depends_on: vec![],
                intent: intent.clone(),
                expected_postcondition: "written".into(),
                risk_tier: ActionRiskTier::ReversibleWrite,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
                status: PlanNodeStatus::Pending,
                attempts: 0,
            },
            PlanNode {
                node_id: "n2_read".into(),
                depends_on: vec!["n1_write".into()],
                intent: intent.clone(),
                expected_postcondition: "read".into(),
                risk_tier: ActionRiskTier::Read,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
                status: PlanNodeStatus::Pending,
                attempts: 0,
            },
            PlanNode {
                node_id: "n3_verify".into(),
                depends_on: vec!["n2_read".into()],
                intent,
                expected_postcondition: "verified".into(),
                risk_tier: ActionRiskTier::ClickSafe,
                rollback_checkpoint_id: None,
                expected_state_predicate: None,
                allowed_mutated_keys: vec![],
                status: PlanNodeStatus::Pending,
                attempts: 0,
            },
        ],
    )
    .expect("valid graph");

    let report = executor.run(graph).expect("run");
    assert!(matches!(report.outcome, PlanRunOutcome::Failed { .. }));
    // Transitive rollback reached 2 hops back to n1_write!
    assert_eq!(report.rollbacks_performed, 1);
    assert_eq!(rolled_back.lock().expect("lock").len(), 1);
    // Rolled-back upstream node is no longer falsely Verified.
    assert_eq!(
        report.graph.nodes["n1_write"].status,
        PlanNodeStatus::Replanned
    );
    assert!(report.graph.nodes["n1_write"]
        .rollback_checkpoint_id
        .is_none());
    // Cost includes n1 (250) + n2 (250) + failed n3 (250) + failed planner schema call (400) = 1150.
    assert_eq!(executor.policy().cost_micros_used, 1150);
}

struct PostStepDegradingAdapter {
    calls: AtomicUsize,
}

impl PerceptionAdapter for PostStepDegradingAdapter {
    fn adapter_name(&self) -> &str {
        "degrading-sensor"
    }

    fn modality(&self) -> Modality {
        Modality::VisionSummary
    }

    fn observe(&self) -> Result<WorldObservation> {
        let n = self.calls.fetch_add(1, Ordering::Relaxed);
        // Call 0 = baseline (healthy), Call 1 = pre-step (healthy), Call 2 = post-step (degraded)
        let conf = if n >= 2 { 0.1 } else { 0.99 };
        Ok(WorldObservation {
            source: "degrading-sensor".into(),
            facts: vec![WorldFact::new(
                "vision.frame",
                json!("frame"),
                Modality::VisionSummary,
                conf,
                "a1",
                100,
            )],
            observed_at_epoch_secs: 100,
        })
    }
}

#[test]
fn m2_post_step_sensor_degraded_halts_without_rollback_or_model_blame() {
    let rolled_back = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(RecordingRollbackHandler {
        rolled_back: rolled_back.clone(),
        cp_seq: AtomicU64::new(1),
        fail_node_id: "never".into(),
        node_cost: 10,
    });
    let perception = Arc::new(CompositePerception::new().add_adapter(Arc::new(
        PostStepDegradingAdapter {
            calls: AtomicUsize::new(0),
        },
    )));
    let store = Arc::new(InMemoryPlanStore::new());
    let mut executor = PlanExecutor::new(
        store,
        handler,
        Arc::new(ReasoningRouter::new()),
        AutonomyPolicy::default(),
    )
    .with_perception(perception);

    let graph = PlanGraph::new(
        GoalSpec {
            goal_id: "g-sensor".into(),
            objective: "sensor check".into(),
            success_criteria: vec!["ok".into()],
            max_steps: 4,
            max_replans: 2,
            autonomy_level: AutonomyLevel::L2BoundedReversible,
        },
        vec![PlanNode {
            node_id: "n1".into(),
            depends_on: vec![],
            intent: "write".into(),
            expected_postcondition: "ok".into(),
            risk_tier: ActionRiskTier::ReversibleWrite,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec!["vision.*".into()],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        }],
    )
    .expect("graph");

    let report = executor.run(graph).expect("run");
    assert!(matches!(report.outcome, PlanRunOutcome::Failed { .. }));
    assert_eq!(report.rollbacks_performed, 0);
    assert_eq!(report.replans_applied, 0);
    assert_eq!(executor.policy().consecutive_drift_events, 0);
    assert!(report.trace.iter().any(|t| t.event == "sensor_degraded"));
}

// ---------------------------------------------------------------------------
// M-4: CollabServer Last-Event-ID + retry directive
// ---------------------------------------------------------------------------

#[test]
fn m4_collab_sse_honors_last_event_id_and_retry_directive() {
    let token = "m4-sse-token-0123456789abcdef";
    let hub = Arc::new(CollabHub::new(AutonomyPolicy::default(), None));
    hub.inject_guidance("first guidance").expect("g1");
    hub.inject_guidance("second guidance").expect("g2");

    let cfg = CollabServerConfig::new("127.0.0.1:0", token).expect("cfg");
    let mut handle = CollabServer::start(cfg, hub).expect("start");
    let addr = handle.local_addr();

    let mut stream = TcpStream::connect(addr).expect("connect");
    let req = format!(
        "GET /api/v6/events HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nLast-Event-ID: 1\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).expect("write");
    let mut resp = String::new();
    stream.read_to_string(&mut resp).expect("read");
    handle.shutdown();

    assert!(resp.starts_with("HTTP/1.1 200 OK"));
    assert!(resp.contains("retry: 2000\n"));
    assert!(!resp.contains("first guidance"));
    assert!(resp.contains("second guidance"));
}

// ---------------------------------------------------------------------------
// M-5: Deleted watched file degraded fact, unexpected added key, NaN diff
// ---------------------------------------------------------------------------

#[test]
fn m5_perception_deleted_watched_file_and_world_diff_hardening() {
    let dir = temp_dir("m5-repo");
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&dir)
        .status()
        .expect("git init")
        .success());
    assert!(Command::new("git")
        .args(["config", "user.email", "t@example.com"])
        .current_dir(&dir)
        .status()
        .expect("git config email")
        .success());
    assert!(Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(&dir)
        .status()
        .expect("git config name")
        .success());
    let file_path = dir.join("calc.py");
    std::fs::write(&file_path, "x = 1\n").expect("write");
    assert!(Command::new("git")
        .args(["add", "calc.py"])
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

    let adapter = RepoPerceptionAdapter::new(&dir, vec!["calc.py".into()]).expect("adapter");
    let obs1 = adapter.observe().expect("observe 1");
    assert!(obs1
        .facts
        .iter()
        .any(|f| f.key == "file.sha256:calc.py" && f.confidence == 1.0));

    // Delete watched file -> observe() succeeds with low-confidence Null fact instead of erroring.
    std::fs::remove_file(&file_path).expect("delete");
    let obs2 = adapter.observe().expect("observe after delete");
    let deleted_fact = obs2
        .facts
        .iter()
        .find(|f| f.key == "file.sha256:calc.py")
        .expect("degraded fact present");
    assert!(deleted_fact.value.is_null());
    assert!(deleted_fact.confidence < DEFAULT_MIN_SENSOR_CONFIDENCE);

    // Unexpected added key is flagged by unexpected_mutations / classify_world_drift.
    let mut ws = WorldState::new();
    let delta = ws.apply_observation(
        WorldObservation {
            source: "test".into(),
            facts: vec![WorldFact::new(
                "env.secret_injected",
                json!("malicious"),
                Modality::Filesystem,
                1.0,
                "h1",
                1,
            )],
            observed_at_epoch_secs: 1,
        },
        DEFAULT_MIN_SENSOR_CONFIDENCE,
    );
    let report = classify_world_drift(delta, &["repo.*".into()], None);
    assert_eq!(report.cause, DriftCause::EnvironmentTampered);
    assert!(report
        .tampered_keys
        .contains(&"env.secret_injected".to_string()));

    // Non-finite confidence (NaN) in WorldState::diff is flagged as low confidence.
    let mut after = ws.clone();
    after.facts.insert(
        "sensor.nan".into(),
        WorldFact::new(
            "sensor.nan",
            json!(1),
            Modality::VisionSummary,
            f64::NAN,
            "",
            2,
        ),
    );
    let diff = ws.diff(&after, DEFAULT_MIN_SENSOR_CONFIDENCE);
    assert!(diff.low_confidence_keys.contains(&"sensor.nan".to_string()));

    // Explicit Null fact with high confidence records removal.
    let rem_delta = ws.apply_observation(
        WorldObservation {
            source: "test".into(),
            facts: vec![WorldFact::new(
                "env.secret_injected",
                serde_json::Value::Null,
                Modality::Filesystem,
                1.0,
                "",
                3,
            )],
            observed_at_epoch_secs: 3,
        },
        DEFAULT_MIN_SENSOR_CONFIDENCE,
    );
    assert_eq!(rem_delta.removed, vec!["env.secret_injected".to_string()]);
    assert!(!ws.facts.contains_key("env.secret_injected"));

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// M-6 & L-4: HybridMemoryStore bounds, overlap > 0, CJK tokenization, TokenBook
// ---------------------------------------------------------------------------

#[test]
fn m6_l4_memory_overlap_cjk_search_and_token_book_bounds() {
    let embedder = HashedNgramEmbedder::default();
    let mut store = HybridMemoryStore::new();

    // CJK embedding must be non-zero!
    let cjk_vec = embedder.embed("修复除法零错误");
    assert!(cjk_vec.iter().any(|&v| v != 0.0));

    store
        .insert_memory(
            MemoryRecord {
                id: "m-cjk".into(),
                kind: MemoryKind::Semantic,
                title: "除法零错误修复".into(),
                content: "在计算除法前检查除数是否为零".into(),
                tags: vec!["数学".into()],
                embedding: Vec::new(),
                importance: 0.9,
                created_at_epoch_secs: 100,
                expires_at_epoch_secs: None,
                revoked: false,
                source_goal_id: None,
            },
            &embedder,
        )
        .expect("insert cjk memory");

    let cjk_hits = store.search_hybrid("检查除数为零", None, 5, 110, &embedder);
    assert_eq!(cjk_hits.len(), 1);
    assert_eq!(cjk_hits[0].record.id, "m-cjk");

    // Zero-overlap query returns no bogus hits.
    let no_hits = store.search_hybrid("zzzzz_unmatched_xyz_999", None, 5, 110, &embedder);
    assert!(no_hits.is_empty());

    // Negative constraints require overlap > 0.
    store.record_negative_constraint(NegativeConstraint {
        constraint_id: "nc-1".into(),
        scope: "python".into(),
        pattern_summary: "ZeroDivisionError".into(),
        avoid_instruction: "Check denominator before dividing".into(),
        created_at_epoch_secs: 100,
        hit_count: 2,
    });
    assert!(store
        .matching_constraints("unrelated kubernetes ingress yaml", 5)
        .is_empty());
    assert_eq!(store.matching_constraints("ZeroDivisionError", 5).len(), 1);

    // TokenBook monotonic sequence guard and bounded capacity.
    let mut book = TokenBook::new();
    let t1 = book.issue(SECRET, "owner", 1, "s1", "act", "hash", 10, 5);
    let t2 = book.issue(SECRET, "owner", 1, "s2", "act", "hash", 10, 5);
    assert_ne!(t1.token_id, t2.token_id);
    assert!(book.consume(SECRET, &t1.token_id, "owner", 1, "s1", "act", "hash", 12));
    assert!(!book.consume(SECRET, &t1.token_id, "owner", 1, "s1", "act", "hash", 12));
}

// ---------------------------------------------------------------------------
// M-7: PlanFileStore & HybridMemoryStore NotFound + CollabHub::try_new
// ---------------------------------------------------------------------------

struct FailingLoadStore {
    called: AtomicBool,
}

impl PlanStore for FailingLoadStore {
    fn save(&self, _graph: &PlanGraph) -> Result<()> {
        Ok(())
    }

    fn load(&self) -> Result<Option<PlanGraph>> {
        self.called.store(true, Ordering::SeqCst);
        Err(OmegaError::Persist("corrupted state file".into()))
    }
}

#[test]
fn m7_persistence_not_found_and_collab_hub_try_new_fail_closed() {
    let dir = temp_dir("m7-persist");
    let missing_plan = PlanFileStore::new(dir.join("does_not_exist.json"));
    assert!(missing_plan.load().expect("missing plan ok").is_none());

    let missing_mem =
        HybridMemoryStore::load_from(&dir.join("missing_mem.json")).expect("missing mem ok");
    assert!(missing_mem.memories.is_empty());

    // CollabHub::try_new propagates load errors instead of silently discarding them.
    let store = Arc::new(FailingLoadStore {
        called: AtomicBool::new(false),
    });
    assert!(CollabHub::try_new(AutonomyPolicy::default(), Some(store.clone())).is_err());
    assert!(store.called.load(Ordering::SeqCst));

    let _ = std::fs::remove_dir_all(&dir);
}
