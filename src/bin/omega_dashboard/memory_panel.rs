//! `Memory & Skills` inspector panel for `omega-dashboard` (`v6.4` Phase 3).
//!
//! Lets operators inspect a `HybridMemoryStore` JSON file (`memory.json`), run
//! live BM25 + dense-vector RRF hybrid search, inspect/revoke SHA-256-sealed
//! Alaya v6 `ParameterizedSkill` templates, review `NegativeConstraint` failure
//! guardrails, and trigger offline `consolidate_memory_file` pruning.

use crate::theme;
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke};
use omega_cognitive_kernel::agent::{
    consolidate_memory_file, HashedNgramEmbedder, HybridMemoryHit, HybridMemoryStore, MemoryKind,
    MemoryRecord, NegativeConstraint, ParameterizedSkill, DEFAULT_EMBEDDING_DIM,
};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MemorySubTab {
    #[default]
    Records,
    Skills,
    Constraints,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KindFilter {
    #[default]
    All,
    Episodic,
    Semantic,
    Procedural,
    NegativeConstraint,
}

impl KindFilter {
    const ALL: [Self; 5] = [
        Self::All,
        Self::Episodic,
        Self::Semantic,
        Self::Procedural,
        Self::NegativeConstraint,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Episodic => "Episodic",
            Self::Semantic => "Semantic",
            Self::Procedural => "Procedural",
            Self::NegativeConstraint => "Negative",
        }
    }

    fn as_memory_kind(self) -> Option<MemoryKind> {
        match self {
            Self::All => None,
            Self::Episodic => Some(MemoryKind::Episodic),
            Self::Semantic => Some(MemoryKind::Semantic),
            Self::Procedural => Some(MemoryKind::Procedural),
            Self::NegativeConstraint => Some(MemoryKind::NegativeConstraint),
        }
    }
}

pub(crate) struct MemoryPanelState {
    pub memory_path_input: String,
    pub store: Option<HybridMemoryStore>,
    pub sub_tab: MemorySubTab,
    pub kind_filter: KindFilter,
    pub search_query: String,
    pub search_hits: Vec<HybridMemoryHit>,
    pub last_consolidation: Option<String>,
    pub last_status: String,
    pub last_error: Option<String>,
}

impl Default for MemoryPanelState {
    fn default() -> Self {
        Self {
            memory_path_input: String::new(),
            store: None,
            sub_tab: MemorySubTab::Records,
            kind_filter: KindFilter::All,
            search_query: String::new(),
            search_hits: Vec::new(),
            last_consolidation: None,
            last_status: "Open a v6 HybridMemoryStore JSON file (`memory.json`) to inspect.".into(),
            last_error: None,
        }
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl MemoryPanelState {
    pub(crate) fn sync_from_studio_run(&mut self, memory_path: &Path) {
        self.memory_path_input = memory_path.display().to_string();
        if memory_path.exists() {
            self.reload();
        }
    }

    pub(crate) fn reload(&mut self) {
        self.last_error = None;
        let trimmed = self.memory_path_input.trim();
        if trimmed.is_empty() {
            self.store = None;
            self.search_hits.clear();
            self.last_status = "No memory file selected.".into();
            return;
        }
        let path = PathBuf::from(trimmed);
        if !path.exists() {
            self.store = None;
            self.search_hits.clear();
            self.last_status = format!("Memory file does not exist yet: {}", path.display());
            return;
        }
        match HybridMemoryStore::load_from(&path) {
            Ok(store) => {
                let mem_n = store.memories.len();
                let skill_n = store.skills.len();
                let cons_n = store.negative_constraints.len();
                self.store = Some(store);
                self.run_search();
                self.last_status = format!(
                    "Loaded memory store ({mem_n} memories, {skill_n} skills, {cons_n} constraints)"
                );
            }
            Err(err) => {
                self.store = None;
                self.search_hits.clear();
                self.last_error = Some(format!("Failed to load memory store: {err}"));
            }
        }
    }

    pub(crate) fn run_search(&mut self) {
        self.search_hits.clear();
        let query = self.search_query.trim();
        let Some(ref store) = self.store else {
            return;
        };
        if query.is_empty() {
            return;
        }
        let embedder = HashedNgramEmbedder::with_dim(DEFAULT_EMBEDDING_DIM);
        self.search_hits = store.search_hybrid(
            query,
            self.kind_filter.as_memory_kind(),
            20,
            now_epoch_secs(),
            &embedder,
        );
    }

    pub(crate) fn consolidate(&mut self) {
        self.last_error = None;
        let trimmed = self.memory_path_input.trim();
        if trimmed.is_empty() {
            self.last_error = Some("Select a memory.json file before consolidating.".into());
            return;
        }
        let path = PathBuf::from(trimmed);
        match consolidate_memory_file(&path) {
            Ok(summary_json) => {
                self.last_consolidation = Some(summary_json.clone());
                self.last_status =
                    "Consolidated memory store (pruned expired/revoked & deduped constraints)."
                        .into();
                self.reload();
            }
            Err(err) => {
                self.last_error = Some(format!("Memory consolidation failed: {err}"));
            }
        }
    }

    pub(crate) fn revoke_skill(&mut self, skill_id: &str) -> bool {
        self.last_error = None;
        let trimmed = self.memory_path_input.trim();
        if trimmed.is_empty() {
            self.last_error = Some("Memory file path is required to revoke a skill.".into());
            return false;
        }
        let path = PathBuf::from(trimmed);
        let Some(ref mut store) = self.store else {
            self.last_error = Some("No memory store loaded.".into());
            return false;
        };
        if !store.revoke_skill(skill_id) {
            self.last_error = Some(format!("Skill '{skill_id}' not found in memory store."));
            return false;
        }
        match store.save_to(&path) {
            Ok(()) => {
                self.last_status =
                    format!("Revoked skill '{skill_id}' (fail-closed on future replay)");
                true
            }
            Err(err) => {
                self.last_error = Some(format!("Failed to persist skill revocation: {err}"));
                false
            }
        }
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui) -> (Option<String>, Option<String>) {
        theme::section_header(
            ui,
            "Memory & Alaya Skills",
            "Search hybrid BM25 + vector memories, audit or revoke SHA-256-verified skills, inspect negative constraints, and run offline consolidation.",
        );

        // File selector & consolidation toolbar.
        theme::card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Memory file").size(12.0).color(theme::TEXT_MUTED));
                ui.add(
                    egui::TextEdit::singleline(&mut self.memory_path_input)
                        .desired_width(380.0)
                        .hint_text("/path/to/memory.json"),
                );
                if ui.button("Open…").clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("Open v6 HybridMemoryStore JSON")
                        .add_filter("JSON", &["json"])
                        .pick_file()
                    {
                        self.memory_path_input = path.display().to_string();
                        self.reload();
                    }
                }
                if ui.button("↻ Reload").clicked() {
                    self.reload();
                }
                if ui
                    .button(RichText::new("⚡ Consolidate").color(theme::ACCENT_CYAN))
                    .on_hover_text(
                        "Prune expired/revoked memories & skills and merge duplicate negative constraints",
                    )
                    .clicked()
                {
                    self.consolidate();
                }
            });
        });

        ui.add_space(8.0);
        if let Some(ref err) = self.last_error {
            egui::Frame::NONE
                .fill(Color32::from_rgb(56, 22, 26))
                .stroke(Stroke::new(1.0, theme::ACCENT_RED))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.colored_label(theme::ACCENT_RED, format!("Error: {err}"));
                });
            ui.add_space(8.0);
        }

        if let Some(ref summary) = self.last_consolidation {
            egui::Frame::NONE
                .fill(Color32::from_rgb(18, 38, 36))
                .stroke(Stroke::new(1.0, theme::ACCENT_CYAN.linear_multiply(0.6)))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Last consolidation:")
                                .strong()
                                .color(theme::ACCENT_CYAN),
                        );
                        ui.monospace(RichText::new(summary).size(11.0).color(theme::TEXT_PRIMARY));
                    });
                });
            ui.add_space(8.0);
        }

        let Some(ref store) = self.store else {
            theme::card_frame().show(ui, |ui| {
                ui.label(RichText::new(&self.last_status).color(theme::TEXT_MUTED));
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Run a task with Memory enabled in Agent Studio, or open an existing `memory.json` above.",
                    )
                    .small()
                    .color(theme::TEXT_MUTED),
                );
            });
            return (Some(self.last_status.clone()), self.last_error.clone());
        };

        let now = now_epoch_secs();
        let active_memories = store.memories.iter().filter(|m| !m.revoked).count();
        let active_skills = store
            .skills
            .values()
            .filter(|s| s.verify_usable(now).is_ok())
            .count();
        let total_skills = store.skills.len();
        let constraint_count = store.negative_constraints.len();

        // KPI metrics strip.
        ui.horizontal_wrapped(|ui| {
            theme::metric_card(
                ui,
                "Active Memories",
                &format!("{active_memories}/{}", store.memories.len()),
                theme::ACCENT_BLUE,
            );
            theme::metric_card(
                ui,
                "Usable Skills",
                &format!("{active_skills}/{total_skills}"),
                theme::ACCENT_GREEN,
            );
            theme::metric_card(
                ui,
                "Negative Constraints",
                &constraint_count.to_string(),
                if constraint_count > 0 {
                    theme::ACCENT_AMBER
                } else {
                    theme::TEXT_MUTED
                },
            );
        });
        ui.add_space(8.0);

        let mut revoke_target: Option<String> = None;
        let mut search_changed = false;

        theme::card_frame().show(ui, |ui| {
            ui.set_min_height(ui.available_height().max(300.0) - 24.0);

            ui.horizontal(|ui| {
                ui.selectable_value(
                    &mut self.sub_tab,
                    MemorySubTab::Records,
                    RichText::new(format!("Memories ({})", store.memories.len())).strong(),
                );
                ui.selectable_value(
                    &mut self.sub_tab,
                    MemorySubTab::Skills,
                    RichText::new(format!("Alaya Skills ({total_skills})")).strong(),
                );
                ui.selectable_value(
                    &mut self.sub_tab,
                    MemorySubTab::Constraints,
                    RichText::new(format!("Negative Constraints ({constraint_count})")).strong(),
                );
            });
            ui.separator();
            ui.add_space(4.0);

            match self.sub_tab {
                MemorySubTab::Records => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Hybrid search:").size(12.0).color(theme::TEXT_MUTED));
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.search_query)
                                .desired_width(280.0)
                                .hint_text("BM25 + dense vector RRF query…"),
                        );
                        if resp.changed() {
                            search_changed = true;
                        }
                        if !self.search_query.is_empty() && ui.small_button("Clear").clicked() {
                            self.search_query.clear();
                            search_changed = true;
                        }
                        ui.separator();
                        for filter in KindFilter::ALL {
                            if ui
                                .selectable_label(self.kind_filter == filter, filter.label())
                                .clicked()
                            {
                                self.kind_filter = filter;
                                search_changed = true;
                            }
                        }
                    });
                    ui.add_space(6.0);

                    egui::ScrollArea::vertical()
                        .id_salt("memory_records_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if !self.search_query.trim().is_empty() {
                                if self.search_hits.is_empty() {
                                    ui.label(
                                        RichText::new("No hybrid search matches for this query.")
                                            .color(theme::TEXT_MUTED),
                                    );
                                } else {
                                    for hit in &self.search_hits {
                                        render_memory_card(ui, &hit.record, Some(hit));
                                        ui.add_space(6.0);
                                    }
                                }
                            } else {
                                let kind_opt = self.kind_filter.as_memory_kind();
                                let items: Vec<&MemoryRecord> = store
                                    .memories
                                    .iter()
                                    .rev()
                                    .filter(|m| kind_opt.is_none_or(|k| m.kind == k))
                                    .collect();
                                if items.is_empty() {
                                    ui.label(
                                        RichText::new("No memories stored for this filter.")
                                            .color(theme::TEXT_MUTED),
                                    );
                                } else {
                                    for rec in items {
                                        render_memory_card(ui, rec, None);
                                        ui.add_space(6.0);
                                    }
                                }
                            }
                        });
                }
                MemorySubTab::Skills => {
                    egui::ScrollArea::vertical()
                        .id_salt("memory_skills_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if store.skills.is_empty() {
                                ui.label(
                                    RichText::new(
                                        "No parameterized Alaya skills distilled yet.",
                                    )
                                    .color(theme::TEXT_MUTED),
                                );
                            } else {
                                for skill in store.skills.values() {
                                    if render_skill_card(ui, skill, now) {
                                        revoke_target = Some(skill.skill_id.clone());
                                    }
                                    ui.add_space(6.0);
                                }
                            }
                        });
                }
                MemorySubTab::Constraints => {
                    egui::ScrollArea::vertical()
                        .id_salt("memory_constraints_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if store.negative_constraints.is_empty() {
                                ui.label(
                                    RichText::new(
                                        "No negative constraints recorded yet — failures and HITL denials populate this list.",
                                    )
                                    .color(theme::TEXT_MUTED),
                                );
                            } else {
                                for constraint in &store.negative_constraints {
                                    render_constraint_card(ui, constraint);
                                    ui.add_space(6.0);
                                }
                            }
                        });
                }
            }
        });

        if search_changed {
            self.run_search();
        }
        if let Some(skill_id) = revoke_target {
            self.revoke_skill(&skill_id);
        }

        (Some(self.last_status.clone()), self.last_error.clone())
    }
}

fn memory_kind_badge(kind: MemoryKind) -> (&'static str, Color32) {
    match kind {
        MemoryKind::Episodic => ("episodic", theme::ACCENT_BLUE),
        MemoryKind::Semantic => ("semantic", theme::ACCENT_CYAN),
        MemoryKind::Procedural => ("procedural", theme::ACCENT_GREEN),
        MemoryKind::NegativeConstraint => ("negative", theme::ACCENT_AMBER),
        _ => ("other", theme::TEXT_MUTED),
    }
}

fn render_memory_card(ui: &mut egui::Ui, rec: &MemoryRecord, hit: Option<&HybridMemoryHit>) {
    let (kind_label, kind_color) = memory_kind_badge(rec.kind);
    egui::Frame::NONE
        .fill(theme::BG_CARD_ALT)
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                theme::pill_badge(ui, kind_label, kind_color, Color32::from_rgb(20, 26, 38));
                ui.label(
                    RichText::new(&rec.title)
                        .strong()
                        .size(13.0)
                        .color(theme::TEXT_PRIMARY),
                );
                ui.monospace(
                    RichText::new(format!("imp={:.2}", rec.importance))
                        .size(11.0)
                        .color(theme::TEXT_MUTED),
                );
                if rec.revoked {
                    theme::pill_badge(
                        ui,
                        "REVOKED",
                        theme::ACCENT_RED,
                        Color32::from_rgb(48, 20, 24),
                    );
                }
                if let Some(h) = hit {
                    theme::pill_badge(
                        ui,
                        &format!(
                            "RRF {:.4} (bm25={:.2} vec={:.2})",
                            h.score, h.bm25_score, h.vector_score
                        ),
                        theme::ACCENT_GREEN,
                        Color32::from_rgb(18, 40, 26),
                    );
                }
            });
            ui.add_space(3.0);
            ui.label(
                RichText::new(&rec.content)
                    .size(12.0)
                    .color(theme::TEXT_PRIMARY),
            );
            if !rec.tags.is_empty() || rec.source_goal_id.is_some() {
                ui.add_space(3.0);
                ui.horizontal_wrapped(|ui| {
                    if let Some(ref goal) = rec.source_goal_id {
                        ui.monospace(
                            RichText::new(format!("goal={goal}"))
                                .size(10.5)
                                .color(theme::ACCENT_PURPLE),
                        );
                    }
                    if !rec.tags.is_empty() {
                        ui.label(
                            RichText::new(format!("tags: {}", rec.tags.join(", ")))
                                .size(10.5)
                                .color(theme::TEXT_MUTED),
                        );
                    }
                });
            }
        });
}

fn render_skill_card(ui: &mut egui::Ui, skill: &ParameterizedSkill, now: u64) -> bool {
    let mut revoke_clicked = false;
    let usable = skill.verify_usable(now);
    let (state_text, state_color) = match &usable {
        Ok(()) => ("VERIFIED", theme::ACCENT_GREEN),
        Err(_) if skill.revoked => ("REVOKED", theme::ACCENT_RED),
        Err(_) => ("EXPIRED / TAMPERED", theme::ACCENT_AMBER),
    };

    egui::Frame::NONE
        .fill(theme::BG_CARD_ALT)
        .stroke(Stroke::new(1.0, theme::BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                theme::pill_badge(ui, state_text, state_color, Color32::from_rgb(20, 26, 38));
                ui.monospace(
                    RichText::new(&skill.skill_id)
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT_PRIMARY),
                );
                ui.label(RichText::new(&skill.name).color(theme::ACCENT_BLUE));
                ui.monospace(
                    RichText::new(format!(
                        "steps={} replays={} sha256={}…",
                        skill.step_templates.len(),
                        skill.success_count,
                        skill
                            .content_sha256
                            .get(..10)
                            .unwrap_or(&skill.content_sha256)
                    ))
                    .size(11.0)
                    .color(theme::TEXT_MUTED),
                );
                if !skill.revoked
                    && ui
                        .small_button(RichText::new("Revoke").color(theme::ACCENT_RED))
                        .clicked()
                {
                    revoke_clicked = true;
                }
            });
            ui.add_space(3.0);
            ui.label(
                RichText::new(&skill.description)
                    .size(12.0)
                    .color(theme::TEXT_PRIMARY),
            );
            if !skill.required_params.is_empty() {
                let params: Vec<String> = skill
                    .required_params
                    .iter()
                    .map(|(k, v)| format!("{k}:{v}"))
                    .collect();
                ui.monospace(
                    RichText::new(format!("params: {}", params.join(", ")))
                        .size(10.5)
                        .color(theme::ACCENT_CYAN),
                );
            }
        });

    revoke_clicked
}

fn render_constraint_card(ui: &mut egui::Ui, c: &NegativeConstraint) {
    egui::Frame::NONE
        .fill(Color32::from_rgb(42, 30, 18))
        .stroke(Stroke::new(1.0, theme::ACCENT_AMBER.linear_multiply(0.55)))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                theme::pill_badge(
                    ui,
                    &format!("scope: {}", c.scope),
                    theme::ACCENT_AMBER,
                    Color32::from_rgb(56, 38, 18),
                );
                theme::pill_badge(
                    ui,
                    &format!("hits: {}", c.hit_count),
                    theme::ACCENT_RED,
                    Color32::from_rgb(48, 22, 24),
                );
                ui.label(
                    RichText::new(&c.pattern_summary)
                        .strong()
                        .size(12.5)
                        .color(theme::TEXT_PRIMARY),
                );
            });
            ui.add_space(3.0);
            ui.label(
                RichText::new(format!("Avoid: {}", c.avoid_instruction))
                    .size(12.0)
                    .color(theme::TEXT_MUTED),
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_cognitive_kernel::agent::{ActionRiskTier, SkillStepTemplate};
    use std::collections::BTreeMap;
    use std::fs;

    fn make_temp_memory_path(prefix: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("memory.json");
        (dir, file)
    }

    #[test]
    fn memory_panel_loads_searches_revokes_skill_and_consolidates() {
        let (dir, mem_path) = make_temp_memory_path("omega-gui-memory");
        let embedder = HashedNgramEmbedder::with_dim(DEFAULT_EMBEDDING_DIM);
        let now = now_epoch_secs();

        let mut store = HybridMemoryStore::new();
        store
            .insert_memory(
                MemoryRecord {
                    id: "mem-1".into(),
                    kind: MemoryKind::Episodic,
                    title: "Fix off-by-one bug in calc.py".into(),
                    content: "Replaced x + 2 with x + 1 and verified with unittest".into(),
                    tags: vec!["python".into(), "calc.py".into()],
                    embedding: Vec::new(),
                    importance: 0.9,
                    created_at_epoch_secs: now,
                    expires_at_epoch_secs: None,
                    revoked: false,
                    source_goal_id: Some("goal-42".into()),
                },
                &embedder,
            )
            .expect("insert memory");

        let mut params = BTreeMap::new();
        params.insert("file".into(), "repo_path".into());
        let skill = ParameterizedSkill::distill(
            "skill-py-fix",
            "Python Unit Test Fix",
            "Inspects and runs python unittest after patch",
            vec!["python".into()],
            params,
            vec![SkillStepTemplate {
                node_id: "inspect".into(),
                depends_on: Vec::new(),
                intent_template: r#"{"kind":"inspect_file","path":"{{file}}"}"#.into(),
                expected_postcondition: "file read".into(),
                risk_tier: ActionRiskTier::Read,
                expected_state_predicate: None,
                allowed_mutated_keys: Vec::new(),
            }],
            "goal-42",
            now,
            86_400,
            &embedder,
        )
        .expect("distill skill");
        store.register_skill(skill, now).expect("register skill");

        // Record duplicate constraints to test consolidation merge.
        store.negative_constraints.push(NegativeConstraint {
            constraint_id: "nc-1".into(),
            scope: "git_push".into(),
            pattern_summary: "Uncommitted dirty file before push".into(),
            avoid_instruction: "Commit verified patch before invoking git_push".into(),
            created_at_epoch_secs: now,
            hit_count: 1,
        });
        store.negative_constraints.push(NegativeConstraint {
            constraint_id: "nc-2".into(),
            scope: "git_push".into(),
            pattern_summary: "Uncommitted dirty file before push".into(),
            avoid_instruction: "Commit verified patch before invoking git_push".into(),
            created_at_epoch_secs: now,
            hit_count: 2,
        });
        store.save_to(&mem_path).expect("save store");

        let mut panel = MemoryPanelState::default();
        panel.sync_from_studio_run(&mem_path);
        assert!(panel.last_error.is_none());
        assert_eq!(panel.store.as_ref().unwrap().memories.len(), 1);
        assert_eq!(panel.store.as_ref().unwrap().skills.len(), 1);

        // Hybrid search returns ranked hit.
        panel.search_query = "off-by-one calc.py".into();
        panel.run_search();
        assert_eq!(panel.search_hits.len(), 1);
        assert_eq!(panel.search_hits[0].record.id, "mem-1");

        // Revoke skill persists to disk and consolidation prunes revoked skill + merges duplicate constraints.
        assert!(panel.revoke_skill("skill-py-fix"));
        assert!(panel.store.as_ref().unwrap().skills["skill-py-fix"].revoked);

        panel.consolidate();
        assert!(panel.last_error.is_none());
        assert!(panel.last_consolidation.is_some());
        let reloaded = panel.store.as_ref().unwrap();
        assert!(reloaded.skills.is_empty(), "revoked skill must be pruned");
        assert_eq!(reloaded.negative_constraints.len(), 1);
        assert_eq!(reloaded.negative_constraints[0].hit_count, 3);

        let _ = fs::remove_dir_all(&dir);
    }
}
