use crate::error::{PyResult, PythonBindingError};
use omega_cognitive_kernel::computer_use::{
    DualBrainCostModel, FileAlayaMacroStore, FileKillSwitch,
};
use omega_cognitive_kernel::dual_brain::{
    ActionRiskTier, ActionVerification, AlayaMacroStore, ComputerAction, DualBrainConfig,
    DualBrainRouter, FastProposal, RouteDecision, ScreenAnchor, SlowPlan,
};
use omega_cognitive_kernel::l0::{AttributionTrackerConfig, HealthRegime};
use pyo3::prelude::*;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

fn json_value_to_py(py: Python<'_>, value: &Value) -> PyResult<Py<PyAny>> {
    let raw = serde_json::to_string(value).map_err(PythonBindingError::Serde)?;
    let json_mod = py
        .import("json")
        .map_err(|e| PythonBindingError::InvalidArgument(format!("import json: {e}")))?;
    let parsed = json_mod
        .call_method1("loads", (raw,))
        .map_err(|e| PythonBindingError::InvalidArgument(format!("json.loads: {e}")))?;
    Ok(parsed.unbind())
}

fn parse_risk_tier(raw: &str) -> PyResult<ActionRiskTier> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "read" => Ok(ActionRiskTier::Read),
        "click_safe" | "clicksafe" => Ok(ActionRiskTier::ClickSafe),
        "input" => Ok(ActionRiskTier::Input),
        "destructive" => Ok(ActionRiskTier::Destructive),
        other => Err(PythonBindingError::InvalidArgument(format!(
            "unknown risk_tier '{other}'; expected one of: read, click_safe, input, destructive"
        ))),
    }
}

fn current_epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn regime_name(regime: HealthRegime) -> &'static str {
    match regime {
        HealthRegime::Shan => "shan",
        HealthRegime::NotShan => "not_shan",
        HealthRegime::ShanAgain => "shan_again",
    }
}

struct DualBrainInner {
    router: DualBrainRouter,
    macros: AlayaMacroStore,
    macro_store_file: Option<FileAlayaMacroStore>,
    kill_switch: FileKillSwitch,
    cost_model: DualBrainCostModel,
    fast_tokens_total: u64,
    slow_tokens_total: u64,
    macro_replays_total: u64,
}

/// Python control-plane controller for the Dual-Brain Computer Use router,
/// Alaya macro distillation store, fail-closed file kill switch, and Prometheus metrics.
#[pyclass]
pub struct DualBrainController {
    inner: Arc<Mutex<DualBrainInner>>,
}

impl DualBrainController {
    fn lock_inner(&self) -> PyResult<std::sync::MutexGuard<'_, DualBrainInner>> {
        self.inner.lock().map_err(|_| {
            PythonBindingError::InvalidArgument("DualBrainController lock poisoned".to_string())
        })
    }
}

#[pymethods]
impl DualBrainController {
    /// Creates a new [`DualBrainController`] with configurable confidence threshold,
    /// hysteresis streaks, optional file kill switch path, and USD/1M-token cost rates.
    #[new]
    #[pyo3(signature = (
        fast_confidence_threshold = 0.75,
        require_state_change_for_mutating = true,
        enter_not_shan_streak = 2,
        recover_shan_streak = 2,
        kill_switch_path = None,
        macro_store_path = None,
        fast_usd_per_million_tokens = 0.0,
        slow_usd_per_million_tokens = 5.0,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        fast_confidence_threshold: f64,
        require_state_change_for_mutating: bool,
        enter_not_shan_streak: u32,
        recover_shan_streak: u32,
        kill_switch_path: Option<String>,
        macro_store_path: Option<String>,
        fast_usd_per_million_tokens: f64,
        slow_usd_per_million_tokens: f64,
    ) -> PyResult<Self> {
        if !(0.0..=1.0).contains(&fast_confidence_threshold)
            || !fast_confidence_threshold.is_finite()
        {
            return Err(PythonBindingError::InvalidArgument(
                "fast_confidence_threshold must be a finite number in [0.0, 1.0]".to_string(),
            ));
        }
        let cfg = DualBrainConfig {
            fast_confidence_threshold,
            require_state_change_for_mutating,
            attribution: AttributionTrackerConfig {
                enter_not_shan_streak: enter_not_shan_streak.max(1),
                recover_shan_streak: recover_shan_streak.max(1),
                ..AttributionTrackerConfig::default()
            },
        };
        let kill_switch = FileKillSwitch::new(kill_switch_path.map(PathBuf::from));
        let cost_model = DualBrainCostModel {
            fast_usd_per_million_tokens: fast_usd_per_million_tokens.max(0.0),
            slow_usd_per_million_tokens: slow_usd_per_million_tokens.max(0.0),
        };
        let (macros, macro_store_file) = match macro_store_path {
            Some(path) => {
                let file = FileAlayaMacroStore::new(path);
                let loaded = file.load().map_err(PythonBindingError::InvalidArgument)?;
                (loaded, Some(file))
            }
            None => (AlayaMacroStore::new(), None),
        };
        Ok(Self {
            inner: Arc::new(Mutex::new(DualBrainInner {
                router: DualBrainRouter::new(cfg),
                macros,
                macro_store_file,
                kill_switch,
                cost_model,
                fast_tokens_total: 0,
                slow_tokens_total: 0,
                macro_replays_total: 0,
            })),
        })
    }

    /// Evaluates a candidate [`FastProposal`] against the kill switch, four-tier risk matrix,
    /// confidence threshold, and active `Shan -> NotShan -> ShanAgain` regime.
    #[pyo3(signature = (
        domain,
        state_hash,
        action_name,
        target,
        risk_tier,
        confidence,
        summary = "",
        rationale = "",
        expected_state_hash = None,
        approval_token = None,
        fast_tokens = 0,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn route_fast(
        &self,
        py: Python<'_>,
        domain: &str,
        state_hash: &str,
        action_name: &str,
        target: &str,
        risk_tier: &str,
        confidence: f64,
        summary: &str,
        rationale: &str,
        expected_state_hash: Option<String>,
        approval_token: Option<String>,
        fast_tokens: u64,
    ) -> PyResult<Py<PyAny>> {
        let tier = parse_risk_tier(risk_tier)?;
        let anchor = ScreenAnchor {
            domain: domain.to_string(),
            state_hash: state_hash.to_string(),
            summary: summary.to_string(),
        };
        let proposal = FastProposal {
            action: ComputerAction {
                name: action_name.to_string(),
                target: target.to_string(),
                risk_tier: tier,
                expected_state_hash,
                approval_token,
            },
            confidence,
            rationale: rationale.to_string(),
        };

        let val = {
            let mut guard = self.lock_inner()?;
            if let Some(reason) = guard.kill_switch.check() {
                guard.router.engage_kill_switch(reason);
            }
            guard.fast_tokens_total = guard.fast_tokens_total.saturating_add(fast_tokens);
            let decision = guard.router.route_fast_proposal(&anchor, proposal);
            serde_json::to_value(decision).map_err(PythonBindingError::Serde)?
        };
        json_value_to_py(py, &val)
    }

    /// Applies a [`SlowPlan`] produced by System 2 (still enforcing kill switch and
    /// fail-closed `Destructive` HITL approval token checks).
    #[pyo3(signature = (
        action_name,
        target,
        risk_tier,
        calibration_note,
        verified = true,
        expected_state_hash = None,
        approval_token = None,
        slow_tokens = 0,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn apply_slow_plan(
        &self,
        py: Python<'_>,
        action_name: &str,
        target: &str,
        risk_tier: &str,
        calibration_note: &str,
        verified: bool,
        expected_state_hash: Option<String>,
        approval_token: Option<String>,
        slow_tokens: u64,
    ) -> PyResult<Py<PyAny>> {
        let tier = parse_risk_tier(risk_tier)?;
        let plan = SlowPlan {
            action: ComputerAction {
                name: action_name.to_string(),
                target: target.to_string(),
                risk_tier: tier,
                expected_state_hash,
                approval_token,
            },
            calibration_note: calibration_note.to_string(),
            verified,
        };

        let val = {
            let mut guard = self.lock_inner()?;
            if let Some(reason) = guard.kill_switch.check() {
                guard.router.engage_kill_switch(reason);
            }
            guard.slow_tokens_total = guard.slow_tokens_total.saturating_add(slow_tokens);
            let decision = guard.router.apply_slow_plan(plan);
            serde_json::to_value(decision).map_err(PythonBindingError::Serde)?
        };
        json_value_to_py(py, &val)
    }

    /// Records post-action verification, advancing `Shan -> NotShan -> ShanAgain` and
    /// optionally distilling a verified `AnchoredMacro` when a `WitnessReceipt` is issued.
    #[pyo3(signature = (
        domain,
        goal,
        action_name,
        target,
        risk_tier,
        before_hash,
        after_hash,
        state_changed,
        matched_expected,
        error,
        sensor_confidence = 0.98,
        auto_distill_macro = true,
    ))]
    #[allow(clippy::too_many_arguments)]
    pub fn record_verification(
        &self,
        py: Python<'_>,
        domain: &str,
        goal: &str,
        action_name: &str,
        target: &str,
        risk_tier: &str,
        before_hash: &str,
        after_hash: &str,
        state_changed: bool,
        matched_expected: bool,
        error: f64,
        sensor_confidence: f64,
        auto_distill_macro: bool,
    ) -> PyResult<Py<PyAny>> {
        let tier = parse_risk_tier(risk_tier)?;
        let action = ComputerAction {
            name: action_name.to_string(),
            target: target.to_string(),
            risk_tier: tier,
            expected_state_hash: None,
            approval_token: None,
        };
        let verification = ActionVerification {
            before_hash: before_hash.to_string(),
            after_hash: after_hash.to_string(),
            state_changed,
            matched_expected,
            error,
            sensor_confidence,
        };

        let val = {
            let mut guard = self.lock_inner()?;
            let prev_receipts = guard.router.witness_history().len();
            let snap = guard.router.record_verification(&action, &verification);
            let new_receipt = if guard.router.witness_history().len() > prev_receipts {
                guard.router.witness_history().last().cloned()
            } else {
                None
            };
            let mut distilled_macro_id: Option<String> = None;
            if auto_distill_macro {
                if let Some(ref receipt) = new_receipt {
                    if let Ok(m) = guard.macros.distill_from_witness_with_ttl(
                        receipt,
                        domain,
                        before_hash,
                        goal,
                        vec![action.clone()],
                        current_epoch_secs(),
                        None,
                    ) {
                        distilled_macro_id = Some(m.macro_id);
                        if let Some(ref f) = guard.macro_store_file {
                            f.save(&guard.macros).map_err(|err| {
                                PythonBindingError::Kernel(
                                    omega_cognitive_kernel::OmegaError::Persist(err),
                                )
                            })?;
                        }
                    }
                }
            }
            json!({
                "regime": regime_name(snap.regime),
                "witness_receipt": new_receipt,
                "distilled_macro_id": distilled_macro_id,
                "active_macros": guard.macros.active_len(),
            })
        };
        json_value_to_py(py, &val)
    }

    /// Looks up a live (non-revoked) Alaya [`AnchoredMacro`] for `(domain, state_hash, goal)`.
    ///
    /// Returns `None` if halted, not found, or revoked.
    #[pyo3(signature = (domain, state_hash, goal, record_hit = false))]
    pub fn lookup_macro(
        &self,
        py: Python<'_>,
        domain: &str,
        state_hash: &str,
        goal: &str,
        record_hit: bool,
    ) -> PyResult<Option<Py<PyAny>>> {
        let anchor = ScreenAnchor {
            domain: domain.to_string(),
            state_hash: state_hash.to_string(),
            summary: String::new(),
        };
        let val_opt = {
            let mut guard = self.lock_inner()?;
            if let Some(reason) = guard.kill_switch.check() {
                guard.router.engage_kill_switch(reason);
            }
            if guard.router.is_halted() {
                None
            } else {
                let now = current_epoch_secs();
                let found = guard.macros.lookup_at(&anchor, goal, now).cloned();
                if let Some(m) = found {
                    if record_hit {
                        guard.macros.record_hit_at(domain, state_hash, goal, now);
                        guard.macro_replays_total = guard.macro_replays_total.saturating_add(1);
                        if let Some(ref f) = guard.macro_store_file {
                            f.save(&guard.macros).map_err(|err| {
                                PythonBindingError::Kernel(
                                    omega_cognitive_kernel::OmegaError::Persist(err),
                                )
                            })?;
                        }
                    }
                    Some(serde_json::to_value(m).map_err(PythonBindingError::Serde)?)
                } else {
                    None
                }
            }
        };
        match val_opt {
            Some(v) => Ok(Some(json_value_to_py(py, &v)?)),
            None => Ok(None),
        }
    }

    /// Revokes a stale Alaya macro for `(domain, trigger_state_hash, goal)` after UI drift.
    pub fn revoke_macro(
        &self,
        domain: &str,
        trigger_state_hash: &str,
        goal: &str,
    ) -> PyResult<bool> {
        let revoked = {
            let mut guard = self.lock_inner()?;
            let r = guard.macros.revoke(domain, trigger_state_hash, goal);
            if r {
                if let Some(ref f) = guard.macro_store_file {
                    f.save(&guard.macros).map_err(|err| {
                        PythonBindingError::Kernel(omega_cognitive_kernel::OmegaError::Persist(err))
                    })?;
                }
            }
            r
        };
        Ok(revoked)
    }

    /// Atomically saves the current Alaya macro store to `path`.
    pub fn save_macros(&self, path: &str) -> PyResult<()> {
        let guard = self.lock_inner()?;
        FileAlayaMacroStore::new(path)
            .save(&guard.macros)
            .map_err(PythonBindingError::InvalidArgument)
    }

    /// Loads and fail-closed validates an Alaya macro store from `path`, returning active macro count.
    pub fn load_macros(&self, path: &str) -> PyResult<usize> {
        let loaded = FileAlayaMacroStore::new(path)
            .load()
            .map_err(PythonBindingError::InvalidArgument)?;
        let count = {
            let mut guard = self.lock_inner()?;
            guard.macros = loaded;
            guard.macros.active_len()
        };
        Ok(count)
    }

    /// Prunes all revoked or expired macros at `now_epoch_secs`, returning the number pruned.
    pub fn prune_expired_macros(&self, now_epoch_secs: u64) -> PyResult<usize> {
        let pruned = {
            let mut guard = self.lock_inner()?;
            let n = guard.macros.prune_expired(now_epoch_secs);
            if n > 0 {
                if let Some(ref f) = guard.macro_store_file {
                    f.save(&guard.macros).map_err(|err| {
                        PythonBindingError::Kernel(omega_cognitive_kernel::OmegaError::Persist(err))
                    })?;
                }
            }
            n
        };
        Ok(pruned)
    }

    /// Engages the fail-closed emergency kill switch immediately.
    pub fn engage_kill_switch(&self, reason: &str) -> PyResult<()> {
        let mut guard = self.lock_inner()?;
        guard.kill_switch.trip();
        guard.router.engage_kill_switch(reason);
        Ok(())
    }

    /// Clears the in-memory kill switch flag (a kill-switch file on disk still halts execution).
    pub fn clear_kill_switch(&self) -> PyResult<()> {
        let mut guard = self.lock_inner()?;
        guard.kill_switch.reset_in_memory();
        guard.router.clear_kill_switch();
        Ok(())
    }

    /// Returns `true` if either the in-memory or file-backed kill switch is engaged.
    pub fn is_halted(&self) -> PyResult<bool> {
        let halted = {
            let mut guard = self.lock_inner()?;
            if let Some(reason) = guard.kill_switch.check() {
                guard.router.engage_kill_switch(reason);
            }
            guard.router.is_halted()
        };
        Ok(halted)
    }

    /// Returns a JSON-compatible dictionary of router stats, macro counts, and estimated USD cost.
    pub fn stats(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let val = {
            let guard = self.lock_inner()?;
            let st = guard.router.stats();
            let estimated_cost_usd = guard
                .cost_model
                .estimate_usd(guard.fast_tokens_total, guard.slow_tokens_total);
            let total_decisions = st.fast_steps.saturating_add(st.slow_escalations);
            let shan_again_hit_ratio = if total_decisions == 0 {
                0.0
            } else {
                guard.macro_replays_total as f64 / total_decisions as f64
            };
            json!({
                "regime": regime_name(st.regime),
                "halted": st.halted,
                "fast_steps": st.fast_steps,
                "slow_escalations": st.slow_escalations,
                "approvals_blocked": st.approvals_blocked,
                "witness_cycles": st.witness_cycles,
                "active_macros": guard.macros.active_len(),
                "macro_replays_total": guard.macro_replays_total,
                "fast_tokens_total": guard.fast_tokens_total,
                "slow_tokens_total": guard.slow_tokens_total,
                "estimated_cost_usd": estimated_cost_usd,
                "shan_again_hit_ratio": shan_again_hit_ratio,
            })
        };
        json_value_to_py(py, &val)
    }

    /// Renders Prometheus exposition metrics for dual-brain routing and cost observability.
    pub fn prometheus_metrics(&self) -> PyResult<String> {
        let text = {
            let guard = self.lock_inner()?;
            let st = guard.router.stats();
            let estimated_cost_usd = guard
                .cost_model
                .estimate_usd(guard.fast_tokens_total, guard.slow_tokens_total);
            let shan_again_active = u8::from(st.regime == HealthRegime::ShanAgain);
            format!(
                "# HELP omega_dual_brain_fast_steps_total FastActor steps dispatched.\n\
                 # TYPE omega_dual_brain_fast_steps_total counter\n\
                 omega_dual_brain_fast_steps_total {}\n\
                 # HELP omega_dual_brain_slow_escalations_total SlowPlanner escalations.\n\
                 # TYPE omega_dual_brain_slow_escalations_total counter\n\
                 omega_dual_brain_slow_escalations_total {}\n\
                 # HELP omega_dual_brain_approvals_blocked_total Destructive actions blocked fail-closed.\n\
                 # TYPE omega_dual_brain_approvals_blocked_total counter\n\
                 omega_dual_brain_approvals_blocked_total {}\n\
                 # HELP omega_dual_brain_alaya_macros_active Active distilled Alaya macros.\n\
                 # TYPE omega_dual_brain_alaya_macros_active gauge\n\
                 omega_dual_brain_alaya_macros_active {}\n\
                 # HELP omega_dual_brain_alaya_replays_total Zero-slow Alaya macro replays.\n\
                 # TYPE omega_dual_brain_alaya_replays_total counter\n\
                 omega_dual_brain_alaya_replays_total {}\n\
                 # HELP omega_dual_brain_estimated_cost_usd Estimated cumulative USD cost.\n\
                 # TYPE omega_dual_brain_estimated_cost_usd gauge\n\
                 omega_dual_brain_estimated_cost_usd {:.6}\n\
                 # HELP omega_dual_brain_shan_again_active 1 when router is in ShanAgain regime.\n\
                 # TYPE omega_dual_brain_shan_again_active gauge\n\
                 omega_dual_brain_shan_again_active {}\n",
                st.fast_steps,
                st.slow_escalations,
                st.approvals_blocked,
                guard.macros.active_len(),
                guard.macro_replays_total,
                estimated_cost_usd,
                shan_again_active,
            )
        };
        Ok(text)
    }
}

#[allow(dead_code)]
fn _assert_decision_serializable(_: &RouteDecision) {}
