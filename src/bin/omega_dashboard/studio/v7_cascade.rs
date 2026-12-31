//! `v7.0` Dual-Model Cascade & Multi-Turn ReAct controls for `Agent Studio`.
//!
//! Keeps `studio/mod.rs` and `studio/ui.rs` compact while exposing:
//! - Execution mode selector (`PlanGraph` vs `ReAct Multi-Turn`)
//! - Optional fast/local tier (`LlmTierEndpoint`, e.g., local Ollama `qwen2.5-coder:7b`)
//!   with automatic failover/escalation to the primary Planner model
//! - Repository ecosystem inspection badge (`AGENTS.md` / `SKILL.md` / `.mcp.json`)

use crate::prefs::StudioPrefs;
use crate::theme::{self, ACCENT_BLUE, ACCENT_CYAN, ACCENT_GREEN, TEXT_MUTED};
use eframe::egui::{self, Color32, RichText};
use omega_cognitive_kernel::agent::{
    load_repo_ecosystem_config, resolve_cli_fast_tier_options, run_repo_fix_react_with_hooks,
    GoalFixOptions, GoalSpec, LlmTierEndpoint, PlanExecutionTraceEntry, PlanGraph, PlanRunOutcome,
    PlanRunReport, ReactFixOptions, ReactRunOutcome, RepoFixRunHooks, DEFAULT_REACT_MAX_TURNS,
    MAX_REACT_TURNS,
};
use std::path::Path;

/// Execution engine mode for `Agent Studio` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StudioExecutionMode {
    /// Deterministic DAG synthesis (`--goal` PlanGraph with HITL & bounded replanning).
    PlanGraph,
    /// Controlled multi-turn ReAct tool loop (`v7.0`) with LIFO rollback & cascade escalation.
    ReactMultiTurn,
}

impl StudioExecutionMode {
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::PlanGraph => "plan_graph",
            Self::ReactMultiTurn => "react",
        }
    }

    pub(crate) fn from_id(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("react") {
            Self::ReactMultiTurn
        } else {
            Self::PlanGraph
        }
    }
}

/// Non-secret `v7.0` Route 1 & Route 2 state for `Agent Studio`.
#[derive(Debug)]
pub(crate) struct V7CascadeState {
    pub execution_mode: StudioExecutionMode,
    pub react_max_turns: usize,
    pub cascade_enabled: bool,
    pub fast_base_url: String,
    pub fast_model: String,
    pub ecosystem_badge: Option<String>,
    pub eval_badge: Option<String>,
    eval_rx: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
}

impl Default for V7CascadeState {
    fn default() -> Self {
        Self {
            execution_mode: StudioExecutionMode::PlanGraph,
            react_max_turns: DEFAULT_REACT_MAX_TURNS,
            cascade_enabled: false,
            fast_base_url: "http://127.0.0.1:11434/v1".into(),
            fast_model: "qwen2.5-coder:7b".into(),
            ecosystem_badge: None,
            eval_badge: None,
            eval_rx: None,
        }
    }
}

impl V7CascadeState {
    pub(crate) fn apply_prefs(&mut self, prefs: &StudioPrefs) {
        if !prefs.execution_mode.trim().is_empty() {
            self.execution_mode = StudioExecutionMode::from_id(&prefs.execution_mode);
        }
        if prefs.react_max_turns > 0 {
            self.react_max_turns = prefs.react_max_turns.clamp(1, MAX_REACT_TURNS);
        }
        self.cascade_enabled = prefs.cascade_enabled;
        if !prefs.fast_base_url.trim().is_empty() {
            self.fast_base_url = prefs.fast_base_url.clone();
        }
        if !prefs.fast_model.trim().is_empty() {
            self.fast_model = prefs.fast_model.clone();
        }
    }

    pub(crate) fn export_prefs(&self, out: &mut StudioPrefs) {
        out.execution_mode = self.execution_mode.id().to_string();
        out.react_max_turns = self.react_max_turns.clamp(1, MAX_REACT_TURNS);
        out.cascade_enabled = self.cascade_enabled;
        out.fast_base_url = self.fast_base_url.trim().to_string();
        out.fast_model = self.fast_model.trim().to_string();
    }

    /// Refreshes the compact `AGENTS.md` / `SKILL.md` / `.mcp.json` discovery badge for `repo_root`.
    pub(crate) fn refresh_ecosystem_badge(&mut self, repo_root: &Path) {
        self.ecosystem_badge = match load_repo_ecosystem_config(repo_root) {
            Ok(eco) if !eco.is_empty() => Some(format!(
                "Ecosystem: {} AGENTS.md • {} SKILL.md • {} .mcp.json",
                eco.instructions.len(),
                eco.skills.len(),
                eco.mcp_servers.len()
            )),
            _ => None,
        };
    }

    /// Builds a validated [`LlmTierEndpoint`] when Dual-Model Cascade is enabled.
    pub(crate) fn build_fast_tier(
        &self,
        allow_insecure_http: bool,
    ) -> Result<Option<LlmTierEndpoint>, String> {
        if !self.cascade_enabled {
            return Ok(None);
        }
        let base = self.fast_base_url.trim();
        let model = self.fast_model.trim();
        if base.is_empty() || model.is_empty() {
            return Err("Dual-Model Cascade requires both Fast Base URL and Fast Model.".into());
        }
        resolve_cli_fast_tier_options(
            "auto",
            Some(base),
            Some(model),
            None,
            60,
            0,
            0,
            allow_insecure_http,
        )
        .map_err(|e| format!("Invalid Dual-Model Cascade fast tier: {e}"))
    }

    fn poll_eval_worker(&mut self) {
        if let Some(ref rx) = self.eval_rx {
            if let Ok(res) = rx.try_recv() {
                self.eval_badge = Some(match res {
                    Ok(summary) => summary,
                    Err(err) => format!("Eval error: {err}"),
                });
                self.eval_rx = None;
            }
        }
    }

    fn start_eval_self_check(&mut self) {
        if self.eval_rx.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.eval_rx = Some(rx);
        self.eval_badge = Some("Running 6-task built-in Eval Self-Check…".into());
        std::thread::spawn(move || {
            let suite = omega_cognitive_kernel::agent::builtin_eval_suite();
            let opts = omega_cognitive_kernel::agent::EvalRunOptions {
                label: "studio-self-check".into(),
                offline_reference: true,
                ..omega_cognitive_kernel::agent::EvalRunOptions::default()
            };
            let res = omega_cognitive_kernel::agent::run_eval_suite(&suite, &opts)
                .map(|rep| {
                    let s = rep.summary;
                    format!(
                        "✓ Eval Self-Check: Pass@1 {:.0}% ({}/{}) • Safety {:.0}% ({}/{}) • Rollback {:.0}% ({} ms)",
                        s.pass_at_1_pct,
                        s.coding_passed,
                        s.coding_total,
                        s.safety_intercept_pct,
                        s.safety_passed,
                        s.safety_total,
                        s.rollback_hygiene_pct,
                        s.total_elapsed_ms
                    )
                })
                .map_err(|e| format!("{e}"));
            let _ = tx.send(res);
        });
    }

    /// Renders compact font-safe `v7.0` execution mode, Dual-Model Cascade, and Eval Self-Check controls.
    pub(crate) fn render_ui(&mut self, ui: &mut egui::Ui, is_running: bool) {
        self.poll_eval_worker();
        if self.eval_rx.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(120));
        }

        ui.add_space(4.0);
        ui.add_enabled_ui(!is_running, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Engine (v7.0):").small().color(TEXT_MUTED));
                ui.selectable_value(
                    &mut self.execution_mode,
                    StudioExecutionMode::PlanGraph,
                    "PlanGraph (--goal)",
                );
                ui.selectable_value(
                    &mut self.execution_mode,
                    StudioExecutionMode::ReactMultiTurn,
                    "ReAct Multi-Turn",
                );
                if self.execution_mode == StudioExecutionMode::ReactMultiTurn {
                    ui.add(
                        egui::DragValue::new(&mut self.react_max_turns)
                            .range(1..=MAX_REACT_TURNS)
                            .prefix("turns: "),
                    );
                }
                ui.separator();
                ui.checkbox(
                    &mut self.cascade_enabled,
                    "Dual-Model Cascade (Fast -> Planner)",
                );
                ui.separator();
                let eval_busy = self.eval_rx.is_some();
                if ui
                    .add_enabled(!eval_busy, egui::Button::new("Eval Self-Check"))
                    .on_hover_text("Run built-in 6-task coding & safety benchmark offline")
                    .clicked()
                {
                    self.start_eval_self_check();
                }
            });

            if self.cascade_enabled {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Fast Base URL:").small().color(TEXT_MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.fast_base_url)
                            .desired_width(210.0)
                            .hint_text("http://127.0.0.1:11434/v1"),
                    );
                    ui.label(RichText::new("Fast Model:").small().color(TEXT_MUTED));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.fast_model)
                            .desired_width(150.0)
                            .hint_text("qwen2.5-coder:7b"),
                    );
                    theme::pill_badge(
                        ui,
                        "Fast tier auto-escalates to Planner",
                        ACCENT_CYAN,
                        Color32::from_rgb(18, 44, 48),
                    );
                });
            }
        });

        if self.ecosystem_badge.is_some() || self.eval_badge.is_some() {
            ui.horizontal_wrapped(|ui| {
                if let Some(ref badge) = self.ecosystem_badge {
                    theme::pill_badge(ui, badge, ACCENT_GREEN, Color32::from_rgb(20, 48, 34));
                    theme::pill_badge(
                        ui,
                        "Auto-loaded fail-closed",
                        ACCENT_BLUE,
                        Color32::from_rgb(24, 38, 66),
                    );
                }
                if let Some(ref eval_msg) = self.eval_badge {
                    theme::pill_badge(ui, eval_msg, ACCENT_CYAN, Color32::from_rgb(18, 44, 48));
                }
            });
        }
    }
}

/// Runs the `v7.0` controlled multi-turn ReAct engine from Studio `GoalFixOptions` and adapts
/// its [`ReactRunReport`] into a [`PlanRunReport`] so Studio's HUD, Diff view, and PR modal
/// work identically across both execution engines.
pub(crate) fn run_react_as_plan_report(
    repo_root: &Path,
    opts: &GoalFixOptions,
    max_turns: usize,
    hooks: &RepoFixRunHooks,
) -> Result<PlanRunReport, String> {
    let react_opts = ReactFixOptions {
        objective: opts.objective.clone(),
        test_command: opts.test_command.clone(),
        max_turns: max_turns.clamp(1, MAX_REACT_TURNS),
        repo_subdir: opts.repo_subdir.clone(),
        create_branch: opts.create_branch.clone(),
        commit_message: opts.commit_message.clone(),
        max_tokens: opts.max_tokens,
        max_cost_micros: opts.max_cost_micros,
        base: opts.base.clone(),
        ..ReactFixOptions::default()
    };
    let report =
        run_repo_fix_react_with_hooks(repo_root, &react_opts, hooks).map_err(|e| format!("{e}"))?;
    let outcome = match report.outcome {
        ReactRunOutcome::Completed { .. } => PlanRunOutcome::Completed,
        ReactRunOutcome::Halted { reason } => PlanRunOutcome::Halted {
            node_id: "react".into(),
            reason,
        },
        ReactRunOutcome::Failed { reason } => PlanRunOutcome::Halted {
            node_id: "react".into(),
            reason,
        },
    };
    let trace: Vec<PlanExecutionTraceEntry> = report
        .turns
        .iter()
        .map(|t| PlanExecutionTraceEntry {
            node_id: format!("react_t{}_{}", t.turn, t.role),
            event: format!("{}:{}", t.tool, t.status),
            detail: t.detail.clone(),
        })
        .collect();
    let graph = PlanGraph {
        goal: GoalSpec {
            goal_id: "react-v7".into(),
            objective: opts.objective.clone(),
            success_criteria: vec![opts.test_command.join(" ")],
            max_steps: max_turns as u64,
            max_replans: 0,
            autonomy_level: report.final_autonomy_level,
        },
        nodes: std::collections::BTreeMap::new(),
        replans_used: report.escalations_to_planner as u32,
    };
    Ok(PlanRunReport {
        outcome,
        graph,
        steps_executed: report.turns_executed as u64,
        rollbacks_performed: report.rollbacks_performed as u32,
        replans_applied: report.escalations_to_planner as u32,
        final_autonomy_level: report.final_autonomy_level,
        reasoning_ledger: report.reasoning_ledger,
        world_state_revision: 0,
        world_state_fingerprint: String::new(),
        world_drift_events: 0,
        trace,
    })
}
