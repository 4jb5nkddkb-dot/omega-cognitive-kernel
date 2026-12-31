//! Controlled multi-turn ReAct tool loop (`v7.0` Route 1) with Dual-Model Cascade,
//! `AGENTS.md` / `SKILL.md` ecosystem loading, `AutonomyPolicy` governance, and
//! transactional LIFO checkpoint rollback.
//!
//! Security & reliability invariants:
//! - **Fail-closed governance:** every write action (`apply_diff`, `apply_patch`,
//!   `create_file`, `create_branch`, `commit`) is checked against [`AutonomyPolicy`]
//!   before touching disk, and every turn checks the operator KillSwitch and token/cost
//!   budgets.
//! - **Transactional LIFO rollback:** every file modification or creation pushes a
//!   checkpoint onto a LIFO stack. If the loop exhausts `max_turns`, hits KillSwitch or
//!   budget caps, or finishes without passing `test_command`, ALL mutations are rolled
//!   back in strict reverse order.
//! - **Dual-Model Intelligent Cascade:** read/explore turns start on [`ReasoningRole::Fast`]
//!   (cheap/local model) and automatically escalate to [`ReasoningRole::Planner`] (strong
//!   cloud model) for write edits, after repeated tool/parse failures, or after a failing
//!   verification run.
//! - **Zero arbitrary shell execution:** `run_test` runs strictly through
//!   [`GitRepoHandler::run_allowed_command`] and [`crate::sandbox::CommandSandbox`].

#[cfg(test)]
mod tests;
mod tools;

use tools::{build_react_user_prompt, check_autonomy, execute_react_tool, react_system_prompt};

use super::{
    build_reasoning_router_with_hooks, current_epoch_secs, RepoFixOptions, RepoFixRunHooks,
};
use crate::autonomy::{ActionRiskTier, AutonomyPolicy};
use crate::executor::NodeActionHandler;
use crate::planner::PlanNode;
use crate::reasoning::{
    ReasoningLedger, ReasoningRequest, ReasoningRole, ReasoningRouter, StructuredSchema,
};
use crate::repo_config::{
    load_repo_ecosystem_config_with_handler, truncate_utf8_boundary, DEFAULT_ECOSYSTEM_PROMPT_BYTES,
};
use crate::repo_fix::{
    default_isolated_branch_name, validate_safe_new_branch_name, GitRepoHandler, RepoFixAction,
};
use crate::repo_map::{build_repo_map_with_handler, RepoMapOptions};
use omega_core::{AutonomyLevel, OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Default maximum ReAct turns per run.
pub const DEFAULT_REACT_MAX_TURNS: usize = 8;
/// Hard ceiling on ReAct turns per run.
pub const MAX_REACT_TURNS: usize = 24;
/// Default maximum file-mutating tool actions allowed within a ReAct run.
pub const DEFAULT_REACT_MAX_WRITES: usize = 8;
/// Hard ceiling on file-mutating tool actions per ReAct run.
pub const MAX_REACT_WRITES: usize = 16;
/// Maximum bytes returned by a single `read_file` tool observation (`8 KiB`).
pub(super) const MAX_REACT_READ_BYTES: usize = 8 * 1024;
/// Maximum bytes kept per tool observation in the rolling transcript (`4 KiB`).
pub(super) const MAX_REACT_OBSERVATION_BYTES: usize = 4 * 1024;
/// Maximum total transcript bytes sent to the LLM (`20 KiB`).
pub(super) const MAX_REACT_TRANSCRIPT_BYTES: usize = 20 * 1024;

/// Configuration for a controlled multi-turn ReAct repository bug-fixing run.
#[derive(Debug, Clone)]
pub struct ReactFixOptions {
    /// Natural-language bug-fixing objective.
    pub objective: String,
    /// Direct argv test command (allowlisted executable, never invoked via a shell).
    pub test_command: Vec<String>,
    /// Maximum multi-turn iterations allowed (`1..=24`, default `8`).
    pub max_turns: usize,
    /// Maximum file-mutating actions allowed (`1..=16`, default `8`).
    pub max_write_actions: usize,
    /// Optional repository-relative subdirectory scope.
    pub repo_subdir: Option<String>,
    /// Optional isolated Git branch to create before edits (`"auto"` generates `omega/fix-<id>`).
    pub create_branch: Option<String>,
    /// Optional local commit message applied ONLY after independent final tests pass.
    pub commit_message: Option<String>,
    /// Optional fail-closed cumulative token budget cap.
    pub max_tokens: Option<u64>,
    /// Optional fail-closed cumulative cost cap in micro-USD.
    pub max_cost_micros: Option<u64>,
    /// Automatically load repo `AGENTS.md` / `CLAUDE.md` / `SKILL.md` guidance (default `true`).
    pub auto_load_repo_config: bool,
    /// Explicitly opt into attaching `.mcp.json` servers discovered inside the repo (default `false`, fail-closed).
    pub allow_repo_mcp: bool,
    /// Number of consecutive non-fatal tool/parse failures on `Fast` before escalating permanently to `Planner`.
    pub cascade_escalate_after_failures: u32,
    /// Optional explicit LSP server override for `lsp_definition` / `lsp_references` ReAct tools (`v9.0`).
    pub lsp_server_override: Option<crate::lsp::LspServerSpec>,
    /// Optional shared cross-repository episodic memory graph path for recall & learning (`v9.0`).
    pub memory_graph_path: Option<PathBuf>,
    /// Shared autonomy, memory, sandbox, and LLM routing options.
    pub base: RepoFixOptions,
}

impl Default for ReactFixOptions {
    fn default() -> Self {
        Self {
            objective: String::new(),
            test_command: Vec::new(),
            max_turns: DEFAULT_REACT_MAX_TURNS,
            max_write_actions: DEFAULT_REACT_MAX_WRITES,
            repo_subdir: None,
            create_branch: None,
            commit_message: None,
            max_tokens: None,
            max_cost_micros: None,
            auto_load_repo_config: true,
            allow_repo_mcp: false,
            cascade_escalate_after_failures: 2,
            lsp_server_override: None,
            memory_graph_path: None,
            base: RepoFixOptions::default(),
        }
    }
}

/// Terminal outcome of a controlled ReAct run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ReactRunOutcome {
    /// Independent verification passed after all edits (and optional commit).
    Completed {
        /// Human-readable summary of the verified fix.
        summary: String,
    },
    /// Execution halted fail-closed (KillSwitch, autonomy gate, or budget cap) with full rollback.
    Halted {
        /// Reason execution halted.
        reason: String,
    },
    /// Execution failed or exhausted turn budget without passing tests; all edits rolled back.
    Failed {
        /// Failure diagnostic.
        reason: String,
    },
}

/// Structured trace record of a single ReAct turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactTurnRecord {
    /// 1-indexed turn number.
    pub turn: usize,
    /// Reasoning role used (`"fast"` or `"planner"`).
    pub role: String,
    /// Tool invoked on this turn.
    pub tool: String,
    /// Outcome status (`"ok"`, `"error"`, `"blocked"`, `"verified"`).
    pub status: String,
    /// Bounded human-readable detail.
    pub detail: String,
}

/// Comprehensive audit report produced by [`run_repo_fix_react`] / [`run_repo_fix_react_with_hooks`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactRunReport {
    /// Terminal outcome of the run.
    pub outcome: ReactRunOutcome,
    /// Total ReAct turns executed.
    pub turns_executed: usize,
    /// Number of file-mutating tool actions applied.
    pub write_actions_applied: usize,
    /// Number of LIFO checkpoints rolled back on failure/halt.
    pub rollbacks_performed: usize,
    /// Number of LLM calls routed to `ReasoningRole::Fast`.
    pub fast_tier_calls: usize,
    /// Number of LLM calls routed to `ReasoningRole::Planner`.
    pub planner_tier_calls: usize,
    /// Number of automatic escalations from `Fast` to `Planner`.
    pub escalations_to_planner: usize,
    /// Whether the final independent `test_command` verification passed.
    pub final_test_passed: bool,
    /// Sorted repository-relative paths modified or created (empty if rolled back).
    pub files_modified: Vec<String>,
    /// Loaded repository instruction files (`AGENTS.md`, `CLAUDE.md`, etc.).
    pub loaded_instructions: Vec<String>,
    /// Loaded repository skill names (`SKILL.md`).
    pub loaded_skills: Vec<String>,
    /// Isolated Git branch created for this run, if any.
    pub branch_created: Option<String>,
    /// Whether verified changes were committed locally.
    pub committed: bool,
    /// Effective final autonomy level.
    pub final_autonomy_level: AutonomyLevel,
    /// Cumulative LLM token/cost telemetry ledger.
    pub reasoning_ledger: ReasoningLedger,
    /// Ordered per-turn execution trace.
    pub turns: Vec<ReactTurnRecord>,
}

pub(super) enum WriteCheckpoint {
    ExistingFile {
        abs_path: PathBuf,
        original_bytes: Vec<u8>,
    },
    CreatedFile {
        abs_path: PathBuf,
    },
}

fn rollback_lifo(stack: &mut Vec<WriteCheckpoint>, hooks: &RepoFixRunHooks) -> usize {
    let mut count = 0usize;
    while let Some(ckpt) = stack.pop() {
        let ok = match ckpt {
            WriteCheckpoint::ExistingFile {
                abs_path,
                original_bytes,
            } => fs::write(&abs_path, &original_bytes).is_ok(),
            WriteCheckpoint::CreatedFile { abs_path } => {
                if abs_path.exists() {
                    fs::remove_file(&abs_path).is_ok()
                } else {
                    true
                }
            }
        };
        if ok {
            count += 1;
        }
    }
    if count > 0 {
        hooks.emit(
            "react",
            "rollback",
            format!("rolled back {count} write checkpoint(s) in strict LIFO order"),
        );
    }
    count
}

/// Runs a controlled multi-turn ReAct bug-fixing loop against `repo_root`.
pub fn run_repo_fix_react(repo_root: &Path, opts: &ReactFixOptions) -> Result<ReactRunReport> {
    run_repo_fix_react_with_hooks(repo_root, opts, &RepoFixRunHooks::default())
}

/// Runs a controlled multi-turn ReAct bug-fixing loop with live progress hooks and KillSwitch.
pub fn run_repo_fix_react_with_hooks(
    repo_root: &Path,
    opts: &ReactFixOptions,
    hooks: &RepoFixRunHooks,
) -> Result<ReactRunReport> {
    if opts.objective.trim().is_empty() {
        return Err(OmegaError::Config(
            "react objective must not be empty".into(),
        ));
    }
    if opts.test_command.is_empty() {
        return Err(OmegaError::Config(
            "react mode requires a non-empty --test-cmd argv".into(),
        ));
    }
    let Some(llm_opts) = opts.base.llm.as_ref() else {
        return Err(OmegaError::Config(
            "react mode requires --llm-base-url and --llm-model".into(),
        ));
    };

    let mut router_raw = build_reasoning_router_with_hooks(Some(llm_opts), hooks)?;
    if let Some(cap) = opts.max_tokens {
        router_raw = router_raw.with_max_total_tokens(cap);
    }
    if let Some(cap) = opts.max_cost_micros {
        router_raw = router_raw.with_max_total_cost_micros(cap);
    }
    let router = Arc::new(router_raw);
    run_repo_fix_react_with_router(repo_root, opts, router, hooks)
}

/// Runs the controlled multi-turn ReAct loop using an explicit [`ReasoningRouter`]
/// (also used by deterministic unit/eval harnesses and multi-role orchestrators).
pub fn run_repo_fix_react_with_router(
    repo_root: &Path,
    opts: &ReactFixOptions,
    router: Arc<ReasoningRouter>,
    hooks: &RepoFixRunHooks,
) -> Result<ReactRunReport> {
    if opts.objective.trim().is_empty() {
        return Err(OmegaError::Config(
            "react objective must not be empty".into(),
        ));
    }
    if opts.test_command.is_empty() {
        return Err(OmegaError::Config(
            "react mode requires a non-empty --test-cmd argv".into(),
        ));
    }

    let max_turns = opts.max_turns.clamp(1, MAX_REACT_TURNS);
    let max_writes = opts.max_write_actions.clamp(1, MAX_REACT_WRITES);
    let mut policy = AutonomyPolicy::with_level(opts.base.level);
    if let Some(cap) = opts.max_cost_micros {
        policy.max_cost_micros = cap.max(1);
    }

    let sandbox = crate::sandbox::CommandSandbox::resolve(opts.base.sandbox.clone())?;
    let in_hard_sandbox = sandbox.is_hard_sandbox();
    let handler = GitRepoHandler::new(repo_root)?.with_sandbox(sandbox);

    let scoped_subdir = match opts.repo_subdir.as_deref().map(str::trim) {
        Some("") | None => None,
        Some(sub) => {
            let resolved = handler.resolve_safe_path(sub)?;
            if !resolved.is_dir() {
                return Err(OmegaError::Config(format!(
                    "repo_subdir '{sub}' is not a directory inside repository"
                )));
            }
            Some(sub.to_string())
        }
    };

    // Optional ecosystem config discovery (`AGENTS.md`, `CLAUDE.md`, `SKILL.md`).
    let mut loaded_instructions = Vec::new();
    let mut loaded_skills = Vec::new();
    let mut ecosystem_block = if opts.auto_load_repo_config {
        let eco = load_repo_ecosystem_config_with_handler(&handler)?;
        loaded_instructions = eco
            .instructions
            .iter()
            .map(|d| d.relative_path.clone())
            .collect();
        loaded_skills = eco
            .select_relevant_skills(&opts.objective, 3)
            .into_iter()
            .map(|s| s.name.clone())
            .collect();
        eco.render_prompt_context(&opts.objective, DEFAULT_ECOSYSTEM_PROMPT_BYTES)
    } else {
        String::new()
    };

    let repo_label = repo_root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("repo")
        .to_string();
    if let Some(ref graph_path) = opts.memory_graph_path {
        if let Ok(graph) = crate::memory::CrossRepoMemoryGraph::load_or_default(graph_path) {
            let hits = graph.recall_cross_repo(&opts.objective, Some(&repo_label), 3);
            let fenced = crate::memory::render_fenced_recall_prompt(
                &hits,
                crate::memory::DEFAULT_MEMORY_GRAPH_PROMPT_BYTES,
            );
            if !fenced.is_empty() {
                if !ecosystem_block.is_empty() {
                    ecosystem_block.push('\n');
                }
                ecosystem_block.push_str(&fenced);
            }
        }
    }

    // Optional isolated branch creation before mutating anything.
    let mut branch_created = None;
    if let Some(raw_branch) = opts
        .create_branch
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let branch_name = if raw_branch.eq_ignore_ascii_case("auto") {
            default_isolated_branch_name(&format!("react-{}", current_epoch_secs()))
        } else {
            validate_safe_new_branch_name(raw_branch)?;
            raw_branch.to_string()
        };
        check_autonomy(
            &mut policy,
            ActionRiskTier::ReversibleWrite,
            "git_branch",
            in_hard_sandbox,
        )?;
        let action = RepoFixAction::CreateBranch {
            branch_name: branch_name.clone(),
        };
        let node = make_react_node(
            "react_create_branch",
            action.to_intent_json()?,
            ActionRiskTier::ReversibleWrite,
        );
        let res = handler.execute_node(&node)?;
        if !res.succeeded {
            return Err(OmegaError::ExecutionBlocked(format!(
                "failed creating isolated branch '{branch_name}': {}",
                res.summary
            )));
        }
        branch_created = Some(branch_name);
    }

    // Step 0: Reproduce initial test state + compact Repo Map orientation.
    hooks.emit(
        "react",
        "reproducing",
        format!(
            "running initial test command: {}",
            opts.test_command.join(" ")
        ),
    );
    let (initial_passed, initial_test_output) = handler.run_allowed_command(&opts.test_command)?;
    let initial_map = build_repo_map_with_handler(
        &handler,
        &RepoMapOptions {
            subdir: scoped_subdir.clone(),
            focus_text: Some(format!("{} {}", opts.objective, initial_test_output)),
            max_files: 20,
            max_bytes: 4096,
            ..RepoMapOptions::default()
        },
    )
    .map(|m| m.rendered)
    .unwrap_or_default();

    let mut transcript: Vec<String> = vec![format!(
        "Initial test status: {} (cmd: `{}`)\nInitial test output:\n{}\n\nInitial Repo Map:\n{}",
        if initial_passed { "PASS" } else { "FAIL" },
        opts.test_command.join(" "),
        truncate_utf8_boundary(&initial_test_output, 2500),
        initial_map
    )];

    let mut turns = Vec::new();
    let mut rollback_stack: Vec<WriteCheckpoint> = Vec::new();
    let mut modified_files: BTreeSet<String> = BTreeSet::new();
    let mut write_actions_applied = 0usize;
    let mut fast_tier_calls = 0usize;
    let mut planner_tier_calls = 0usize;
    let mut escalations_to_planner = 0usize;
    let mut escalated = false;
    let mut consecutive_failures = 0u32;
    let schema = StructuredSchema::object("react_tool_turn");

    for turn_idx in 1..=max_turns {
        if hooks.is_cancelled() {
            let rollbacks = rollback_lifo(&mut rollback_stack, hooks);
            return Ok(ReactRunReport {
                outcome: ReactRunOutcome::Halted {
                    reason: "cancelled by operator KillSwitch".into(),
                },
                turns_executed: turns.len(),
                write_actions_applied,
                rollbacks_performed: rollbacks,
                fast_tier_calls,
                planner_tier_calls,
                escalations_to_planner,
                final_test_passed: false,
                files_modified: Vec::new(),
                loaded_instructions,
                loaded_skills,
                branch_created,
                committed: false,
                final_autonomy_level: policy.level,
                reasoning_ledger: router.ledger(),
                turns,
            });
        }

        // Dual-Model Cascade routing: start exploration on Fast, escalate to Planner after
        // failures, writes, or on the last 2 turns so synthesis uses the strongest model.
        let role = if escalated || write_actions_applied > 0 || turn_idx + 1 >= max_turns {
            planner_tier_calls += 1;
            ReasoningRole::Planner
        } else {
            fast_tier_calls += 1;
            ReasoningRole::Fast
        };
        let role_label = match role {
            ReasoningRole::Fast => "fast",
            ReasoningRole::Planner => "planner",
            ReasoningRole::Verifier => "verifier",
        };

        hooks.emit(
            format!("react_turn_{turn_idx}"),
            "thinking",
            format!("turn {turn_idx}/{max_turns} via role={role_label}"),
        );

        let user_prompt = build_react_user_prompt(
            opts,
            &ecosystem_block,
            &transcript,
            turn_idx,
            max_turns,
            write_actions_applied,
            max_writes,
        );
        let req = ReasoningRequest {
            role,
            system_prompt: react_system_prompt().into(),
            user_prompt,
            repair_feedback: None,
        };

        let parsed = match router.complete_structured(&req, &schema) {
            Ok((val, _cost)) => val,
            Err(err) => {
                // On Fast failure, escalate once immediately to Planner before failing.
                if role == ReasoningRole::Fast && !escalated {
                    escalated = true;
                    escalations_to_planner += 1;
                    hooks.emit(
                        format!("react_turn_{turn_idx}"),
                        "escalate",
                        format!("fast tier failed ({err}); escalating to planner"),
                    );
                    planner_tier_calls += 1;
                    let esc_req = ReasoningRequest {
                        role: ReasoningRole::Planner,
                        ..req
                    };
                    match router.complete_structured(&esc_req, &schema) {
                        Ok((val, _)) => val,
                        Err(esc_err) => {
                            let rollbacks = rollback_lifo(&mut rollback_stack, hooks);
                            return Ok(ReactRunReport {
                                outcome: ReactRunOutcome::Halted {
                                    reason: format!("LLM call failed after escalation: {esc_err}"),
                                },
                                turns_executed: turns.len(),
                                write_actions_applied,
                                rollbacks_performed: rollbacks,
                                fast_tier_calls,
                                planner_tier_calls,
                                escalations_to_planner,
                                final_test_passed: false,
                                files_modified: Vec::new(),
                                loaded_instructions,
                                loaded_skills,
                                branch_created,
                                committed: false,
                                final_autonomy_level: policy.level,
                                reasoning_ledger: router.ledger(),
                                turns,
                            });
                        }
                    }
                } else {
                    let rollbacks = rollback_lifo(&mut rollback_stack, hooks);
                    return Ok(ReactRunReport {
                        outcome: ReactRunOutcome::Halted {
                            reason: format!("LLM reasoning halted: {err}"),
                        },
                        turns_executed: turns.len(),
                        write_actions_applied,
                        rollbacks_performed: rollbacks,
                        fast_tier_calls,
                        planner_tier_calls,
                        escalations_to_planner,
                        final_test_passed: false,
                        files_modified: Vec::new(),
                        loaded_instructions,
                        loaded_skills,
                        branch_created,
                        committed: false,
                        final_autonomy_level: policy.level,
                        reasoning_ledger: router.ledger(),
                        turns,
                    });
                }
            }
        };

        let tool = parsed
            .get("tool")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let args = parsed
            .get("args")
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default()));

        if tool == "finish" {
            let summary = args
                .get("summary")
                .and_then(Value::as_str)
                .or_else(|| parsed.get("summary").and_then(Value::as_str))
                .unwrap_or("ReAct loop finished")
                .trim()
                .to_string();

            hooks.emit(
                format!("react_turn_{turn_idx}"),
                "verifying",
                "running independent final verification test command…",
            );
            let (passed, verify_out) = handler.run_allowed_command(&opts.test_command)?;
            if passed {
                let mut committed = false;
                if let Some(msg) = opts
                    .commit_message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if !modified_files.is_empty() {
                        check_autonomy(
                            &mut policy,
                            ActionRiskTier::ReversibleWrite,
                            "git_commit",
                            in_hard_sandbox,
                        )?;
                        let action = RepoFixAction::GitCommitLocal {
                            message: msg.to_string(),
                            paths: modified_files.iter().cloned().collect(),
                        };
                        let node = make_react_node(
                            "react_commit",
                            action.to_intent_json()?,
                            ActionRiskTier::ReversibleWrite,
                        );
                        let res = handler.execute_node(&node)?;
                        committed = res.succeeded;
                    }
                }
                turns.push(ReactTurnRecord {
                    turn: turn_idx,
                    role: role_label.into(),
                    tool: "finish".into(),
                    status: "verified".into(),
                    detail: truncate_utf8_boundary(&summary, 240).to_string(),
                });
                if let Some(ref graph_path) = opts.memory_graph_path {
                    if let Ok(mut graph) =
                        crate::memory::CrossRepoMemoryGraph::load_or_default(graph_path)
                    {
                        let _ = graph.record_episode(crate::memory::EpisodeGraphInput {
                            episode_id: None,
                            repo_id: repo_label.clone(),
                            objective: opts.objective.clone(),
                            succeeded: true,
                            summary: summary.clone(),
                            patterns: Vec::new(),
                            fix_recipe: Some(summary.clone()),
                            files_touched: modified_files.iter().cloned().collect(),
                            tags: Vec::new(),
                            timestamp_epoch_secs: None,
                        });
                        let _ = graph.save_to(graph_path);
                    }
                }
                return Ok(ReactRunReport {
                    outcome: ReactRunOutcome::Completed { summary },
                    turns_executed: turns.len(),
                    write_actions_applied,
                    rollbacks_performed: 0,
                    fast_tier_calls,
                    planner_tier_calls,
                    escalations_to_planner,
                    final_test_passed: true,
                    files_modified: modified_files.into_iter().collect(),
                    loaded_instructions,
                    loaded_skills,
                    branch_created,
                    committed,
                    final_autonomy_level: policy.level,
                    reasoning_ledger: router.ledger(),
                    turns,
                });
            }

            // Verification failed — feed real test output back and escalate to Planner.
            if !escalated {
                escalated = true;
                escalations_to_planner += 1;
            }
            let obs = format!(
                "Turn {turn_idx} `finish` REJECTED: independent verification failed.\nTest output:\n{}",
                truncate_utf8_boundary(&verify_out, MAX_REACT_OBSERVATION_BYTES)
            );
            turns.push(ReactTurnRecord {
                turn: turn_idx,
                role: role_label.into(),
                tool: "finish".into(),
                status: "error".into(),
                detail: "independent test verification failed; continuing loop".into(),
            });
            transcript.push(obs);
            continue;
        }

        // Dispatch regular tool call.
        let dispatch = execute_react_tool(
            &handler,
            &mut policy,
            in_hard_sandbox,
            &tool,
            &args,
            opts,
            scoped_subdir.as_deref(),
            &mut rollback_stack,
            &mut modified_files,
            &mut write_actions_applied,
            max_writes,
        );
        match dispatch {
            Ok((status, obs)) => {
                if status == "ok" {
                    consecutive_failures = 0;
                } else {
                    consecutive_failures += 1;
                }
                if !escalated
                    && opts.cascade_escalate_after_failures > 0
                    && consecutive_failures >= opts.cascade_escalate_after_failures
                {
                    escalated = true;
                    escalations_to_planner += 1;
                    hooks.emit(
                        format!("react_turn_{turn_idx}"),
                        "escalate",
                        format!(
                            "escalating Fast -> Planner after {consecutive_failures} tool error(s)"
                        ),
                    );
                }
                turns.push(ReactTurnRecord {
                    turn: turn_idx,
                    role: role_label.into(),
                    tool: tool.clone(),
                    status: status.to_string(),
                    detail: truncate_utf8_boundary(&obs, 240).to_string(),
                });
                transcript.push(format!(
                    "Turn {turn_idx} tool=`{tool}` status={status}:\n{}",
                    truncate_utf8_boundary(&obs, MAX_REACT_OBSERVATION_BYTES)
                ));
            }
            Err(block_err) => {
                // Hard autonomy / security block halts immediately with full LIFO rollback.
                turns.push(ReactTurnRecord {
                    turn: turn_idx,
                    role: role_label.into(),
                    tool: tool.clone(),
                    status: "blocked".into(),
                    detail: truncate_utf8_boundary(&block_err.to_string(), 240).to_string(),
                });
                let rollbacks = rollback_lifo(&mut rollback_stack, hooks);
                return Ok(ReactRunReport {
                    outcome: ReactRunOutcome::Halted {
                        reason: block_err.to_string(),
                    },
                    turns_executed: turns.len(),
                    write_actions_applied,
                    rollbacks_performed: rollbacks,
                    fast_tier_calls,
                    planner_tier_calls,
                    escalations_to_planner,
                    final_test_passed: false,
                    files_modified: Vec::new(),
                    loaded_instructions,
                    loaded_skills,
                    branch_created,
                    committed: false,
                    final_autonomy_level: policy.level,
                    reasoning_ledger: router.ledger(),
                    turns,
                });
            }
        }
    }

    // Budget exhausted without passing verification — fail closed & roll back everything!
    let rollbacks = rollback_lifo(&mut rollback_stack, hooks);
    Ok(ReactRunReport {
        outcome: ReactRunOutcome::Failed {
            reason: format!(
                "exhausted max_turns ({max_turns}) without passing independent verification"
            ),
        },
        turns_executed: turns.len(),
        write_actions_applied,
        rollbacks_performed: rollbacks,
        fast_tier_calls,
        planner_tier_calls,
        escalations_to_planner,
        final_test_passed: false,
        files_modified: Vec::new(),
        loaded_instructions,
        loaded_skills,
        branch_created,
        committed: false,
        final_autonomy_level: policy.level,
        reasoning_ledger: router.ledger(),
        turns,
    })
}

fn make_react_node(id: &str, intent: String, risk_tier: ActionRiskTier) -> PlanNode {
    PlanNode {
        node_id: id.to_string(),
        depends_on: Vec::new(),
        intent,
        expected_postcondition: "action succeeds".into(),
        risk_tier,
        rollback_checkpoint_id: None,
        expected_state_predicate: None,
        allowed_mutated_keys: Vec::new(),
        status: crate::planner::PlanNodeStatus::Ready,
        attempts: 0,
    }
}
