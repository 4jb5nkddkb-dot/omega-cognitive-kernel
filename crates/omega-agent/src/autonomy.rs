//! Graded autonomy policy (`L0`–`L4`, default `L2BoundedReversible`) and HMAC-signed
//! [`AutonomyLease`] enforcement.
//!
//! Security invariants:
//! - Default posture is [`AutonomyLevel::L2BoundedReversible`]: reads, click-safe
//!   actions, and checkpoint-backed reversible writes run autonomously with bounded
//!   local self-correction.
//! - [`ActionRiskTier::Destructive`] NEVER resolves to [`AutonomyDecision::Allow`]
//!   under any autonomy level (even with an active `L3`/`L4` lease).
//! - Lease expiry, budget exhaustion, or consecutive drift violations automatically
//!   downgrade the active level back to [`AutonomyLevel::L1Suggest`].

use omega_core::safety::crypto::{ct_eq, hex_encode, hmac_sha256};
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Domain separation prefix for length-prefixed `AutonomyLease` HMAC-SHA256 signatures.
const LEASE_MAC_DOMAIN: &[u8] = b"omega-agent:autonomy-lease:v6";

/// Action risk classification evaluated by [`AutonomyPolicy`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ActionRiskTier {
    /// Read-only inspection (file read, `git status`, `git diff`, test query).
    Read,
    /// Low-impact non-mutating interaction or idempotent local check (e.g., `cargo test`).
    ClickSafe,
    /// Mutating write that can be rolled back via a recorded checkpoint or git branch.
    ReversibleWrite,
    /// Irreversible or high-impact mutation (`git push`, destructive delete, external API write).
    Destructive,
}

impl ActionRiskTier {
    /// Canonical `snake_case` wire identifier.
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::ClickSafe => "click_safe",
            Self::ReversibleWrite => "reversible_write",
            Self::Destructive => "destructive",
        }
    }
}

impl fmt::Display for ActionRiskTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Fail-closed verdict returned by [`AutonomyPolicy::evaluate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum AutonomyDecision {
    /// Action may proceed autonomously within the current policy and budget.
    Allow,
    /// Execution must pause until a single-use HITL approval token is presented.
    RequireHitl {
        /// Human-readable reason explaining why approval is required.
        reason: String,
    },
    /// Action is blocked outright (e.g., kill switch tripped or `L0Observe` write).
    Deny {
        /// Human-readable reason explaining why execution was denied.
        reason: String,
    },
}

/// Runtime context supplied when evaluating whether an action may run autonomously.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutonomyContext {
    /// Target workspace path, branch, or resource scope (e.g., `"repo:src/"`).
    pub scope: String,
    /// Risk tier of the proposed action.
    pub risk_tier: ActionRiskTier,
    /// Whether a rollback checkpoint has been captured prior to this write.
    pub has_rollback_checkpoint: bool,
    /// Whether the action runs inside a hard-isolated zero-credential sandbox container.
    pub in_hard_sandbox: bool,
    /// Current wall-clock epoch seconds used to verify lease expiry.
    pub now_epoch_secs: u64,
}

/// HMAC-SHA256 signed, time- and budget-bounded autonomy lease for `L3`/`L4` runs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutonomyLease {
    /// Unique identifier for audit correlation.
    pub lease_id: String,
    /// Maximum autonomy level granted by this lease (`L3ScopedAutonomous` or `L4SandboxUnattended`).
    pub max_level: AutonomyLevel,
    /// Explicit path/branch/resource scope prefixes covered by this lease.
    pub allowed_scopes: Vec<String>,
    /// Unix epoch seconds when the lease was issued.
    pub issued_at_epoch_secs: u64,
    /// Unix epoch seconds after which the lease is invalid.
    pub expires_at_epoch_secs: u64,
    /// Maximum number of agent steps permitted under this lease.
    pub max_steps: u64,
    /// Maximum estimated inference/tool cost in micro-USD (1 USD = 1_000_000).
    pub max_cost_micros: u64,
    /// Lowercase hex HMAC-SHA256 signature over the canonical length-prefixed payload.
    pub signature_hex: String,
}

impl fmt::Debug for AutonomyLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutonomyLease")
            .field("lease_id", &self.lease_id)
            .field("max_level", &self.max_level)
            .field("allowed_scopes", &self.allowed_scopes)
            .field("issued_at_epoch_secs", &self.issued_at_epoch_secs)
            .field("expires_at_epoch_secs", &self.expires_at_epoch_secs)
            .field("max_steps", &self.max_steps)
            .field("max_cost_micros", &self.max_cost_micros)
            .field("signature_hex", &"<redacted>")
            .finish()
    }
}

impl AutonomyLease {
    /// Issues a signed [`AutonomyLease`] using length-prefixed HMAC-SHA256 framing.
    #[allow(clippy::too_many_arguments)]
    pub fn issue(
        lease_id: impl Into<String>,
        max_level: AutonomyLevel,
        allowed_scopes: Vec<String>,
        issued_at_epoch_secs: u64,
        expires_at_epoch_secs: u64,
        max_steps: u64,
        max_cost_micros: u64,
        signing_secret: &[u8],
    ) -> Result<Self> {
        let lease_id = lease_id.into();
        if lease_id.trim().is_empty() {
            return Err(OmegaError::Config(
                "autonomy lease_id must not be empty".into(),
            ));
        }
        if signing_secret.is_empty() {
            return Err(OmegaError::Config(
                "autonomy lease signing_secret must not be empty".into(),
            ));
        }
        if !max_level.requires_lease() {
            return Err(OmegaError::Config(format!(
                "autonomy lease max_level must be L3 or L4, got {max_level}"
            )));
        }
        if expires_at_epoch_secs <= issued_at_epoch_secs {
            return Err(OmegaError::Config(
                "autonomy lease expires_at_epoch_secs must be greater than issued_at_epoch_secs"
                    .into(),
            ));
        }
        if allowed_scopes.is_empty() || allowed_scopes.iter().any(|s| s.trim().is_empty()) {
            return Err(OmegaError::Config(
                "autonomy lease must declare at least one non-empty scope".into(),
            ));
        }
        if max_steps == 0 {
            return Err(OmegaError::Config(
                "autonomy lease max_steps must be greater than 0".into(),
            ));
        }

        let mut lease = Self {
            lease_id,
            max_level,
            allowed_scopes,
            issued_at_epoch_secs,
            expires_at_epoch_secs,
            max_steps,
            max_cost_micros,
            signature_hex: String::new(),
        };
        lease.signature_hex = lease.compute_signature_hex(signing_secret);
        Ok(lease)
    }

    fn compute_signature_hex(&self, signing_secret: &[u8]) -> String {
        let mut msg = Vec::new();
        append_lp(&mut msg, LEASE_MAC_DOMAIN);
        append_lp(&mut msg, self.lease_id.as_bytes());
        append_lp(&mut msg, self.max_level.as_str().as_bytes());
        msg.extend_from_slice(&(self.allowed_scopes.len() as u64).to_be_bytes());
        for scope in &self.allowed_scopes {
            append_lp(&mut msg, scope.as_bytes());
        }
        msg.extend_from_slice(&self.issued_at_epoch_secs.to_be_bytes());
        msg.extend_from_slice(&self.expires_at_epoch_secs.to_be_bytes());
        msg.extend_from_slice(&self.max_steps.to_be_bytes());
        msg.extend_from_slice(&self.max_cost_micros.to_be_bytes());
        hex_encode(&hmac_sha256(signing_secret, &msg))
    }

    /// Constant-time HMAC verification against `signing_secret`.
    pub fn verify_signature(&self, signing_secret: &[u8]) -> bool {
        if signing_secret.is_empty() || self.signature_hex.is_empty() {
            return false;
        }
        let expected = self.compute_signature_hex(signing_secret);
        ct_eq(expected.as_bytes(), self.signature_hex.as_bytes())
    }

    /// Returns `true` if `now_epoch_secs` is strictly within `[issued_at, expires_at)`.
    pub const fn is_time_valid(&self, now_epoch_secs: u64) -> bool {
        now_epoch_secs >= self.issued_at_epoch_secs && now_epoch_secs < self.expires_at_epoch_secs
    }

    /// Returns `true` if `scope` matches one of the lease's declared scope prefixes
    /// (rejecting parent-traversal `..` segments fail-closed).
    pub fn covers_scope(&self, scope: &str) -> bool {
        if scope.is_empty() || scope.contains("..") {
            return false;
        }
        self.allowed_scopes.iter().any(|allowed| {
            let trimmed = allowed.trim_end_matches('/');
            // An allowed scope of "/" (or empty after trimming) would match everything.
            if trimmed.is_empty() {
                return false;
            }
            let allow_colon_suffix = !allowed.contains('/');
            scope == trimmed
                || scope == allowed
                || scope.strip_prefix(trimmed).is_some_and(|rest| {
                    rest.starts_with('/') || (allow_colon_suffix && rest.starts_with(':'))
                })
        })
    }
}

fn append_lp(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    buf.extend_from_slice(bytes);
}

/// Active autonomy controller enforcing `L0`–`L4` bounds, budgets, and automatic downgrade.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutonomyPolicy {
    /// Active autonomy level (defaults to [`AutonomyLevel::L2BoundedReversible`]).
    pub level: AutonomyLevel,
    /// Optional signed lease authorizing `L3`/`L4` execution.
    pub lease: Option<AutonomyLease>,
    /// Number of autonomous steps consumed in the current run.
    pub steps_used: u64,
    /// Maximum steps allowed before automatic downgrade (for non-leased runs too).
    pub max_steps: u64,
    /// Cumulative cost in micro-USD consumed in the current run.
    pub cost_micros_used: u64,
    /// Maximum cost in micro-USD allowed before automatic downgrade.
    pub max_cost_micros: u64,
    /// Consecutive drift (`NotShan` / `EntropyWatchdog`) events observed.
    pub consecutive_drift_events: u32,
    /// Consecutive drift threshold triggering automatic downgrade to `L1Suggest`.
    pub max_consecutive_drift: u32,
    /// Emergency kill switch flag; when `true`, all actions fail closed to `Deny`.
    pub kill_switch_tripped: bool,
    /// Last automatic downgrade reason, if any.
    pub last_downgrade_reason: Option<String>,
}

impl Default for AutonomyPolicy {
    fn default() -> Self {
        Self {
            level: AutonomyLevel::default(),
            lease: None,
            steps_used: 0,
            max_steps: 64,
            cost_micros_used: 0,
            max_cost_micros: 5_000_000, // $5.00 default bounded cap
            consecutive_drift_events: 0,
            max_consecutive_drift: 3,
            kill_switch_tripped: false,
            last_downgrade_reason: None,
        }
    }
}

impl AutonomyPolicy {
    /// Creates an `AutonomyPolicy` at the specified level with bounded defaults.
    pub fn with_level(level: AutonomyLevel) -> Self {
        Self {
            level,
            ..Self::default()
        }
    }

    /// Attaches a signed [`AutonomyLease`] after verifying its signature and time window.
    pub fn attach_lease(
        &mut self,
        lease: AutonomyLease,
        signing_secret: &[u8],
        now_epoch_secs: u64,
    ) -> Result<()> {
        if !lease.verify_signature(signing_secret) {
            return Err(OmegaError::ExecutionBlocked(
                "autonomy lease signature verification failed".into(),
            ));
        }
        if !lease.is_time_valid(now_epoch_secs) {
            return Err(OmegaError::ExecutionBlocked(
                "autonomy lease is expired or not yet active".into(),
            ));
        }
        if self.kill_switch_tripped {
            return Err(OmegaError::ExecutionBlocked(
                "cannot attach autonomy lease while kill switch is engaged".into(),
            ));
        }
        if !lease.max_level.requires_lease() {
            return Err(OmegaError::ExecutionBlocked(
                "autonomy lease max_level must be L3 or L4".into(),
            ));
        }
        self.level = lease.max_level;
        self.max_steps = lease.max_steps;
        self.max_cost_micros = lease.max_cost_micros;
        self.lease = Some(lease);
        self.last_downgrade_reason = None;
        Ok(())
    }

    /// Trips the emergency kill switch immediately.
    pub fn trip_kill_switch(&mut self, reason: impl Into<String>) {
        self.kill_switch_tripped = true;
        self.last_downgrade_reason = Some(reason.into());
    }

    /// Downgrades the policy to [`AutonomyLevel::L1Suggest`] and records the cause.
    pub fn downgrade_to_suggest(&mut self, reason: impl Into<String>) {
        if self.level > AutonomyLevel::L1Suggest {
            self.level = AutonomyLevel::L1Suggest;
        }
        self.lease = None;
        self.last_downgrade_reason = Some(reason.into());
    }

    /// Records cost against the budget WITHOUT incrementing `steps_used` or resetting
    /// `consecutive_drift_events` (e.g., failed replan / schema-repair / verifier costs).
    pub fn record_cost_only(&mut self, cost_micros: u64) {
        self.cost_micros_used = self.cost_micros_used.saturating_add(cost_micros);
        if self.cost_micros_used >= self.max_cost_micros {
            self.downgrade_to_suggest(format!(
                "cost budget exhausted ({}/{} micro-USD)",
                self.cost_micros_used, self.max_cost_micros
            ));
        }
    }

    /// Records a step and cost against the budget WITHOUT resetting `consecutive_drift_events`.
    ///
    /// Use this on replan steps or entropy-flagged steps so repeated drift/dead-loop
    /// cycles accumulate toward `max_consecutive_drift` and trigger automatic downgrade
    /// to [`AutonomyLevel::L1Suggest`].
    pub fn record_cost_and_step(&mut self, cost_micros: u64) {
        self.steps_used = self.steps_used.saturating_add(1);
        self.cost_micros_used = self.cost_micros_used.saturating_add(cost_micros);

        if self.steps_used >= self.max_steps {
            self.downgrade_to_suggest(format!(
                "step budget exhausted ({}/{})",
                self.steps_used, self.max_steps
            ));
        } else if self.cost_micros_used >= self.max_cost_micros {
            self.downgrade_to_suggest(format!(
                "cost budget exhausted ({}/{} micro-USD)",
                self.cost_micros_used, self.max_cost_micros
            ));
        }
    }

    /// Resets the consecutive drift counter after a verified, non-drifted step.
    pub fn reset_drift_streak(&mut self) {
        self.consecutive_drift_events = 0;
    }

    /// Records a clean completed step and cost, resetting `consecutive_drift_events`
    /// and automatically downgrading to `L1Suggest` if the step or cost ceiling is exhausted.
    pub fn record_step(&mut self, cost_micros: u64) {
        self.reset_drift_streak();
        self.record_cost_and_step(cost_micros);
    }

    /// Records a drift / `NotShan` / `EntropyWatchdog` event; automatically downgrades
    /// to `L1Suggest` once `max_consecutive_drift` is reached.
    pub fn record_drift(&mut self, detail: impl Into<String>) {
        self.consecutive_drift_events = self.consecutive_drift_events.saturating_add(1);
        if self.consecutive_drift_events >= self.max_consecutive_drift {
            self.downgrade_to_suggest(format!(
                "consecutive drift threshold reached ({}): {}",
                self.consecutive_drift_events,
                detail.into()
            ));
        }
    }

    /// Evaluates whether the action described in `ctx` may execute autonomously.
    ///
    /// Pass `signing_secret = Some(...)` when evaluating `L3`/`L4` leases so the
    /// lease HMAC is re-verified on every dispatch (fail-closed if omitted or invalid).
    pub fn evaluate(
        &mut self,
        ctx: &AutonomyContext,
        signing_secret: Option<&[u8]>,
    ) -> AutonomyDecision {
        if self.kill_switch_tripped {
            return AutonomyDecision::Deny {
                reason: "kill switch is engaged".into(),
            };
        }

        // M-3: budget exhaustion downgrades to L1Suggest and requires explicit HITL
        // (even for Read actions) so exhausted runs cannot loop indefinitely.
        if self.steps_used >= self.max_steps {
            let reason = format!(
                "step budget exhausted ({}/{})",
                self.steps_used, self.max_steps
            );
            self.downgrade_to_suggest(reason.clone());
            return AutonomyDecision::RequireHitl { reason };
        }
        if self.cost_micros_used >= self.max_cost_micros {
            let reason = format!(
                "cost budget exhausted ({}/{} micro-USD)",
                self.cost_micros_used, self.max_cost_micros
            );
            self.downgrade_to_suggest(reason.clone());
            return AutonomyDecision::RequireHitl { reason };
        }

        // Contract invariant: destructive/irreversible actions NEVER bypass HITL.
        if ctx.risk_tier == ActionRiskTier::Destructive {
            return if self.level == AutonomyLevel::L0Observe {
                AutonomyDecision::Deny {
                    reason: "L0Observe forbids all mutating and destructive actions".into(),
                }
            } else {
                AutonomyDecision::RequireHitl {
                    reason: format!(
                        "destructive action in scope '{}' requires single-use HITL approval token (level {})",
                        ctx.scope, self.level
                    ),
                }
            };
        }

        // M-3: enforce L4 hard-sandbox boundary BEFORE lease downgrade so L4 outside a
        // hard sandbox fails closed with Deny rather than downgrading to L1 and allowing reads.
        if self.level.requires_hard_sandbox() && !ctx.in_hard_sandbox {
            return AutonomyDecision::Deny {
                reason: "L4SandboxUnattended is strictly restricted to hard-isolated containers"
                    .into(),
            };
        }

        // Re-validate lease for L3/L4 on every call (fail-closed + auto-downgrade).
        if self.level.requires_lease() {
            let lease_ok = match (&self.lease, signing_secret) {
                (Some(lease), Some(secret)) => {
                    if !lease.verify_signature(secret) {
                        self.downgrade_to_suggest("autonomy lease signature invalid");
                        false
                    } else if !lease.is_time_valid(ctx.now_epoch_secs) {
                        self.downgrade_to_suggest("autonomy lease expired");
                        false
                    } else if self.level > lease.max_level {
                        self.downgrade_to_suggest("policy level exceeds signed lease max_level");
                        false
                    } else if !lease.covers_scope(&ctx.scope) {
                        return AutonomyDecision::RequireHitl {
                            reason: format!(
                                "scope '{}' is outside signed AutonomyLease '{}'",
                                ctx.scope, lease.lease_id
                            ),
                        };
                    } else {
                        true
                    }
                }
                _ => {
                    self.downgrade_to_suggest("missing signed AutonomyLease or verifier secret");
                    false
                }
            };
            // When `!lease_ok` the policy has already been downgraded to L1Suggest;
            // evaluation continues at L1.
            let _ = lease_ok;
        }

        match self.level {
            AutonomyLevel::L0Observe => match ctx.risk_tier {
                ActionRiskTier::Read => AutonomyDecision::Allow,
                _ => AutonomyDecision::Deny {
                    reason: format!("L0Observe denies {} action", ctx.risk_tier),
                },
            },
            AutonomyLevel::L1Suggest => match ctx.risk_tier {
                ActionRiskTier::Read => AutonomyDecision::Allow,
                _ => AutonomyDecision::RequireHitl {
                    reason: format!("L1Suggest requires HITL approval for {}", ctx.risk_tier),
                },
            },
            AutonomyLevel::L2BoundedReversible
            | AutonomyLevel::L3ScopedAutonomous
            | AutonomyLevel::L4SandboxUnattended => match ctx.risk_tier {
                ActionRiskTier::Read | ActionRiskTier::ClickSafe => AutonomyDecision::Allow,
                ActionRiskTier::ReversibleWrite => {
                    if ctx.has_rollback_checkpoint {
                        AutonomyDecision::Allow
                    } else {
                        AutonomyDecision::RequireHitl {
                            reason: format!(
                                "{} requires a rollback checkpoint before autonomous reversible write",
                                self.level
                            ),
                        }
                    }
                }
                ActionRiskTier::Destructive => AutonomyDecision::RequireHitl {
                    reason: "destructive action always requires HITL approval".into(),
                },
            },
            _ => AutonomyDecision::RequireHitl {
                reason: "unrecognized autonomy level fails closed to HITL".into(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(tier: ActionRiskTier, checkpoint: bool, sandbox: bool) -> AutonomyContext {
        AutonomyContext {
            scope: "repo/src/lib.rs".into(),
            risk_tier: tier,
            has_rollback_checkpoint: checkpoint,
            in_hard_sandbox: sandbox,
            now_epoch_secs: 1_700_000_100,
        }
    }

    #[test]
    fn default_l2_allows_checkpointed_reversible_writes_but_gates_destructive() {
        let mut policy = AutonomyPolicy::default();
        assert_eq!(policy.level, AutonomyLevel::L2BoundedReversible);

        assert_eq!(
            policy.evaluate(&ctx(ActionRiskTier::Read, false, false), None),
            AutonomyDecision::Allow
        );
        assert_eq!(
            policy.evaluate(&ctx(ActionRiskTier::ClickSafe, false, false), None),
            AutonomyDecision::Allow
        );
        // Reversible write without checkpoint fails closed to HITL.
        assert!(matches!(
            policy.evaluate(&ctx(ActionRiskTier::ReversibleWrite, false, false), None),
            AutonomyDecision::RequireHitl { .. }
        ));
        // Reversible write WITH checkpoint runs autonomously at L2.
        assert_eq!(
            policy.evaluate(&ctx(ActionRiskTier::ReversibleWrite, true, false), None),
            AutonomyDecision::Allow
        );
        // Destructive NEVER runs without HITL even with checkpoint & sandbox.
        assert!(matches!(
            policy.evaluate(&ctx(ActionRiskTier::Destructive, true, true), None),
            AutonomyDecision::RequireHitl { .. }
        ));
    }

    #[test]
    fn signed_l3_lease_enforces_scope_expiry_and_tamper_detection() {
        let secret = b"test-lease-signing-secret-32bytes";
        let lease = AutonomyLease::issue(
            "lease-repo-fix-1",
            AutonomyLevel::L3ScopedAutonomous,
            vec!["repo/src".into()],
            1_700_000_000,
            1_700_000_500,
            10,
            1_000_000,
            secret,
        )
        .expect("issue lease");

        assert!(lease.verify_signature(secret));
        assert!(!lease.verify_signature(b"wrong-secret"));
        assert!(lease.covers_scope("repo/src/lib.rs"));
        assert!(!lease.covers_scope("repo/src/../.env"));
        assert!(!lease.covers_scope("other/file.rs"));

        let mut policy = AutonomyPolicy::default();
        policy
            .attach_lease(lease, secret, 1_700_000_100)
            .expect("attach lease");
        assert_eq!(policy.level, AutonomyLevel::L3ScopedAutonomous);

        // Inside scope with checkpoint -> Allow.
        assert_eq!(
            policy.evaluate(
                &ctx(ActionRiskTier::ReversibleWrite, true, false),
                Some(secret)
            ),
            AutonomyDecision::Allow
        );

        // Outside scope -> RequireHitl without stripping lease.
        let mut outside = ctx(ActionRiskTier::ReversibleWrite, true, false);
        outside.scope = "repo/deploy/prod.yml".into();
        assert!(matches!(
            policy.evaluate(&outside, Some(secret)),
            AutonomyDecision::RequireHitl { .. }
        ));

        // Destructive inside leased scope -> STILL RequireHitl.
        assert!(matches!(
            policy.evaluate(&ctx(ActionRiskTier::Destructive, true, false), Some(secret)),
            AutonomyDecision::RequireHitl { .. }
        ));

        // Expired lease -> auto-downgrade to L1Suggest and RequireHitl.
        let mut expired = ctx(ActionRiskTier::ReversibleWrite, true, false);
        expired.now_epoch_secs = 1_700_000_600;
        assert!(matches!(
            policy.evaluate(&expired, Some(secret)),
            AutonomyDecision::RequireHitl { .. }
        ));
        assert_eq!(policy.level, AutonomyLevel::L1Suggest);
        assert!(policy.lease.is_none());
    }

    #[test]
    fn l4_is_denied_outside_hard_sandbox_and_drift_downgrades_to_l1() {
        let secret = b"sandbox-lease-secret";
        let lease = AutonomyLease::issue(
            "lease-sandbox-1",
            AutonomyLevel::L4SandboxUnattended,
            vec!["repo".into()],
            1_700_000_000,
            1_700_000_900,
            10,
            1_000_000,
            secret,
        )
        .expect("issue L4 lease");

        let mut policy = AutonomyPolicy::default();
        policy
            .attach_lease(lease, secret, 1_700_000_100)
            .expect("attach L4 lease");

        // Outside hard sandbox -> Deny.
        assert!(matches!(
            policy.evaluate(
                &ctx(ActionRiskTier::ReversibleWrite, true, false),
                Some(secret)
            ),
            AutonomyDecision::Deny { .. }
        ));
        // Inside hard sandbox -> Allow.
        assert_eq!(
            policy.evaluate(
                &ctx(ActionRiskTier::ReversibleWrite, true, true),
                Some(secret)
            ),
            AutonomyDecision::Allow
        );

        // Consecutive drift triggers downgrade to L1Suggest.
        policy.record_drift("test failed 1");
        policy.record_drift("test failed 2");
        assert_eq!(policy.level, AutonomyLevel::L4SandboxUnattended);
        policy.record_drift("test failed 3");
        assert_eq!(policy.level, AutonomyLevel::L1Suggest);

        // Kill switch denies everything including reads.
        policy.trip_kill_switch("operator abort");
        assert!(matches!(
            policy.evaluate(&ctx(ActionRiskTier::Read, false, true), Some(secret)),
            AutonomyDecision::Deny { .. }
        ));
    }
}
