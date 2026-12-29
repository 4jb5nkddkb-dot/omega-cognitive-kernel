use clap::Subcommand;
use std::path::PathBuf;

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
