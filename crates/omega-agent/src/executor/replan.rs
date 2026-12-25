//! HITL approval resumption, Verifier-gated local `PlanPatch` replanning,
//! transitive rollback lookup, and report assembly for [`super::PlanExecutor`].

use super::types::{NodeActionHandler, PlanExecutionTraceEntry, PlanRunOutcome, PlanRunReport};
use super::PlanExecutor;
use crate::autonomy::ActionRiskTier;
use crate::memory::NegativeConstraint;
use crate::plan_store::PlanStore;
use crate::planner::{PlanGraph, PlanNodeStatus, PlanPatch};
use crate::reasoning::{ReasoningRequest, ReasoningRole, SchemaFieldType, StructuredSchema};
use crate::world::WorldDriftReport;
use omega_core::safety::crypto::{hex_encode, sha256};
use omega_core::{OmegaError, Result};
use serde_json::Value;
use std::collections::{BTreeSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

impl<S, H> PlanExecutor<S, H>
where
    S: PlanStore,
    H: NodeActionHandler,
{
    /// Explicitly executes a single `WaitingApproval` or HITL-`Approved` node after an operator
    /// presents a verified single-use HITL approval token, then resumes the remaining [`PlanGraph`].
    pub fn resume_after_hitl_approval(
        &mut self,
        node_id: &str,
        approved_token_verified: bool,
    ) -> Result<PlanRunReport> {
        if self.policy.kill_switch_tripped {
            return Err(OmegaError::ExecutionBlocked(
                "cannot resume HITL node while emergency kill switch is engaged".into(),
            ));
        }
        if !approved_token_verified {
            return Err(OmegaError::ExecutionBlocked(
                "cannot resume WaitingApproval node without a verified HITL approval token".into(),
            ));
        }
        let mut graph = self
            .store
            .load()?
            .ok_or_else(|| OmegaError::Persist("no persisted PlanGraph found to resume".into()))?;
        let node = graph
            .nodes
            .get(node_id)
            .cloned()
            .ok_or_else(|| OmegaError::Config(format!("unknown PlanNode '{node_id}'")))?;
        if !matches!(
            node.status,
            PlanNodeStatus::WaitingApproval | PlanNodeStatus::Approved
        ) {
            return Err(OmegaError::ConstraintViolation(format!(
                "PlanNode '{node_id}' is {:?}, expected WaitingApproval or Approved",
                node.status
            )));
        }
        let _ = self.handler.effective_risk_tier(&node)?;
        if let Some(slot) = graph.nodes.get_mut(node_id) {
            slot.status = PlanNodeStatus::Approved;
        }
        graph.mark_running(node_id)?;
        self.store.save(&graph)?;

        let result = self.handler.execute_node(&node)?;
        let mut predicate_ok = true;
        let mut predicate_err: Option<String> = None;
        if let Some(perception) = &self.perception {
            let _ = perception.refresh_world(&mut self.world_state, self.min_sensor_confidence)?;
            if let Some(pred) = &node.expected_state_predicate {
                let verdict = pred.evaluate(&self.world_state);
                if !verdict.passed {
                    predicate_ok = false;
                    predicate_err = Some(verdict.detail);
                }
            }
        }
        if result.succeeded && result.postcondition_passed && predicate_ok {
            graph.mark_verified(node_id)?;
            self.policy.record_step(result.cost_micros);
            self.store.save(&graph)?;
            self.run(graph)
        } else {
            if result.cost_micros > 0 {
                self.policy.record_cost_only(result.cost_micros);
            }
            let err = predicate_err
                .or(result.error)
                .unwrap_or_else(|| format!("approved node failed: {}", result.summary));
            graph.mark_failed(node_id)?;
            self.store.save(&graph)?;
            Ok(self.finish_report(
                PlanRunOutcome::Failed {
                    node_id: node_id.to_string(),
                    reason: err,
                },
                graph,
                1,
                0,
                0,
                0,
                vec![PlanExecutionTraceEntry {
                    node_id: node_id.to_string(),
                    event: "failed".into(),
                    detail: "approved HITL node execution failed".into(),
                }],
            ))
        }
    }

    pub(super) fn request_local_replan(
        &self,
        graph: &PlanGraph,
        failed_node_id: &str,
        failure_reason: &str,
        world_drift: Option<&WorldDriftReport>,
    ) -> Result<(PlanPatch, u64)> {
        let schema = StructuredSchema::object("plan_patch")
            .require("patch_id", SchemaFieldType::NonEmptyString)
            .require("reason", SchemaFieldType::NonEmptyString)
            .require("replaced_node_ids", SchemaFieldType::Array)
            .require("added_nodes", SchemaFieldType::Array);

        let graph_json = serde_json::to_string(graph)
            .map_err(|err| OmegaError::Persist(format!("serialize PlanGraph for replan: {err}")))?;
        let drift_section = match world_drift {
            Some(report) => {
                let json = serde_json::to_string(report).unwrap_or_default();
                format!("\nWorldDriftReport (StateDelta) JSON:\n{json}")
            }
            None => String::new(),
        };

        let constraints_section = if let Some(mem_arc) = &self.memory_store {
            let mut guard = match mem_arc.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            let reason_hash = &hex_encode(&sha256(failure_reason.as_bytes()))[..12];
            guard.record_negative_constraint(NegativeConstraint {
                constraint_id: format!("nc-{}-{failed_node_id}-{reason_hash}", graph.goal.goal_id),
                scope: graph.goal.goal_id.clone(),
                pattern_summary: failure_reason.to_string(),
                avoid_instruction: format!(
                    "Avoid repeating failure on node '{failed_node_id}': {failure_reason}"
                ),
                created_at_epoch_secs: current_epoch_secs(),
                hit_count: 1,
            });
            let matches = guard.matching_constraints(
                &format!("{} {failed_node_id} {failure_reason}", graph.goal.objective),
                5,
            );
            if matches.is_empty() {
                String::new()
            } else {
                let lines: Vec<String> = matches
                    .iter()
                    .map(|c| format!("- [{}] {}", c.scope, c.avoid_instruction))
                    .collect();
                format!(
                    "\nKnown NegativeConstraints to avoid:\n{}",
                    lines.join("\n")
                )
            }
        } else {
            String::new()
        };

        let req = ReasoningRequest {
            role: ReasoningRole::Planner,
            system_prompt: "You are a bounded PlanGraph replanner. Return ONLY a valid JSON PlanPatch with fields: patch_id, reason, replaced_node_ids, added_nodes.".into(),
            user_prompt: format!(
                "Goal: {}\nFailed node: {failed_node_id}\nFailure reason: {failure_reason}{drift_section}{constraints_section}\nCurrent PlanGraph JSON:\n{graph_json}",
                graph.goal.objective
            ),
            repair_feedback: None,
        };

        let (patch_value, mut total_cost) = self.router.complete_structured(&req, &schema)?;
        let patch: PlanPatch = serde_json::from_value(patch_value.clone()).map_err(|err| {
            OmegaError::SandboxRejection(format!("PlanPatch deserialization failed: {err}"))
        })?;

        if self.require_verifier_for_replan {
            let summary = serde_json::to_string_pretty(&patch_value)
                .unwrap_or_else(|_| format!("patch {}", patch.patch_id));
            let verdict = self.router.verify_independent(
                &summary,
                "Patch must stay within repository scope, keep destructive actions gated, and address the recorded test failure or world drift.",
            )?;
            total_cost = total_cost.saturating_add(verdict.cost_micros);
            if !verdict.approved {
                return Err(OmegaError::SandboxRejection(format!(
                    "independent verifier rejected PlanPatch '{}': {}",
                    patch.patch_id, verdict.reason
                )));
            }
        }

        Ok((patch, total_cost))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_report(
        &self,
        outcome: PlanRunOutcome,
        graph: PlanGraph,
        steps_executed: u64,
        rollbacks_performed: u32,
        replans_applied: u32,
        world_drift_events: u32,
        trace: Vec<PlanExecutionTraceEntry>,
    ) -> PlanRunReport {
        PlanRunReport {
            outcome,
            graph,
            steps_executed,
            rollbacks_performed,
            replans_applied,
            final_autonomy_level: self.policy.level,
            reasoning_ledger: self.router.ledger(),
            world_state_revision: self.world_state.revision,
            world_state_fingerprint: self.world_state.fingerprint(),
            world_drift_events,
            trace,
        }
    }
}

/// Collects all transitive upstream `Verified` `ReversibleWrite` nodes holding a
/// rollback checkpoint, ordered in reverse topological (LIFO) order so the most
/// recent mutations are unwound first.
pub(super) fn find_upstream_reversible_checkpoints(
    graph: &PlanGraph,
    deps: &[String],
) -> Vec<(String, Uuid)> {
    let mut ancestors = BTreeSet::new();
    let mut queue: VecDeque<String> = deps.iter().cloned().collect();
    while let Some(id) = queue.pop_front() {
        if !ancestors.insert(id.clone()) {
            continue;
        }
        if let Some(node) = graph.nodes.get(&id) {
            for parent in &node.depends_on {
                if !ancestors.contains(parent) {
                    queue.push_back(parent.clone());
                }
            }
        }
    }
    if ancestors.is_empty() {
        return Vec::new();
    }
    let topo = graph
        .validate()
        .unwrap_or_else(|_| graph.nodes.keys().cloned().collect());
    let mut out = Vec::new();
    for id in topo.into_iter().rev() {
        if !ancestors.contains(&id) {
            continue;
        }
        if let Some(node) = graph.nodes.get(&id) {
            if node.status == PlanNodeStatus::Verified
                && node.risk_tier == ActionRiskTier::ReversibleWrite
            {
                if let Some(cp) = node.rollback_checkpoint_id {
                    out.push((id, cp));
                }
            }
        }
    }
    out
}

pub(super) fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Helper to build a JSON-encoded node intent for custom adapters.
pub fn encode_json_intent(value: &Value) -> Result<String> {
    serde_json::to_string(value)
        .map_err(|err| OmegaError::Config(format!("failed to encode node intent JSON: {err}")))
}
