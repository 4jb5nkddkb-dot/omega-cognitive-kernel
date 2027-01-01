use clap::Subcommand;
use std::path::PathBuf;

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
    Resume(Box<ResumeArgs>),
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
    McpDiscover(Box<McpDiscoverArgs>),
    /// Probe available OS/container hard-sandbox backends (`bwrap`, `seatbelt`, `docker`) on this host.
    SandboxProbe,
    /// Build and print a ranked multi-language repository symbol map (`Rust`, `Python`, `JS/TS`, `Go`).
    RepoMap {
        /// Path to the target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Optional repository-relative subdirectory scope (e.g., monorepo package path).
        #[arg(long)]
        subdir: Option<String>,
        /// Optional focus text (objective or error message) to boost matching files & symbols.
        #[arg(long)]
        focus: Option<String>,
        /// Maximum ranked files included in the map.
        #[arg(long, default_value_t = 32)]
        max_files: usize,
        /// Maximum symbols shown per file.
        #[arg(long, default_value_t = 16)]
        max_symbols: usize,
        /// Maximum UTF-8 bytes in the rendered map.
        #[arg(long, default_value_t = 8192)]
        max_bytes: usize,
        /// Emit structured JSON instead of compact text output.
        #[arg(long)]
        json: bool,
    },
    /// Preview (dry-run by default) or create a GitHub Pull Request via `gh pr create` with explicit HITL confirmation.
    PrCreate(Box<PrCreateArgs>),
    /// Inspect discovered repository ecosystem files (`AGENTS.md`, `CLAUDE.md`, `SKILL.md`, `.mcp.json`) fail-closed.
    RepoConfig {
        /// Path to the target Git repository root.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Optional focus query to rank matching `SKILL.md` skills.
        #[arg(long)]
        query: Option<String>,
    },
    /// Run a controlled multi-turn ReAct bug-fixing loop with Dual-Model Cascade, `AutonomyPolicy`, and LIFO rollback (`v7.0`).
    ReactFix(Box<ReactFixArgs>),
    /// Run a verifiable coding & safety benchmark suite (`--offline-reference` or live LLM / Dual-Model Cascade).
    Eval(Box<EvalArgs>),
    /// Compare multiple saved `EvalSuiteReport` JSON files and generate a ranked Markdown/JSON leaderboard.
    EvalCompare {
        /// Paths to saved `EvalSuiteReport` JSON files.
        #[arg(long = "report", num_args = 1..)]
        reports: Vec<PathBuf>,
        /// Optional path to write the ranked Markdown leaderboard.
        #[arg(long)]
        out_md: Option<PathBuf>,
        /// Print Markdown leaderboard instead of JSON to stdout.
        #[arg(long)]
        markdown: bool,
    },
    /// Export a standard A2A Agent Card (`/.well-known/agent.json`) advertising Omega governance & skills (`v7.0`).
    AgentCard(Box<AgentCardArgs>),
    /// Run deterministic multi-role isolated orchestration (`Coder` + `L0 Auditor` + `Verifier`) with SHA-256 audit chain (`v7.0`).
    MultiRoleFix(Box<ReactFixArgs>),
    /// Run event-driven headless CI / Issue Auto-Fix from a JSON event file with dry-run PR preview (`v7.0`).
    CiAutofix(Box<CiAutofixArgs>),
    /// Manage the durable multi-repository autonomous fleet queue & bounded concurrent scheduler (`v8.0`).
    Fleet(Box<FleetArgs>),
    /// Discover, governance-verify, and route tasks across federated A2A `v0.2.5` peer agents (`v8.0`).
    Federation(Box<FederationArgs>),
    /// Run the unified 24/7 Control Tower daemon (HTTP `/tower`, `/api/v8/*`, `/a2a`, Fleet workers & Federation discovery) (`v8.1`).
    TowerServe(Box<TowerServeArgs>),
    /// Query semantic LSP 3.17 definitions, references, symbols, or probe host servers (`v9.0`).
    Lsp {
        /// LSP action (`probe`, `definition`, `references`, `symbols`, `diagnostics`, `hover`, `workspace-symbols`, `rename`).
        #[command(subcommand)]
        action: Box<super::agent_v10::LspAction>,
    },
    /// Inspect, record, recall, or export the cross-repository episodic memory graph (`v9.0`).
    MemoryGraph {
        /// Memory graph action (`stats`, `record`, `recall`, `export-dot`).
        #[command(subcommand)]
        action: Box<MemoryGraphAction>,
    },
    /// Append, list, or cryptographically verify the SHA-256 Fleet audit ledger (`v9.0`).
    FleetAudit {
        /// Fleet audit ledger action (`append`, `verify`, `list`).
        #[command(subcommand)]
        action: Box<FleetAuditAction>,
    },
    /// Enterprise distributed Fleet federated audit, OTLP/JSON tracing & Prometheus metrics (`v10.0`).
    ControlPlane {
        /// Control Plane action (`federated-audit-ingest`, `federated-audit-verify`, `otel-export`, `prometheus-metrics`).
        #[command(subcommand)]
        action: Box<super::agent_v10::ControlPlaneAction>,
    },
}

#[derive(Debug, clap::Args)]
pub(crate) struct McpDiscoverArgs {
    /// Logical MCP server namespace (`mcp::<server>::<tool>`).
    #[arg(long, default_value = "mcp-server")]
    pub(crate) server: String,
    /// Local `stdio` MCP server executable (mutually exclusive with --http-url).
    #[arg(long, conflicts_with = "http_url")]
    pub(crate) stdio_cmd: Option<String>,
    /// Repeated arguments forwarded to `--stdio-cmd`.
    #[arg(long = "stdio-arg")]
    pub(crate) stdio_args: Vec<String>,
    /// Streamable HTTP / JSON-RPC MCP endpoint URL (mutually exclusive with --stdio-cmd).
    #[arg(long, conflicts_with = "stdio_cmd")]
    pub(crate) http_url: Option<String>,
    /// Optional environment variable name supplying a Bearer token for HTTP MCP requests.
    #[arg(long)]
    pub(crate) bearer_token_env: Option<String>,
    /// Explicitly allow plaintext http:// to non-loopback MCP hosts.
    #[arg(long)]
    pub(crate) allow_insecure_http: bool,
    /// Per-RPC timeout in seconds.
    #[arg(long, default_value_t = 15)]
    pub(crate) timeout_secs: u64,
    /// Explicit tool names promoted to `read` risk tier (defaults to `destructive` fail-closed).
    #[arg(long = "allow-read-tool")]
    pub(crate) allow_read_tools: Vec<String>,
    /// Explicit tool names excluded and blocked fail-closed.
    #[arg(long = "deny-tool")]
    pub(crate) deny_tools: Vec<String>,
    /// Opt into trusting server `readOnlyHint: true` annotations (still fails closed on `destructiveHint: true`).
    #[arg(long)]
    pub(crate) trust_read_only_hint: bool,
    /// Autonomy level for previewing per-tool governance decisions.
    #[arg(long, default_value = "l2_bounded_reversible")]
    pub(crate) level: String,
}

#[derive(Debug, clap::Args)]
pub(crate) struct PrCreateArgs {
    /// Path to the target Git repository root.
    #[arg(long, default_value = ".")]
    pub(crate) repo: PathBuf,
    /// Optional Pull Request title (defaults to latest commit subject).
    #[arg(long)]
    pub(crate) title: Option<String>,
    /// Optional Markdown Pull Request body (defaults to branch & diff summary).
    #[arg(long)]
    pub(crate) body: Option<String>,
    /// Optional target base branch (e.g., `main`).
    #[arg(long)]
    pub(crate) base: Option<String>,
    /// Optional head branch (defaults to current branch; protected `main`/`master` rejected).
    #[arg(long)]
    pub(crate) head: Option<String>,
    /// Open the Pull Request as a draft (`--draft`).
    #[arg(long)]
    pub(crate) draft: bool,
    /// Explicit operator HITL confirmation required to execute `gh pr create` (omit for safe dry-run preview).
    #[arg(long)]
    pub(crate) confirm: bool,
    /// Emit structured JSON report.
    #[arg(long)]
    pub(crate) json: bool,
}

#[derive(Debug, clap::Args)]
pub(crate) struct AgentCardArgs {
    /// Public HTTPS or loopback HTTP base URL advertised in the A2A Agent Card.
    #[arg(long, default_value = "http://127.0.0.1:8787")]
    pub(crate) url: String,
    /// Optional agent display name override.
    #[arg(long)]
    pub(crate) name: Option<String>,
    /// Effective autonomy posture advertised in the card.
    #[arg(long, default_value = "l2_bounded_reversible")]
    pub(crate) level: String,
    /// Optional Git repository root to include discovered `SKILL.md` skills.
    #[arg(long)]
    pub(crate) repo: Option<PathBuf>,
    /// Allow plaintext `http://` on non-loopback hosts.
    #[arg(long)]
    pub(crate) allow_insecure_http: bool,
    /// Optional path to write the rendered `agent.json` file.
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
}

#[derive(Debug, clap::Args)]
pub(crate) struct CiAutofixArgs {
    /// Target Git repository root.
    #[arg(long)]
    pub(crate) repo: PathBuf,
    /// Path to a structured `CiAutofixEvent` JSON payload file.
    #[arg(long)]
    pub(crate) event_json: PathBuf,
    /// Primary LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`).
    #[arg(long, default_value = "auto")]
    pub(crate) llm_provider: String,
    /// Primary LLM base URL.
    #[arg(long)]
    pub(crate) llm_base_url: Option<String>,
    /// Primary Planner model name.
    #[arg(long)]
    pub(crate) llm_model: Option<String>,
    /// Environment variable holding primary API key.
    #[arg(long)]
    pub(crate) llm_api_key_env: Option<String>,
    /// Require an OS/container hard sandbox fail-closed.
    #[arg(long)]
    pub(crate) require_hard_sandbox: bool,
    /// Explicitly confirm live `gh pr create` execution (omit for safe dry-run preview).
    #[arg(long)]
    pub(crate) confirm_pr: bool,
    /// Command execution sandbox (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    /// Default `strict` requires isolation; `host` and `auto` (allows host fallback) are explicit opt-ins.
    #[arg(long, default_value = "strict")]
    pub(crate) sandbox: String,
    /// Docker image used when Docker sandbox is active.
    #[arg(long, default_value = "python:3.12-slim")]
    pub(crate) sandbox_image: String,
}

#[derive(Debug, clap::Args)]
pub(crate) struct ResumeArgs {
    /// Path to the target Git repository root (required for --approve-node).
    #[arg(long, default_value = ".")]
    pub(crate) repo: PathBuf,
    /// Durable plan state path created by `fix-repo`.
    #[arg(long, default_value = ".omega-runtime/plan_state.json")]
    pub(crate) state: PathBuf,
    /// Approve this `WaitingApproval` node ID and resume execution.
    #[arg(long, conflicts_with = "deny_node")]
    pub(crate) approve_node: Option<String>,
    /// Explicitly deny this `WaitingApproval` node ID without executing it.
    #[arg(long, conflicts_with = "approve_node")]
    pub(crate) deny_node: Option<String>,
    /// Optional human rationale recorded when denying a node.
    #[arg(long, default_value = "denied by operator")]
    pub(crate) reason: String,
    /// Autonomy level for resumed execution (defaults to l2_bounded_reversible).
    #[arg(long, default_value = "l2_bounded_reversible")]
    pub(crate) level: String,
    /// Optional HybridMemoryStore JSON path.
    #[arg(long)]
    pub(crate) memory: Option<PathBuf>,
    /// LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`). Defaults to `auto`.
    #[arg(long, default_value = "auto")]
    pub(crate) llm_provider: String,
    /// Optional LLM base URL for resumed replanning.
    #[arg(long)]
    pub(crate) llm_base_url: Option<String>,
    /// Model identifier used for resumed replanning.
    #[arg(long)]
    pub(crate) llm_model: Option<String>,
    /// Optional separate verifier model identifier.
    #[arg(long)]
    pub(crate) verifier_model: Option<String>,
    /// Environment variable holding an optional API key (defaults by provider).
    #[arg(long)]
    pub(crate) llm_api_key_env: Option<String>,
    /// Per-request HTTP timeout in seconds.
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
    /// Disable independent Verifier cross-check on replan patches.
    #[arg(long)]
    pub(crate) skip_verifier: bool,
    /// Command execution sandbox (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    /// Default `strict` requires isolation; `host` and `auto` (allows host fallback) are explicit opt-ins.
    #[arg(long, default_value = "strict")]
    pub(crate) sandbox: String,
    /// Docker image used when Docker sandbox is active.
    #[arg(long, default_value = "python:3.12-slim")]
    pub(crate) sandbox_image: String,
}

#[derive(Debug, clap::Args)]
pub(crate) struct EvalArgs {
    /// Suite preset (`builtin` 6-task, `expanded` 20-task polyglot+security) or path to custom JSON suite.
    #[arg(long)]
    pub(crate) suite: Option<String>,
    /// Label for this benchmark configuration.
    #[arg(long, default_value = "omega-v7-eval")]
    pub(crate) label: String,
    /// Execution engine to benchmark (`react`, `plan_graph`, or `multi_role`).
    #[arg(long, default_value = "react")]
    pub(crate) engine: String,
    /// Run offline using deterministic reference turns (zero API keys).
    #[arg(long)]
    pub(crate) offline_reference: bool,
    /// Primary LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`).
    #[arg(long, default_value = "auto")]
    pub(crate) llm_provider: String,
    /// Primary LLM base URL.
    #[arg(long)]
    pub(crate) llm_base_url: Option<String>,
    /// Primary Planner model name.
    #[arg(long)]
    pub(crate) llm_model: Option<String>,
    /// Environment variable holding primary API key.
    #[arg(long)]
    pub(crate) llm_api_key_env: Option<String>,
    /// Optional secondary fast/local LLM provider for Dual-Model Cascade.
    #[arg(long, default_value = "auto")]
    pub(crate) fast_llm_provider: String,
    /// Optional secondary fast/local LLM base URL.
    #[arg(long)]
    pub(crate) fast_llm_base_url: Option<String>,
    /// Optional secondary fast/local model identifier.
    #[arg(long)]
    pub(crate) fast_llm_model: Option<String>,
    /// Optional environment variable name for secondary fast/local API key.
    #[arg(long)]
    pub(crate) fast_llm_api_key_env: Option<String>,
    /// Allow plaintext `http://` to non-loopback hosts.
    #[arg(long)]
    pub(crate) allow_insecure_http: bool,
    /// Command execution sandbox (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    /// Default `strict` requires isolation; `host` and `auto` (allows host fallback) are explicit opt-ins.
    #[arg(long, default_value = "strict")]
    pub(crate) sandbox: String,
    /// Docker image used when Docker sandbox is active.
    #[arg(long, default_value = "python:3.12-slim")]
    pub(crate) sandbox_image: String,
    /// Optional path to write full JSON report.
    #[arg(long)]
    pub(crate) out_json: Option<PathBuf>,
    /// Optional path to write Markdown summary report.
    #[arg(long)]
    pub(crate) out_md: Option<PathBuf>,
    /// Print Markdown summary instead of JSON to stdout.
    #[arg(long)]
    pub(crate) markdown: bool,
    /// Bounded online adaptive cascade routing mode (`keep`, `shadow`, `active`).
    #[arg(long, default_value = "keep")]
    pub(crate) adaptive_routing: String,
}

#[derive(Debug, clap::Args)]
pub(crate) struct ReactFixArgs {
    /// Path to the target Git repository root.
    #[arg(long)]
    pub(crate) repo: PathBuf,
    /// Natural-language bug-fixing objective.
    #[arg(long)]
    pub(crate) goal: String,
    /// Verification test command argv (single quoted string or repeated flags).
    #[arg(long = "test-cmd", num_args = 1..)]
    pub(crate) test_cmd: Vec<String>,
    /// Maximum multi-turn iterations allowed (`1..=24`).
    #[arg(long, default_value_t = 8)]
    pub(crate) max_turns: usize,
    /// Maximum file-mutating tool actions allowed (`1..=16`).
    #[arg(long, default_value_t = 8)]
    pub(crate) max_writes: usize,
    /// Autonomy level (defaults to `l2_bounded_reversible`).
    #[arg(long, default_value = "l2_bounded_reversible")]
    pub(crate) level: String,
    /// Primary LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`).
    #[arg(long, default_value = "auto")]
    pub(crate) llm_provider: String,
    /// Primary LLM base URL.
    #[arg(long)]
    pub(crate) llm_base_url: Option<String>,
    /// Primary Planner model name.
    #[arg(long)]
    pub(crate) llm_model: Option<String>,
    /// Environment variable holding primary API key.
    #[arg(long)]
    pub(crate) llm_api_key_env: Option<String>,
    /// Optional secondary fast/local LLM provider for Dual-Model Cascade (`auto`, `openai`, `anthropic`, `gemini`).
    #[arg(long, default_value = "auto")]
    pub(crate) fast_llm_provider: String,
    /// Optional secondary fast/local LLM base URL (e.g. `http://127.0.0.1:11434/v1`).
    #[arg(long)]
    pub(crate) fast_llm_base_url: Option<String>,
    /// Optional secondary fast/local model identifier (e.g. `qwen2.5-coder:7b`).
    #[arg(long)]
    pub(crate) fast_llm_model: Option<String>,
    /// Optional environment variable name for secondary fast/local API key.
    #[arg(long)]
    pub(crate) fast_llm_api_key_env: Option<String>,
    /// Optional isolated Git branch to create before edits (`auto` generates `omega/fix-<id>`).
    #[arg(long)]
    pub(crate) branch: Option<String>,
    /// Optional local commit message applied after independent tests pass.
    #[arg(long)]
    pub(crate) commit_message: Option<String>,
    /// Optional repository-relative subdirectory scope.
    #[arg(long)]
    pub(crate) repo_subdir: Option<String>,
    /// Optional fail-closed cumulative token cap.
    #[arg(long)]
    pub(crate) max_tokens: Option<u64>,
    /// Optional fail-closed cumulative cost cap in micro-USD.
    #[arg(long)]
    pub(crate) max_cost_micros: Option<u64>,
    /// Allow plaintext `http://` to non-loopback hosts.
    #[arg(long)]
    pub(crate) allow_insecure_http: bool,
    /// Command execution sandbox (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    /// Default `strict` requires isolation; `host` and `auto` (allows host fallback) are explicit opt-ins.
    #[arg(long, default_value = "strict")]
    pub(crate) sandbox: String,
    /// Docker image used when Docker sandbox is active.
    #[arg(long, default_value = "python:3.12-slim")]
    pub(crate) sandbox_image: String,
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
    /// Command execution sandbox (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    /// Default `strict` requires isolation; `host` and `auto` (allows host fallback) are explicit opt-ins.
    #[arg(long, default_value = "strict")]
    pub(crate) sandbox: String,
    /// Container image used when `--sandbox docker` (or `--sandbox auto` selecting Docker) is active.
    #[arg(long, default_value = "python:3.12-slim")]
    pub(crate) sandbox_image: String,
}

#[derive(Debug, clap::Args)]
pub(crate) struct FleetArgs {
    /// Path to durable fleet queue JSON store.
    #[arg(long, default_value = ".omega-fleet/jobs.json")]
    pub(crate) store: PathBuf,
    /// Fleet action to perform.
    #[command(subcommand)]
    pub(crate) action: FleetSubAction,
}

#[derive(Debug, clap::Subcommand)]
pub(crate) enum FleetSubAction {
    /// Enqueue a new repository job into the durable fleet queue.
    Enqueue {
        /// Unique ASCII job identifier (`[A-Za-z0-9._-]`).
        #[arg(long)]
        id: String,
        /// Target Git repository root path.
        #[arg(long)]
        repo: PathBuf,
        /// Natural-language objective.
        #[arg(long)]
        goal: String,
        /// Allowlisted verification test command argv.
        #[arg(long = "test-cmd", num_args = 1..)]
        test_cmd: Vec<String>,
        /// Execution engine (`multi_role`, `react`, or `plan_graph`).
        #[arg(long, default_value = "multi_role")]
        engine: String,
        /// Autonomy level (defaults to `l2_bounded_reversible`).
        #[arg(long, default_value = "l2_bounded_reversible")]
        level: String,
        /// Scheduling priority (`low`, `normal`, `high`, `critical`).
        #[arg(long, default_value = "normal")]
        priority: String,
        /// Max ReAct / Multi-Role turns (`1..=24`).
        #[arg(long, default_value_t = 8)]
        max_turns: usize,
        /// Command sandbox (`strict`, `auto`, `bwrap`, `seatbelt`, `docker`, `host`). Default `strict` requires isolation.
        #[arg(long, default_value = "strict")]
        sandbox: String,
        /// Optional per-job token budget cap.
        #[arg(long)]
        max_tokens: Option<u64>,
        /// Optional per-job cost cap in micro-USD.
        #[arg(long)]
        max_cost_micros: Option<u64>,
    },
    /// List all persisted fleet jobs ordered by priority and creation time.
    List,
    /// Show aggregate status counts (or a single job if `--id` is passed).
    Status {
        /// Optional specific job ID to inspect.
        #[arg(long)]
        id: Option<String>,
    },
    /// Cancel a queued or non-terminal fleet job fail-closed.
    Cancel {
        /// Job ID to cancel.
        #[arg(long)]
        id: String,
        /// Reason recorded in the job audit record.
        #[arg(long, default_value = "canceled by operator")]
        reason: String,
    },
    /// Recover any crash-interrupted `Running` jobs back into the queue.
    Recover,
    /// Drain queued jobs concurrently across distinct repos with per-repo exclusive locks.
    RunBatch {
        /// Max distinct repositories processed concurrently (`1..=8`).
        #[arg(long, default_value_t = 2)]
        max_concurrency: usize,
        /// Optional fleet-wide cumulative token budget cap.
        #[arg(long)]
        max_fleet_tokens: Option<u64>,
        /// Optional fleet-wide cumulative cost cap in micro-USD.
        #[arg(long)]
        max_fleet_cost_micros: Option<u64>,
        /// Primary LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`).
        #[arg(long, default_value = "auto")]
        llm_provider: String,
        /// Primary LLM base URL.
        #[arg(long)]
        llm_base_url: Option<String>,
        /// Primary Planner model name.
        #[arg(long)]
        llm_model: Option<String>,
        /// Environment variable holding primary API key.
        #[arg(long)]
        llm_api_key_env: Option<String>,
        /// Optional Fast-tier provider for Dual-Model Cascade.
        #[arg(long, default_value = "auto")]
        fast_llm_provider: String,
        /// Optional Fast-tier base URL.
        #[arg(long)]
        fast_llm_base_url: Option<String>,
        /// Optional Fast-tier model name.
        #[arg(long)]
        fast_llm_model: Option<String>,
        /// Optional Fast-tier API key env var name.
        #[arg(long)]
        fast_llm_api_key_env: Option<String>,
        /// Allow plaintext `http://` to non-loopback hosts.
        #[arg(long)]
        allow_insecure_http: bool,
    },
}

#[derive(Debug, clap::Args)]
pub(crate) struct FederationArgs {
    /// Path to persisted federated peer registry JSON (stores env-var names only, never raw tokens).
    #[arg(long, default_value = ".omega-fleet/federation_peers.json")]
    pub(crate) peers_file: PathBuf,
    /// Require remote peers to advertise `governance.multiRoleAudit == true`.
    #[arg(long)]
    pub(crate) require_multi_role: bool,
    /// Require remote peers to advertise `governance.hardSandboxAvailable == true`.
    #[arg(long)]
    pub(crate) require_hard_sandbox: bool,
    /// Optional maximum remote peer autonomy level ceiling (e.g., `l2_bounded_reversible`).
    #[arg(long)]
    pub(crate) max_autonomy: Option<String>,
    /// Allow plaintext `http://` for non-loopback peers (default fail-closed `false`).
    #[arg(long)]
    pub(crate) allow_insecure_http: bool,
    /// Federation action to perform.
    #[command(subcommand)]
    pub(crate) action: FederationSubAction,
}

#[derive(Debug, clap::Subcommand)]
pub(crate) enum FederationSubAction {
    /// Register a remote A2A peer into the local peers registry (env-var token name only).
    AddPeer {
        /// Unique ASCII peer identifier (`[A-Za-z0-9._-]`).
        #[arg(long)]
        id: String,
        /// Remote peer base URL (`https://...` or loopback `http://127.0.0.1:<port>`).
        #[arg(long)]
        url: String,
        /// Optional UPPER_SNAKE_CASE environment variable name supplying the Bearer token.
        #[arg(long)]
        token_env: Option<String>,
        /// Routing priority (higher wins).
        #[arg(long, default_value_t = 100)]
        priority: u32,
        /// Per-request HTTP timeout in seconds (`2..=60`).
        #[arg(long, default_value_t = 15)]
        timeout_secs: u64,
    },
    /// List all registered federated peers from the registry file.
    List,
    /// Discover remote `/.well-known/agent.json` cards and evaluate governance policy fail-closed.
    Discover {
        /// Optional single peer ID to discover (discovers all registered peers when omitted).
        #[arg(long)]
        id: Option<String>,
        /// Optional one-shot peer URL to probe directly without registering.
        #[arg(long)]
        url: Option<String>,
    },
    /// Dispatch a skill-routed A2A `tasks/send` job across compliant peers with SHA-256 verification & failover.
    Dispatch {
        /// Unique ASCII task ID (`[A-Za-z0-9._-]`).
        #[arg(long)]
        task_id: String,
        /// Natural-language task prompt.
        #[arg(long)]
        prompt: String,
        /// Optional required A2A skill ID or tag (e.g. `multi_role_audit`, `repo_fix_react`).
        #[arg(long)]
        skill: Option<String>,
        /// Optional preferred peer ID tried first.
        #[arg(long)]
        peer: Option<String>,
        /// Optional logical session identifier.
        #[arg(long)]
        session_id: Option<String>,
        /// Disable automatic failover to backup compliant peers.
        #[arg(long)]
        no_failover: bool,
    },
}

#[derive(Debug, clap::Args)]
pub(crate) struct TowerServeArgs {
    /// Socket address to bind (defaults to loopback `127.0.0.1:8787`).
    #[arg(long, default_value = "127.0.0.1:8787")]
    pub(crate) bind: String,
    /// Environment variable name supplying the mandatory Bearer token.
    #[arg(long, default_value = "OMEGA_COLLAB_TOKEN")]
    pub(crate) token_env: String,
    /// Path to durable multi-repo fleet job store JSON.
    #[arg(long, default_value = ".omega-fleet/jobs.json")]
    pub(crate) fleet_store: PathBuf,
    /// Optional path to persisted federated peers JSON (env-var token names only).
    #[arg(long)]
    pub(crate) peers_file: Option<PathBuf>,
    /// Autonomy level (defaults to `l2_bounded_reversible`).
    #[arg(long, default_value = "l2_bounded_reversible")]
    pub(crate) level: String,
    /// Max distinct repositories processed concurrently (`1..=8`).
    #[arg(long, default_value_t = 2)]
    pub(crate) max_concurrency: usize,
    /// Fleet worker queue polling cadence in milliseconds (`50..=60000`).
    #[arg(long, default_value_t = 1000)]
    pub(crate) poll_interval_ms: u64,
    /// Periodic federated A2A peer discovery interval in seconds (`0` disables sweeps).
    #[arg(long, default_value_t = 30)]
    pub(crate) discover_interval_secs: u64,
    /// Optional fleet-wide cumulative token budget ceiling.
    #[arg(long)]
    pub(crate) max_fleet_tokens: Option<u64>,
    /// Optional fleet-wide cumulative micro-USD cost budget ceiling.
    #[arg(long)]
    pub(crate) max_fleet_cost_micros: Option<u64>,
    /// Primary LLM wire protocol (`auto`, `openai`, `anthropic`, `gemini`).
    #[arg(long, default_value = "auto")]
    pub(crate) llm_provider: String,
    /// Primary LLM base URL.
    #[arg(long)]
    pub(crate) llm_base_url: Option<String>,
    /// Primary Planner model name.
    #[arg(long)]
    pub(crate) llm_model: Option<String>,
    /// Environment variable holding primary API key.
    #[arg(long)]
    pub(crate) llm_api_key_env: Option<String>,
    /// Allow plaintext `http://` to non-loopback hosts.
    #[arg(long)]
    pub(crate) allow_insecure_http: bool,
    /// Optional graceful shutdown duration in seconds (for supervised/smoke runs).
    #[arg(long)]
    pub(crate) max_uptime_secs: Option<u64>,
}

#[derive(Debug, clap::Subcommand)]
pub(crate) enum MemoryGraphAction {
    /// Print JSON statistics for a persisted CrossRepoMemoryGraph.
    Stats {
        #[arg(long, default_value = ".omega-fleet/memory_graph.json")]
        store: PathBuf,
    },
    /// Record an episode, recurring patterns, and optional verified fix recipe into the graph.
    Record {
        #[arg(long, default_value = ".omega-fleet/memory_graph.json")]
        store: PathBuf,
        #[arg(long)]
        repo_id: String,
        #[arg(long)]
        objective: String,
        #[arg(long)]
        summary: String,
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        succeeded: bool,
        #[arg(long = "pattern")]
        patterns: Vec<String>,
        #[arg(long)]
        recipe: Option<String>,
        #[arg(long = "file")]
        files: Vec<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
    },
    /// Recall top cross-repository fix recipes and episodes for a query.
    Recall {
        #[arg(long, default_value = ".omega-fleet/memory_graph.json")]
        store: PathBuf,
        #[arg(long)]
        query: String,
        #[arg(long)]
        target_repo: Option<String>,
        #[arg(long, default_value_t = 5)]
        top_k: usize,
    },
    /// Export the memory graph in Graphviz DOT format.
    ExportDot {
        #[arg(long, default_value = ".omega-fleet/memory_graph.json")]
        store: PathBuf,
    },
}

#[derive(Debug, clap::Subcommand)]
pub(crate) enum FleetAuditAction {
    /// Append a SHA-256 hash-chained event to the Fleet audit ledger.
    Append {
        #[arg(long, default_value = ".omega-fleet/audit_ledger.json")]
        store: PathBuf,
        #[arg(long)]
        kind: String,
        #[arg(long, default_value = "omega-kernel")]
        actor: String,
        #[arg(long)]
        detail: String,
        #[arg(long)]
        job_id: Option<String>,
        #[arg(long)]
        repo_id: Option<String>,
    },
    /// Verify the full SHA-256 hash chain from genesis to head fail-closed.
    Verify {
        #[arg(long, default_value = ".omega-fleet/audit_ledger.json")]
        store: PathBuf,
    },
    /// List audit entries with sequence number > `--since`.
    List {
        #[arg(long, default_value = ".omega-fleet/audit_ledger.json")]
        store: PathBuf,
        #[arg(long, default_value_t = 0)]
        since: u64,
    },
}
