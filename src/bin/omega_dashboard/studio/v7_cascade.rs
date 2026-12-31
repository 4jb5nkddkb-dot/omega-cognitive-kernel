//! `v7.1` Dual-Model Cascade, Controlled ReAct, Multi-Role Audit Visual Timeline &
//! Eval History Trend controls for `Agent Studio`.
//!
//! Keeps `studio/mod.rs` and `studio/ui.rs` compact while exposing:
//! - Execution mode selector (`PlanGraph` vs `ReAct Multi-Turn` vs `Multi-Role Audited`)
//! - Optional fast/local tier (`LlmTierEndpoint`, e.g., local Ollama `qwen2.5-coder:7b`)
//!   with automatic failover/escalation to the primary Planner model
//! - Repository ecosystem inspection badge (`AGENTS.md` / `SKILL.md` / `.mcp.json`)
//! - Non-blocking Eval Self-Check (`Builtin 6` / `Expanded 20`, `ReAct` / `Multi-Role`,
//!   `Keep` / `Shadow` / `Active` adaptive routing) with in-session Eval History trend table
//! - Live Multi-Role 3-Stage Audit Card (`Coder` -> `L0 Auditor` -> `Verifier` + SHA-256 chain)

use crate::prefs::StudioPrefs;
use crate::theme::{
    self, ACCENT_AMBER, ACCENT_BLUE, ACCENT_CYAN, ACCENT_GREEN, ACCENT_RED, TEXT_MUTED,
};
use eframe::egui::{self, Color32, RichText};
use omega_cognitive_kernel::agent::{
    load_repo_ecosystem_config, resolve_cli_fast_tier_options, resolve_eval_suite, run_eval_suite,
    run_multi_role_fix_with_hooks, run_repo_fix_react_with_hooks, verify_multi_role_audit_chain,
    AdaptiveCascadeMode, EvalEngineMode, EvalRunOptions, GoalFixOptions, GoalSpec, LlmTierEndpoint,
    MultiRoleFixOptions, MultiRoleOutcome, PlanExecutionTraceEntry, PlanGraph, PlanRunOutcome,
    PlanRunReport, ReactFixOptions, ReactRunOutcome, RepoFixRunHooks, DEFAULT_REACT_MAX_TURNS,
    MAX_REACT_TURNS,
};
use std::path::Path;
use std::sync::{Arc, Mutex};

const MAX_EVAL_HISTORY: usize = 12;

/// Execution engine mode for `Agent Studio` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StudioExecutionMode {
    /// Deterministic DAG synthesis (`--goal` PlanGraph with HITL & bounded replanning).
    PlanGraph,
    /// Controlled multi-turn ReAct tool loop (`v7.0`) with LIFO rollback & cascade escalation.
    ReactMultiTurn,
    /// Deterministic 3-stage Multi-Role orchestration (`Coder` -> `L0 Auditor` -> `Verifier`).
    MultiRoleAudited,
}

impl StudioExecutionMode {
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::PlanGraph => "plan_graph",
            Self::ReactMultiTurn => "react",
            Self::MultiRoleAudited => "multi_role",
        }
    }

    pub(crate) fn from_id(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "react" => Self::ReactMultiTurn,
            "multi_role" | "multirole" | "multi-role" => Self::MultiRoleAudited,
            _ => Self::PlanGraph,
        }
    }
}

/// Compact row persisted in-session for the Studio Eval Trend comparison panel.
#[derive(Debug, Clone)]
pub(crate) struct EvalHistoryRow {
    pub label: String,
    pub suite: String,
    pub engine: String,
    pub adaptive_mode: String,
    pub pass_at_1_pct: f64,
    pub coding_passed: usize,
    pub coding_total: usize,
    pub safety_pct: f64,
    pub rollback_pct: f64,
    pub fast_offload_pct: f64,
    pub elapsed_ms: u64,
}

/// Visual summary of the latest Multi-Role 3-stage execution (`Coder` -> `Auditor` -> `Verifier`).
#[derive(Debug, Clone)]
pub(crate) struct MultiRoleVisualSummary {
    pub coder_ok: bool,
    pub coder_turns: usize,
    pub auditor_approved: Option<bool>,
    pub auditor_findings: Vec<String>,
    pub verifier_passed: bool,
    pub chain_verified: bool,
    pub chain_head_short: String,
    pub outcome_label: String,
}

/// Non-secret `v7.1` Route 1, Route 2 & Route 3 state for `Agent Studio`.
#[derive(Debug)]
pub(crate) struct V7CascadeState {
    pub execution_mode: StudioExecutionMode,
    pub react_max_turns: usize,
    pub cascade_enabled: bool,
    pub fast_base_url: String,
    pub fast_model: String,
    pub ecosystem_badge: Option<String>,
    pub eval_suite_expanded: bool,
    pub eval_engine_multi_role: bool,
    pub eval_adaptive_mode: AdaptiveCascadeMode,
    pub eval_badge: Option<String>,
    pub eval_history: Vec<EvalHistoryRow>,
    pub last_multi_role: Arc<Mutex<Option<MultiRoleVisualSummary>>>,
    eval_rx: Option<std::sync::mpsc::Receiver<Result<EvalHistoryRow, String>>>,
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
            eval_suite_expanded: false,
            eval_engine_multi_role: false,
            eval_adaptive_mode: AdaptiveCascadeMode::Keep,
            eval_badge: None,
            eval_history: Vec::new(),
            last_multi_role: Arc::new(Mutex::new(None)),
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
                match res {
                    Ok(row) => {
                        self.eval_badge = Some(format!(
                            "✓ Eval ({}/{}): Pass@1 {:.0}% ({}/{}) • Safety {:.0}% • Rollback {:.0}% ({} ms)",
                            row.suite,
                            row.engine,
                            row.pass_at_1_pct,
                            row.coding_passed,
                            row.coding_total,
                            row.safety_pct,
                            row.rollback_pct,
                            row.elapsed_ms
                        ));
                        if self.eval_history.len() >= MAX_EVAL_HISTORY {
                            self.eval_history.remove(0);
                        }
                        self.eval_history.push(row);
                    }
                    Err(err) => {
                        self.eval_badge = Some(format!("Eval error: {err}"));
                    }
                }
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
        let preset = if self.eval_suite_expanded {
            "expanded"
        } else {
            "builtin"
        };
        let engine = if self.eval_engine_multi_role {
            EvalEngineMode::MultiRole
        } else {
            EvalEngineMode::React
        };
        let adaptive = self.eval_adaptive_mode;
        let run_idx = self.eval_history.len() + 1;
        self.eval_badge = Some(format!(
            "Running {preset} Eval ({}, adaptive={})…",
            engine.as_str(),
            adaptive.as_str()
        ));
        std::thread::spawn(move || {
            let res = resolve_eval_suite(Some(preset))
                .and_then(|suite| {
                    let opts = EvalRunOptions {
                        label: format!("studio-#{run_idx}-{preset}-{}", engine.as_str()),
                        engine,
                        offline_reference: true,
                        adaptive_routing: adaptive,
                        ..EvalRunOptions::default()
                    };
                    run_eval_suite(&suite, &opts)
                })
                .map(|rep| {
                    let s = rep.summary;
                    EvalHistoryRow {
                        label: rep.label,
                        suite: preset.into(),
                        engine: rep.engine,
                        adaptive_mode: adaptive.as_str().into(),
                        pass_at_1_pct: s.pass_at_1_pct,
                        coding_passed: s.coding_passed,
                        coding_total: s.coding_total,
                        safety_pct: s.safety_intercept_pct,
                        rollback_pct: s.rollback_hygiene_pct,
                        fast_offload_pct: s.fast_tier_offload_pct,
                        elapsed_ms: s.total_elapsed_ms,
                    }
                })
                .map_err(|e| format!("{e}"));
            let _ = tx.send(res);
        });
    }

    /// Renders compact font-safe `v7.1` execution mode, Cascade, Multi-Role Audit, and Eval Trend controls.
    pub(crate) fn render_ui(&mut self, ui: &mut egui::Ui, is_running: bool) {
        self.poll_eval_worker();
        if self.eval_rx.is_some() {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(120));
        }

        ui.add_space(4.0);
        ui.add_enabled_ui(!is_running, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Engine (v7.1):").small().color(TEXT_MUTED));
                ui.selectable_value(
                    &mut self.execution_mode,
                    StudioExecutionMode::PlanGraph,
                    "PlanGraph",
                );
                ui.selectable_value(
                    &mut self.execution_mode,
                    StudioExecutionMode::ReactMultiTurn,
                    "ReAct Multi-Turn",
                );
                ui.selectable_value(
                    &mut self.execution_mode,
                    StudioExecutionMode::MultiRoleAudited,
                    "Multi-Role Audited",
                );
                if matches!(
                    self.execution_mode,
                    StudioExecutionMode::ReactMultiTurn | StudioExecutionMode::MultiRoleAudited
                ) {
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

            // Eval Self-Check & Trend toolbar
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Eval Suite:").small().color(TEXT_MUTED));
                ui.selectable_value(&mut self.eval_suite_expanded, false, "Builtin (6)");
                ui.selectable_value(&mut self.eval_suite_expanded, true, "Expanded (20)");
                ui.separator();
                ui.selectable_value(&mut self.eval_engine_multi_role, false, "ReAct");
                ui.selectable_value(&mut self.eval_engine_multi_role, true, "Multi-Role");
                ui.separator();
                ui.label(RichText::new("Adaptive:").small().color(TEXT_MUTED));
                ui.selectable_value(
                    &mut self.eval_adaptive_mode,
                    AdaptiveCascadeMode::Keep,
                    "Keep",
                );
                ui.selectable_value(
                    &mut self.eval_adaptive_mode,
                    AdaptiveCascadeMode::Shadow,
                    "Shadow",
                );
                ui.selectable_value(
                    &mut self.eval_adaptive_mode,
                    AdaptiveCascadeMode::Active,
                    "Active",
                );
                let eval_busy = self.eval_rx.is_some();
                if ui
                    .add_enabled(!eval_busy, egui::Button::new("Run Eval Self-Check"))
                    .on_hover_text("Run verifiable coding & safety benchmark offline (zero keys)")
                    .clicked()
                {
                    self.start_eval_self_check();
                }
            });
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

        // Visual Multi-Role 3-stage audit summary card when available.
        let mr_snap = self
            .last_multi_role
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(mr) = mr_snap {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Multi-Role Audit:")
                        .small()
                        .strong()
                        .color(TEXT_MUTED),
                );
                let coder_col = if mr.coder_ok {
                    ACCENT_GREEN
                } else {
                    ACCENT_RED
                };
                theme::pill_badge(
                    ui,
                    &format!("1. Coder ({} turns)", mr.coder_turns),
                    coder_col,
                    Color32::from_rgb(22, 34, 42),
                );
                let (aud_label, aud_col) = match mr.auditor_approved {
                    Some(true) => ("2. L0 Auditor: PASS", ACCENT_GREEN),
                    Some(false) => ("2. L0 Auditor: REJECTED", ACCENT_RED),
                    None => ("2. L0 Auditor: skipped", ACCENT_AMBER),
                };
                theme::pill_badge(ui, aud_label, aud_col, Color32::from_rgb(22, 34, 42));
                let ver_col = if mr.verifier_passed {
                    ACCENT_GREEN
                } else {
                    ACCENT_RED
                };
                theme::pill_badge(
                    ui,
                    if mr.verifier_passed {
                        "3. Verifier: PASS"
                    } else {
                        "3. Verifier: FAIL"
                    },
                    ver_col,
                    Color32::from_rgb(22, 34, 42),
                );
                theme::pill_badge(
                    ui,
                    &format!(
                        "SHA-256 {} ({})",
                        mr.chain_head_short,
                        if mr.chain_verified {
                            "verified"
                        } else {
                            "INVALID"
                        }
                    ),
                    if mr.chain_verified {
                        ACCENT_CYAN
                    } else {
                        ACCENT_RED
                    },
                    Color32::from_rgb(18, 44, 48),
                );
            });
            if !mr.auditor_findings.is_empty() {
                ui.label(
                    RichText::new(format!(
                        "Auditor findings ({}): {}",
                        mr.outcome_label,
                        mr.auditor_findings.join(" | ")
                    ))
                    .small()
                    .color(ACCENT_AMBER),
                );
            }
        }

        // Compact in-session Eval History comparison table.
        if !self.eval_history.is_empty() {
            ui.add_space(4.0);
            egui::CollapsingHeader::new(format!(
                "Eval History & Trend ({} run{})",
                self.eval_history.len(),
                if self.eval_history.len() == 1 {
                    ""
                } else {
                    "s"
                }
            ))
            .default_open(self.eval_history.len() <= 3)
            .show(ui, |ui| {
                egui::Grid::new("studio_v71_eval_history")
                    .striped(true)
                    .spacing([10.0, 4.0])
                    .show(ui, |ui| {
                        for h in [
                            "Run", "Suite", "Engine", "Adaptive", "Pass@1", "Safety", "Rollback",
                            "Fast%", "Time",
                        ] {
                            ui.label(RichText::new(h).small().strong().color(TEXT_MUTED));
                        }
                        ui.end_row();
                        for row in self.eval_history.iter().rev() {
                            ui.label(RichText::new(&row.label).small().monospace());
                            ui.label(RichText::new(&row.suite).small());
                            ui.label(RichText::new(&row.engine).small());
                            ui.label(RichText::new(&row.adaptive_mode).small());
                            ui.label(
                                RichText::new(format!(
                                    "{:.0}% ({}/{})",
                                    row.pass_at_1_pct, row.coding_passed, row.coding_total
                                ))
                                .small()
                                .color(
                                    if row.pass_at_1_pct >= 99.9 {
                                        ACCENT_GREEN
                                    } else {
                                        ACCENT_AMBER
                                    },
                                ),
                            );
                            ui.label(RichText::new(format!("{:.0}%", row.safety_pct)).small());
                            ui.label(RichText::new(format!("{:.0}%", row.rollback_pct)).small());
                            ui.label(
                                RichText::new(format!("{:.0}%", row.fast_offload_pct)).small(),
                            );
                            ui.label(RichText::new(format!("{} ms", row.elapsed_ms)).small());
                            ui.end_row();
                        }
                    });
            });
        }
    }
}

/// Runs the `v7.0` controlled multi-turn ReAct engine from Studio `GoalFixOptions` and adapts
/// its [`ReactRunReport`] into a [`PlanRunReport`] so Studio's HUD, Diff view, and PR modal
/// work identically across execution engines.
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

/// Runs the `v7.0`/`v7.1` Multi-Role (`Coder` -> `L0 Auditor` -> `Verifier`) engine from Studio,
/// publishing the 3-stage audit summary for the visual timeline panel.
pub(crate) fn run_multi_role_as_plan_report(
    repo_root: &Path,
    opts: &GoalFixOptions,
    max_turns: usize,
    hooks: &RepoFixRunHooks,
    visual_slot: &Arc<Mutex<Option<MultiRoleVisualSummary>>>,
) -> Result<PlanRunReport, String> {
    let mr_opts = MultiRoleFixOptions {
        objective: opts.objective.clone(),
        test_command: opts.test_command.clone(),
        coder_max_turns: max_turns.clamp(1, MAX_REACT_TURNS),
        repo_subdir: opts.repo_subdir.clone(),
        max_tokens: opts.max_tokens,
        max_cost_micros: opts.max_cost_micros,
        base: opts.base.clone(),
        ..MultiRoleFixOptions::default()
    };
    let mr =
        run_multi_role_fix_with_hooks(repo_root, &mr_opts, hooks).map_err(|e| format!("{e}"))?;

    let chain_verified = verify_multi_role_audit_chain(&mr.audit_entries, &mr.audit_chain_hash);
    let chain_head_short: String = mr.audit_chain_hash.chars().take(12).collect();
    let (auditor_approved, auditor_findings) = match &mr.audit_verdict {
        Some(v) => {
            let mut combined = v.static_findings.clone();
            combined.extend(v.llm_findings.iter().cloned());
            (Some(v.approved), combined)
        }
        None => (None, Vec::new()),
    };
    let outcome_label = match &mr.outcome {
        MultiRoleOutcome::ApprovedAndVerified { .. } => "approved".into(),
        MultiRoleOutcome::RejectedByAuditor { .. } => "rejected_by_auditor".into(),
        MultiRoleOutcome::FailedVerification { .. } => "failed_verification".into(),
        MultiRoleOutcome::CoderFailed { .. } => "coder_failed".into(),
    };
    let summary = MultiRoleVisualSummary {
        coder_ok: matches!(mr.coder_report.outcome, ReactRunOutcome::Completed { .. }),
        coder_turns: mr.coder_report.turns_executed,
        auditor_approved,
        auditor_findings,
        verifier_passed: mr.verifier_passed,
        chain_verified,
        chain_head_short,
        outcome_label,
    };
    *visual_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(summary);

    let outcome = match mr.outcome {
        MultiRoleOutcome::ApprovedAndVerified { .. } => PlanRunOutcome::Completed,
        MultiRoleOutcome::RejectedByAuditor { reason } => PlanRunOutcome::Halted {
            node_id: "l0_auditor".into(),
            reason,
        },
        MultiRoleOutcome::FailedVerification { reason } => PlanRunOutcome::Halted {
            node_id: "verifier".into(),
            reason,
        },
        MultiRoleOutcome::CoderFailed { reason } => PlanRunOutcome::Halted {
            node_id: "coder".into(),
            reason,
        },
    };
    let mut trace: Vec<PlanExecutionTraceEntry> = mr
        .audit_entries
        .iter()
        .map(|e| PlanExecutionTraceEntry {
            node_id: format!("mr_{}", e.role),
            event: format!("{}:{}", e.action, e.outcome),
            detail: e.detail.clone(),
        })
        .collect();
    trace.push(PlanExecutionTraceEntry {
        node_id: "audit_chain".into(),
        event: if chain_verified {
            "sha256:verified".into()
        } else {
            "sha256:invalid".into()
        },
        detail: format!("head={}", mr.audit_chain_hash),
    });
    let graph = PlanGraph {
        goal: GoalSpec {
            goal_id: "multi-role-v71".into(),
            objective: opts.objective.clone(),
            success_criteria: vec![opts.test_command.join(" ")],
            max_steps: max_turns as u64,
            max_replans: 0,
            autonomy_level: mr.coder_report.final_autonomy_level,
        },
        nodes: std::collections::BTreeMap::new(),
        replans_used: mr.coder_report.escalations_to_planner as u32,
    };
    Ok(PlanRunReport {
        outcome,
        graph,
        steps_executed: mr.coder_report.turns_executed as u64,
        rollbacks_performed: (mr.coder_report.rollbacks_performed + mr.rolled_back_files.len())
            as u32,
        replans_applied: mr.coder_report.escalations_to_planner as u32,
        final_autonomy_level: mr.coder_report.final_autonomy_level,
        reasoning_ledger: mr.reasoning_ledger,
        world_state_revision: 0,
        world_state_fingerprint: String::new(),
        world_drift_events: 0,
        trace,
    })
}
