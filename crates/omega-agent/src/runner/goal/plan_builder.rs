//! Deterministic `PlanGraph` builder from validated `--goal` patch and file-creation proposals.

use crate::autonomy::ActionRiskTier;
use crate::planner::{GoalSpec, PlanGraph, PlanNode, PlanNodeStatus};
use crate::repo_fix::{RepoFixAction, DEFAULT_MAX_INSPECT_BYTES};
use omega_core::{AutonomyLevel, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct ProposedPatch {
    pub(super) relative_path: String,
    pub(super) search: String,
    pub(super) replace: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct ProposedDiff {
    pub(super) relative_path: String,
    pub(super) unified_diff: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct ProposedCreate {
    pub(super) relative_path: String,
    pub(super) content: String,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_goal_plan_graph(
    goal_id: String,
    objective: &str,
    autonomy_level: AutonomyLevel,
    inspect_files: &[String],
    creates: &[ProposedCreate],
    patches: &[ProposedPatch],
    diffs: &[ProposedDiff],
    test_command: &[String],
    max_replans: u32,
    create_branch: Option<&str>,
    commit_message: Option<&str>,
    include_destructive_push: bool,
) -> Result<PlanGraph> {
    let goal = GoalSpec {
        goal_id,
        objective: objective.to_string(),
        success_criteria: vec![format!("{} exits 0", test_command.join(" "))],
        max_steps: 32,
        max_replans,
        autonomy_level,
    };

    let mut nodes = Vec::new();
    let repro_deps = if let Some(branch_name) = create_branch {
        nodes.push(PlanNode {
            node_id: "create_branch".into(),
            depends_on: vec![],
            intent: RepoFixAction::CreateBranch {
                branch_name: branch_name.to_string(),
            }
            .to_intent_json()?,
            expected_postcondition: format!("isolated git branch '{branch_name}' created"),
            risk_tier: ActionRiskTier::ReversibleWrite,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec!["repo.branch".into()],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        });
        vec!["create_branch".into()]
    } else {
        vec![]
    };

    nodes.push(PlanNode {
        node_id: "repro".into(),
        depends_on: repro_deps,
        intent: RepoFixAction::ReproduceBug {
            test_command: test_command.to_vec(),
        }
        .to_intent_json()?,
        expected_postcondition: "bug reproduction observed".into(),
        risk_tier: ActionRiskTier::ClickSafe,
        rollback_checkpoint_id: None,
        expected_state_predicate: None,
        allowed_mutated_keys: vec!["tests.*".into()],
        status: PlanNodeStatus::Pending,
        attempts: 0,
    });

    let mut inspect_ids = Vec::new();
    for (idx, rel) in inspect_files.iter().enumerate() {
        let nid = if inspect_files.len() == 1 {
            "inspect".to_string()
        } else {
            format!("inspect_{}", idx + 1)
        };
        inspect_ids.push(nid.clone());
        nodes.push(PlanNode {
            node_id: nid,
            depends_on: vec!["repro".into()],
            intent: RepoFixAction::InspectFile {
                relative_path: rel.clone(),
                max_bytes: DEFAULT_MAX_INSPECT_BYTES,
            }
            .to_intent_json()?,
            expected_postcondition: format!("read {rel} within repo scope"),
            risk_tier: ActionRiskTier::Read,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: Vec::new(),
            status: PlanNodeStatus::Pending,
            attempts: 0,
        });
    }

    let mut prev_deps = if inspect_ids.is_empty() {
        vec!["repro".into()]
    } else {
        inspect_ids
    };

    let mut touched_paths = BTreeSet::new();

    for (idx, create) in creates.iter().enumerate() {
        touched_paths.insert(create.relative_path.clone());
        let nid = if creates.len() == 1 {
            "create".to_string()
        } else {
            format!("create_{}", idx + 1)
        };
        nodes.push(PlanNode {
            node_id: nid.clone(),
            depends_on: prev_deps,
            intent: RepoFixAction::CreateFile {
                relative_path: create.relative_path.clone(),
                content: create.content.clone(),
            }
            .to_intent_json()?,
            expected_postcondition: format!(
                "reversible new file created at {}",
                create.relative_path
            ),
            risk_tier: ActionRiskTier::ReversibleWrite,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec![
                format!("file.sha256:{}", create.relative_path),
                "repo.dirty_files".into(),
            ],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        });
        prev_deps = vec![nid];
    }

    for (idx, patch) in patches.iter().enumerate() {
        touched_paths.insert(patch.relative_path.clone());
        let nid = if patches.len() == 1 {
            "patch".to_string()
        } else {
            format!("patch_{}", idx + 1)
        };
        nodes.push(PlanNode {
            node_id: nid.clone(),
            depends_on: prev_deps,
            intent: RepoFixAction::ApplySearchReplace {
                relative_path: patch.relative_path.clone(),
                search: patch.search.clone(),
                replace: patch.replace.clone(),
            }
            .to_intent_json()?,
            expected_postcondition: format!("reversible patch applied to {}", patch.relative_path),
            risk_tier: ActionRiskTier::ReversibleWrite,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec![
                format!("file.sha256:{}", patch.relative_path),
                "repo.dirty_files".into(),
            ],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        });
        prev_deps = vec![nid];
    }

    for (idx, diff) in diffs.iter().enumerate() {
        touched_paths.insert(diff.relative_path.clone());
        let nid = if diffs.len() == 1 {
            "diff".to_string()
        } else {
            format!("diff_{}", idx + 1)
        };
        nodes.push(PlanNode {
            node_id: nid.clone(),
            depends_on: prev_deps,
            intent: RepoFixAction::ApplyUnifiedDiff {
                relative_path: diff.relative_path.clone(),
                unified_diff: diff.unified_diff.clone(),
            }
            .to_intent_json()?,
            expected_postcondition: format!(
                "reversible unified diff applied to {}",
                diff.relative_path
            ),
            risk_tier: ActionRiskTier::ReversibleWrite,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec![
                format!("file.sha256:{}", diff.relative_path),
                "repo.dirty_files".into(),
            ],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        });
        prev_deps = vec![nid];
    }

    nodes.push(PlanNode {
        node_id: "verify_tests".into(),
        depends_on: prev_deps,
        intent: RepoFixAction::RunTests {
            test_command: test_command.to_vec(),
        }
        .to_intent_json()?,
        expected_postcondition: "all repository tests pass".into(),
        risk_tier: ActionRiskTier::ClickSafe,
        rollback_checkpoint_id: None,
        expected_state_predicate: None,
        allowed_mutated_keys: vec!["tests.*".into()],
        status: PlanNodeStatus::Pending,
        attempts: 0,
    });

    let mut post_verify_dep = "verify_tests".to_string();
    if let Some(msg) = commit_message {
        let paths: Vec<String> = touched_paths.into_iter().collect();
        nodes.push(PlanNode {
            node_id: "git_commit".into(),
            depends_on: vec!["verify_tests".into()],
            intent: RepoFixAction::GitCommitLocal {
                message: msg.to_string(),
                paths,
            }
            .to_intent_json()?,
            expected_postcondition: "verified changes committed locally".into(),
            risk_tier: ActionRiskTier::ReversibleWrite,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec!["repo.head_commit".into(), "repo.dirty_files".into()],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        });
        post_verify_dep = "git_commit".into();
    }

    if include_destructive_push {
        let push_branch = create_branch.unwrap_or("HEAD").to_string();
        nodes.push(PlanNode {
            node_id: "git_push".into(),
            depends_on: vec![post_verify_dep],
            intent: RepoFixAction::GitPush {
                remote: "origin".into(),
                branch: push_branch,
            }
            .to_intent_json()?,
            expected_postcondition: "remote branch updated after HITL approval".into(),
            risk_tier: ActionRiskTier::Destructive,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: vec!["repo.*".into()],
            status: PlanNodeStatus::Pending,
            attempts: 0,
        });
    }

    PlanGraph::new(goal, nodes)
}
