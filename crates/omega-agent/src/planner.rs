//! Durable `GoalSpec`, acyclic [`PlanGraph`] scheduling, fail-closed downstream
//! freezing, and bounded local [`PlanPatch`] replanning (`v6.0`).

use crate::autonomy::ActionRiskTier;
use crate::world::StatePredicate;
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use uuid::Uuid;

/// High-level objective specification driving a [`PlanGraph`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalSpec {
    /// Stable goal identifier.
    pub goal_id: String,
    /// Human-readable objective (e.g., `"Fix failing test in crate foo"`).
    pub objective: String,
    /// Explicit machine-checkable or verifiable success criteria.
    pub success_criteria: Vec<String>,
    /// Hard upper bound on executed steps across all nodes.
    pub max_steps: u64,
    /// Hard upper bound on local [`PlanPatch`] replans for this goal.
    pub max_replans: u32,
    /// Requested autonomy posture (defaults to [`AutonomyLevel::L2BoundedReversible`]).
    #[serde(default)]
    pub autonomy_level: AutonomyLevel,
}

/// Lifecycle state of a single [`PlanNode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PlanNodeStatus {
    /// Waiting for upstream `depends_on` nodes to reach `Verified`.
    Pending,
    /// All upstream dependencies are verified and the node is eligible to run.
    Ready,
    /// Currently executing.
    Running,
    /// Paused awaiting single-use HITL approval token.
    WaitingApproval,
    /// Approved by an operator via HITL (ready for `PlanExecutor::resume_after_hitl_approval`).
    Approved,
    /// Executed and postcondition verified.
    Verified,
    /// Execution or postcondition verification failed.
    Failed,
    /// Frozen fail-closed because an upstream dependency failed.
    BlockedByUpstream,
    /// Superseded by a local [`PlanPatch`] replan.
    Replanned,
}

/// Single step inside a [`PlanGraph`] DAG.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanNode {
    /// Unique identifier within the parent [`PlanGraph`].
    pub node_id: String,
    /// Upstream node IDs that must reach [`PlanNodeStatus::Verified`] first.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// Concise description of the step's intent.
    pub intent: String,
    /// Explicit postcondition checked after execution (e.g., `"cargo test exits 0"`).
    pub expected_postcondition: String,
    /// Risk tier evaluated by [`crate::autonomy::AutonomyPolicy`].
    pub risk_tier: ActionRiskTier,
    /// Optional checkpoint UUID captured prior to a reversible write for rollback.
    #[serde(default)]
    pub rollback_checkpoint_id: Option<Uuid>,
    /// Optional declarative [`StatePredicate`] checked against [`crate::world::WorldState`] after execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_state_predicate: Option<StatePredicate>,
    /// Optional allowlist of [`crate::world::WorldState`] fact keys this node is expected to mutate.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_mutated_keys: Vec<String>,
    /// Current node execution state.
    #[serde(default = "default_pending")]
    pub status: PlanNodeStatus,
    /// Number of execution attempts recorded for this node.
    #[serde(default)]
    pub attempts: u32,
}

fn default_pending() -> PlanNodeStatus {
    PlanNodeStatus::Pending
}

/// Bounded local patch applied to a [`PlanGraph`] after a node failure or state drift.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanPatch {
    /// Unique patch identifier for audit correlation.
    pub patch_id: String,
    /// Root cause motivating this replan (e.g., test failure or `StateDelta` mismatch).
    pub reason: String,
    /// Existing node IDs marked as [`PlanNodeStatus::Replanned`].
    pub replaced_node_ids: Vec<String>,
    /// Replacement or recovery nodes inserted into the graph.
    pub added_nodes: Vec<PlanNode>,
    /// Optional downstream dependency rewiring (`node_id -> new depends_on list`)
    /// so frozen downstream nodes wait for newly inserted recovery/verification nodes.
    #[serde(default)]
    pub rewire_dependencies: BTreeMap<String, Vec<String>>,
}

/// Directed acyclic execution graph for a [`GoalSpec`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanGraph {
    /// Goal metadata and budget/replan limits.
    pub goal: GoalSpec,
    /// Ordered map of `node_id -> PlanNode` for deterministic serialization.
    pub nodes: BTreeMap<String, PlanNode>,
    /// Number of [`PlanPatch`] replans applied so far.
    #[serde(default)]
    pub replans_used: u32,
}

impl PlanGraph {
    /// Builds and validates a new acyclic [`PlanGraph`].
    pub fn new(goal: GoalSpec, nodes: Vec<PlanNode>) -> Result<Self> {
        if goal.goal_id.trim().is_empty() {
            return Err(OmegaError::Config("goal_id must not be empty".into()));
        }
        if goal.objective.trim().is_empty() {
            return Err(OmegaError::Config("objective must not be empty".into()));
        }
        if nodes.is_empty() {
            return Err(OmegaError::Config(
                "PlanGraph must contain at least one node".into(),
            ));
        }

        let mut map = BTreeMap::new();
        for node in nodes {
            if node.node_id.trim().is_empty() {
                return Err(OmegaError::Config(
                    "PlanNode.node_id must not be empty".into(),
                ));
            }
            if map.contains_key(&node.node_id) {
                return Err(OmegaError::Config(format!(
                    "duplicate PlanNode id '{}'",
                    node.node_id
                )));
            }
            map.insert(node.node_id.clone(), node);
        }

        let mut graph = Self {
            goal,
            nodes: map,
            replans_used: 0,
        };
        graph.validate()?;
        graph.refresh_readiness();
        Ok(graph)
    }

    /// Validates dependency integrity and DAG acyclicity via Kahn's topological sort.
    pub fn validate(&self) -> Result<Vec<String>> {
        if self.nodes.is_empty() {
            return Err(OmegaError::Config(
                "PlanGraph must contain at least one node".into(),
            ));
        }

        let mut indegree: BTreeMap<&str, usize> = BTreeMap::new();
        let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for id in self.nodes.keys() {
            indegree.insert(id.as_str(), 0);
            dependents.insert(id.as_str(), Vec::new());
        }

        for (id, node) in &self.nodes {
            let mut seen_deps = BTreeSet::new();
            for dep in &node.depends_on {
                if dep == id {
                    return Err(OmegaError::ConstraintViolation(format!(
                        "PlanNode '{id}' cannot depend on itself"
                    )));
                }
                if !self.nodes.contains_key(dep) {
                    return Err(OmegaError::Config(format!(
                        "PlanNode '{id}' references unknown dependency '{dep}'"
                    )));
                }
                if seen_deps.insert(dep.as_str()) {
                    if let Some(deg) = indegree.get_mut(id.as_str()) {
                        *deg += 1;
                    }
                    if let Some(list) = dependents.get_mut(dep.as_str()) {
                        list.push(id.as_str());
                    }
                }
            }
        }

        let mut queue: VecDeque<&str> = indegree
            .iter()
            .filter_map(|(&id, &deg)| (deg == 0).then_some(id))
            .collect();
        let mut order = Vec::with_capacity(self.nodes.len());

        while let Some(id) = queue.pop_front() {
            order.push(id.to_string());
            if let Some(children) = dependents.get(id) {
                for &child in children {
                    if let Some(deg) = indegree.get_mut(child) {
                        *deg -= 1;
                        if *deg == 0 {
                            queue.push_back(child);
                        }
                    }
                }
            }
        }

        if order.len() != self.nodes.len() {
            return Err(OmegaError::ConstraintViolation(
                "PlanGraph contains a dependency cycle".into(),
            ));
        }
        Ok(order)
    }

    /// Recomputes [`PlanNodeStatus::Ready`] for pending nodes whose upstream
    /// dependencies are all [`PlanNodeStatus::Verified`], and demotes any
    /// `Ready` node whose dependencies are no longer all `Verified` back to `Pending`.
    pub fn refresh_readiness(&mut self) {
        let ready_ids: Vec<String> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.status == PlanNodeStatus::Pending)
            .filter(|(_, node)| {
                node.depends_on.iter().all(|dep| {
                    self.nodes
                        .get(dep)
                        .is_some_and(|d| d.status == PlanNodeStatus::Verified)
                })
            })
            .map(|(id, _)| id.clone())
            .collect();

        let demote_ids: Vec<String> = self
            .nodes
            .iter()
            .filter(|(_, node)| node.status == PlanNodeStatus::Ready)
            .filter(|(_, node)| {
                !node.depends_on.iter().all(|dep| {
                    self.nodes
                        .get(dep)
                        .is_some_and(|d| d.status == PlanNodeStatus::Verified)
                })
            })
            .map(|(id, _)| id.clone())
            .collect();

        for id in ready_ids {
            if let Some(node) = self.nodes.get_mut(&id) {
                node.status = PlanNodeStatus::Ready;
            }
        }
        for id in demote_ids {
            if let Some(node) = self.nodes.get_mut(&id) {
                node.status = PlanNodeStatus::Pending;
            }
        }
    }

    /// Returns IDs of all nodes currently in [`PlanNodeStatus::Ready`] state.
    pub fn ready_node_ids(&self) -> Vec<String> {
        self.nodes
            .iter()
            .filter(|(_, node)| node.status == PlanNodeStatus::Ready)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Transitions a `Ready` (or HITL-`Approved`) node to `Running` and increments its attempt counter.
    pub fn mark_running(&mut self, node_id: &str) -> Result<()> {
        let node = self
            .nodes
            .get_mut(node_id)
            .ok_or_else(|| OmegaError::Config(format!("unknown PlanNode '{node_id}'")))?;
        if !matches!(
            node.status,
            PlanNodeStatus::Ready | PlanNodeStatus::Approved
        ) {
            return Err(OmegaError::ConstraintViolation(format!(
                "PlanNode '{node_id}' is {:?}, expected Ready or Approved",
                node.status
            )));
        }
        node.status = PlanNodeStatus::Running;
        node.attempts = node.attempts.saturating_add(1);
        Ok(())
    }

    /// Marks a node as paused waiting for HITL approval.
    pub fn mark_waiting_approval(&mut self, node_id: &str) -> Result<()> {
        let node = self
            .nodes
            .get_mut(node_id)
            .ok_or_else(|| OmegaError::Config(format!("unknown PlanNode '{node_id}'")))?;
        node.status = PlanNodeStatus::WaitingApproval;
        Ok(())
    }

    /// Marks a node as `Verified` and unlocks newly ready downstream nodes.
    pub fn mark_verified(&mut self, node_id: &str) -> Result<()> {
        let node = self
            .nodes
            .get_mut(node_id)
            .ok_or_else(|| OmegaError::Config(format!("unknown PlanNode '{node_id}'")))?;
        node.status = PlanNodeStatus::Verified;
        self.refresh_readiness();
        Ok(())
    }

    /// Marks `node_id` as `Failed` and **fail-closed freezes all transitive downstream
    /// dependents** to [`PlanNodeStatus::BlockedByUpstream`]. Returns the frozen node IDs.
    pub fn mark_failed(&mut self, node_id: &str) -> Result<Vec<String>> {
        if !self.nodes.contains_key(node_id) {
            return Err(OmegaError::Config(format!("unknown PlanNode '{node_id}'")));
        }
        if let Some(node) = self.nodes.get_mut(node_id) {
            node.status = PlanNodeStatus::Failed;
        }

        let mut frozen = Vec::new();
        let mut queue = VecDeque::new();
        queue.push_back(node_id.to_string());
        let mut visited = BTreeSet::new();
        visited.insert(node_id.to_string());

        while let Some(current) = queue.pop_front() {
            let children: Vec<String> = self
                .nodes
                .iter()
                .filter(|(id, node)| {
                    !visited.contains(*id) && node.depends_on.iter().any(|d| d == &current)
                })
                .map(|(id, _)| id.clone())
                .collect();

            for child_id in children {
                visited.insert(child_id.clone());
                if let Some(child) = self.nodes.get_mut(&child_id) {
                    if !matches!(
                        child.status,
                        PlanNodeStatus::Verified | PlanNodeStatus::Replanned
                    ) {
                        child.status = PlanNodeStatus::BlockedByUpstream;
                        frozen.push(child_id.clone());
                    }
                }
                queue.push_back(child_id);
            }
        }
        Ok(frozen)
    }

    /// Applies a local [`PlanPatch`] within `goal.max_replans`, atomically
    /// rolling back the graph if the patched DAG would introduce a cycle or
    /// missing dependency.
    pub fn apply_patch(&mut self, patch: PlanPatch) -> Result<()> {
        if self.replans_used >= self.goal.max_replans {
            return Err(OmegaError::ConstraintViolation(format!(
                "replan budget exhausted ({}/{})",
                self.replans_used, self.goal.max_replans
            )));
        }
        if patch.patch_id.trim().is_empty() {
            return Err(OmegaError::Config(
                "PlanPatch.patch_id must not be empty".into(),
            ));
        }

        let mut candidate = self.clone();
        for replaced_id in &patch.replaced_node_ids {
            let node = candidate.nodes.get_mut(replaced_id).ok_or_else(|| {
                OmegaError::Config(format!(
                    "PlanPatch '{}' references unknown replaced node '{replaced_id}'",
                    patch.patch_id
                ))
            })?;
            if matches!(
                node.status,
                PlanNodeStatus::Verified | PlanNodeStatus::Running
            ) {
                return Err(OmegaError::ConstraintViolation(format!(
                    "PlanPatch '{}' cannot replace {:?} node '{replaced_id}'",
                    patch.patch_id, node.status
                )));
            }
            node.status = PlanNodeStatus::Replanned;
        }

        for mut added in patch.added_nodes {
            if added.node_id.trim().is_empty() {
                return Err(OmegaError::Config(
                    "PlanPatch added node_id must not be empty".into(),
                ));
            }
            if candidate.nodes.contains_key(&added.node_id) {
                return Err(OmegaError::Config(format!(
                    "PlanPatch '{}' collides with existing node '{}'",
                    patch.patch_id, added.node_id
                )));
            }
            added.status = PlanNodeStatus::Pending;
            candidate.nodes.insert(added.node_id.clone(), added);
        }

        for (target_id, new_deps) in patch.rewire_dependencies {
            let target = candidate.nodes.get_mut(&target_id).ok_or_else(|| {
                OmegaError::Config(format!(
                    "PlanPatch '{}' cannot rewire unknown node '{target_id}'",
                    patch.patch_id
                ))
            })?;
            if target.status == PlanNodeStatus::Verified {
                return Err(OmegaError::ConstraintViolation(format!(
                    "PlanPatch '{}' cannot rewire already Verified node '{target_id}'",
                    patch.patch_id
                )));
            }
            target.depends_on = new_deps;
        }

        // Reject patches that leave any active/pending/blocked node still depending on a
        // Replanned node (prevents silently bypassing newly inserted recovery nodes).
        for (id, node) in &candidate.nodes {
            if node.status == PlanNodeStatus::Replanned {
                continue;
            }
            for dep in &node.depends_on {
                if candidate
                    .nodes
                    .get(dep)
                    .is_some_and(|d| d.status == PlanNodeStatus::Replanned)
                {
                    return Err(OmegaError::ConstraintViolation(format!(
                        "PlanPatch '{}' left active node '{id}' depending on Replanned node '{dep}' without rewiring",
                        patch.patch_id
                    )));
                }
            }
        }

        // Prevent vacuous completion where all nodes are marked Replanned with zero active/verified work.
        let has_non_replanned = candidate
            .nodes
            .values()
            .any(|node| node.status != PlanNodeStatus::Replanned);
        if !has_non_replanned {
            return Err(OmegaError::ConstraintViolation(format!(
                "PlanPatch '{}' cannot mark all nodes Replanned without replacement nodes",
                patch.patch_id
            )));
        }

        // Transitively unblock downstream nodes whose upstream failures have all been replanned.
        loop {
            let unblocked: Vec<String> = candidate
                .nodes
                .iter()
                .filter(|(_, node)| node.status == PlanNodeStatus::BlockedByUpstream)
                .filter(|(_, node)| {
                    node.depends_on.iter().all(|dep| {
                        candidate.nodes.get(dep).is_some_and(|d| {
                            !matches!(
                                d.status,
                                PlanNodeStatus::Failed | PlanNodeStatus::BlockedByUpstream
                            )
                        })
                    })
                })
                .map(|(id, _)| id.clone())
                .collect();
            if unblocked.is_empty() {
                break;
            }
            for id in unblocked {
                if let Some(node) = candidate.nodes.get_mut(&id) {
                    node.status = PlanNodeStatus::Pending;
                }
            }
        }

        candidate.validate()?;
        candidate.replans_used = candidate.replans_used.saturating_add(1);
        candidate.refresh_readiness();
        *self = candidate;
        Ok(())
    }

    /// Returns `true` when at least one node is [`PlanNodeStatus::Verified`] and every
    /// non-replanned node has reached [`PlanNodeStatus::Verified`].
    pub fn is_complete(&self) -> bool {
        let mut verified_count = 0usize;
        for node in self.nodes.values() {
            match node.status {
                PlanNodeStatus::Verified => verified_count += 1,
                PlanNodeStatus::Replanned => {}
                _ => return false,
            }
        }
        verified_count > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_goal() -> GoalSpec {
        GoalSpec {
            goal_id: "repo-bugfix-1".into(),
            objective: "Fix failing parser edge case and verify tests".into(),
            success_criteria: vec!["cargo test passes".into()],
            max_steps: 20,
            max_replans: 2,
            autonomy_level: AutonomyLevel::L2BoundedReversible,
        }
    }

    fn node(id: &str, deps: &[&str], tier: ActionRiskTier) -> PlanNode {
        PlanNode {
            node_id: id.into(),
            depends_on: deps.iter().map(|d| (*d).into()).collect(),
            intent: format!("step {id}"),
            expected_postcondition: format!("{id} ok"),
            risk_tier: tier,
            rollback_checkpoint_id: None,
            expected_state_predicate: None,
            allowed_mutated_keys: Vec::new(),
            status: PlanNodeStatus::Pending,
            attempts: 0,
        }
    }

    #[test]
    fn repo_bugfix_plan_schedules_freezes_on_failure_and_replans() {
        let mut graph = PlanGraph::new(
            sample_goal(),
            vec![
                node("repro", &[], ActionRiskTier::ClickSafe),
                node("patch", &["repro"], ActionRiskTier::ReversibleWrite),
                node("test", &["patch"], ActionRiskTier::ClickSafe),
                node("push", &["test"], ActionRiskTier::Destructive),
            ],
        )
        .expect("valid DAG");

        assert_eq!(graph.ready_node_ids(), vec!["repro"]);
        graph.mark_running("repro").expect("run repro");
        graph.mark_verified("repro").expect("verify repro");
        assert_eq!(graph.ready_node_ids(), vec!["patch"]);

        graph.mark_running("patch").expect("run patch");
        graph.mark_verified("patch").expect("verify patch");
        graph.mark_running("test").expect("run test");

        // Test fails -> downstream push node freezes fail-closed!
        let frozen = graph.mark_failed("test").expect("fail test");
        assert_eq!(frozen, vec!["push"]);
        assert_eq!(
            graph.nodes.get("push").expect("push").status,
            PlanNodeStatus::BlockedByUpstream
        );

        // Apply bounded local PlanPatch replacing failed test with patch_v2 -> test_v2
        // and rewiring push to wait on test_v2.
        let mut rewire = BTreeMap::new();
        rewire.insert("push".into(), vec!["test_v2".into()]);
        graph
            .apply_patch(PlanPatch {
                patch_id: "replan-1".into(),
                reason: "unit test failed on empty input".into(),
                replaced_node_ids: vec!["test".into()],
                added_nodes: vec![
                    node("patch_v2", &["patch"], ActionRiskTier::ReversibleWrite),
                    node("test_v2", &["patch_v2"], ActionRiskTier::ClickSafe),
                ],
                rewire_dependencies: rewire,
            })
            .expect("apply replan");

        assert_eq!(graph.replans_used, 1);
        assert_eq!(graph.ready_node_ids(), vec!["patch_v2"]);
        assert_eq!(
            graph.nodes.get("push").expect("push").status,
            PlanNodeStatus::Pending
        );
        assert_eq!(
            graph.nodes.get("test").expect("old test").status,
            PlanNodeStatus::Replanned
        );
    }

    #[test]
    fn rejects_cycles_and_enforces_max_replans() {
        let cycle = PlanGraph::new(
            sample_goal(),
            vec![
                node("a", &["b"], ActionRiskTier::Read),
                node("b", &["a"], ActionRiskTier::Read),
            ],
        );
        assert!(cycle.is_err());

        let mut goal = sample_goal();
        goal.max_replans = 1;
        let mut graph =
            PlanGraph::new(goal, vec![node("a", &[], ActionRiskTier::Read)]).expect("valid graph");
        graph
            .apply_patch(PlanPatch {
                patch_id: "p1".into(),
                reason: "first".into(),
                replaced_node_ids: vec!["a".into()],
                added_nodes: vec![node("a2", &[], ActionRiskTier::Read)],
                rewire_dependencies: BTreeMap::new(),
            })
            .expect("first replan ok");
        let second = graph.apply_patch(PlanPatch {
            patch_id: "p2".into(),
            reason: "second".into(),
            replaced_node_ids: vec!["a2".into()],
            added_nodes: vec![node("a3", &[], ActionRiskTier::Read)],
            rewire_dependencies: BTreeMap::new(),
        });
        assert!(second.is_err());
    }
}
