use clap::{Parser, Subcommand, ValueEnum};
use omega_cognitive_kernel::api::{ExternalOutcome, LoopBenchmarkScenario};
use omega_cognitive_kernel::config::LoopPreset;
use omega_cognitive_kernel::task::{
    L2_GAIN_DEFAULT_EPISODES, L2_GAIN_DEFAULT_RUNS, L2_GAIN_DEFAULT_STEPS,
};
use std::path::PathBuf;

#[derive(Copy, Clone, Debug, ValueEnum)]
pub(crate) enum CliLoopBenchmarkScenario {
    Steady,
    Shift,
    Noisy,
}

impl From<CliLoopBenchmarkScenario> for LoopBenchmarkScenario {
    fn from(scenario: CliLoopBenchmarkScenario) -> Self {
        match scenario {
            CliLoopBenchmarkScenario::Steady => Self::Steady,
            CliLoopBenchmarkScenario::Shift => Self::Shift,
            CliLoopBenchmarkScenario::Noisy => Self::Noisy,
        }
    }
}
#[derive(Copy, Clone, Debug, ValueEnum)]
pub(crate) enum CliLoopPreset {
    Deterministic,
    HotPatcher,
    MetaGuard,
    FastAdapt,
    SteadyPrior,
    ControlPlane,
    FullKernel,
}

impl From<CliLoopPreset> for LoopPreset {
    fn from(preset: CliLoopPreset) -> Self {
        match preset {
            CliLoopPreset::Deterministic => Self::Deterministic,
            CliLoopPreset::HotPatcher => Self::HotPatcher,
            CliLoopPreset::MetaGuard => Self::MetaGuard,
            CliLoopPreset::FastAdapt => Self::FastAdapt,
            CliLoopPreset::SteadyPrior => Self::SteadyPrior,
            CliLoopPreset::ControlPlane => Self::ControlPlane,
            CliLoopPreset::FullKernel => Self::FullKernel,
        }
    }
}

#[derive(Copy, Clone, Debug, ValueEnum)]
pub(crate) enum CliExternalOutcome {
    Improved,
    Degraded,
    Timeout,
}

impl From<CliExternalOutcome> for ExternalOutcome {
    fn from(outcome: CliExternalOutcome) -> Self {
        match outcome {
            CliExternalOutcome::Improved => Self::AcceptedAndImproved,
            CliExternalOutcome::Degraded => Self::Degraded,
            CliExternalOutcome::Timeout => Self::TimeoutOrSkipped,
        }
    }
}

#[derive(Parser)]
#[command(
    name = "omega-kernel",
    version,
    about = "Omega Cognitive Kernel — self-improving cognitive runtime (L0/L1/L2)"
)]
pub(crate) struct Cli {
    /// Path to omega.toml (optional). Applied after open; --state overrides config state_path.
    #[arg(long, global = true)]
    pub(crate) config: Option<PathBuf>,
    #[arg(long, global = true, conflicts_with = "store")]
    pub(crate) state: Option<PathBuf>,
    /// State store URI (default: file storage). Use `sqlite://<path>` with the sqlite feature.
    /// Relative paths resolve from the current working directory; use `sqlite:///path` for absolute paths.
    /// This replaces state_path from --config and cannot be combined with --state.
    #[arg(long, global = true, value_name = "URI")]
    pub(crate) store: Option<String>,
    /// Closed-loop layer preset (deterministic, hot-patcher, meta-guard, fast-adapt, steady-prior, control-plane, full-kernel).
    #[arg(long, global = true, value_enum)]
    pub(crate) preset: Option<CliLoopPreset>,
    #[command(subcommand)]
    pub(crate) command: Commands,
}

#[derive(Subcommand)]
pub(crate) enum Commands {
    Run {
        #[arg(
            long,
            default_value = "maintain coherent self-model while acting in world"
        )]
        goal: String,
        #[arg(long, default_value_t = 12)]
        steps: u32,
        #[arg(long)]
        no_save: bool,
    },
    /// Print kernel status (human text or --json).
    Status {
        /// Emit KernelStatus as JSON (for scripts / HTTP shims).
        #[arg(long)]
        json: bool,
    },
    Reset {
        #[arg(long)]
        yes: bool,
    },
    Demo {
        #[arg(long, default_value_t = 12)]
        steps: u32,
    },
    /// Show audit trail (tail) or operator summary panel.
    Audit {
        #[arg(long, default_value_t = 20)]
        tail: usize,
        /// Print rollup panel instead of raw events.
        #[arg(long)]
        summary: bool,
    },
    /// Offline replay of trajectory.jsonl (no world re-execution).
    Replay {
        /// Explicit trajectory path; default is trajectory.jsonl beside --state.
        #[arg(long)]
        path: Option<PathBuf>,
        #[arg(long, default_value_t = 20)]
        tail: usize,
    },
    Checkpoints,
    Checkpoint {
        #[arg(long, default_value = "manual")]
        label: String,
    },
    Rollback {
        id: String,
    },
    Task {
        #[arg(long, default_value_t = 6)]
        episodes: u32,
        #[arg(long, default_value_t = 4)]
        steps: u32,
    },
    /// Compare identical seeded runs with L2 interventions disabled/enabled.
    BenchmarkL2 {
        /// stable, nonstationary, degraded, fixedpoint, regime_shift, or cyclic_shift
        #[arg(long, default_value = "nonstationary")]
        scenario: String,
        #[arg(long, default_value_t = 5)]
        runs: u32,
        #[arg(long, default_value_t = 8)]
        episodes: u32,
        #[arg(long, default_value_t = 8)]
        steps: u32,
        #[arg(long, default_value_t = 20261115)]
        seed: u64,
        /// L2 commit score threshold used by the treatment arm.
        #[arg(long)]
        commit_threshold: Option<f64>,
        /// Cooldown steps after a committed modulation.
        #[arg(long)]
        commit_cooldown: Option<u64>,
        /// Consecutive negative rewards required for reward_change signal.
        #[arg(long)]
        negative_reward_required: Option<u32>,
        /// Opt-in spectral experiment; default benchmark remains the baseline.
        #[arg(long)]
        spectral_control: bool,
        #[arg(long, requires = "spectral_control")]
        no_purity_prior: bool,
        #[arg(long, requires = "spectral_control")]
        no_reverse_brake: bool,
        #[arg(long, requires = "spectral_control")]
        no_history_discount: bool,
        /// Include per-step diagnostics in each treatment run.
        #[arg(long)]
        diagnostics: bool,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Compare L0, L1-only, L2-only, and L1+L2 on the same seeded task.
    BenchmarkL1l2 {
        /// stable, nonstationary, degraded, fixedpoint, regime_shift, or cyclic_shift
        #[arg(long, default_value = "regime_shift")]
        scenario: String,
        #[arg(long, default_value_t = 5)]
        runs: u32,
        #[arg(long, default_value_t = 8)]
        episodes: u32,
        #[arg(long, default_value_t = 8)]
        steps: u32,
        #[arg(long, default_value_t = 20261115)]
        seed: u64,
        #[arg(long)]
        commit_threshold: Option<f64>,
        #[arg(long)]
        commit_cooldown: Option<u64>,
        #[arg(long)]
        negative_reward_required: Option<u32>,
        /// Emit machine-readable JSON with all four per-seed reports.
        #[arg(long)]
        json: bool,
    },
    /// Run the fixed four-scenario, discovery/validation L2 gain matrix.
    BenchmarkL2Gain {
        /// Paired seeds per scenario; must be at least two for intervals.
        #[arg(long, default_value_t = L2_GAIN_DEFAULT_RUNS)]
        runs: u32,
        #[arg(long, default_value_t = L2_GAIN_DEFAULT_EPISODES)]
        episodes: u32,
        #[arg(long, default_value_t = L2_GAIN_DEFAULT_STEPS)]
        steps: u32,
        /// Run a quick two-seed preflight; not effectiveness evidence.
        #[arg(long, conflicts_with_all = ["runs", "episodes", "steps"])]
        smoke: bool,
        /// Emit all eight factorial reports and the preregistered assessment.
        #[arg(long)]
        json: bool,
    },
    /// Operator nudge: set strategy weight (0.1–10).
    StrategyWeight {
        /// Strategy name (e.g. observe, explore).
        name: String,
        /// New weight in [0.1, 10].
        weight: f64,
    },
    /// Incremental audit poll (byte cursor). Prints new events and next offset.
    AuditPoll {
        /// Byte offset from a previous poll (0 = from start / resync).
        #[arg(long, default_value_t = 0)]
        offset: u64,
    },
    /// Run a single external-telemetry step for L0-off presets (hot-patcher, meta-guard, control-plane).
    StepExternal {
        /// Monotonically increasing step identifier.
        #[arg(long, default_value_t = 1)]
        step_id: u64,
        /// Observed prediction or policy error.
        #[arg(long)]
        error: f64,
        /// Observed action risk in [0, 1].
        #[arg(long, default_value_t = 0.0)]
        risk: f64,
        /// Outcome of the previous directive, if any.
        #[arg(long, value_enum)]
        outcome: Option<CliExternalOutcome>,
        /// Run L1 in shadow-only mode without mutating cooldown state.
        #[arg(long)]
        shadow: bool,
        /// Emit ControlDirective as JSON.
        #[arg(long)]
        json: bool,
        /// Do not persist updated external closed-loop state after stepping.
        #[arg(long)]
        no_save: bool,
    },
    /// Benchmark all 7 (L0, L1, L2) closed-loop presets under steady, shift, or noisy workloads.
    BenchmarkLoops {
        /// Workload scenario (steady, shift, noisy).
        #[arg(long, value_enum, default_value_t = CliLoopBenchmarkScenario::Shift)]
        scenario: CliLoopBenchmarkScenario,
        /// Steps to execute per preset.
        #[arg(long, default_value_t = 24)]
        steps: u32,
        /// Emit machine-readable JSON report.
        #[arg(long)]
        json: bool,
    },
    /// Benchmark true closed-loop multi-parameter adaptation (baseline vs L1 vs L1+L2).
    BenchmarkClosedLoop {
        /// Total steps per arm (default 150: steady -> drift -> noisy).
        #[arg(long, default_value_t = 150)]
        steps: u32,
        /// Emit machine-readable JSON report.
        #[arg(long)]
        json: bool,
    },
    /// Run the preregistered Adaptive Kernel Protocol v1 Phase 3 Shadow vs Active evaluation.
    AdaptiveEval {
        /// Emit machine-readable JSON instead of a human-readable summary table.
        #[arg(long)]
        json: bool,
    },
    /// Inspect persisted Adaptive Kernel Protocol v1 state (confirmed policy, pending/reconciliation status).
    AdaptiveStatus {
        /// Emit machine-readable JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
    },
    /// Generate a monotonic versioned recovery snapshot from persisted Adaptive Kernel Protocol v1 state.
    AdaptiveRecover {
        /// Optional target baseline parameters as a JSON object (defaults to current confirmed params).
        #[arg(long)]
        params_json: Option<String>,
        /// Emit machine-readable JSON instead of human-readable text.
        #[arg(long)]
        json: bool,
    },
    /// Run a native JSON-RPC 2.0 MCP stdio guardrail server backed by file or SQLite persistence.
    McpServe(Box<McpServeArgs>),
    /// Run a transparent JSON-RPC 2.0 MCP guardrail proxy wrapping any existing stdio or HTTP MCP server.
    McpProxy(Box<McpProxyArgs>),
    /// Query and export MCP Guard JSONL audit logs by tenant, tool, decision, or time window.
    McpAudit(Box<McpAuditArgs>),
    /// Serve or export a read-only unified cross-server view (GET /api/v1/summary + HTML summary page).
    McpView(Box<McpViewArgs>),
    /// Manage versioned declarative MCP Guard policies (import, export, history, diff, rollback, audit).
    McpPolicy {
        #[command(subcommand)]
        action: McpPolicyAction,
    },
    /// Run the autonomous Omega Agent Runtime daemon loop (event-driven heartbeat, task queue, MCP aggregator).
    Daemon {
        /// Optional TOML or JSON daemon configuration file.
        #[arg(long)]
        daemon_config: Option<PathBuf>,
        /// Directory storing runtime status, SQLite task queue, and fsync MCP audit log.
        #[arg(long, default_value = ".omega-runtime")]
        state_dir: PathBuf,
        /// Heartbeat wake-up interval in seconds.
        #[arg(long, default_value_t = 30)]
        heartbeat_secs: u64,
        /// Hard maximum reasoning steps per task before circuit-breaking.
        #[arg(long, default_value_t = omega_cognitive_kernel::runtime::DEFAULT_MAX_STEPS)]
        max_steps: u32,
        /// Hard maximum token budget per task before circuit-breaking.
        #[arg(long, default_value_t = omega_cognitive_kernel::runtime::DEFAULT_MAX_TOKENS)]
        max_tokens: u64,
        /// Hard wall-clock timeout in milliseconds per task before circuit-breaking.
        #[arg(long, default_value_t = omega_cognitive_kernel::runtime::DEFAULT_WALL_CLOCK_TIMEOUT_MS)]
        timeout_ms: u64,
        /// Mark runtime state for encrypted vault protection.
        #[arg(long)]
        encrypt_state: bool,
        /// Run in foreground (recommended under systemd or containers).
        #[arg(long)]
        foreground: bool,
        /// Execute a single heartbeat cycle and exit cleanly.
        #[arg(long)]
        once: bool,
        /// Optional maximum number of heartbeat ticks before exiting.
        #[arg(long)]
        max_ticks: Option<u64>,
    },
    /// Inspect autonomous Omega Agent Runtime status.
    Runtime {
        #[command(subcommand)]
        action: RuntimeAction,
    },
    /// Manage Human-in-the-Loop (HITL) approval tickets for destructive runtime tool calls.
    Approvals {
        #[command(subcommand)]
        action: ApprovalsAction,
    },
    /// Scaffold a hardened OS deployment profile (systemd + Cgroups v2 + private state dirs).
    Init {
        /// Target OS profile (currently `ubuntu` or `linux`).
        #[arg(long, default_value = "ubuntu")]
        os_profile: String,
        /// Private runtime state directory to initialize and check permissions on.
        #[arg(long, default_value = ".omega-runtime")]
        state_dir: PathBuf,
        /// Output directory where starter config, hardened systemd unit, and install script are written.
        #[arg(long, default_value = ".omega-deploy")]
        out_dir: PathBuf,
        /// Dedicated unprivileged Linux user for the systemd unit.
        #[arg(long, default_value = "omega")]
        service_user: String,
        /// Cgroups v2 `MemoryMax` ceiling for the daemon unit.
        #[arg(long, default_value = "512M")]
        memory_max: String,
        /// Cgroups v2 `CPUQuota` ceiling for the daemon unit.
        #[arg(long, default_value = "50%")]
        cpu_quota: String,
        /// Overwrite existing scaffold files in `--out-dir`.
        #[arg(long)]
        force: bool,
        /// Emit machine-readable JSON report.
        #[arg(long)]
        json: bool,
    },
    /// Live terminal status dashboard for the autonomous Omega Agent Runtime.
    Top {
        /// Runtime state directory containing `runtime_status.json`, `approvals.json`, and `memory/`.
        #[arg(long, default_value = ".omega-runtime")]
        state_dir: PathBuf,
        /// Refresh interval in seconds (when `--once` is not set).
        #[arg(long, default_value_t = 2)]
        interval_secs: u64,
        /// Render a single snapshot and exit immediately.
        #[arg(long)]
        once: bool,
        /// Emit machine-readable JSON snapshot and exit.
        #[arg(long)]
        json: bool,
    },
    /// Launch the localhost-only Omega Dual-Brain Control Panel (`127.0.0.1` only).
    Panel {
        /// Local TCP port to bind on `127.0.0.1` (default: 8787).
        #[arg(long, default_value_t = 8787)]
        port: u16,
        /// Optional path to the `omega-cognitive-kernel` repository root.
        #[arg(long)]
        repo_root: Option<PathBuf>,
        /// Automatically open the control panel URL in the default browser.
        #[arg(long)]
        open: bool,
        /// Target the offline `/sandbox` arena (opens `/sandbox` when combined with `--open`).
        #[arg(long)]
        sandbox: bool,
        /// Verify Python & panel script readiness without starting the HTTP server.
        #[arg(long)]
        check_only: bool,
        /// Emit machine-readable JSON when `--check-only` is set.
        #[arg(long)]
        json: bool,
    },
    /// Hard-isolated Docker sandbox fleet and model-neutral MCP gateway (`v5.0` Contract 2).
    Sandbox {
        #[command(subcommand)]
        action: SandboxAction,
    },
    /// Bounded Autonomous Agent `v6.0` commands (unified entry converging `omega-agent`).
    Agent {
        #[command(subcommand)]
        action: AgentAction,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum ApprovalsAction {
    /// List HITL approval tickets (automatically sweeps expired TTL tickets first).
    List {
        /// Runtime state directory containing `approvals.json`.
        #[arg(long, default_value = ".omega-runtime")]
        state_dir: PathBuf,
        /// Optional status filter: `pending`, `approved`, `denied`, or `expired`.
        #[arg(long)]
        status: Option<String>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Approve a pending HITL approval ticket so the suspended task can resume.
    Approve {
        /// Approval ticket UUID.
        id: String,
        /// Runtime state directory containing `approvals.json`.
        #[arg(long, default_value = ".omega-runtime")]
        state_dir: PathBuf,
        /// Operator identity recorded in the approval audit log.
        #[arg(long, default_value = "operator")]
        actor: String,
        /// Optional review note.
        #[arg(long)]
        note: Option<String>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Deny a pending HITL approval ticket and record the decision in the audit log.
    Deny {
        /// Approval ticket UUID.
        id: String,
        /// Runtime state directory containing `approvals.json`.
        #[arg(long, default_value = ".omega-runtime")]
        state_dir: PathBuf,
        /// Operator identity recorded in the approval audit log.
        #[arg(long, default_value = "operator")]
        actor: String,
        /// Optional denial reason.
        #[arg(long)]
        note: Option<String>,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum RuntimeAction {
    /// Display persisted runtime daemon status and task counts.
    Status {
        /// Runtime state directory containing `runtime_status.json`.
        #[arg(long, default_value = ".omega-runtime")]
        state_dir: PathBuf,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum McpPolicyAction {
    /// Import a JSON or TOML declarative policy file as a new immutable version.
    Import {
        /// Policy name (ASCII alphanumeric, '-', '_').
        #[arg(long)]
        name: String,
        /// Path to JSON or TOML policy file.
        #[arg(long)]
        file: PathBuf,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
        /// Actor recorded in version metadata and audit log.
        #[arg(long, default_value = "operator")]
        actor: String,
        /// Optional change note recorded in version metadata and audit log.
        #[arg(long)]
        note: Option<String>,
    },
    /// Export the current (or specified) policy version in JSON or TOML format.
    Export {
        /// Policy name.
        #[arg(long)]
        name: String,
        /// Optional specific version number (defaults to active version).
        #[arg(long)]
        version: Option<u64>,
        /// Output format: `json` or `toml`.
        #[arg(long, default_value = "json")]
        format: String,
        /// Optional output file path (prints to stdout if omitted).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
    },
    /// Show version history for a managed policy.
    History {
        /// Policy name.
        #[arg(long)]
        name: String,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show line-by-line diff between two recorded versions of a policy.
    Diff {
        /// Policy name.
        #[arg(long)]
        name: String,
        /// Source version number.
        #[arg(long)]
        from: u64,
        /// Target version number.
        #[arg(long)]
        to: u64,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
    },
    /// Roll back a policy to any historical version (appends a new monotonic version + audit event).
    Rollback {
        /// Policy name.
        #[arg(long)]
        name: String,
        /// Historical version number to restore.
        #[arg(long)]
        to: u64,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
        /// Actor recorded in audit log.
        #[arg(long, default_value = "operator")]
        actor: String,
        /// Optional rollback reason recorded in audit log.
        #[arg(long)]
        note: Option<String>,
    },
    /// Export chronological policy change audit events (optionally filtered by policy name).
    Audit {
        /// Optional policy name filter.
        #[arg(long)]
        name: Option<String>,
        /// Optional output JSONL file path (prints to stdout if omitted).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Directory storing versioned MCP policies.
        #[arg(long, default_value = ".omega/mcp-policies")]
        policy_dir: PathBuf,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum SandboxAction {
    /// Build a hardened `omega-sandbox` Docker image (`browser` or `desktop-eng`).
    Build {
        /// Sandbox image profile (`browser` or `desktop-eng`).
        #[arg(long, default_value = "browser")]
        profile: String,
        /// Optional explicit Docker image tag override.
        #[arg(long)]
        image: Option<String>,
        /// Directory containing `Dockerfile` / `Dockerfile.desktop-eng`.
        #[arg(long, default_value = "deploy/sandbox")]
        docker_dir: PathBuf,
        /// Validate and print command plan without invoking Docker.
        #[arg(long)]
        dry_run: bool,
    },
    /// Launch `1..=8` hard-isolated sandbox workers on loopback-only `127.0.0.1` ports.
    Up {
        /// Sandbox image profile (`browser` or `desktop-eng`).
        #[arg(long, default_value = "browser")]
        profile: String,
        /// Number of isolated workers (`1..=8`).
        #[arg(long, default_value_t = 4)]
        workers: usize,
        /// Optional fixed base port (`0` = ephemeral loopback allocation).
        #[arg(long, default_value_t = 0)]
        start_port: u16,
        /// Optional explicit Docker image tag override.
        #[arg(long)]
        image: Option<String>,
        /// Container memory cap (e.g. `1536m`).
        #[arg(long, default_value = "1536m")]
        memory: String,
        /// Container CPU quota (e.g. `1.0`).
        #[arg(long, default_value = "1.0")]
        cpus: String,
        /// Docker network mode (default `bridge`).
        #[arg(long, default_value = "bridge")]
        network: String,
        /// Enable virtual X11 `ffmpeg` session video recording inside workers.
        #[arg(long)]
        record_video: bool,
        /// Path to write the active fleet manifest JSON.
        #[arg(long, default_value = ".omega-panel/fleet.json")]
        manifest: PathBuf,
        /// Directory containing sandbox Dockerfiles.
        #[arg(long, default_value = "deploy/sandbox")]
        docker_dir: PathBuf,
        /// Validate and print plan without invoking Docker.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show active Omega-managed sandbox workers.
    Status {
        /// Path to the fleet manifest JSON.
        #[arg(long, default_value = ".omega-panel/fleet.json")]
        manifest: PathBuf,
        /// Check manifest presence without invoking Docker.
        #[arg(long)]
        dry_run: bool,
    },
    /// Force-remove all Omega-managed sandbox containers and clear the fleet manifest.
    Down {
        /// Path to the fleet manifest JSON.
        #[arg(long, default_value = ".omega-panel/fleet.json")]
        manifest: PathBuf,
        /// Validate and print plan without invoking Docker.
        #[arg(long)]
        dry_run: bool,
    },
    /// Dispatch batch tasks concurrently across `1..=8` isolated sandboxes with guaranteed teardown.
    Run {
        /// Sandbox image profile (`browser` or `desktop-eng`).
        #[arg(long, default_value = "browser")]
        profile: String,
        /// Optional JSON file containing an array of `{ "id": ..., "goal": ... }` tasks.
        #[arg(long)]
        tasks_json: Option<PathBuf>,
        /// Maximum concurrent workers (`1..=8`).
        #[arg(long, default_value_t = 4)]
        workers: usize,
        /// Optional explicit Docker image tag override.
        #[arg(long)]
        image: Option<String>,
        /// Container memory cap.
        #[arg(long, default_value = "1536m")]
        memory: String,
        /// Container CPU quota.
        #[arg(long, default_value = "1.0")]
        cpus: String,
        /// Enable virtual X11 `ffmpeg` session video recording.
        #[arg(long)]
        record_video: bool,
        /// Directory containing sandbox Dockerfiles.
        #[arg(long, default_value = "deploy/sandbox")]
        docker_dir: PathBuf,
        /// Validate and print plan without invoking Docker.
        #[arg(long)]
        dry_run: bool,
    },
    /// Run the model-neutral MCP (JSON-RPC 2.0 stdio) sandbox gateway or engineering preset.
    Mcp {
        /// Run JSON-RPC 2.0 MCP server over stdio.
        #[arg(long)]
        serve_stdio: bool,
        /// Print the 6-tool MCP catalog as JSON and exit.
        #[arg(long)]
        list_tools: bool,
        /// Run a desktop-engineering preset (`cad_bracket_3d`, `pcb_led_board`, `geo_streetview_probe`).
        #[arg(long)]
        run_preset: Option<String>,
        /// Target `omega-sandbox-*` container name (auto-selects first active worker if omitted).
        #[arg(long)]
        container: Option<String>,
        /// Model-neutral host provider (`openai`, `deepseek`, `kimi`, `nvidia`, `openrouter`, `anthropic`, `gemini`, `ollama`, `mock`).
        #[arg(long, default_value = "mock")]
        provider: String,
        /// Host output directory for exported CAD/PCB/screenshot artifacts.
        #[arg(long, default_value = "reports/sandbox-artifacts")]
        artifacts_dir: PathBuf,
        /// Host output directory for exported session MP4 replays.
        #[arg(long, default_value = "reports/sandbox-videos")]
        videos_dir: PathBuf,
        /// Optional path to append SHA-256 hash-chained Akashic JSONL audit records.
        #[arg(long)]
        audit_log: Option<PathBuf>,
        /// Runtime state directory containing `approvals.json` and default `KILL_SWITCH` (default: `.omega-runtime`).
        #[arg(long, default_value = ".omega-runtime")]
        state_dir: PathBuf,
        /// Optional emergency kill-switch file path (default: `$OMEGA_KILL_SWITCH_FILE` or `<state-dir>/KILL_SWITCH`).
        #[arg(long)]
        kill_switch: Option<PathBuf>,
        /// Enforce single-use `TokenBook` HITL tokens for high-risk GUI actions (disables legacy `approved: true`).
        #[arg(long)]
        require_hitl_token: bool,
        /// Validate and print plan without invoking Docker.
        #[arg(long)]
        dry_run: bool,
    },
    /// Launch the unified Tailscale mobile console (HITL approvals + kill switch + 3D/PCB gallery).
    Console {
        /// Artifact directory to serve (default: `reports/sandbox-artifacts`).
        #[arg(long, default_value = "reports/sandbox-artifacts")]
        dir: PathBuf,
        /// Runtime state directory containing `approvals.json` (default: `.omega-runtime`).
        #[arg(long, default_value = ".omega-runtime")]
        state_dir: PathBuf,
        /// Optional emergency kill-switch file path (default: `<state-dir>/KILL_SWITCH`).
        #[arg(long)]
        kill_switch: Option<PathBuf>,
        /// Fleet manifest JSON path (default: `.omega-panel/fleet.json`).
        #[arg(long, default_value = ".omega-panel/fleet.json")]
        manifest: PathBuf,
        /// Bind host (`auto` = Tailscale IPv4 or `127.0.0.1` fallback, or explicit IP).
        #[arg(long, default_value = "auto")]
        bind: String,
        /// TCP port to listen on (default: `8787`).
        #[arg(long, default_value_t = 8787)]
        port: u16,
        /// Optional repository root containing `scripts/omega-sandbox-preview.py`.
        #[arg(long)]
        repo_root: Option<PathBuf>,
        /// Print resolved bind host, kill-switch, approval, and artifact summary without starting server.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand, Debug)]
pub(crate) enum AgentAction {
    /// Print the frozen v6.0 contract manifest (including default L2BoundedReversible posture).
    Contract,
    /// Evaluate an action risk tier against the v6.0 AutonomyPolicy.
    AutonomyCheck {
        /// Autonomy level (defaults to l2_bounded_reversible).
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
        /// Action risk tier (read | click_safe | reversible_write | destructive).
        #[arg(long)]
        tier: String,
        /// Target path, branch, or scope string.
        #[arg(long, default_value = "repo")]
        scope: String,
        /// Set when a rollback checkpoint was recorded before a reversible write.
        #[arg(long)]
        checkpoint: bool,
        /// Set when executing inside a hard-isolated zero-credential sandbox container.
        #[arg(long)]
        sandbox: bool,
        /// Simulate an active emergency kill switch.
        #[arg(long)]
        kill_switch: bool,
    },
    /// Validate a PlanGraph JSON file for dependency integrity and acyclicity.
    PlanValidate {
        /// Path to a serialized PlanGraph JSON file.
        #[arg(long)]
        file: PathBuf,
    },
    /// Execute a PlanGraph JSON (`--plan`) OR a natural-language goal (`--goal` + `--test-cmd`)
    /// against a real Git repository under AutonomyPolicy (default L2).
    FixRepo(Box<FixRepoArgs>),
    /// Approve or deny a paused `WaitingApproval` HITL node in a persisted PlanGraph state file.
    Resume {
        /// Path to the target Git repository root (required for --approve-node).
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Durable plan state path created by `fix-repo`.
        #[arg(long, default_value = ".omega-runtime/plan_state.json")]
        state: PathBuf,
        /// Approve this `WaitingApproval` node ID and resume execution.
        #[arg(long, conflicts_with = "deny_node")]
        approve_node: Option<String>,
        /// Explicitly deny this `WaitingApproval` node ID without executing it.
        #[arg(long, conflicts_with = "approve_node")]
        deny_node: Option<String>,
        /// Optional human rationale recorded when denying a node.
        #[arg(long, default_value = "denied by operator")]
        reason: String,
        /// Autonomy level for resumed execution (defaults to l2_bounded_reversible).
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
        /// Optional HybridMemoryStore JSON path.
        #[arg(long)]
        memory: Option<PathBuf>,
        /// LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`). Defaults to `auto`.
        #[arg(long, default_value = "auto")]
        llm_provider: String,
        /// Optional LLM base URL for resumed replanning.
        #[arg(long)]
        llm_base_url: Option<String>,
        /// Model identifier used for resumed replanning.
        #[arg(long)]
        llm_model: Option<String>,
        /// Optional separate verifier model identifier.
        #[arg(long)]
        verifier_model: Option<String>,
        /// Environment variable holding an optional API key (defaults by provider).
        #[arg(long)]
        llm_api_key_env: Option<String>,
        /// Per-request HTTP timeout in seconds.
        #[arg(long, default_value_t = 60)]
        llm_timeout_secs: u64,
        /// Estimated cost in micro-USD per 1,000 prompt tokens.
        #[arg(long, default_value_t = 0)]
        llm_input_cost_micros_per_1k: u64,
        /// Estimated cost in micro-USD per 1,000 completion tokens.
        #[arg(long, default_value_t = 0)]
        llm_output_cost_micros_per_1k: u64,
        /// Explicitly allow plaintext http:// to non-loopback hosts.
        #[arg(long)]
        allow_insecure_http: bool,
        /// Disable independent Verifier cross-check on replan patches.
        #[arg(long)]
        skip_verifier: bool,
    },
    /// Inspect live WorldState and SHA-256 fingerprint for a Git repository.
    WorldInspect {
        /// Path to the target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Optional repository-relative files to hash and track for drift.
        #[arg(long = "watch")]
        watch: Vec<String>,
    },
    /// Run offline consolidation on a HybridMemoryStore JSON file.
    MemoryConsolidate {
        /// Path to the persisted HybridMemoryStore JSON file.
        #[arg(long, default_value = ".omega-runtime/hybrid_memory.json")]
        file: PathBuf,
    },
    /// Render an ASCII DAG overview of a persisted PlanGraph and optional repo WorldState fingerprint.
    Top {
        /// Path to the persisted PlanGraph state JSON file.
        #[arg(long, default_value = ".omega-runtime/plan_state.json")]
        state: PathBuf,
        /// Optional Git repository root to compute a live WorldState SHA-256 fingerprint.
        #[arg(long)]
        repo: Option<PathBuf>,
    },
    /// Serve the authenticated HTTP + SSE human-agent collaboration protocol (`/api/v6/*`).
    CollabServe {
        /// Socket address to bind (defaults to loopback `127.0.0.1:8787`).
        #[arg(long, default_value = "127.0.0.1:8787")]
        bind: String,
        /// Environment variable name supplying the mandatory Bearer token.
        #[arg(long, default_value = "OMEGA_COLLAB_TOKEN")]
        token_env: String,
        /// Durable PlanGraph state JSON path.
        #[arg(long, default_value = ".omega-runtime/plan_state.json")]
        state: PathBuf,
        /// Initial autonomy level (defaults to l2_bounded_reversible).
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
        /// Optional graceful shutdown duration in seconds (for supervised/smoke runs).
        #[arg(long)]
        max_uptime_secs: Option<u64>,
    },
    /// Discover and fail-closed classify tools exposed by an external MCP server (`stdio` or HTTP JSON-RPC).
    McpDiscover {
        /// Logical MCP server namespace (`mcp::<server>::<tool>`).
        #[arg(long, default_value = "mcp-server")]
        server: String,
        /// Local `stdio` MCP server executable (mutually exclusive with --http-url).
        #[arg(long, conflicts_with = "http_url")]
        stdio_cmd: Option<String>,
        /// Repeated arguments forwarded to `--stdio-cmd`.
        #[arg(long = "stdio-arg")]
        stdio_args: Vec<String>,
        /// Streamable HTTP / JSON-RPC MCP endpoint URL (mutually exclusive with --stdio-cmd).
        #[arg(long, conflicts_with = "stdio_cmd")]
        http_url: Option<String>,
        /// Optional environment variable name supplying a Bearer token for HTTP MCP requests.
        #[arg(long)]
        bearer_token_env: Option<String>,
        /// Explicitly allow plaintext http:// to non-loopback MCP hosts.
        #[arg(long)]
        allow_insecure_http: bool,
        /// Per-RPC timeout in seconds.
        #[arg(long, default_value_t = 15)]
        timeout_secs: u64,
        /// Explicit tool names promoted to `read` risk tier (defaults to `destructive` fail-closed).
        #[arg(long = "allow-read-tool")]
        allow_read_tools: Vec<String>,
        /// Explicit tool names excluded and blocked fail-closed.
        #[arg(long = "deny-tool")]
        deny_tools: Vec<String>,
        /// Opt into trusting server `readOnlyHint: true` annotations (still fails closed on `destructiveHint: true`).
        #[arg(long)]
        trust_read_only_hint: bool,
        /// Autonomy level for previewing per-tool governance decisions.
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
    },
    /// Probe available OS/container hard-sandbox backends (`bwrap`, `seatbelt`, `docker`) on this host.
    SandboxProbe,
}

#[derive(Debug, clap::Args)]
pub(crate) struct FixRepoArgs {
    /// Path to the target Git repository root.
    #[arg(long)]
    pub(crate) repo: PathBuf,
    /// Path to a serialized PlanGraph JSON file (mutually exclusive with --goal).
    #[arg(long, conflicts_with = "goal")]
    pub(crate) plan: Option<PathBuf>,
    /// Natural-language bug-fixing objective (synthesizes an initial PlanGraph via --llm-*).
    #[arg(long, conflicts_with = "plan")]
    pub(crate) goal: Option<String>,
    /// Verification test command argv for --goal mode (single quoted string or repeated flags).
    #[arg(long = "test-cmd", num_args = 1..)]
    pub(crate) test_cmd: Vec<String>,
    /// Optional repository-relative target files for --goal mode (auto-scanned when omitted).
    #[arg(long = "file")]
    pub(crate) files: Vec<String>,
    /// Maximum bounded local replans allowed in --goal mode.
    #[arg(long, default_value_t = 2)]
    pub(crate) max_replans: u32,
    /// Create and switch to an isolated Git branch before edits (`auto` generates `omega/fix-<goal_id>`).
    #[arg(long)]
    pub(crate) branch: Option<String>,
    /// Commit verified modified/created files locally after tests pass with this message.
    #[arg(long)]
    pub(crate) commit_message: Option<String>,
    /// Append a Destructive `git_push` node in --goal mode so execution pauses for HITL before pushing.
    #[arg(long)]
    pub(crate) include_git_push: bool,
    /// Durable plan state path for crash/HITL resume.
    #[arg(long, default_value = ".omega-runtime/plan_state.json")]
    pub(crate) state: PathBuf,
    /// Autonomy level (defaults to l2_bounded_reversible).
    #[arg(long, default_value = "l2_bounded_reversible")]
    pub(crate) level: String,
    /// Optional HybridMemoryStore JSON path (loaded before execution, saved after).
    #[arg(long)]
    pub(crate) memory: Option<PathBuf>,
    /// LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`). Defaults to `auto` (inferred from --llm-base-url).
    #[arg(long, default_value = "auto")]
    pub(crate) llm_provider: String,
    /// Optional LLM base URL (required for local/custom endpoints; optional when --llm-provider anthropic|gemini|openai is explicit).
    #[arg(long)]
    pub(crate) llm_base_url: Option<String>,
    /// Model identifier used for planning/replanning (e.g., `gpt-4o`, `claude-sonnet-4-5`, `gemini-2.5-pro`, `qwen2.5-coder`).
    #[arg(long)]
    pub(crate) llm_model: Option<String>,
    /// Optional separate verifier model identifier (defaults to --llm-model).
    #[arg(long)]
    pub(crate) verifier_model: Option<String>,
    /// Environment variable holding an optional API key (defaults to OPENAI_API_KEY / ANTHROPIC_API_KEY / GEMINI_API_KEY by provider).
    #[arg(long)]
    pub(crate) llm_api_key_env: Option<String>,
    /// Per-request HTTP timeout in seconds for LLM calls.
    #[arg(long, default_value_t = 60)]
    pub(crate) llm_timeout_secs: u64,
    /// Estimated cost in micro-USD per 1,000 prompt tokens.
    #[arg(long, default_value_t = 0)]
    pub(crate) llm_input_cost_micros_per_1k: u64,
    /// Estimated cost in micro-USD per 1,000 completion tokens.
    #[arg(long, default_value_t = 0)]
    pub(crate) llm_output_cost_micros_per_1k: u64,
    /// Explicitly allow plaintext http:// to non-loopback hosts.
    #[arg(long)]
    pub(crate) allow_insecure_http: bool,
    /// Disable independent Verifier cross-check on replan patches (offline benchmark harnesses only).
    #[arg(long)]
    pub(crate) skip_verifier: bool,
    /// Optional logical MCP server namespace attached in --goal mode.
    #[arg(long, default_value = "mcp-server")]
    pub(crate) mcp_server: String,
    /// Optional local `stdio` MCP server executable attached in --goal mode (mutually exclusive with --mcp-http-url).
    #[arg(long, conflicts_with = "mcp_http_url")]
    pub(crate) mcp_stdio_cmd: Option<String>,
    /// Repeated arguments passed to --mcp-stdio-cmd.
    #[arg(long = "mcp-stdio-arg")]
    pub(crate) mcp_stdio_args: Vec<String>,
    /// Optional Streamable HTTP / JSON-RPC MCP endpoint URL attached in --goal mode (mutually exclusive with --mcp-stdio-cmd).
    #[arg(long, conflicts_with = "mcp_stdio_cmd")]
    pub(crate) mcp_http_url: Option<String>,
    /// Optional environment variable name holding a Bearer token for --mcp-http-url.
    #[arg(long)]
    pub(crate) mcp_bearer_env: Option<String>,
    /// Explicit MCP tool names promoted to `Read` tier during --goal planning (all others stay `Destructive` / HITL-gated).
    #[arg(long = "mcp-allow-read")]
    pub(crate) mcp_allow_read: Vec<String>,
    /// Explicit MCP tool names denied fail-closed during --goal planning.
    #[arg(long = "mcp-deny-tool")]
    pub(crate) mcp_deny_tool: Vec<String>,
    /// Opt into trusting MCP `readOnlyHint: true` annotations (still fails closed on `destructiveHint: true`).
    #[arg(long)]
    pub(crate) mcp_trust_read_only_hint: bool,
    /// Optional repository-relative subdirectory scope (for monorepo scanning and search).
    #[arg(long)]
    pub(crate) repo_subdir: Option<String>,
    /// Collect current branch diff/status as follow-up context for an iterative refinement pass (skips --branch creation).
    #[arg(long)]
    pub(crate) follow_up: bool,
    /// Optional fail-closed cumulative LLM token budget ceiling for --goal mode.
    #[arg(long)]
    pub(crate) max_tokens: Option<u64>,
    /// Optional fail-closed cumulative LLM cost ceiling in micro-USD (1000000 = $1.00) for --goal mode.
    #[arg(long)]
    pub(crate) max_cost_micros: Option<u64>,
    /// Optional path to write a generated Markdown PR summary after --goal completes.
    #[arg(long)]
    pub(crate) pr_summary_out: Option<PathBuf>,
    /// Command execution sandbox (`host`, `auto`, `bwrap`, `seatbelt`, `docker`). Defaults to `host`.
    #[arg(long, default_value = "host")]
    pub(crate) sandbox: String,
    /// Container image used when `--sandbox docker` (or `--sandbox auto` selecting Docker) is active.
    #[arg(long, default_value = "python:3.12-slim")]
    pub(crate) sandbox_image: String,
}

#[derive(Debug, clap::Args)]
pub(crate) struct McpServeArgs {
    /// Guard mode: keep, shadow (default), or active.
    #[arg(long, default_value = "shadow")]
    pub(crate) mode: String,
    /// Built-in guardrail template (`api-gateway`, `agent-tools`, or `strict-safe`).
    /// Automatically provides sensible baseline parameters and safety bounds; explicit
    /// `--baseline-json` or `--bounds-json` overrides the template values.
    #[arg(long)]
    pub(crate) template: Option<String>,
    /// Print all built-in `--template` presets and exit.
    #[arg(long)]
    pub(crate) list_templates: bool,
    /// Baseline policy parameters as a JSON object (overrides `--template` baseline when provided).
    #[arg(long)]
    pub(crate) baseline_json: Option<String>,
    /// Optional per-parameter safety bounds JSON object ({"param":{"min":...,"max":...,"max_step_delta":...}}).
    #[arg(long)]
    pub(crate) bounds_json: Option<String>,
    /// Optional directory for multi-route ScopedAdaptiveGuard persistence (one `<scope>.json` or `<scope>.db` per scope).
    #[arg(long)]
    pub(crate) state_dir: Option<PathBuf>,
    /// Persistence backend for `--state-dir`: `json` (default) or `sqlite` (requires `sqlite` / `sqlite-bundled` feature).
    #[arg(long, default_value = "json")]
    pub(crate) state_dir_backend: String,
    /// Tenant team identifier for isolated `--state-dir` storage.
    #[arg(long, default_value = "default")]
    pub(crate) team: String,
    /// Tenant project identifier for isolated `--state-dir` storage.
    #[arg(long, default_value = "default")]
    pub(crate) project: String,
    /// Tenant environment identifier (e.g. `dev`, `staging`, `prod`).
    #[arg(long, default_value = "dev")]
    pub(crate) env: String,
    /// Optional HA lease backend (`none`, `etcd`, or `consul`) for multi-instance failover.
    #[arg(long, default_value = "none")]
    pub(crate) lease_backend: String,
    /// HA lease backend endpoint URL (required when `--lease-backend` is `etcd` or `consul`).
    #[arg(long)]
    pub(crate) lease_endpoint: Option<String>,
    /// HA lease key name.
    #[arg(long, default_value = "omega/mcp-guard/leader")]
    pub(crate) lease_key: String,
    /// Unique HA holder ID for this `mcp-serve` instance.
    #[arg(long)]
    pub(crate) lease_holder: Option<String>,
    /// HA lease TTL in seconds (default: 15s; failover upper bound N = 30s).
    #[arg(long, default_value_t = 15)]
    pub(crate) lease_ttl_secs: u64,
    /// Encrypt local `--state-dir` snapshot with XChaCha20-Poly1305 (`Vault`) using `--state-key` or `OMEGA_STATE_KEY`.
    #[arg(long)]
    pub(crate) encrypt_state: bool,
    /// Secret key (>= 16 chars) for `--encrypt-state` (fallback: `OMEGA_STATE_KEY`).
    #[arg(long)]
    pub(crate) state_key: Option<String>,
}

#[derive(Debug, clap::Args)]
pub(crate) struct McpProxyArgs {
    /// Upstream stdio MCP server command (e.g. "npx -y @modelcontextprotocol/server-filesystem /tmp").
    #[arg(long)]
    pub(crate) upstream: Option<String>,
    /// Upstream Streamable HTTP / JSON-RPC MCP server URL (e.g. `<https://api.githubcopilot.com/mcp/>`).
    #[arg(long)]
    pub(crate) upstream_url: Option<String>,
    /// Proxy guard mode: `shadow` (default: log violations without blocking) or `active` (enforce policies).
    #[arg(long, default_value = "shadow")]
    pub(crate) mode: String,
    /// Optional JSON or TOML policy file defining tool allow/deny lists, path prefixes, scopes, and rate limits.
    #[arg(long)]
    pub(crate) policy: Option<PathBuf>,
    /// Managed versioned policy name (resolved from `--policy-dir`) instead of `--policy`.
    #[arg(long)]
    pub(crate) policy_name: Option<String>,
    /// Directory storing versioned MCP policies when `--policy-name` is used.
    #[arg(long, default_value = ".omega/mcp-policies")]
    pub(crate) policy_dir: PathBuf,
    /// Optional Authorization header value forwarded to `--upstream-url` (fallback: `OMEGA_MCP_UPSTREAM_AUTH`).
    #[arg(long)]
    pub(crate) auth_header: Option<String>,
    /// Optional JSONL audit log path recording every intercepted tool call and guardrail decision.
    #[arg(long)]
    pub(crate) audit_log: Option<PathBuf>,
    /// Tenant team identifier for quota isolation, metrics labels, and audit attribution.
    #[arg(long, default_value = "default")]
    pub(crate) team: String,
    /// Tenant project identifier for quota isolation, metrics labels, and audit attribution.
    #[arg(long, default_value = "default")]
    pub(crate) project: String,
    /// Tenant environment identifier (e.g. `dev`, `staging`, `prod`).
    #[arg(long, default_value = "dev")]
    pub(crate) env: String,
    /// Optional per-minute call quota override for this `(team, project, env)` tenant.
    #[arg(long)]
    pub(crate) tenant_max_calls_per_minute: Option<usize>,
    /// Optional Prometheus textfile path updated with `omega_mcp_proxy_*` metrics.
    #[arg(long)]
    pub(crate) metrics_out: Option<PathBuf>,
    /// Optional JSON/TOML authentication config file (API keys + OIDC JWT/userinfo).
    #[arg(long)]
    pub(crate) auth_config: Option<PathBuf>,
    /// Optional inline API key required from callers (fallback: `OMEGA_MCP_API_KEY`).
    #[arg(long)]
    pub(crate) api_key: Option<String>,
    /// Enforce caller authentication even if no `--auth-config` / `--api-key` is given.
    #[arg(long)]
    pub(crate) require_auth: bool,
    /// Enable bounded adaptive rate-limit valve (tightens on upstream errors and recovers on clean calls).
    #[arg(long)]
    pub(crate) adaptive_valve: bool,
    /// Encrypt `--audit-log` output as `<audit-log>.vault` using XChaCha20-Poly1305 (`Vault`).
    #[arg(long)]
    pub(crate) encrypt_state: bool,
    /// Secret key (>= 16 chars) for `--encrypt-state` (fallback: `OMEGA_STATE_KEY`).
    #[arg(long)]
    pub(crate) state_key: Option<String>,
}

#[derive(Debug, clap::Args)]
pub(crate) struct McpAuditArgs {
    /// Path to JSONL audit log produced by `mcp-proxy`.
    #[arg(long)]
    pub(crate) file: PathBuf,
    /// Filter by team.
    #[arg(long)]
    pub(crate) team: Option<String>,
    /// Filter by project.
    #[arg(long)]
    pub(crate) project: Option<String>,
    /// Filter by environment.
    #[arg(long)]
    pub(crate) env: Option<String>,
    /// Filter by exact tool name.
    #[arg(long)]
    pub(crate) tool: Option<String>,
    /// Filter by decision (`allow`, `blocked`, `shadow_would_block`, `quota_exceeded`).
    #[arg(long)]
    pub(crate) decision: Option<String>,
    /// Include records with `ts_ms >= since_ms`.
    #[arg(long)]
    pub(crate) since_ms: Option<u64>,
    /// Include records with `ts_ms <= until_ms`.
    #[arg(long)]
    pub(crate) until_ms: Option<u64>,
    /// Maximum number of matching records to return.
    #[arg(long)]
    pub(crate) limit: Option<usize>,
    /// Export format: `jsonl` (default), `json`, or `csv`.
    #[arg(long, default_value = "jsonl")]
    pub(crate) format: String,
    /// Optional output file path (prints to stdout if omitted).
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
}

#[derive(Debug, clap::Args)]
pub(crate) struct McpViewArgs {
    /// Audit JSONL file(s) to aggregate (can be specified multiple times).
    #[arg(long)]
    pub(crate) audit_log: Vec<PathBuf>,
    /// Directory of `*.jsonl` audit logs across multiple wrapped MCP servers.
    #[arg(long)]
    pub(crate) audit_dir: Option<PathBuf>,
    /// Optional managed policy directory to display active policy versions.
    #[arg(long)]
    pub(crate) policy_dir: Option<PathBuf>,
    /// Optional `mcp-serve` `--state-dir` to include parameter guardrail scopes in the unified control plane.
    #[arg(long)]
    pub(crate) state_dir: Option<PathBuf>,
    /// Optional runtime causal trace JSONL file (`AuditEvent::TraceSpan`) for autonomous task timelines.
    #[arg(long)]
    pub(crate) trace_log: Option<PathBuf>,
    /// Maximum number of recent tool calls included in the unified view.
    #[arg(long, default_value_t = 50)]
    pub(crate) recent_limit: usize,
    /// Listen address for the read-only HTTP server (e.g. `127.0.0.1:8787`).
    #[arg(long, default_value = "127.0.0.1:8787")]
    pub(crate) listen: String,
    /// Print the aggregated JSON summary once and exit (without starting HTTP server).
    #[arg(long)]
    pub(crate) once_json: bool,
    /// Optional static HTML summary output path (writes file and exits).
    #[arg(long)]
    pub(crate) html_out: Option<PathBuf>,
}
