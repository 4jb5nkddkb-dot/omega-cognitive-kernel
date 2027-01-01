from __future__ import annotations

from os import PathLike
from typing import Any, Callable, TypeAlias
from types import TracebackType


class Kernel:
    """Stateful cognitive kernel using the built-in simulated adapters."""

    @staticmethod
    def new() -> Kernel: ...

    @staticmethod
    def with_state_path(state_path: str) -> Kernel: ...

    @staticmethod
    def open(state_path: str | None = None) -> Kernel: ...

    @staticmethod
    def in_memory() -> Kernel:
        """Create a kernel backed by an in-memory snapshot store."""
        ...

    @staticmethod
    def from_config_path(config_path: str) -> Kernel: ...

    def step(self, goal: str) -> _RunReport: ...
    def run(self, goal: str, steps: int) -> _RunReport: ...
    def status(self) -> _KernelStatus: ...
    def metrics_snapshot(self) -> KernelMetricsSnapshot: ...
    def save(self) -> None: ...
    def snapshot_json(self) -> str: ...
    def apply_snapshot_json(self, json: str) -> None: ...
    def set_strategy_weight(self, name: str, weight: float) -> bool: ...
    def set_l2_enabled(self, enabled: bool) -> None: ...
    def set_audit_max_bytes(self, max_bytes: int) -> None: ...
    def audit_max_bytes(self) -> int: ...
    def redact_user_content(self) -> bool: ...
    def set_redact_user_content(self, enabled: bool) -> None: ...
    def has_custom_state_store(self) -> bool: ...
    def list_checkpoints(self) -> list[_CheckpointMeta]: ...
    def create_checkpoint(self, label: str) -> _CheckpointMeta: ...
    def rollback(self, checkpoint_id: str) -> None: ...
    def replay_trajectory(self, tail_n: int) -> _TrajectoryReplaySummary: ...
    def state_path(self) -> str: ...
    def autosave(self) -> bool: ...
    def set_autosave(self, value: bool) -> None: ...
    def auto_checkpoint_on_patch(self) -> bool: ...
    def set_auto_checkpoint_on_patch(self, value: bool) -> None: ...
    def dump_trajectory(self) -> bool: ...
    def set_dump_trajectory(self, value: bool) -> None: ...
    def trajectory_max_bytes(self) -> int: ...
    def set_trajectory_max_bytes(self, value: int) -> None: ...

    def __enter__(self) -> Kernel: ...
    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: object | None,
    ) -> bool: ...


class KernelMetricsSnapshot:
    @property
    def steps_total(self) -> int: ...

    @property
    def cases_in_memory(self) -> int: ...

    @property
    def case_memory_capacity(self) -> int: ...

    @property
    def strategies_in_memory(self) -> int: ...

    @property
    def active_modules(self) -> int: ...

    @property
    def retained_patch_history(self) -> int: ...

    @property
    def average_prediction_error(self) -> float: ...

    @property
    def adaptation_score(self) -> float: ...

    @property
    def error_damping(self) -> float: ...

    @property
    def explore_bonus(self) -> float: ...

    @property
    def risk_tolerance(self) -> float: ...

    @property
    def max_risk(self) -> float: ...

    @property
    def self_modify_enabled(self) -> bool: ...

    @property
    def l2_enabled(self) -> bool: ...

    @property
    def l2_in_fixed_point(self) -> bool: ...

    @property
    def l2_defensive_mode(self) -> bool: ...

    @property
    def l2_gate_state(self) -> str: ...

    @property
    def l2_dwell_steps(self) -> int: ...

    @property
    def l2_alignment_score(self) -> float: ...

    @property
    def l2_alpha(self) -> float: ...

    @property
    def l2_beta(self) -> float: ...

    @property
    def l2_lyapunov_potential(self) -> float: ...

    @property
    def l2_dayan_residual(self) -> float: ...

    @property
    def l2_lyapunov_veto(self) -> bool: ...

    @property
    def l2_meta_cache_hit(self) -> bool: ...

    @property
    def l2_meta_cache_entries(self) -> int: ...

    @property
    def l2_commit_cooldown_remaining(self) -> int: ...

    @property
    def l2_negative_consequence_streak(self) -> int: ...

    @property
    def l2_last_consequence_score(self) -> float: ...


class ClosedLoopSession:
    @staticmethod
    def from_preset(
        preset: str,
        state_path: str | None = None,
        shadow_mode: bool = False,
        policy_schema_json: str | None = None,
    ) -> ClosedLoopSession: ...

    def __enter__(self) -> ClosedLoopSession: ...
    def __exit__(
        self,
        exc_type: type[BaseException] | None,
        exc_value: BaseException | None,
        traceback: object | None,
    ) -> bool: ...

    def switches_json(self) -> str: ...
    def step_internal_json(self) -> str: ...
    def step_external_json(
        self,
        step_id: int,
        prediction_error: float,
        observed_risk: float = 0.0,
        signal_window: list[float] | None = None,
        last_outcome: str | None = None,
    ) -> str: ...


class AuditLog:
    @staticmethod
    def beside_state(state_path: str) -> AuditLog: ...

    def read_all(self) -> list[_AuditRecord]: ...
    def tail(self, n: int) -> list[_AuditRecord]: ...
    def byte_len(self) -> int: ...
    def poll_after(self, offset: int) -> tuple[list[_AuditRecord], int]: ...
    def summarize(self) -> _AuditSummary: ...


class CheckpointStore:
    @staticmethod
    def beside_state(state_path: str) -> CheckpointStore: ...

    def list(self) -> list[_CheckpointMeta]: ...
    def load_snapshot(self, checkpoint_id: str) -> str: ...


class _KernelStatus:
    schema_version: int
    total_steps: int
    avg_prediction_error: float
    adaptation_score: float
    error_damping: float
    explore_bonus: float
    risk_tolerance: float
    active_modules: int
    strategy_count: int
    case_count: int
    state_path: str
    checkpoint_count: int
    in_fixed_point: bool
    dwell_steps: int
    last_alignment_score: float
    max_risk: float
    self_modify_enabled: bool
    l2_enabled: bool
    l2_commit_cooldown: int
    last_l2_consequence_score: float
    l2_defensive_mode: bool
    l2_negative_consequence_streak: int
    last_l2_decision: str | None
    l2_gate_state: str | None
    l2_alpha: float
    l2_expert_weights: dict[str, float]
    l2_beta: float
    l2_lyapunov_potential: float
    l2_lyapunov_veto: bool
    l2_meta_cache_hit: bool
    l2_dayan_residual: float
    l2_applied_policy: str | None
    l2_pending_policy: str | None
    l2_meta_cache_entries: int
    l2_last_rejection_reason: str | None


class _RunReport:
    steps: int
    patches_accepted: int
    early_avg_err: float
    final_avg_err: float
    final_damping: float
    error_decreased: bool
    last_actions: list[str]


class _CheckpointMeta:
    id: str
    label: str
    step: int
    created_at: str
    avg_err: float
    damping: float


class _Step:
    step: int
    goal: str
    action: str
    avg_err: float
    damping: float


class _PatchAccepted:
    step: int
    patch_id: str
    damping: float
    description: str


class _PatchRejected:
    step: int
    reason: str


class _Checkpoint:
    checkpoint_id: str
    step: int
    label: str


class _Rollback:
    checkpoint_id: str
    step_before: int


class _TaskEpisode:
    task: str
    reward: float
    steps: int


class _ToolAllowed:
    tool: str


class _ToolDenied:
    tool: str
    reason: str


class _FixedPointEntered:
    step: int
    alignment_score: float


class _FixedPointExited:
    step: int
    alignment_score: float
    dwell_steps: int


class _L2ModulationProposed:
    step: int
    score: float


class _L2ModulationCommitted:
    step: int
    score: float
    gain: float


class _ExternalStep:
    step_id: int
    prediction_error: float
    observed_risk: float
    l1_gate: str
    keep_steady: bool
    patch_id: str | None


class _ExternalRollback:
    step_id: int
    checkpoint_id: str
    consecutive_rollbacks: int
    next_cooldown: int


class _ExternalStepDuplicate:
    step_id: int
    last_step_id: int


_AuditEvent: TypeAlias = (
    _Step
    | _PatchAccepted
    | _PatchRejected
    | _Checkpoint
    | _Rollback
    | _TaskEpisode
    | _ToolAllowed
    | _ToolDenied
    | _FixedPointEntered
    | _FixedPointExited
    | _L2ModulationProposed
    | _L2ModulationCommitted
    | _ExternalStep
    | _ExternalRollback
    | _ExternalStepDuplicate
)


class _AuditRecord:
    ts: str
    event: _AuditEvent


class _AuditSummary:
    total_events: int
    steps: int
    patches_accepted: int
    patches_rejected: int
    checkpoints: int
    rollbacks: int
    task_episodes: int
    tools_allowed: int
    tools_denied: int
    fixed_point_enters: int
    fixed_point_exits: int
    l2_modulation_proposals: int
    l2_modulation_commits: int
    first_ts: str | None
    last_ts: str | None
    last_action: str | None
    last_avg_err: float | None
    last_damping: float | None
    action_counts: list[tuple[str, int]]


class _TrajectoryReplayRow:
    step: int
    action: str
    patched: bool
    avg_err: float | None
    goal: str | None
    l2_decision: str | None
    l2_gate_state: str | None
    l2_alpha: float
    l2_expert_weights: dict[str, float]
    l2_beta: float
    l2_lyapunov_potential: float
    l2_lyapunov_veto: bool
    l2_meta_cache_hit: bool
    l2_dayan_residual: float
    l2_applied_policy: str | None
    l2_pending_policy: str | None


class _TrajectoryReplaySummary:
    path: str
    rows: int
    patches: int
    first_avg_err: float | None
    last_avg_err: float | None
    action_counts: list[tuple[str, int]]
    tail: list[_TrajectoryReplayRow]

class AdaptiveSession:
    """Durable Adaptive Kernel Protocol v1 session (Keep / Shadow / explicit Active)."""

    @staticmethod
    def open_keep(
        baseline_params: dict[str, float],
        state_path: str | None = None,
    ) -> AdaptiveSession: ...
    @staticmethod
    def open_shadow(
        baseline_params: dict[str, float],
        state_path: str | None = None,
    ) -> AdaptiveSession: ...
    @staticmethod
    def open_active(
        baseline_params: dict[str, float],
        state_path: str | None = None,
    ) -> AdaptiveSession: ...
    def propose(
        self,
        request_id: str,
        proposal_id: str,
        request_digest: str,
        requested_mode: str,
        candidate_params: dict[str, float] | None = None,
    ) -> str: ...
    def acknowledge_applied(
        self,
        proposal_id: str,
        execution_id: str,
        applied_params: dict[str, float],
    ) -> str: ...
    def feedback_completed(
        self,
        feedback_id: str,
        proposal_id: str,
        execution_id: str,
        reward: float,
        error_delta: float,
        risk_delta: float,
    ) -> str: ...
    def feedback_unknown(
        self,
        feedback_id: str,
        proposal_id: str,
        execution_id: str,
    ) -> str: ...
    def recommend_recovery(self, recovery_params: dict[str, float]) -> str: ...
    def confirmed_policy_json(self) -> str: ...
    def active_permission_granted(self) -> bool: ...
    def schema_version(self) -> int: ...
    def set_parameter_bounds(self, bounds: dict[str, dict[str, float]]) -> None: ...
    def to_prometheus_text(self) -> str: ...
    def __enter__(self) -> AdaptiveSession: ...
    def __exit__(
        self,
        exc_type: type[BaseException] | None = None,
        exc_val: BaseException | None = None,
        exc_tb: TracebackType | None = None,
    ) -> bool: ...


class AdaptiveGuard:
    """High-level, zero-boilerplate Python guardrail wrapping `AdaptiveSession`."""

    @staticmethod
    def keep(
        baseline_params: dict[str, float],
        state_path: str | None = None,
        bounds: dict[str, dict[str, float]] | None = None,
    ) -> AdaptiveGuard: ...
    @staticmethod
    def shadow(
        baseline_params: dict[str, float],
        state_path: str | None = None,
        bounds: dict[str, dict[str, float]] | None = None,
    ) -> AdaptiveGuard: ...
    @staticmethod
    def active(
        baseline_params: dict[str, float],
        state_path: str | None = None,
        bounds: dict[str, dict[str, float]] | None = None,
    ) -> AdaptiveGuard: ...
    def params(self) -> dict[str, float]: ...
    def clamp_params(self, params: dict[str, float]) -> dict[str, float]: ...
    def propose_and_apply(
        self,
        candidate_params: dict[str, float] | None = None,
        request_digest: str | None = None,
        clamp: bool = False,
    ) -> dict[str, Any]: ...
    def record_outcome(
        self,
        proposal_id: str,
        reward: float,
        error_delta: float = 0.0,
        risk_delta: float = 0.0,
    ) -> dict[str, Any]: ...
    def record_unknown(self, proposal_id: str) -> dict[str, Any]: ...
    def record_witness(
        self,
        receipt: dict[str, Any],
        anchored_params: dict[str, float] | None = None,
    ) -> None: ...
    def witness_anchor_params(self) -> dict[str, float] | None: ...
    def witness_history(self) -> list[dict[str, Any]]: ...
    def recommend_recovery(
        self,
        recovery_params: dict[str, float] | None = None,
    ) -> dict[str, Any]: ...
    def set_bounds(self, bounds: dict[str, dict[str, float]]) -> None: ...
    def to_prometheus_text(self) -> str: ...
    def stats(self) -> dict[str, Any]: ...
    def __enter__(self) -> AdaptiveGuard: ...
    def __exit__(
        self,
        exc_type: type[BaseException] | None = None,
        exc_val: BaseException | None = None,
        exc_tb: TracebackType | None = None,
    ) -> bool: ...


class ScopedAdaptiveGuard:
    """Thread-safe multi-route namespace manager isolating one `AdaptiveGuard` per scope."""

    def __init__(self, state_dir: str | PathLike[str] | None = None) -> None: ...
    def register(
        self,
        scope: str,
        baseline: dict[str, float],
        mode: str = "shadow",
        bounds: dict[str, dict[str, float]] | None = None,
    ) -> AdaptiveGuard: ...
    def guard(self, scope: str) -> AdaptiveGuard: ...
    def remove(self, scope: str) -> bool: ...
    def scopes(self) -> list[str]: ...
    def params(self, scope: str) -> dict[str, float]: ...
    def set_bounds(self, scope: str, bounds: dict[str, dict[str, float]]) -> None: ...
    def propose_and_apply(
        self,
        scope: str,
        candidate_params: dict[str, float] | None = None,
        request_digest: str | None = None,
        clamp: bool = False,
    ) -> dict[str, Any]: ...
    def record_outcome(
        self,
        scope: str,
        proposal_id: str,
        reward: float,
        error_delta: float = 0.0,
        risk_delta: float = 0.0,
    ) -> dict[str, Any]: ...
    def record_unknown(self, scope: str, proposal_id: str) -> dict[str, Any]: ...
    def record_witness(
        self,
        scope: str,
        receipt: dict[str, Any],
        anchored_params: dict[str, float] | None = None,
    ) -> None: ...
    def witness_anchor_params(self, scope: str) -> dict[str, float] | None: ...
    def witness_history(self, scope: str) -> list[dict[str, Any]]: ...
    def recommend_recovery(
        self,
        scope: str,
        recovery_params: dict[str, float] | None = None,
    ) -> dict[str, Any]: ...
    def stats(self, scope: str) -> dict[str, Any]: ...
    def all_stats(self) -> dict[str, dict[str, Any]]: ...
    def to_prometheus_text(self) -> str: ...
    def __enter__(self) -> ScopedAdaptiveGuard: ...
    def __exit__(
        self,
        exc_type: type[BaseException] | None = None,
        exc_val: BaseException | None = None,
        exc_tb: TracebackType | None = None,
    ) -> bool: ...


class AttributionTracker:
    """Thread-safe error attribution classifier (`none`/`sensor`/`model`/`input`) and `shan`/`not_shan`/`shan_again` streak tracker."""

    def __init__(
        self,
        min_sensor_confidence: float = 0.50,
        healthy_error_threshold: float = 0.35,
        enter_not_shan_streak: int = 2,
        recover_shan_streak: int = 3,
    ) -> None: ...
    def observe(
        self,
        error: float,
        sensor_confidence: float = 1.0,
        input_valid: bool = True,
    ) -> dict[str, Any]: ...
    def set_anchor_hash(self, anchor_hash: str) -> None: ...
    def record_wall_hit(self, wall: str) -> None: ...
    def mark_calibrated(self, note: str, verified: bool = True) -> None: ...
    def regime(self) -> str: ...
    def is_steady(self) -> bool: ...
    def witness_cycles(self) -> int: ...
    def good_streak(self) -> int: ...
    def bad_streak(self) -> int: ...


class RuntimeController:
    """Python control plane for daemon event injection, runtime status queries, and HITL approvals."""

    def __init__(self, state_dir: str | PathLike[str] | None = None) -> None: ...
    @property
    def state_dir(self) -> str: ...
    def inject_event(
        self,
        topic: str,
        payload: Any | None = None,
        source: str = "python-sdk",
    ) -> dict[str, Any]: ...
    def status(self) -> dict[str, Any]: ...
    def self_model(self) -> dict[str, Any]: ...
    def create_approval_ticket(
        self,
        server: str,
        tool: str,
        arguments: Any | None = None,
        reason: str = "destructive tool requires approval",
        ttl_secs: int = 900,
        trace_id: str | None = None,
        task_id: str | None = None,
    ) -> dict[str, Any]: ...
    def list_approvals(self, status: str | None = None) -> list[dict[str, Any]]: ...
    def approve(
        self,
        ticket_id: str,
        actor: str = "python-sdk",
        note: str | None = None,
    ) -> dict[str, Any]: ...
    def deny(
        self,
        ticket_id: str,
        actor: str = "python-sdk",
        note: str | None = None,
    ) -> dict[str, Any]: ...


class DualBrainController:
    """Dual-Brain Computer Use router, Alaya macro store, kill switch, and Prometheus metrics."""

    def __init__(
        self,
        fast_confidence_threshold: float = 0.75,
        require_state_change_for_mutating: bool = True,
        enter_not_shan_streak: int = 2,
        recover_shan_streak: int = 2,
        kill_switch_path: str | None = None,
        macro_store_path: str | None = None,
        fast_usd_per_million_tokens: float = 0.0,
        slow_usd_per_million_tokens: float = 5.0,
    ) -> None: ...
    def route_fast(
        self,
        domain: str,
        state_hash: str,
        action_name: str,
        target: str,
        risk_tier: str,
        confidence: float,
        summary: str = "",
        rationale: str = "",
        expected_state_hash: str | None = None,
        approval_token: str | None = None,
        fast_tokens: int = 0,
    ) -> dict[str, Any]: ...
    def apply_slow_plan(
        self,
        action_name: str,
        target: str,
        risk_tier: str,
        calibration_note: str,
        verified: bool = True,
        expected_state_hash: str | None = None,
        approval_token: str | None = None,
        slow_tokens: int = 0,
    ) -> dict[str, Any]: ...
    def record_verification(
        self,
        domain: str,
        goal: str,
        action_name: str,
        target: str,
        risk_tier: str,
        before_hash: str,
        after_hash: str,
        state_changed: bool,
        matched_expected: bool,
        error: float,
        sensor_confidence: float = 0.98,
        auto_distill_macro: bool = True,
    ) -> dict[str, Any]: ...
    def lookup_macro(
        self,
        domain: str,
        state_hash: str,
        goal: str,
        record_hit: bool = False,
    ) -> dict[str, Any] | None: ...
    def revoke_macro(
        self,
        domain: str,
        trigger_state_hash: str,
        goal: str,
    ) -> bool: ...
    def save_macros(self, path: str) -> None: ...
    def load_macros(self, path: str) -> int: ...
    def prune_expired_macros(self, now_epoch_secs: int) -> int: ...
    def engage_kill_switch(self, reason: str) -> None: ...
    def clear_kill_switch(self) -> None: ...
    def is_halted(self) -> bool: ...
    def stats(self) -> dict[str, Any]: ...
    def prometheus_metrics(self) -> str: ...

class AgentRuntimeV6:
    """Bounded Autonomous Agent runtime bridge (`v6.0`, default L2BoundedReversible).

    .. deprecated::
        Use `AgentRuntimeV10` for new code. This class emits a
        `DeprecationWarning` on construction and will be removed in a
        future major release; see `docs/PYTHON_API_DEPRECATION.md`.
    """

    def __init__(
        self,
        state_dir: str | PathLike[str] | None = None,
        autonomy_level: str = "l2_bounded_reversible",
    ) -> None: ...
    def autonomy_level(self) -> str: ...
    def attach_lease(
        self,
        lease_id: str,
        max_level: str,
        allowed_scopes: list[str],
        ttl_secs: int,
        max_steps: int,
        max_cost_micros: int,
        signing_secret: bytes,
    ) -> dict[str, Any]: ...
    def evaluate_autonomy(
        self,
        risk_tier: str,
        scope: str,
        has_checkpoint: bool = False,
        in_hard_sandbox: bool = False,
    ) -> dict[str, Any]: ...
    def trip_kill_switch(self, reason: str) -> None: ...
    def validate_plan_json(self, plan_json: str) -> dict[str, Any]: ...
    def build_repo_bugfix_plan(
        self,
        goal_id: str,
        objective: str,
        target_file: str,
        initial_search: str,
        initial_replace: str,
        test_command: list[str],
        max_replans: int = 2,
    ) -> str: ...
    def run_repo_fix_plan(
        self,
        repo_root: str | PathLike[str],
        plan_json: str,
        state_path: str | PathLike[str] | None = None,
        autonomy_level: str | None = None,
        planner_fn: Callable[[str, str, str, str | None], Any] | None = None,
        verifier_fn: Callable[[str, str, str, str | None], Any] | None = None,
        skip_verifier: bool = False,
        max_tokens: int | None = None,
        max_cost_micros: int | None = None,
        sandbox_mode: str = "strict",
        sandbox_image: str | None = None,
        sandbox_allow_network: bool = False,
    ) -> dict[str, Any]: ...
    def resume_hitl(
        self,
        repo_root: str | PathLike[str],
        approve_node_id: str,
        state_path: str | PathLike[str] | None = None,
        planner_fn: Callable[[str, str, str, str | None], Any] | None = None,
        verifier_fn: Callable[[str, str, str, str | None], Any] | None = None,
        skip_verifier: bool = False,
        max_tokens: int | None = None,
        max_cost_micros: int | None = None,
        sandbox_mode: str = "strict",
        sandbox_image: str | None = None,
        sandbox_allow_network: bool = False,
    ) -> dict[str, Any]: ...
    def deny_hitl(
        self,
        deny_node_id: str,
        reason: str = "denied by operator",
        state_path: str | PathLike[str] | None = None,
    ) -> dict[str, Any]: ...
    def render_top_view(
        self,
        state_path: str | PathLike[str] | None = None,
        repo_root: str | PathLike[str] | None = None,
    ) -> str: ...
    def inspect_repo_world(
        self,
        repo_root: str | PathLike[str],
        watched_files: list[str] | None = None,
    ) -> dict[str, Any]: ...
    def record_negative_constraint(
        self,
        scope: str,
        pattern_summary: str,
        avoid_instruction: str,
    ) -> None: ...
    def matching_constraints(
        self,
        context: str,
        limit: int = 5,
    ) -> list[dict[str, Any]]: ...
    def consolidate_memory(self) -> dict[str, Any]: ...
    def select_top_k_tools(
        self,
        tools_json: str,
        intent: str,
        top_k: int = 5,
    ) -> list[dict[str, Any]]: ...
    def audit_synthesized_source(self, source_code: str) -> dict[str, Any]: ...
    def init_git_repository(self, dir: str | PathLike[str]) -> str: ...
    def collect_follow_up_context(
        self,
        repo_root: str | PathLike[str],
        prior_objective: str | None = None,
        prior_report: dict[str, Any] | str | None = None,
    ) -> str: ...
    def build_pr_summary_markdown(
        self,
        repo_root: str | PathLike[str],
        report: dict[str, Any] | str,
        objective: str,
        test_command: list[str] | None = None,
    ) -> str: ...
    def discover_mcp_stdio_tools(
        self,
        server_name: str,
        command: str,
        args: list[str] | None = None,
        allow_read_tools: list[str] | None = None,
        deny_tools: list[str] | None = None,
        trust_read_only_hint: bool = False,
        autonomy_level: str | None = None,
    ) -> dict[str, Any]: ...
    def probe_available_sandboxes(self) -> dict[str, Any]: ...
    def build_repo_map(
        self,
        repo_root: str | PathLike[str],
        subdir: str | None = None,
        focus_text: str | None = None,
        max_files: int = 32,
        max_symbols_per_file: int = 16,
        max_bytes: int = 8192,
    ) -> dict[str, Any]: ...
    def apply_unified_diff(
        self,
        original: str,
        unified_diff: str,
    ) -> dict[str, Any]: ...
    def create_github_pr(
        self,
        repo_root: str | PathLike[str],
        title: str | None = None,
        body: str | None = None,
        base: str | None = None,
        head: str | None = None,
        draft: bool = False,
        dry_run: bool = True,
        confirmed: bool = False,
    ) -> dict[str, Any]: ...

class AgentRuntimeV7:
    """.. deprecated:: Use `AgentRuntimeV10`; emits `DeprecationWarning` on construction (see `docs/PYTHON_API_DEPRECATION.md`)."""

    def __init__(self, autonomy_level: str = "l2_bounded_reversible") -> None: ...
    @property
    def autonomy_level(self) -> str: ...
    def inspect_repo_ecosystem(
        self,
        repo_root: str | PathLike[str],
        query: str | None = None,
    ) -> dict[str, Any]: ...
    def run_react_fix_callback(
        self,
        repo_root: str | PathLike[str],
        objective: str,
        test_command: list[str],
        planner_callback: Callable[[str, str, str], str],
        fast_callback: Callable[[str, str, str], str] | None = None,
        max_turns: int = 8,
        max_writes: int = 8,
        create_branch: str | None = None,
        commit_message: str | None = None,
        cascade_escalate_after_failures: int = 2,
        sandbox_mode: str = "strict",
    ) -> dict[str, Any]: ...
    def run_react_fix_http(
        self,
        repo_root: str | PathLike[str],
        objective: str,
        test_command: list[str],
        llm_provider: str = "auto",
        llm_base_url: str | None = None,
        llm_model: str | None = None,
        llm_api_key_env: str | None = None,
        fast_llm_provider: str = "auto",
        fast_llm_base_url: str | None = None,
        fast_llm_model: str | None = None,
        fast_llm_api_key_env: str | None = None,
        max_turns: int = 8,
        max_writes: int = 8,
        sandbox_mode: str = "strict",
        allow_insecure_http: bool = False,
    ) -> dict[str, Any]: ...
    def builtin_eval_suite(self) -> dict[str, Any]: ...
    def expanded_eval_suite(self) -> dict[str, Any]: ...
    def run_eval_suite(
        self,
        suite_json: str | None = None,
        suite_preset: str | None = None,
        label: str = "python-eval",
        engine: str = "react",
        offline_reference: bool = True,
        llm_provider: str = "auto",
        llm_base_url: str | None = None,
        llm_model: str | None = None,
        llm_api_key_env: str | None = None,
        fast_llm_provider: str = "auto",
        fast_llm_base_url: str | None = None,
        fast_llm_model: str | None = None,
        fast_llm_api_key_env: str | None = None,
        sandbox_mode: str = "strict",
        allow_insecure_http: bool = False,
        adaptive_routing: str = "keep",
    ) -> dict[str, Any]: ...
    def compare_eval_reports(self, reports_json: list[str]) -> dict[str, Any]: ...
    def export_agent_card(
        self,
        service_url: str = "http://127.0.0.1:8787",
        repo_root: str | PathLike[str] | None = None,
        name: str | None = None,
        allow_insecure_http: bool = False,
    ) -> dict[str, Any]: ...
    def a2a_rpc(self, request_json: str) -> dict[str, Any]: ...
    def trip_a2a_kill_switch(self, reason: str) -> None: ...
    def run_multi_role_fix_callback(
        self,
        repo_root: str | PathLike[str],
        objective: str,
        test_command: list[str],
        coder_callback: Callable[[str, str, str], str],
        auditor_callback: Callable[[str, str, str], str] | None = None,
        max_turns: int = 8,
        max_writes: int = 8,
        forbid_unsafe_rust: bool = True,
        sandbox_mode: str = "strict"
    ) -> dict[str, Any]: ...
    def run_ci_autofix_callback(
        self,
        repo_root: str | PathLike[str],
        event_json: str,
        coder_callback: Callable[[str, str, str], str],
        auditor_callback: Callable[[str, str, str], str] | None = None,
        require_hard_sandbox: bool = False,
        confirm_pr_create: bool = False,
        sandbox_mode: str = "strict"
    ) -> dict[str, Any]: ...

class AgentRuntimeV8:
    """.. deprecated:: Use `AgentRuntimeV10`; emits `DeprecationWarning` on construction (see `docs/PYTHON_API_DEPRECATION.md`)."""

    def __init__(
        self,
        store_path: str | PathLike[str],
        autonomy_level: str = "l2_bounded_reversible",
        require_multi_role_audit: bool = False,
        require_hard_sandbox: bool = False,
    ) -> None: ...
    @property
    def autonomy_level(self) -> str: ...
    @property
    def kill_switch_tripped(self) -> bool: ...
    def fleet_trip_kill_switch(self) -> None: ...
    def fleet_reset_kill_switch(self) -> None: ...
    def fleet_enqueue(
        self,
        job_id: str,
        repo_root: str | PathLike[str],
        objective: str,
        test_command: list[str],
        engine: str = "multi_role",
        priority: str = "normal",
        max_turns: int = 8,
        sandbox_mode: str = "strict",
        max_tokens: int | None = None,
        max_cost_micros: int | None = None,
        autonomy_level: str | None = None,
        max_retries: int = 1,
    ) -> dict[str, Any]: ...
    def fleet_list(self) -> list[dict[str, Any]]: ...
    def fleet_get(self, job_id: str) -> dict[str, Any] | None: ...
    def fleet_summary(self) -> dict[str, Any]: ...
    def fleet_cancel(
        self,
        job_id: str,
        reason: str = "canceled by operator",
    ) -> dict[str, Any]: ...
    def fleet_recover(self) -> int: ...
    def fleet_run_batch_callback(
        self,
        executor_callback: Callable[[dict[str, Any]], dict[str, Any]],
        max_concurrency: int = 2,
        max_fleet_tokens: int | None = None,
        max_fleet_cost_micros: int | None = None,
    ) -> dict[str, Any]: ...
    def federation_register_peer(
        self,
        peer_id: str,
        base_url: str,
        bearer_token_env: str | None = None,
        priority: int = 100,
        timeout_secs: int = 15,
        allow_insecure_http: bool = False,
    ) -> dict[str, Any]: ...
    def federation_remove_peer(self, peer_id: str) -> bool: ...
    def federation_list_peers(self) -> list[dict[str, Any]]: ...
    def federation_discover_peer(self, peer_id: str) -> dict[str, Any]: ...
    def federation_discover_all(self) -> list[dict[str, Any]]: ...
    def federation_dispatch(
        self,
        task_id: str,
        prompt: str,
        skill_id: str | None = None,
        session_id: str | None = None,
        preferred_peer_id: str | None = None,
        allow_failover: bool = True,
    ) -> dict[str, Any]: ...
    def federation_save_peers(self, path: str | PathLike[str]) -> None: ...
    def federation_load_peers(self, path: str | PathLike[str]) -> int: ...
    def tower_summary(self) -> dict[str, Any]: ...
    def tower_render_html(self, refresh_secs: int | None = None) -> str: ...


class AgentRuntimeV9:
    """v9.0 Semantic LSP Bridge, Cross-Repository Memory Graph, and SHA-256 Fleet Audit Ledger.

    .. deprecated::
        Use `AgentRuntimeV10` for new code. This class emits a
        `DeprecationWarning` on construction and will be removed in a
        future major release; see `docs/PYTHON_API_DEPRECATION.md`.
    """

    def __init__(self) -> None: ...
    def lsp_probe(self, repo_root: str | PathLike[str]) -> str: ...
    def lsp_definition(
        self,
        repo_root: str | PathLike[str],
        relative_path: str,
        line: int,
        character: int = 0,
    ) -> str: ...
    def lsp_references(
        self,
        repo_root: str | PathLike[str],
        relative_path: str,
        line: int,
        character: int = 0,
        include_declaration: bool = True,
    ) -> str: ...
    def lsp_symbols(
        self,
        repo_root: str | PathLike[str],
        relative_path: str,
    ) -> str: ...
    def memory_graph_record(
        self,
        graph_path: str | PathLike[str],
        repo_id: str,
        objective: str,
        succeeded: bool,
        summary: str,
        patterns: list[str] | None = None,
        fix_recipe: str | None = None,
        files_touched: list[str] | None = None,
        tags: list[str] | None = None,
    ) -> str: ...
    def memory_graph_recall(
        self,
        graph_path: str | PathLike[str],
        query: str,
        target_repo: str | None = None,
        top_k: int = 5,
    ) -> str: ...
    def memory_graph_stats(self, graph_path: str | PathLike[str]) -> str: ...
    def memory_graph_export_dot(self, graph_path: str | PathLike[str]) -> str: ...
    def fleet_audit_append(
        self,
        ledger_path: str | PathLike[str],
        kind: str,
        actor: str,
        detail: str,
        job_id: str | None = None,
        repo_id: str | None = None,
    ) -> str: ...
    def fleet_audit_verify(self, ledger_path: str | PathLike[str]) -> str: ...
    def fleet_audit_list(
        self,
        ledger_path: str | PathLike[str],
        since_seq: int = 0,
    ) -> str: ...


class AgentRuntimeV10:
    """v10.0 Semantic LSP Refactoring, Federated Audit, and Enterprise OTel/Prometheus Control Plane."""

    def __init__(self) -> None: ...
    def lsp_diagnostics(
        self,
        repo_root: str | PathLike[str],
        relative_path: str,
    ) -> str: ...
    def lsp_hover(
        self,
        repo_root: str | PathLike[str],
        relative_path: str,
        line: int,
        character: int = 0,
    ) -> str: ...
    def lsp_workspace_symbols(
        self,
        repo_root: str | PathLike[str],
        query: str = "",
    ) -> str: ...
    def lsp_rename(
        self,
        repo_root: str | PathLike[str],
        relative_path: str,
        line: int,
        character: int,
        new_name: str,
        dry_run: bool = True,
    ) -> str: ...
    def federated_audit_ingest(
        self,
        store_path: str | PathLike[str],
        node_id: str,
        cluster_id: str,
        ledger_path: str | PathLike[str],
    ) -> str: ...
    def federated_audit_verify(self, store_path: str | PathLike[str]) -> str: ...
    def otel_export_json(
        self,
        service_name: str,
        span_name: str,
        cluster_id: str | None = None,
        traceparent: str | None = None,
        duration_ms: int = 1,
        attributes: dict[str, str] | None = None,
    ) -> str: ...
    def prometheus_metrics_snapshot(
        self,
        cluster_id: str,
        node_id: str = "cp-main",
        jobs_completed: int = 0,
        jobs_failed: int = 0,
        nodes_registered: int = 0,
        audit_entries: int = 0,
        lsp_queries_live: int = 0,
        lsp_renames_applied: int = 0,
        security_rejections: int = 0,
    ) -> str: ...


def v5_contract_manifest() -> dict[str, Any]: ...
def v6_contract_manifest() -> dict[str, Any]: ...
