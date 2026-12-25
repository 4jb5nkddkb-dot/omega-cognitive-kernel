use super::*;
use crate::{ActionRiskTier, GoalSpec};
use omega_core::AutonomyLevel;

#[test]
fn hybrid_memory_rrf_ranks_relevant_records_and_consolidates_expired() {
    let embedder = HashedNgramEmbedder::default();
    let mut store = HybridMemoryStore::new();
    store
        .insert_memory(
            MemoryRecord {
                id: "m1".into(),
                kind: MemoryKind::Semantic,
                title: "Python zero division guard".into(),
                content: "Always check divisor == 0 before integer division in Python".into(),
                tags: vec!["python".into(), "division".into()],
                embedding: Vec::new(),
                importance: 0.9,
                created_at_epoch_secs: 1_700_000_000,
                expires_at_epoch_secs: None,
                revoked: false,
                source_goal_id: Some("g1".into()),
            },
            &embedder,
        )
        .expect("insert m1");
    store
        .insert_memory(
            MemoryRecord {
                id: "m2".into(),
                kind: MemoryKind::Episodic,
                title: "CSS flexbox layout note".into(),
                content: "Use gap instead of margin for flex items".into(),
                tags: vec!["css".into(), "ui".into()],
                embedding: Vec::new(),
                importance: 0.4,
                created_at_epoch_secs: 1_700_000_000,
                expires_at_epoch_secs: Some(1_700_000_010),
                revoked: false,
                source_goal_id: None,
            },
            &embedder,
        )
        .expect("insert m2");

    let hits = store.search_hybrid(
        "python division zero guard",
        None,
        2,
        1_700_000_005,
        &embedder,
    );
    assert_eq!(hits[0].record.id, "m1");

    // After m2 expires, consolidation prunes it cleanly.
    let summary = store.consolidate(1_700_000_050);
    assert_eq!(summary.pruned_memories, 1);
    assert_eq!(summary.active_memories_remaining, 1);
}

#[test]
fn alaya_v6_skill_rejects_destructive_tamper_revocation_and_path_traversal() {
    let embedder = HashedNgramEmbedder::default();
    let mut params = BTreeMap::new();
    params.insert("file".into(), "repo_path".into());

    // Refuses Destructive step distillation fail-closed.
    let destructive = ParameterizedSkill::distill(
        "bad-skill",
        "Bad",
        "tries to push",
        vec![],
        params.clone(),
        vec![SkillStepTemplate {
            node_id: "push".into(),
            depends_on: vec![],
            intent_template: "push {{file}}".into(),
            expected_postcondition: "pushed".into(),
            risk_tier: ActionRiskTier::Destructive,
            expected_state_predicate: None,
            allowed_mutated_keys: vec![],
        }],
        "g1",
        1_000,
        3_600,
        &embedder,
    );
    assert!(destructive.is_err());

    // Distill valid non-destructive skill.
    let mut skill = ParameterizedSkill::distill(
        "safe-fix",
        "Safe patch",
        "Patches file safely",
        vec!["python".into()],
        params,
        vec![SkillStepTemplate {
            node_id: "step1".into(),
            depends_on: vec![],
            intent_template: "edit {{file}}".into(),
            expected_postcondition: "edited".into(),
            risk_tier: ActionRiskTier::ReversibleWrite,
            expected_state_predicate: None,
            allowed_mutated_keys: vec!["file.sha256:{{file}}".into()],
        }],
        "g1",
        1_000,
        3_600,
        &embedder,
    )
    .expect("distill safe skill");

    let goal = GoalSpec {
        goal_id: "g2".into(),
        objective: "replay".into(),
        success_criteria: vec!["ok".into()],
        max_steps: 10,
        max_replans: 1,
        autonomy_level: AutonomyLevel::L2BoundedReversible,
    };

    // Path traversal parameter rejected fail-closed!
    let mut bad_args = BTreeMap::new();
    bad_args.insert("file".into(), "../secret.env".into());
    assert!(skill.instantiate(&bad_args, goal.clone(), 1_100).is_err());

    // Valid parameter instantiates cleanly.
    let mut good_args = BTreeMap::new();
    good_args.insert("file".into(), "billing.py".into());
    let graph = skill
        .instantiate(&good_args, goal.clone(), 1_100)
        .expect("instantiate valid skill");
    assert_eq!(graph.nodes["step1"].intent, "edit billing.py");

    // Tampering with template breaks SHA-256 verification fail-closed.
    let mut tampered = skill.clone();
    tampered.step_templates[0].intent_template = "rm -rf /".into();
    assert!(tampered
        .instantiate(&good_args, goal.clone(), 1_100)
        .is_err());

    // Revocation blocks replay fail-closed.
    skill.revoked = true;
    assert!(skill.instantiate(&good_args, goal, 1_100).is_err());
}
