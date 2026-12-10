//! Bounded reflection and automatic rollback coordinator for reversible runtime tool
//! failures (`v2.4.0` Phase 3), built on top of [`crate::critic::Critic`] and
//! [`crate::critic::TrialBudget`].

use crate::critic::{Critic, ReflectionReport, RewardSignal, TrialBudget};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Default maximum structured reflection retries allowed for reversible tool failures.
pub const DEFAULT_MAX_REFLECTION_RETRIES: u32 = 2;

/// Configuration governing bounded reflection retries and automatic rollback on exhaustion.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReflectionPolicy {
    /// Maximum number of structured reflection retries before escalating and rolling back.
    pub max_retries: u32,
    /// When `true`, automatically invoke `CheckpointHook::rollback_checkpoint` if retries exhaust.
    pub rollback_on_exhaustion: bool,
    /// Kernel critic used to evaluate failure severity and progress signals.
    pub critic: Critic,
}

impl Default for ReflectionPolicy {
    fn default() -> Self {
        Self {
            max_retries: DEFAULT_MAX_REFLECTION_RETRIES,
            rollback_on_exhaustion: true,
            critic: Critic::default(),
        }
    }
}

impl ReflectionPolicy {
    /// Construct a reflection policy with an explicit `max_retries` bound.
    pub fn with_max_retries(max_retries: u32) -> Self {
        Self {
            max_retries,
            ..Self::default()
        }
    }
}

/// Decision returned by [`BoundedReflector::evaluate_failure`].
#[derive(Debug, Clone, PartialEq)]
pub enum ReflectionOutcome {
    /// Retry is still within `max_retries`; feed `prompt` back to the model for correction.
    RetryWithPrompt {
        /// 1-based reflection attempt number.
        attempt: u32,
        /// Configured maximum retries.
        max_retries: u32,
        /// Structured corrective instruction appended to the conversation context.
        prompt: String,
        /// Critic signal recorded for this failure.
        reward_signal: RewardSignal,
    },
    /// Retry budget exhausted; escalate and roll back to `checkpoint_id` if present.
    EscalateAndRollback {
        /// Total failed reflection attempts observed.
        attempts: u32,
        /// Pre-execution checkpoint ID to roll back, if one was created.
        checkpoint_id: Option<Uuid>,
        /// Human-readable escalation summary.
        reason: String,
        /// Critic signal recorded at escalation.
        reward_signal: RewardSignal,
    },
}

/// Stateful per-task bounded reflector backed by [`TrialBudget`] and [`Critic`].
#[derive(Debug, Clone)]
pub struct BoundedReflector {
    policy: ReflectionPolicy,
    budget: Option<TrialBudget>,
    total_cycles: u64,
    successes: u64,
    escalations: u64,
    stall_streak: u64,
    cumulative_error: f64,
}

impl BoundedReflector {
    /// Initialize a reflector enforcing `policy`.
    pub fn new(policy: ReflectionPolicy) -> Self {
        let budget = if policy.max_retries > 0 {
            Some(TrialBudget::new(u64::from(policy.max_retries)))
        } else {
            None
        };
        Self {
            policy,
            budget,
            total_cycles: 0,
            successes: 0,
            escalations: 0,
            stall_streak: 0,
            cumulative_error: 0.0,
        }
    }

    /// Underlying [`ReflectionPolicy`].
    pub const fn policy(&self) -> ReflectionPolicy {
        self.policy
    }

    /// Evaluate a reversible tool failure and decide whether to retry with structured
    /// reflection or escalate and trigger checkpoint rollback.
    pub fn evaluate_failure(
        &mut self,
        server: &str,
        tool: &str,
        error: &str,
        checkpoint_id: Option<Uuid>,
    ) -> ReflectionOutcome {
        self.total_cycles = self.total_cycles.saturating_add(1);
        self.stall_streak = self.stall_streak.saturating_add(1);
        self.cumulative_error += 1.0;

        let reward_signal = self.policy.critic.evaluate(-1.0, 1.0, 0.0);

        if let Some(budget) = &mut self.budget {
            if !budget.exhausted() {
                let _ = budget.record_trial(false);
                let attempt = u32::try_from(budget.used_trials).unwrap_or(u32::MAX);
                let prompt = format!(
                    "Bounded reflection (attempt {attempt}/{}): reversible tool '{server}/{tool}' failed with error: {error}. Analyze the failure, adjust parameters or strategy, and retry safely.",
                    self.policy.max_retries
                );
                return ReflectionOutcome::RetryWithPrompt {
                    attempt,
                    max_retries: self.policy.max_retries,
                    prompt,
                    reward_signal,
                };
            }
        }

        self.escalations = self.escalations.saturating_add(1);
        let attempts = self
            .budget
            .as_ref()
            .map_or(0, |b| u32::try_from(b.used_trials).unwrap_or(u32::MAX));
        let reason = format!(
            "reflection_exhausted: reversible tool '{server}/{tool}' failed after {attempts} reflection retry attempt(s) (last error: {error})"
        );
        ReflectionOutcome::EscalateAndRollback {
            attempts,
            checkpoint_id,
            reason,
            reward_signal,
        }
    }

    /// Record a successful tool call, resetting the consecutive stall streak.
    pub fn record_success(&mut self) {
        self.total_cycles = self.total_cycles.saturating_add(1);
        self.successes = self.successes.saturating_add(1);
        self.stall_streak = 0;
    }

    /// Snapshot current reflection statistics into the kernel's [`ReflectionReport`].
    pub fn report(&self) -> ReflectionReport {
        let total = self.total_cycles.max(1) as f64;
        ReflectionReport {
            total_cycles: self.total_cycles,
            apply_count: self.successes,
            hold_count: self
                .total_cycles
                .saturating_sub(self.successes)
                .saturating_sub(self.escalations),
            escalate_count: self.escalations,
            mean_error: self.cumulative_error / total,
            success_rate: (self.successes as f64) / total,
            stall_streak: self.stall_streak,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::new_uuid;

    #[test]
    fn bounded_reflector_retries_up_to_limit_then_escalates_with_checkpoint() {
        let mut reflector = BoundedReflector::new(ReflectionPolicy::with_max_retries(2));
        let cp = new_uuid();

        let r1 = reflector.evaluate_failure("docs", "write_file", "permission denied", Some(cp));
        assert!(matches!(
            r1,
            ReflectionOutcome::RetryWithPrompt {
                attempt: 1,
                max_retries: 2,
                ..
            }
        ));

        let r2 = reflector.evaluate_failure("docs", "write_file", "invalid path", Some(cp));
        assert!(matches!(
            r2,
            ReflectionOutcome::RetryWithPrompt {
                attempt: 2,
                max_retries: 2,
                ..
            }
        ));

        let r3 = reflector.evaluate_failure("docs", "write_file", "still failing", Some(cp));
        match r3 {
            ReflectionOutcome::EscalateAndRollback {
                attempts,
                checkpoint_id,
                reason,
                ..
            } => {
                assert_eq!(attempts, 2);
                assert_eq!(checkpoint_id, Some(cp));
                assert!(reason.contains("reflection_exhausted"));
            }
            other => panic!("expected EscalateAndRollback, got {other:?}"),
        }

        let report = reflector.report();
        assert_eq!(report.total_cycles, 3);
        assert_eq!(report.escalate_count, 1);
    }
}
