//! Step execution, idempotent step journaling, trajectory logging, and multi-step `run` loop.

#[allow(unused_imports)]
use crate::prelude::*;

#[cfg(any(unix, windows))]
use super::journal::step_journal_lock_path;
use super::journal::{
    append_step_journal, fresh_step_id, read_step_journal, step_goal_digest,
    step_journal_goal_matches_record, StepJournalRecord, StepJournalStatus,
};
use super::trajectory::{
    append_trajectory_record, replay_trajectory_file, TrajectoryReplaySummary,
};
use super::{Kernel, RunReport};
use crate::audit::AuditEvent;
use crate::error::{OmegaError, Result};
use crate::l0::executor::Executor;
use crate::l0::observer::Observer;
use crate::orchestrator::StepResult;
use crate::persist::KernelSnapshot;
use uuid::Uuid;

impl<O, D, E> Kernel<O, D, E>
where
    O: Observer,
    D: crate::l0::decision::DecisionMaker,
    E: Executor,
{
    /// Performs replay trajectory for this type.
    pub fn replay_trajectory(&self, tail_n: usize) -> Result<TrajectoryReplaySummary> {
        replay_trajectory_file(&self.trajectory_path(), tail_n)
    }

    fn append_trajectory(&self, goal: &str, result: &StepResult) -> Result<()> {
        if !self.dump_trajectory {
            return Ok(());
        }
        let path = self.trajectory_path();
        let persisted_goal = if self.redact_user_content {
            "[REDACTED]"
        } else {
            goal
        };
        let rec = serde_json::json!({
            "ts": crate::now_utc_string(),
            "step": self.inner.total_steps,
            "goal": persisted_goal,
            "action": result.trajectory.actions.first().map(|a| a.name.clone()),
            "prediction_errors": result.trajectory.prediction_errors,
            "patched": result.l1.patched,
            "patch_reason": result.l1.reason,
            "effect_damping": result.l1.effect_damping,
            "l2_in_fp": result.l2.in_fixed_point,
            "l2_align": result.l2.alignment_score,
            "l2_candidate_alignment": result.l2.candidate_alignment_score,
            "l2_dwell_steps": result.l2.dwell_steps,
            "l2_candidate_score": result.l2.candidate_score,
            "l2_modulation_proposed": result.l2.modulation_proposed,
            "l2_modulation_committed": result.l2.modulation_committed,
            "l2_modulation_gain": result.l2.modulation_gain,
            "l2_score_breakdown": result.l2.score_breakdown,
            "l2_decision": result.l2.decision,
            "l2_gate_state": result.l2.gate_state,
            "l2_alpha": result.l2.alpha,
            "l2_expert_weights": result.l2.expert_weights,
            "l2_beta": result.l2.beta,
            "l2_lyapunov_potential": result.l2.lyapunov_potential,
            "l2_lyapunov_veto": result.l2.lyapunov_veto,
            "l2_meta_cache_hit": result.l2.meta_cache_hit,
            "l2_rejection_reason": result.l2.rejection_reason,
            "l2_applied_policy": result.l2.applied_policy.effective(),
            "l2_pending_policy": self.inner.l2.pending_policy.effective(),
            "l2_selected_expert": result.l2.selected_expert,
            "l2_dayan_residual": result.l2.dayan_residual,
            "avg_err": self.inner.l0.memory.cas.avg_prediction_error,
            "self_modify_enabled": self.inner.l1.self_modify_enabled,
        });
        append_trajectory_record(&path, &rec, self.trajectory_max_bytes)
    }

    /// Run a step with a generated ID. Call [`Self::step_with_id`] with a
    /// caller-stable ID when a request may be retried after an error or timeout.
    pub fn step(&mut self, goal: &str) -> Result<StepResult> {
        self.step_with_id(fresh_step_id(), goal)
    }

    /// Run one step under a caller-supplied stable ID.
    ///
    /// The ID and goal are written to a durable sidecar journal before any
    /// executor call. Reusing the same ID and goal never replays a committed or
    /// possibly-dispatched action. A duplicate committed ID returns
    /// [`OmegaError::StepAlreadyCommitted`]; an incomplete or uncertain attempt
    /// returns a distinct error so callers can reconcile external effects.
    /// On Unix and Windows, concurrent calls using the same ID and state path
    /// are serialized across processes; a competing caller is blocked before
    /// executor dispatch.
    pub fn step_with_id(&mut self, step_id: Uuid, goal: &str) -> Result<StepResult> {
        self.step_with_id_inner(step_id, goal, || Ok(()))
    }

    pub(super) fn step_with_id_inner(
        &mut self,
        step_id: Uuid,
        goal: &str,
        mut before_dispatch: impl FnMut() -> Result<()>,
    ) -> Result<StepResult> {
        let span = tracing::info_span!(
            "kernel.step",
            step_id = %step_id,
            kernel_step = self.inner.total_steps.saturating_add(1),
            user_content_redacted = self.redact_user_content
        );
        let _entered = span.enter();
        // Hold the per-ID lock through the final journal transition. A retry
        // must not make a read/append decision concurrently with another caller.
        #[cfg(any(unix, windows))]
        let _step_lock = {
            let lock_path = step_journal_lock_path(&self.state_path, step_id);
            if let Some(parent) = lock_path.parent() {
                crate::private_fs::create_dir_all(parent).map_err(|error| {
                    OmegaError::Persist(format!(
                        "step journal directory {}: {error}",
                        parent.display()
                    ))
                })?;
            }
            crate::safety::StorageLock::acquire(lock_path)?
        };
        #[cfg(not(any(unix, windows)))]
        let _step_lock = ();
        let previous = read_step_journal(&self.state_path, step_id).map_err(|error| {
            OmegaError::StepExecutionOutcomeUnknown {
                step_id,
                reason: format!("the step journal cannot be read: {error}"),
            }
        })?;
        let journal_goal = if self.redact_user_content {
            "[REDACTED]".to_owned()
        } else {
            goal.to_owned()
        };
        let journal_goal_digest = self.redact_user_content.then(|| step_goal_digest(goal));
        let record_for_status = |attempt, status| StepJournalRecord {
            step_id,
            goal: journal_goal.clone(),
            goal_digest: journal_goal_digest.clone(),
            attempt,
            status,
        };
        let attempt = if let Some(record) = previous.as_ref() {
            if !step_journal_goal_matches_record(record, goal) {
                return Err(OmegaError::StepIdConflict { step_id });
            }
            match record.status {
                StepJournalStatus::Committed => {
                    return Err(OmegaError::StepAlreadyCommitted { step_id });
                }
                StepJournalStatus::Executed => {
                    return Err(OmegaError::StepCommitIncomplete {
                        step_id,
                        stage:
                            "executor completed, but the prior attempt has no durable commit marker"
                                .into(),
                    });
                }
                StepJournalStatus::Dispatching => {
                    return Err(OmegaError::StepExecutionOutcomeUnknown {
                        step_id,
                        reason: "a durable executor-dispatch marker exists without a successful return marker"
                            .into(),
                    });
                }
                StepJournalStatus::Started | StepJournalStatus::NotExecuted => {
                    record.attempt.saturating_add(1)
                }
            }
        } else {
            1
        };

        let rollback_snapshot = self.snapshot();
        let checkpoint_snapshot = self
            .auto_checkpoint_on_patch
            .then(|| rollback_snapshot.clone());
        let state_path = self.state_path.clone();
        let started = record_for_status(attempt, StepJournalStatus::Started);
        if let Err(error) = append_step_journal(&state_path, &started, previous.is_none()) {
            return Err(OmegaError::StepNotExecuted {
                step_id,
                reason: error.to_string(),
            });
        }

        let mut executor_dispatched = false;
        let mut executor_returned_ok = false;
        let run_result = self.inner.run_once_with_executor_hooks(
            goal,
            || {
                before_dispatch()?;
                let record = record_for_status(attempt, StepJournalStatus::Dispatching);
                append_step_journal(&state_path, &record, false)?;
                executor_dispatched = true;
                Ok(())
            },
            || {
                // Set this before writing the marker: even a journal-sync error
                // happens after the executor has returned success.
                executor_returned_ok = true;
                let record = record_for_status(attempt, StepJournalStatus::Executed);
                append_step_journal(&state_path, &record, false)
            },
        );

        let result = match run_result {
            Ok(result) => result,
            Err(error) if executor_returned_ok => {
                return Err(OmegaError::StepCommitIncomplete {
                    step_id,
                    stage: format!(
                        "executor returned successfully but later step processing failed: {error}"
                    ),
                });
            }
            Err(error) if executor_dispatched => {
                return Err(OmegaError::StepExecutionOutcomeUnknown {
                    step_id,
                    reason: format!("executor was invoked but did not confirm success: {error}"),
                });
            }
            Err(error) => {
                self.apply_snapshot(rollback_snapshot);
                let not_executed = record_for_status(attempt, StepJournalStatus::NotExecuted);
                let reason = match append_step_journal(&state_path, &not_executed, false) {
                    Ok(()) => error.to_string(),
                    Err(journal_error) => format!(
                        "{error}; could not persist the safe-to-retry marker: {journal_error}"
                    ),
                };
                return Err(OmegaError::StepNotExecuted { step_id, reason });
            }
        };

        if !executor_returned_ok {
            return Err(OmegaError::StepExecutionOutcomeUnknown {
                step_id,
                reason: "the step pipeline completed without an executor success marker".into(),
            });
        }
        if let Err(error) = self.commit_step_records(goal, &result, checkpoint_snapshot) {
            return Err(OmegaError::StepCommitIncomplete {
                step_id,
                stage: error.to_string(),
            });
        }
        let committed = record_for_status(attempt, StepJournalStatus::Committed);
        if let Err(error) = append_step_journal(&state_path, &committed, false) {
            return Err(OmegaError::StepCommitIncomplete {
                step_id,
                stage: format!("final journal commit marker: {error}"),
            });
        }
        Ok(result)
    }

    fn commit_step_records(
        &mut self,
        goal: &str,
        result: &StepResult,
        pre_snap: Option<KernelSnapshot>,
    ) -> Result<()> {
        let action = result
            .trajectory
            .actions
            .first()
            .map(|a| a.name.clone())
            .unwrap_or_else(|| "-".into());
        let avg_err = self.inner.l0.memory.cas.avg_prediction_error;
        let damping = self.inner.l0.memory.cognitive_effect.error_damping;
        self.append_event(AuditEvent::Step {
            step: self.inner.total_steps,
            goal: goal.into(),
            action,
            avg_err,
            damping,
        })?;

        // Emit L2 fixed-point regime changes for observability.
        if result.l2.entered_fixed_point {
            self.append_event(AuditEvent::FixedPointEntered {
                step: self.inner.total_steps,
                alignment_score: result.l2.alignment_score,
            })?;
        }
        if result.l2.exited_fixed_point {
            self.append_event(AuditEvent::FixedPointExited {
                step: self.inner.total_steps,
                alignment_score: result.l2.alignment_score,
                dwell_steps: self.inner.l2.dwell_steps,
            })?;
        }
        if result.l2.modulation_proposed {
            self.append_event(AuditEvent::L2ModulationProposed {
                step: self.inner.total_steps,
                score: result.l2.candidate_score,
            })?;
        }
        if result.l2.modulation_committed {
            self.append_event(AuditEvent::L2ModulationCommitted {
                step: self.inner.total_steps,
                score: result.l2.candidate_score,
                gain: result.l2.modulation_gain,
            })?;
        }

        self.append_trajectory(goal, result)?;
        if result.l1.patched {
            if let Some(d) = result.l1.effect_damping {
                // Best-effort pre-patch checkpoint. A failure to save the optional
                // rollback snapshot must NOT suppress the primary PatchAccepted
                // event: the patch was really accepted and that fact is what the
                // audit trail must record. Checkpoint failure is propagated only
                // if its own audit event also fails.
                if let Some(snap) = pre_snap {
                    if let Ok(meta) = self.checkpoints().save_with_privacy(
                        "pre-patch",
                        self.inner.total_steps.saturating_sub(1),
                        snap.cas_avg_prediction_error,
                        snap.cognitive_effect.error_damping,
                        &snap,
                        self.redact_user_content,
                    ) {
                        self.append_event(AuditEvent::Checkpoint {
                            checkpoint_id: meta.id,
                            step: meta.step,
                            label: meta.label,
                        })?;
                    }
                }
                self.append_event(AuditEvent::PatchAccepted {
                    step: self.inner.total_steps,
                    patch_id: result.l1.patch_id.unwrap_or_else(Uuid::nil),
                    damping: d,
                    description: "cognitive_rules".into(),
                })?;
            }
        } else if result.l1.safety_degraded {
            self.append_event(AuditEvent::PatchRejected {
                step: self.inner.total_steps,
                reason: result
                    .l1
                    .reason
                    .clone()
                    .unwrap_or_else(|| "patch rejected".into()),
            })?;
        }
        if self.autosave {
            self.save()?;
        }
        Ok(())
    }

    /// Runs run and returns its result.
    pub fn run(&mut self, goal: &str, steps: u32) -> Result<RunReport> {
        let mut patches = 0u64;
        let mut actions = Vec::new();
        let mut early = 0.0;
        for i in 0..steps {
            let r = self.step(goal)?;
            if i == 0 {
                early = self.inner.l0.memory.cas.avg_prediction_error;
            }
            if r.l1.patched {
                patches += 1;
            }
            if let Some(a) = r.trajectory.actions.first() {
                actions.push(a.name.clone());
            }
        }
        let final_err = self.inner.l0.memory.cas.avg_prediction_error;
        Ok(RunReport {
            steps: steps as u64,
            patches_accepted: patches,
            early_avg_err: early,
            final_avg_err: final_err,
            final_damping: self.inner.l0.memory.cognitive_effect.error_damping,
            error_decreased: final_err < early,
            last_actions: actions,
        })
    }
}
