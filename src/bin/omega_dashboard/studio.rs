//! `Agent Studio` one-click repository bug-fix launcher (`v6.4` Phase 1).
//!
//! Lets operators select a local Git repository, auto-detect its test command,
//! pick a local or cloud LLM provider (`Ollama`, `OpenAI`, `Anthropic`, `Gemini`),
//! and run `omega-agent`'s bounded `--goal` loop on a background worker thread
//! without freezing the GUI.

use crate::keyring_store::{self, SecretVault};
use crate::prefs::sanitize_env_var_name;
use crate::theme::{
    self, ACCENT_AMBER, ACCENT_BLUE, ACCENT_CYAN, ACCENT_GREEN, ACCENT_PURPLE, ACCENT_RED,
    TEXT_MUTED, TEXT_PRIMARY,
};
use eframe::egui::{self, Color32, RichText};
use omega_cognitive_kernel::agent::{
    build_pr_summary_markdown, collect_follow_up_context, init_git_repository,
    resolve_cli_llm_options, run_repo_fix_goal_with_hooks, AutonomyLevel, GoalFixOptions,
    PlanExecutionTraceEntry, PlanRunOutcome, PlanRunReport, RepoFixOptions, RepoFixRunHooks,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProviderPreset {
    OllamaLocal,
    OpenAi,
    Anthropic,
    Gemini,
    CustomOpenAi,
}

impl ProviderPreset {
    pub(crate) const ALL: [Self; 5] = [
        Self::OllamaLocal,
        Self::OpenAi,
        Self::Anthropic,
        Self::Gemini,
        Self::CustomOpenAi,
    ];

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::OllamaLocal => "Ollama (Local)",
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic (Claude)",
            Self::Gemini => "Google Gemini",
            Self::CustomOpenAi => "Custom OpenAI-Compatible",
        }
    }

    pub(crate) const fn provider_arg(self) -> &'static str {
        match self {
            Self::OllamaLocal | Self::OpenAi | Self::CustomOpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
        }
    }

    pub(crate) const fn default_base_url(self) -> &'static str {
        match self {
            Self::OllamaLocal => "http://127.0.0.1:11434/v1",
            Self::OpenAi => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com",
            Self::Gemini => "https://generativelanguage.googleapis.com",
            Self::CustomOpenAi => "https://api.deepseek.com/v1",
        }
    }

    pub(crate) const fn default_model(self) -> &'static str {
        match self {
            Self::OllamaLocal => "qwen2.5-coder:7b",
            Self::OpenAi => "gpt-4o",
            Self::Anthropic => "claude-sonnet-4-5",
            Self::Gemini => "gemini-2.5-pro",
            Self::CustomOpenAi => "deepseek-coder",
        }
    }

    pub(crate) const fn default_api_key_env(self) -> &'static str {
        match self {
            Self::OllamaLocal => "",
            Self::OpenAi | Self::CustomOpenAi => "OPENAI_API_KEY",
            Self::Anthropic => "ANTHROPIC_API_KEY",
            Self::Gemini => "GEMINI_API_KEY",
        }
    }

    pub(crate) const fn requires_api_key(self) -> bool {
        !matches!(self, Self::OllamaLocal)
    }

    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::OllamaLocal => "ollama",
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::CustomOpenAi => "custom",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "ollama" => Some(Self::OllamaLocal),
            "openai" => Some(Self::OpenAi),
            "anthropic" => Some(Self::Anthropic),
            "gemini" => Some(Self::Gemini),
            "custom" => Some(Self::CustomOpenAi),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepoSummary {
    pub is_git_repo: bool,
    pub branch: String,
    pub dirty_count: usize,
    pub project_kind: &'static str,
    pub suggested_test_cmd: String,
}

#[derive(Debug)]
pub(crate) struct StudioRunFinished {
    pub repo_root: PathBuf,
    pub state_path: PathBuf,
    pub elapsed: Duration,
    pub result: Result<PlanRunReport, String>,
}

pub(crate) struct StudioJob {
    pub started_at: Instant,
    pub goal_preview: String,
    pub cancel_requested: bool,
    cancel_flag: Arc<AtomicBool>,
    progress_rx: Receiver<PlanExecutionTraceEntry>,
    rx: Receiver<StudioRunFinished>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyringSlotState {
    Unknown,
    Saved,
    NotSaved,
    Unavailable(String),
}

pub(crate) struct StudioPanelState {
    pub repo_path: String,
    pub repo_summary: Option<RepoSummary>,
    pub objective: String,
    pub test_cmd: String,
    pub target_files_csv: String,
    pub preset: ProviderPreset,
    pub base_url: String,
    pub model: String,
    pub verifier_model: String,
    pub api_key_env: String,
    /// In-memory session API key override (NEVER written to prefs.json, plan_state.json, logs, or child env).
    pub session_api_key: String,
    pub show_api_key: bool,
    pub keyring_status: KeyringSlotState,
    pub keyring_account_cached: String,
    pub keyring_notice: Option<String>,
    secret_vault: Arc<dyn SecretVault>,
    pub max_replans: u32,
    pub timeout_secs: u64,
    pub repo_subdir: String,
    pub max_tokens_budget: u64,
    pub max_cost_cents: u32,
    pub create_isolated_branch: bool,
    pub branch_name_override: String,
    pub auto_commit_verified: bool,
    pub commit_message_override: String,
    pub include_git_push: bool,
    pub allow_insecure_http: bool,
    pub skip_verifier: bool,
    pub use_memory: bool,
    pub state_path: String,
    pub memory_path: String,
    pub autonomy_level: AutonomyLevel,
    pub mcp_panel: crate::mcp_panel::McpPanelState,
    pub follow_up_input: String,
    pub pr_summary_markdown: Option<String>,
    pub active_job: Option<StudioJob>,
    pub live_log: Vec<PlanExecutionTraceEntry>,
    pub last_report: Option<PlanRunReport>,
    pub last_elapsed: Option<Duration>,
    pub last_error: Option<String>,
    pub last_status: String,
}

impl Drop for StudioPanelState {
    fn drop(&mut self) {
        self.session_api_key.clear();
    }
}

impl Default for StudioPanelState {
    fn default() -> Self {
        let preset = ProviderPreset::OllamaLocal;
        let default_dir = std::env::temp_dir().join("omega-studio").join("default");
        Self {
            repo_path: String::new(),
            repo_summary: None,
            objective: String::new(),
            test_cmd: String::new(),
            target_files_csv: String::new(),
            preset,
            base_url: preset.default_base_url().into(),
            model: preset.default_model().into(),
            verifier_model: String::new(),
            api_key_env: preset.default_api_key_env().into(),
            session_api_key: String::new(),
            show_api_key: false,
            keyring_status: KeyringSlotState::Unknown,
            keyring_account_cached: String::new(),
            keyring_notice: None,
            secret_vault: keyring_store::default_vault(),
            max_replans: 2,
            timeout_secs: 90,
            repo_subdir: String::new(),
            max_tokens_budget: 0,
            max_cost_cents: 0,
            create_isolated_branch: true,
            branch_name_override: String::new(),
            auto_commit_verified: false,
            commit_message_override: String::new(),
            include_git_push: false,
            allow_insecure_http: false,
            skip_verifier: false,
            use_memory: true,
            state_path: default_dir.join("plan_state.json").display().to_string(),
            memory_path: default_dir.join("memory.json").display().to_string(),
            autonomy_level: AutonomyLevel::L2BoundedReversible,
            mcp_panel: crate::mcp_panel::McpPanelState::default(),
            follow_up_input: String::new(),
            pr_summary_markdown: None,
            active_job: None,
            live_log: Vec::new(),
            last_report: None,
            last_elapsed: None,
            last_error: None,
            last_status: "Select a local Git repository to start an autonomous fix.".into(),
        }
    }
}

pub(crate) struct StudioUiAction {
    pub completed_run: Option<(PathBuf, PathBuf, PlanRunReport)>,
    pub open_plan_tab: bool,
    pub prefs_dirty: bool,
    pub status_msg: Option<String>,
    pub error_msg: Option<String>,
}

impl StudioPanelState {
    pub(crate) fn is_running(&self) -> bool {
        self.active_job.is_some()
    }

    #[cfg(test)]
    pub(crate) fn with_secret_vault(mut self, vault: Arc<dyn SecretVault>) -> Self {
        self.mcp_panel.set_secret_vault(Arc::clone(&vault));
        self.secret_vault = vault;
        self
    }

    pub(crate) fn keyring_backend_label(&self) -> &'static str {
        self.secret_vault.backend_label()
    }

    pub(crate) fn current_keyring_account(&self) -> String {
        keyring_store::keyring_account_for(self.preset.id(), &self.api_key_env)
    }

    pub(crate) fn apply_preset(&mut self, preset: ProviderPreset) {
        self.preset = preset;
        self.base_url = preset.default_base_url().into();
        self.model = preset.default_model().into();
        self.api_key_env = preset.default_api_key_env().into();
        self.session_api_key.clear();
        self.show_api_key = false;
        self.keyring_notice = None;
        self.keyring_status = KeyringSlotState::Unknown;
        self.keyring_account_cached.clear();
        self.sync_keyring_for_current_provider();
    }

    /// Probes the OS Keyring once for the currently selected provider + env slot and
    /// caches its presence without exposing the plaintext secret into the UI buffer.
    pub(crate) fn sync_keyring_for_current_provider(&mut self) {
        let account = self.current_keyring_account();
        self.keyring_account_cached = account.clone();
        if !self.preset.requires_api_key() {
            self.keyring_status = KeyringSlotState::NotSaved;
            return;
        }
        match self.secret_vault.get_secret(&account) {
            Ok(Some(_)) => {
                self.keyring_status = KeyringSlotState::Saved;
            }
            Ok(None) => {
                self.keyring_status = KeyringSlotState::NotSaved;
            }
            Err(err) => {
                self.keyring_status = KeyringSlotState::Unavailable(err);
            }
        }
    }

    /// Saves the current in-memory `session_api_key` into the OS Keyring, then clears the
    /// plaintext UI buffer so the secret no longer sits in widget memory.
    pub(crate) fn save_session_key_to_keyring(&mut self) -> Result<String, String> {
        let account = self.current_keyring_account();
        self.secret_vault
            .set_secret(&account, &self.session_api_key)?;
        self.session_api_key.clear();
        self.show_api_key = false;
        self.keyring_account_cached = account.clone();
        self.keyring_status = KeyringSlotState::Saved;
        let msg = format!(
            "Saved API key to {} (slot `{account}`; never written to prefs.json).",
            self.secret_vault.backend_label()
        );
        self.keyring_notice = Some(msg.clone());
        Ok(msg)
    }

    /// Deletes the saved credential for the current provider from the OS Keyring and
    /// wipes any in-memory session key override.
    pub(crate) fn delete_current_keyring_entry(&mut self) -> Result<bool, String> {
        let account = self.current_keyring_account();
        self.session_api_key.clear();
        self.show_api_key = false;
        let deleted = self.secret_vault.delete_secret(&account)?;
        self.keyring_account_cached = account.clone();
        self.keyring_status = KeyringSlotState::NotSaved;
        let msg = if deleted {
            format!(
                "Deleted API key from {} (slot `{account}`).",
                self.secret_vault.backend_label()
            )
        } else {
            format!("No saved keyring entry found for slot `{account}`.")
        };
        self.keyring_notice = Some(msg);
        Ok(deleted)
    }

    pub(crate) fn clear_session_api_key(&mut self) {
        self.session_api_key.clear();
        self.show_api_key = false;
    }

    /// Resolves the highest-priority direct API key (`Session memory` > `OS Keyring`),
    /// returning `Ok(None)` when neither is set so callers fall back to `$KEY_ENV`.
    pub(crate) fn resolve_direct_api_key(&self) -> Result<Option<String>, String> {
        if !self.session_api_key.trim().is_empty() {
            let clean = keyring_store::validate_secret_value(&self.session_api_key)?;
            return Ok(Some(clean));
        }
        if !self.preset.requires_api_key() {
            return Ok(None);
        }
        let account = self.current_keyring_account();
        match self.secret_vault.get_secret(&account) {
            Ok(Some(secret)) => Ok(Some(secret)),
            Ok(None) | Err(_) => Ok(None),
        }
    }

    pub(crate) fn apply_prefs(&mut self, prefs: &crate::prefs::StudioPrefs) {
        if let Some(preset) = ProviderPreset::from_id(&prefs.provider_preset) {
            self.apply_preset(preset);
        }
        if !prefs.base_url.trim().is_empty() {
            self.base_url = prefs.base_url.clone();
        }
        if !prefs.model.trim().is_empty() {
            self.model = prefs.model.clone();
        }
        if !prefs.api_key_env_name.trim().is_empty() {
            self.api_key_env = prefs.api_key_env_name.clone();
        }
        if let Ok(level) =
            omega_cognitive_kernel::agent::parse_autonomy_level(&prefs.autonomy_level)
        {
            self.autonomy_level = level;
        }
        if let Some(first_repo) = prefs.recent_repos.first() {
            let path = PathBuf::from(first_repo);
            if path.exists() {
                self.set_repo_path(&path);
            }
        }
        if !prefs.last_state_path.trim().is_empty() {
            self.state_path = prefs.last_state_path.clone();
        }
        if !prefs.last_memory_path.trim().is_empty() {
            self.memory_path = prefs.last_memory_path.clone();
        }
        self.mcp_panel.apply_prefs(&prefs.mcp_servers);
        self.sync_keyring_for_current_provider();
    }

    pub(crate) fn export_prefs(
        &self,
        current: &crate::prefs::StudioPrefs,
    ) -> crate::prefs::StudioPrefs {
        let mut out = current.clone();
        out.provider_preset = self.preset.id().to_string();
        out.model = self.model.trim().to_string();
        out.base_url = self.base_url.trim().to_string();
        out.api_key_env_name = self.api_key_env.trim().to_string();
        out.autonomy_level = self.autonomy_level.as_str().to_string();
        out.last_state_path = self.state_path.trim().to_string();
        out.last_memory_path = self.memory_path.trim().to_string();
        out.mcp_servers = self.mcp_panel.export_prefs();
        if !self.repo_path.trim().is_empty() {
            out.push_recent_repo(&self.repo_path);
        }
        out.sanitized()
    }

    pub(crate) fn set_repo_path(&mut self, path: &Path) {
        self.repo_path = path.display().to_string();
        let summary = detect_repo_summary(path);
        if self.test_cmd.trim().is_empty() && !summary.suggested_test_cmd.is_empty() {
            self.test_cmd = summary.suggested_test_cmd.clone();
        }
        let (state_p, mem_p) = default_artifact_paths_for_repo(path);
        self.state_path = state_p.display().to_string();
        self.memory_path = mem_p.display().to_string();
        self.last_status = if summary.is_git_repo {
            format!(
                "Repo ready: {} ({}, {} dirty)",
                path.file_name().and_then(|n| n.to_str()).unwrap_or("repo"),
                summary.branch,
                summary.dirty_count
            )
        } else {
            "Selected folder is not a Git repository (missing .git).".into()
        };
        self.repo_summary = Some(summary);
        self.last_error = None;
    }

    pub(crate) fn refresh_repo_summary(&mut self) {
        let trimmed = self.repo_path.trim();
        if trimmed.is_empty() {
            self.repo_summary = None;
            return;
        }
        let path = PathBuf::from(trimmed);
        let summary = detect_repo_summary(&path);
        if self.test_cmd.trim().is_empty() && !summary.suggested_test_cmd.is_empty() {
            self.test_cmd = summary.suggested_test_cmd.clone();
        }
        self.repo_summary = Some(summary);
    }

    pub(crate) fn api_key_env_ready(&self) -> Option<(String, bool)> {
        let env_name = self.api_key_env.trim();
        if env_name.is_empty() {
            return None;
        }
        let ready = std::env::var(env_name)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        Some((env_name.to_string(), ready))
    }

    pub(crate) fn build_goal_request(&self) -> Result<(PathBuf, PathBuf, GoalFixOptions), String> {
        let repo_trimmed = self.repo_path.trim();
        if repo_trimmed.is_empty() {
            return Err("Select a target Git repository first.".into());
        }
        let repo_root = PathBuf::from(repo_trimmed);
        if !repo_root.join(".git").exists() {
            return Err(format!(
                "'{}' is not a Git repository (missing .git).",
                repo_root.display()
            ));
        }
        let objective = self.objective.trim();
        if objective.is_empty() {
            return Err("Enter a bug-fix goal before starting.".into());
        }
        let test_command: Vec<String> = self
            .test_cmd
            .split_whitespace()
            .map(ToString::to_string)
            .collect();
        if test_command.is_empty() {
            return Err(
                "Enter an allowlisted test command (e.g. `cargo test` or `pytest`).".into(),
            );
        }
        let model_trimmed = self.model.trim();
        if model_trimmed.is_empty() {
            return Err("Model name must not be empty.".into());
        }

        let base_url_opt = {
            let trimmed = self.base_url.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        };
        let verifier_opt = {
            let trimmed = self.verifier_model.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        };
        let env_opt = {
            let trimmed = self.api_key_env.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        };

        let mut llm = resolve_cli_llm_options(
            self.preset.provider_arg(),
            base_url_opt,
            Some(model_trimmed),
            verifier_opt,
            env_opt,
            self.timeout_secs.max(5),
            0,
            0,
            self.allow_insecure_http,
        )
        .map_err(|e| format!("{e}"))?;

        if let Some(ref mut llm_opts) = llm {
            if let Some(direct_key) = self.resolve_direct_api_key()? {
                llm_opts.api_key = Some(direct_key);
            }
        }

        let state_trimmed = self.state_path.trim();
        let state_path = if state_trimmed.is_empty() {
            default_artifact_paths_for_repo(&repo_root).0
        } else {
            PathBuf::from(state_trimmed)
        };
        let memory_path = if self.use_memory && !self.memory_path.trim().is_empty() {
            Some(PathBuf::from(self.memory_path.trim()))
        } else {
            None
        };
        let target_files: Vec<String> = self
            .target_files_csv
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();

        let create_branch = if self.create_isolated_branch {
            let trimmed = self.branch_name_override.trim();
            if trimmed.is_empty() {
                Some("auto".to_string())
            } else {
                Some(trimmed.to_string())
            }
        } else {
            None
        };
        let commit_message = if self.auto_commit_verified {
            let trimmed = self.commit_message_override.trim();
            if trimmed.is_empty() {
                Some(format!("fix: {}", truncate_text(objective, 72)))
            } else {
                Some(trimmed.to_string())
            }
        } else {
            None
        };

        let mcp_servers = self
            .mcp_panel
            .build_enabled_attachments(self.timeout_secs.max(5))?;
        let repo_subdir = {
            let trimmed = self.repo_subdir.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };
        let max_tokens = (self.max_tokens_budget > 0).then_some(self.max_tokens_budget);
        let max_cost_micros =
            (self.max_cost_cents > 0).then_some(u64::from(self.max_cost_cents) * 10_000);

        Ok((
            repo_root,
            state_path,
            GoalFixOptions {
                objective: objective.to_string(),
                test_command,
                target_files,
                max_replans: self.max_replans,
                include_destructive_push: self.include_git_push,
                create_branch,
                commit_message,
                mcp_servers,
                follow_up_context: None,
                repo_subdir,
                max_tokens,
                max_cost_micros,
                base: RepoFixOptions {
                    level: self.autonomy_level,
                    memory_path,
                    llm,
                    skip_verifier: self.skip_verifier,
                },
            },
        ))
    }

    /// Initializes the currently selected non-Git directory with `git init` and a baseline
    /// commit so checkpoint rollback works immediately from the GUI.
    pub(crate) fn init_git_repo_from_studio(&mut self) -> Result<String, String> {
        let trimmed = self.repo_path.trim();
        if trimmed.is_empty() {
            return Err("Select a target directory first.".into());
        }
        let dir = PathBuf::from(trimmed);
        let branch = init_git_repository(&dir).map_err(|e| format!("{e}"))?;
        self.set_repo_path(&dir);
        self.last_status =
            format!("Initialized Git repo on branch '{branch}' with baseline commit.");
        Ok(branch)
    }

    /// Builds a follow-up refinement [`GoalFixOptions`] staying on the current working branch
    /// and attaching the recent diff/status + prior run summary as `follow_up_context`.
    pub(crate) fn build_follow_up_request(
        &self,
    ) -> Result<(PathBuf, PathBuf, GoalFixOptions), String> {
        let follow_up = self.follow_up_input.trim();
        if follow_up.is_empty() {
            return Err("Enter a follow-up refinement instruction first.".into());
        }
        let (repo_root, state_path, mut opts) = self.build_goal_request()?;
        let ctx = collect_follow_up_context(
            &repo_root,
            Some(self.objective.trim()),
            self.last_report.as_ref(),
        )
        .map_err(|e| format!("{e}"))?;
        opts.objective = follow_up.to_string();
        opts.create_branch = None; // Stay on current branch for iterative refinements.
        opts.follow_up_context = Some(ctx);
        Ok((repo_root, state_path, opts))
    }

    /// Builds and caches a ready-to-paste Markdown Pull Request summary for `last_report`.
    pub(crate) fn refresh_pr_summary(&mut self) -> Option<String> {
        let report = self.last_report.as_ref()?;
        let repo_root = PathBuf::from(self.repo_path.trim());
        let test_cmd: Vec<String> = self
            .test_cmd
            .split_whitespace()
            .map(ToString::to_string)
            .collect();
        let md = build_pr_summary_markdown(&repo_root, report, &self.objective, &test_cmd);
        self.pr_summary_markdown = Some(md.clone());
        Some(md)
    }

    fn push_live_entry(&mut self, entry: PlanExecutionTraceEntry) {
        self.live_log.push(entry);
        if self.live_log.len() > 200 {
            let drop_n = self.live_log.len() - 200;
            self.live_log.drain(0..drop_n);
        }
    }

    fn launch_worker_job(
        &mut self,
        repo_root: PathBuf,
        state_path: PathBuf,
        opts: GoalFixOptions,
        label: &str,
    ) {
        let (tx, rx) = mpsc::channel();
        let (prog_tx, progress_rx) = mpsc::channel();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel_flag);
        let started_at = Instant::now();
        let goal_preview = opts.objective.clone();

        self.live_log.clear();
        self.push_live_entry(PlanExecutionTraceEntry {
            node_id: "studio".into(),
            event: "started".into(),
            detail: format!("launching {label} on {}", repo_root.display()),
        });

        thread::spawn(move || {
            let run_start = Instant::now();
            let hooks = RepoFixRunHooks {
                cancel_flag: Some(worker_cancel),
                on_progress: Some(Arc::new(move |entry| {
                    let _ = prog_tx.send(entry.clone());
                })),
            };
            let result = run_repo_fix_goal_with_hooks(&repo_root, &state_path, &opts, &hooks)
                .map_err(|e| format!("{e}"));
            let _ = tx.send(StudioRunFinished {
                repo_root,
                state_path,
                elapsed: run_start.elapsed(),
                result,
            });
        });

        self.last_error = None;
        self.last_status = format!("Running {label} in background…");
        self.active_job = Some(StudioJob {
            started_at,
            goal_preview,
            cancel_requested: false,
            cancel_flag,
            progress_rx,
            rx,
        });
    }

    pub(crate) fn start_background_run(&mut self) -> Result<(), String> {
        if self.active_job.is_some() {
            return Err("A repository fix job is already running.".into());
        }
        let (repo_root, state_path, opts) = self.build_goal_request()?;
        self.launch_worker_job(repo_root, state_path, opts, "bounded repo-fix");
        Ok(())
    }

    pub(crate) fn start_follow_up_run(&mut self) -> Result<(), String> {
        if self.active_job.is_some() {
            return Err("A repository fix job is already running.".into());
        }
        let (repo_root, state_path, opts) = self.build_follow_up_request()?;
        self.objective = opts.objective.clone();
        self.follow_up_input.clear();
        self.launch_worker_job(repo_root, state_path, opts, "follow-up refinement");
        Ok(())
    }

    /// Trips the active background run's fail-closed KillSwitch cancellation flag.
    pub(crate) fn cancel_active_run(&mut self) -> bool {
        let Some(ref mut job) = self.active_job else {
            return false;
        };
        if job.cancel_requested {
            return false;
        }
        job.cancel_requested = true;
        job.cancel_flag.store(true, Ordering::SeqCst);
        self.last_status = "KillSwitch triggered — halting at next safe boundary…".into();
        self.push_live_entry(PlanExecutionTraceEntry {
            node_id: "kill_switch".into(),
            event: "cancel_requested".into(),
            detail: "operator requested fail-closed abort; awaiting safe step boundary".into(),
        });
        true
    }

    pub(crate) fn poll_job(&mut self) -> Option<(PathBuf, PathBuf, PlanRunReport)> {
        // Drain any newly streamed progress events first so the live console updates immediately.
        let mut drained = Vec::new();
        if let Some(ref job) = self.active_job {
            while let Ok(ev) = job.progress_rx.try_recv() {
                drained.push(ev);
            }
        }
        for ev in drained {
            self.last_status = format!("[{}] {} — {}", ev.event, ev.node_id, ev.detail);
            self.push_live_entry(ev);
        }

        let finished = {
            let job = self.active_job.as_ref()?;
            match job.rx.try_recv() {
                Ok(done) => Some(done),
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    self.active_job = None;
                    self.last_error = Some("Background worker thread exited unexpectedly.".into());
                    self.last_status = "Run failed (worker disconnected).".into();
                    return None;
                }
            }
        };

        // Drain any final progress entries emitted just before completion.
        if let Some(job) = self.active_job.take() {
            while let Ok(ev) = job.progress_rx.try_recv() {
                self.push_live_entry(ev);
            }
        }
        let done = finished?;
        self.last_elapsed = Some(done.elapsed);
        self.refresh_repo_summary();

        match done.result {
            Ok(report) => {
                self.last_error = None;
                self.last_status = format!(
                    "Finished in {:.1}s — {} (steps={}, rollbacks={}, replans={}, tokens={})",
                    done.elapsed.as_secs_f64(),
                    short_outcome(&report.outcome),
                    report.steps_executed,
                    report.rollbacks_performed,
                    report.replans_applied,
                    report.reasoning_ledger.total_tokens,
                );
                self.last_report = Some(report.clone());
                let _ = self.refresh_pr_summary();
                Some((done.repo_root, done.state_path, report))
            }
            Err(err) => {
                self.last_error = Some(err);
                self.last_status = format!("Run failed after {:.1}s.", done.elapsed.as_secs_f64());
                None
            }
        }
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, recent_repos: &[String]) -> StudioUiAction {
        let completed_run = self.poll_job();
        if self.active_job.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(120));
        }

        let mut open_plan_tab = false;
        let mut prefs_dirty = false;

        theme::section_header(
            ui,
            "Agent Studio — Bounded Autonomous Repo Fixer",
            "Point at any local Git repo, pick a model, and run reversible edits with automatic checkpoint rollback and fail-closed HITL gates.",
        );

        egui::ScrollArea::vertical()
            .id_salt("studio_main_scroll")
            .show(ui, |ui| {
                // Card 1: Target Repository & Test Verification.
                theme::card_frame().show(ui, |ui| {
                    ui.label(
                        RichText::new("1. Target Repository & Verification")
                            .strong()
                            .size(14.0)
                            .color(ACCENT_BLUE),
                    );
                    ui.add_space(4.0);

                    ui.horizontal(|ui| {
                        ui.label("Git repo:");
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut self.repo_path)
                                .desired_width(420.0)
                                .hint_text("/path/to/your-git-repository"),
                        );
                        if resp.lost_focus() && !self.repo_path.trim().is_empty() {
                            self.refresh_repo_summary();
                            prefs_dirty = true;
                        }
                        if ui.button("Select folder…").clicked() {
                            if let Some(dir) = rfd::FileDialog::new()
                                .set_title("Select target Git repository")
                                .pick_folder()
                            {
                                self.set_repo_path(&dir);
                                prefs_dirty = true;
                            }
                        }
                        if ui.button("Scan").clicked() {
                            self.refresh_repo_summary();
                        }
                    });

                    if !recent_repos.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Recent:").small().color(TEXT_MUTED));
                            for repo in recent_repos.iter().take(6) {
                                let name = Path::new(repo)
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .filter(|n| !n.is_empty())
                                    .unwrap_or(repo.as_str());
                                let active = self.repo_path.trim() == repo.as_str();
                                if ui
                                    .selectable_label(active, RichText::new(name).small())
                                    .on_hover_text(repo)
                                    .clicked()
                                {
                                    self.set_repo_path(Path::new(repo));
                                    prefs_dirty = true;
                                }
                            }
                        });
                    }

                    let mut init_git_clicked = false;
                    if let Some(ref summary) = self.repo_summary {
                        ui.horizontal_wrapped(|ui| {
                            if summary.is_git_repo {
                                theme::pill_badge(
                                    ui,
                                    &format!("git: {}", summary.branch),
                                    ACCENT_GREEN,
                                    Color32::from_rgb(20, 48, 34),
                                );
                                theme::pill_badge(
                                    ui,
                                    summary.project_kind,
                                    ACCENT_CYAN,
                                    Color32::from_rgb(18, 44, 48),
                                );
                                if summary.dirty_count == 0 {
                                    theme::pill_badge(
                                        ui,
                                        "working tree clean",
                                        ACCENT_GREEN,
                                        Color32::from_rgb(20, 48, 34),
                                    );
                                } else {
                                    theme::pill_badge(
                                        ui,
                                        &format!("{} uncommitted file(s)", summary.dirty_count),
                                        ACCENT_AMBER,
                                        Color32::from_rgb(56, 42, 16),
                                    );
                                }
                            } else {
                                theme::pill_badge(
                                    ui,
                                    "Not a Git repository (.git missing)",
                                    ACCENT_RED,
                                    Color32::from_rgb(60, 22, 24),
                                );
                                if ui
                                    .button("⚙ Init Git Repo")
                                    .on_hover_text(
                                        "Runs `git init`, stages files, and creates a baseline commit so checkpoint rollback works.",
                                    )
                                    .clicked()
                                {
                                    init_git_clicked = true;
                                }
                            }
                        });
                    }
                    if init_git_clicked {
                        if let Err(err) = self.init_git_repo_from_studio() {
                            self.last_error = Some(err);
                        } else {
                            prefs_dirty = true;
                        }
                    }

                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("Test cmd:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.test_cmd)
                                .desired_width(420.0)
                                .hint_text("cargo test  |  pytest  |  python3 -B -m unittest  |  npm test  |  go test ./..."),
                        );
                    });

                    ui.add_space(4.0);
                    ui.label("Bug-fix objective (--goal):");
                    ui.add(
                        egui::TextEdit::multiline(&mut self.objective)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY)
                            .hint_text("Describe the bug or failing test clearly (e.g. Fix off-by-one tax calculation in billing.py so unit tests pass)."),
                    );
                });

                ui.add_space(10.0);

                // Card 2: LLM Provider & Safety Controls.
                theme::card_frame().show(ui, |ui| {
                    ui.label(
                        RichText::new("2. Model Provider & Safety Guardrails")
                            .strong()
                            .size(14.0)
                            .color(ACCENT_PURPLE),
                    );
                    ui.add_space(4.0);

                    ui.horizontal_wrapped(|ui| {
                        ui.label("Provider:");
                        for preset in ProviderPreset::ALL {
                            if ui
                                .selectable_label(self.preset == preset, preset.label())
                                .clicked()
                            {
                                self.apply_preset(preset);
                            }
                        }
                    });

                    ui.horizontal(|ui| {
                        ui.label("Model:    ");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.model)
                                .desired_width(220.0)
                                .hint_text("claude-sonnet-4-5 / gemini-2.5-pro / qwen2.5-coder:7b"),
                        );
                        ui.label("Base URL:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.base_url)
                                .desired_width(280.0),
                        );
                    });

                    if self.preset.requires_api_key() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("API Key: ");
                            let hint = if matches!(self.keyring_status, KeyringSlotState::Saved) {
                                "Saved in OS Keyring (leave blank to use, or paste override)"
                            } else {
                                "Paste API key (memory only or save to OS Keyring)"
                            };
                            ui.add(
                                egui::TextEdit::singleline(&mut self.session_api_key)
                                    .password(!self.show_api_key)
                                    .desired_width(260.0)
                                    .hint_text(hint),
                            );
                            if ui
                                .button(if self.show_api_key { "Hide" } else { "Show" })
                                .clicked()
                            {
                                self.show_api_key = !self.show_api_key;
                            }
                            let has_input = !self.session_api_key.trim().is_empty();
                            if ui
                                .add_enabled(has_input, egui::Button::new("Save to Keyring"))
                                .on_hover_text(format!(
                                    "Encrypt & store in {} (never saved to prefs.json)",
                                    self.keyring_backend_label()
                                ))
                                .clicked()
                            {
                                if let Err(err) = self.save_session_key_to_keyring() {
                                    self.keyring_notice = Some(format!("Keyring save error: {err}"));
                                    self.keyring_status = KeyringSlotState::Unavailable(err);
                                }
                            }
                            if matches!(self.keyring_status, KeyringSlotState::Saved)
                                && ui
                                    .button(RichText::new("Delete Keyring").color(ACCENT_RED))
                                    .clicked()
                            {
                                if let Err(err) = self.delete_current_keyring_entry() {
                                    self.keyring_notice =
                                        Some(format!("Keyring delete error: {err}"));
                                }
                            }
                            if has_input && ui.button("Clear").clicked() {
                                self.clear_session_api_key();
                            }
                        });
                    }

                    ui.horizontal_wrapped(|ui| {
                        ui.label("Key env: ");
                        let env_resp = ui.add(
                            egui::TextEdit::singleline(&mut self.api_key_env)
                                .desired_width(170.0)
                                .hint_text("(optional for local Ollama)"),
                        );
                        if env_resp.lost_focus() {
                            self.sync_keyring_for_current_provider();
                        }
                        if !self.api_key_env.trim().is_empty()
                            && sanitize_env_var_name(&self.api_key_env).is_empty()
                        {
                            theme::pill_badge(
                                ui,
                                "⚠ Paste raw keys in API Key above, not Key env",
                                ACCENT_AMBER,
                                Color32::from_rgb(56, 42, 16),
                            );
                        } else if !self.session_api_key.trim().is_empty() {
                            theme::pill_badge(
                                ui,
                                "✓ Active: Session memory only (not on disk)",
                                ACCENT_GREEN,
                                Color32::from_rgb(20, 48, 34),
                            );
                        } else if matches!(self.keyring_status, KeyringSlotState::Saved) {
                            theme::pill_badge(
                                ui,
                                "✓ Active: OS Keyring",
                                ACCENT_GREEN,
                                Color32::from_rgb(20, 48, 34),
                            );
                        } else {
                            match self.api_key_env_ready() {
                                Some((name, true)) => {
                                    theme::pill_badge(
                                        ui,
                                        &format!("✓ Active: ${name} (env)"),
                                        ACCENT_GREEN,
                                        Color32::from_rgb(20, 48, 34),
                                    );
                                }
                                Some((name, false)) if self.preset.requires_api_key() => {
                                    theme::pill_badge(
                                        ui,
                                        &format!("⚠ Paste key above, save to Keyring, or set ${name}"),
                                        ACCENT_AMBER,
                                        Color32::from_rgb(56, 42, 16),
                                    );
                                }
                                Some((name, false)) => {
                                    theme::pill_badge(
                                        ui,
                                        &format!("${name} unset (optional)"),
                                        TEXT_MUTED,
                                        Color32::from_rgb(29, 35, 49),
                                    );
                                }
                                None => {
                                    theme::pill_badge(
                                        ui,
                                        "Local / unauthenticated endpoint",
                                        ACCENT_CYAN,
                                        Color32::from_rgb(18, 44, 48),
                                    );
                                }
                            }
                        }
                    });

                    if let Some(ref notice) = self.keyring_notice {
                        ui.label(RichText::new(notice).small().color(TEXT_MUTED));
                    } else if let KeyringSlotState::Unavailable(ref reason) = self.keyring_status {
                        ui.label(
                            RichText::new(format!(
                                "OS Keyring unavailable ({reason}) — session memory & env var still work."
                            ))
                            .small()
                            .color(ACCENT_AMBER),
                        );
                    }

                    ui.separator();
                    ui.label(
                        RichText::new("Git Workflow & Safety Gates")
                            .strong()
                            .size(12.5)
                            .color(ACCENT_CYAN),
                    );
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(
                            &mut self.create_isolated_branch,
                            "Isolate on new branch (`omega/fix-*`)",
                        );
                        if self.create_isolated_branch {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.branch_name_override)
                                    .desired_width(210.0)
                                    .hint_text("auto (omega/fix-<goal>)"),
                            );
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(
                            &mut self.auto_commit_verified,
                            "Auto-commit verified modified files locally",
                        );
                        if self.auto_commit_verified {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.commit_message_override)
                                    .desired_width(260.0)
                                    .hint_text("fix: <objective>"),
                            );
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(
                            &mut self.include_git_push,
                            "Append `git_push` (forces fail-closed HITL pause before remote push)",
                        );
                        ui.checkbox(&mut self.use_memory, "Persist HybridMemoryStore lessons");
                    });

                    egui::CollapsingHeader::new("Advanced options (state paths, replans, target files, verifier)")
                        .default_open(false)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label("Max replans:");
                                ui.add(egui::DragValue::new(&mut self.max_replans).range(0..=8));
                                ui.label("Timeout (s):");
                                ui.add(egui::DragValue::new(&mut self.timeout_secs).range(10..=600));
                                ui.label("Autonomy:");
                                egui::ComboBox::from_id_salt("studio_autonomy_combo")
                                    .selected_text(self.autonomy_level.as_str())
                                    .show_ui(ui, |ui| {
                                        for lvl in [
                                            AutonomyLevel::L1Suggest,
                                            AutonomyLevel::L2BoundedReversible,
                                            AutonomyLevel::L3ScopedAutonomous,
                                        ] {
                                            ui.selectable_value(
                                                &mut self.autonomy_level,
                                                lvl,
                                                lvl.as_str(),
                                            );
                                        }
                                    });
                            });
                            ui.horizontal(|ui| {
                                ui.label("Monorepo subdir (optional):");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.repo_subdir)
                                        .desired_width(220.0)
                                        .hint_text("e.g. packages/api (blank = whole repo)"),
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Token cap (0=off):");
                                ui.add(
                                    egui::DragValue::new(&mut self.max_tokens_budget)
                                        .speed(500)
                                        .range(0..=5_000_000),
                                );
                                ui.label("Cost cap ¢ (0=off):");
                                ui.add(
                                    egui::DragValue::new(&mut self.max_cost_cents)
                                        .speed(5)
                                        .range(0..=100_000),
                                );
                                if self.max_cost_cents > 0 {
                                    ui.label(
                                        RichText::new(format!(
                                            "(${:.2} fail-closed limit)",
                                            f64::from(self.max_cost_cents) / 100.0
                                        ))
                                        .small()
                                        .color(ACCENT_AMBER),
                                    );
                                }
                            });
                            ui.horizontal(|ui| {
                                ui.label("Target files (comma-separated, optional):");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.target_files_csv)
                                        .desired_width(320.0)
                                        .hint_text("auto-explored when blank"),
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Verifier model (optional):");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.verifier_model)
                                        .desired_width(220.0)
                                        .hint_text("defaults to primary model"),
                                );
                                ui.checkbox(&mut self.skip_verifier, "Skip Verifier");
                                ui.checkbox(&mut self.allow_insecure_http, "Allow non-loopback HTTP");
                            });
                            ui.horizontal(|ui| {
                                ui.label("State file:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.state_path)
                                        .desired_width(420.0),
                                );
                            });
                            ui.horizontal(|ui| {
                                ui.label("Memory file:");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.memory_path)
                                        .desired_width(420.0),
                                );
                            });
                        });
                });

                ui.add_space(10.0);

                // Card 3: External MCP Servers (Fail-Closed Read Context).
                if self
                    .mcp_panel
                    .ui_card(ui, self.autonomy_level, self.timeout_secs.max(5))
                {
                    prefs_dirty = true;
                }

                ui.add_space(10.0);

                // Action Bar.
                let mut cancel_clicked = false;
                ui.horizontal_wrapped(|ui| {
                    let running = self.is_running();
                    let run_btn = ui.add_enabled(
                        !running,
                        egui::Button::new(
                            RichText::new(if running {
                                "Running Autonomous Fix…"
                            } else {
                                "▶  Start Autonomous Fix"
                            })
                            .strong()
                            .size(14.0)
                            .color(if running { TEXT_MUTED } else { TEXT_PRIMARY }),
                        )
                        .fill(if running {
                            Color32::from_rgb(35, 42, 56)
                        } else {
                            Color32::from_rgb(32, 92, 184)
                        })
                        .min_size(egui::vec2(210.0, 34.0)),
                    );
                    if run_btn.clicked() {
                        match self.start_background_run() {
                            Ok(()) => prefs_dirty = true,
                            Err(err) => self.last_error = Some(err),
                        }
                    }

                    if let Some(ref job) = self.active_job {
                        let cancel_btn = ui.add_enabled(
                            !job.cancel_requested,
                            egui::Button::new(
                                RichText::new(if job.cancel_requested {
                                    "⏹  Cancelling…"
                                } else {
                                    "⏹  Cancel / KillSwitch"
                                })
                                .strong()
                                .size(13.0)
                                .color(if job.cancel_requested {
                                    TEXT_MUTED
                                } else {
                                    Color32::from_rgb(255, 235, 235)
                                }),
                            )
                            .fill(if job.cancel_requested {
                                Color32::from_rgb(56, 30, 32)
                            } else {
                                Color32::from_rgb(168, 38, 44)
                            })
                            .min_size(egui::vec2(170.0, 34.0)),
                        );
                        if cancel_btn.clicked() {
                            cancel_clicked = true;
                        }
                        ui.spinner();
                        ui.label(
                            RichText::new(format!(
                                "Elapsed {:.1}s — {}",
                                job.started_at.elapsed().as_secs_f64(),
                                truncate_text(&job.goal_preview, 54)
                            ))
                            .color(ACCENT_CYAN),
                        );
                    } else if self.last_report.is_some()
                        && ui.button("Open Plan & HITL View →").clicked()
                    {
                        open_plan_tab = true;
                    }
                });
                if cancel_clicked {
                    self.cancel_active_run();
                }

                // Live Streaming Console Card.
                if self.is_running() || !self.live_log.is_empty() {
                    ui.add_space(8.0);
                    theme::card_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Live Execution Stream ({} events)",
                                    self.live_log.len()
                                ))
                                .strong()
                                .size(13.5)
                                .color(ACCENT_CYAN),
                            );
                            if !self.is_running() && ui.small_button("Clear log").clicked() {
                                self.live_log.clear();
                            }
                        });
                        ui.add_space(4.0);
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(12, 15, 22))
                            .stroke(egui::Stroke::new(1.0, theme::BORDER_SUBTLE))
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                egui::ScrollArea::vertical()
                                    .id_salt("studio_live_stream_scroll")
                                    .max_height(150.0)
                                    .stick_to_bottom(true)
                                    .show(ui, |ui| {
                                        for entry in &self.live_log {
                                            let ev_color = live_event_color(&entry.event);
                                            ui.horizontal_wrapped(|ui| {
                                                ui.monospace(
                                                    RichText::new(format!("[{}]", entry.event))
                                                        .small()
                                                        .strong()
                                                        .color(ev_color),
                                                );
                                                ui.monospace(
                                                    RichText::new(&entry.node_id)
                                                        .small()
                                                        .color(ACCENT_BLUE),
                                                );
                                                ui.monospace(
                                                    RichText::new(truncate_text(&entry.detail, 130))
                                                        .small()
                                                        .color(TEXT_PRIMARY),
                                                );
                                            });
                                        }
                                    });
                            });
                    });
                }

                if let Some(ref err) = self.last_error {
                    ui.add_space(6.0);
                    egui::Frame::NONE
                        .fill(Color32::from_rgb(58, 22, 24))
                        .stroke(egui::Stroke::new(1.0, ACCENT_RED))
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            ui.label(RichText::new(format!("Run Error: {err}")).color(ACCENT_RED));
                        });
                }

                // Last Run Summary Card.
                let mut trigger_follow_up = false;
                let mut copy_pr_md: Option<String> = None;
                let mut refresh_pr_clicked = false;
                if let Some(ref report) = self.last_report {
                    let is_running = self.active_job.is_some();
                    ui.add_space(10.0);
                    theme::card_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Latest Run Result")
                                    .strong()
                                    .size(14.0)
                                    .color(TEXT_PRIMARY),
                            );
                            let (badge_txt, badge_fg, badge_bg) = outcome_badge(&report.outcome);
                            theme::pill_badge(ui, badge_txt, badge_fg, badge_bg);
                            if let Some(elapsed) = self.last_elapsed {
                                ui.label(
                                    RichText::new(format!("{:.1}s", elapsed.as_secs_f64()))
                                        .small()
                                        .color(TEXT_MUTED),
                                );
                            }
                            if ui.button("Inspect PlanGraph & Approve/Deny →").clicked() {
                                open_plan_tab = true;
                            }
                        });
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            theme::metric_card(
                                ui,
                                "Steps",
                                &report.steps_executed.to_string(),
                                ACCENT_BLUE,
                            );
                            theme::metric_card(
                                ui,
                                "Rollbacks",
                                &report.rollbacks_performed.to_string(),
                                if report.rollbacks_performed > 0 {
                                    ACCENT_AMBER
                                } else {
                                    ACCENT_GREEN
                                },
                            );
                            theme::metric_card(
                                ui,
                                "Replans",
                                &report.replans_applied.to_string(),
                                ACCENT_PURPLE,
                            );
                            theme::metric_card(
                                ui,
                                "Tokens",
                                &report.reasoning_ledger.total_tokens.to_string(),
                                ACCENT_CYAN,
                            );
                        });
                        if self.max_tokens_budget > 0 || self.max_cost_cents > 0 {
                            ui.add_space(6.0);
                            if self.max_tokens_budget > 0 {
                                let frac = (report.reasoning_ledger.total_tokens as f32
                                    / self.max_tokens_budget as f32)
                                    .clamp(0.0, 1.0);
                                ui.add(
                                    egui::ProgressBar::new(frac).text(format!(
                                        "Token budget: {} / {}",
                                        report.reasoning_ledger.total_tokens,
                                        self.max_tokens_budget
                                    )),
                                );
                            }
                            if self.max_cost_cents > 0 {
                                let cap_micros = u64::from(self.max_cost_cents) * 10_000;
                                let frac = (report.reasoning_ledger.total_cost_micros as f32
                                    / cap_micros as f32)
                                    .clamp(0.0, 1.0);
                                ui.add(
                                    egui::ProgressBar::new(frac).text(format!(
                                        "Cost budget: ${:.4} / ${:.2}",
                                        report.reasoning_ledger.total_cost_micros as f64
                                            / 1_000_000.0,
                                        f64::from(self.max_cost_cents) / 100.0
                                    )),
                                );
                            }
                        }

                        ui.add_space(8.0);
                        ui.separator();
                        ui.label(
                            RichText::new("Iterative Follow-Up (Same Branch)")
                                .strong()
                                .size(12.5)
                                .color(ACCENT_BLUE),
                        );
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.follow_up_input)
                                    .desired_width(380.0)
                                    .hint_text(
                                        "Refine on current branch (e.g. add edge-case unit test or simplify helper)…",
                                    ),
                            );
                            if ui
                                .add_enabled(
                                    !is_running && !self.follow_up_input.trim().is_empty(),
                                    egui::Button::new("↪ Run Follow-Up"),
                                )
                                .clicked()
                            {
                                trigger_follow_up = true;
                            }
                        });

                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if let Some(ref md) = self.pr_summary_markdown {
                                if ui.button("📋 Copy PR Summary Markdown").clicked() {
                                    copy_pr_md = Some(md.clone());
                                }
                            }
                            if ui.small_button("Refresh PR Summary").clicked() {
                                refresh_pr_clicked = true;
                            }
                        });
                        if let Some(ref md) = self.pr_summary_markdown {
                            egui::CollapsingHeader::new("Pull Request Summary (Markdown preview)")
                                .default_open(false)
                                .show(ui, |ui| {
                                    ui.monospace(RichText::new(md).small().color(TEXT_PRIMARY));
                                });
                        }
                        if !report.trace.is_empty() {
                            ui.add_space(6.0);
                            egui::CollapsingHeader::new(format!(
                                "Execution trace ({} events)",
                                report.trace.len()
                            ))
                            .default_open(true)
                            .show(ui, |ui| {
                                for entry in &report.trace {
                                    ui.monospace(
                                        RichText::new(format!(
                                            "[{}] {} — {}",
                                            entry.event,
                                            entry.node_id,
                                            truncate_text(&entry.detail, 120)
                                        ))
                                        .small(),
                                    );
                                }
                            });
                        }
                    });
                }
                if let Some(md) = copy_pr_md {
                    ui.ctx().copy_text(md);
                    self.last_status = "Copied PR Summary Markdown to clipboard.".into();
                }
                if refresh_pr_clicked {
                    let _ = self.refresh_pr_summary();
                }
                if trigger_follow_up {
                    if let Err(err) = self.start_follow_up_run() {
                        self.last_error = Some(err);
                    }
                }
            });

        StudioUiAction {
            completed_run,
            open_plan_tab,
            prefs_dirty,
            status_msg: Some(self.last_status.clone()),
            error_msg: self.last_error.clone(),
        }
    }
}

pub(crate) fn detect_default_test_command(repo_root: &Path) -> (&'static str, String) {
    if repo_root.join("Cargo.toml").exists() {
        return ("Rust (Cargo)", "cargo test".into());
    }
    if repo_root.join("go.mod").exists() {
        return ("Go", "go test ./...".into());
    }
    if repo_root.join("package.json").exists() {
        return ("Node.js", "npm test".into());
    }
    if repo_root.join("pytest.ini").exists() || repo_root.join("pyproject.toml").exists() {
        return ("Python", "pytest".into());
    }
    if let Ok(entries) = std::fs::read_dir(repo_root) {
        let has_py_unittest = entries.flatten().any(|e| {
            let name = e.file_name();
            let s = name.to_string_lossy();
            s.starts_with("test_") && s.ends_with(".py")
        });
        if has_py_unittest {
            return ("Python (unittest)", "python3 -B -m unittest".into());
        }
    }
    ("Generic Git", String::new())
}

pub(crate) fn detect_repo_summary(repo_root: &Path) -> RepoSummary {
    let is_git_repo = repo_root.join(".git").exists();
    let (project_kind, suggested_test_cmd) = detect_default_test_command(repo_root);
    if !is_git_repo {
        return RepoSummary {
            is_git_repo: false,
            branch: "-".into(),
            dirty_count: 0,
            project_kind,
            suggested_test_cmd,
        };
    }

    let branch = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "HEAD".into());

    let dirty_count = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count()
        })
        .unwrap_or(0);

    RepoSummary {
        is_git_repo: true,
        branch,
        dirty_count,
        project_kind,
        suggested_test_cmd,
    }
}

fn live_event_color(event: &str) -> Color32 {
    match event {
        "verified" | "plan_ready" => ACCENT_GREEN,
        "paused_hitl" => ACCENT_AMBER,
        "failed" | "halted" | "cancelled" | "cancel_requested" | "sensor_degraded" => ACCENT_RED,
        "replanned" | "rolled_back" | "world_drift" => ACCENT_PURPLE,
        _ => ACCENT_CYAN,
    }
}

/// Computes out-of-repo default `(plan_state.json, memory.json)` paths inside `temp_dir()/omega-studio/`
/// so GUI runs never dirty the target repository's working tree.
pub(crate) fn default_artifact_paths_for_repo(repo_root: &Path) -> (PathBuf, PathBuf) {
    let raw_name = repo_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("repo");
    let sanitized: String = raw_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dir = std::env::temp_dir()
        .join("omega-studio")
        .join(if sanitized.is_empty() {
            "repo".into()
        } else {
            sanitized
        });
    (dir.join("plan_state.json"), dir.join("memory.json"))
}

fn short_outcome(outcome: &PlanRunOutcome) -> &'static str {
    match outcome {
        PlanRunOutcome::Completed => "Completed",
        PlanRunOutcome::PausedForHitl { .. } => "Paused for HITL Approval",
        PlanRunOutcome::Halted { .. } => "Halted by Policy",
        PlanRunOutcome::Failed { .. } => "Failed",
    }
}

fn outcome_badge(outcome: &PlanRunOutcome) -> (&'static str, Color32, Color32) {
    match outcome {
        PlanRunOutcome::Completed => ("COMPLETED", ACCENT_GREEN, Color32::from_rgb(20, 48, 34)),
        PlanRunOutcome::PausedForHitl { .. } => {
            ("HITL APPROVAL", ACCENT_AMBER, Color32::from_rgb(56, 42, 16))
        }
        PlanRunOutcome::Halted { .. } => ("HALTED", ACCENT_RED, Color32::from_rgb(60, 22, 24)),
        PlanRunOutcome::Failed { .. } => ("FAILED", ACCENT_RED, Color32::from_rgb(60, 22, 24)),
    }
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use omega_cognitive_kernel::agent::LlmApiProtocol;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .expect("spawn git");
        assert!(status.success(), "git {args:?} failed");
    }

    #[test]
    fn detects_project_test_commands_and_places_state_outside_repo() {
        let tmp = make_temp_dir("omega-studio-detect");
        let rust_dir = tmp.join("my_rust_app");
        let py_dir = tmp.join("my_py_app");
        let node_dir = tmp.join("my_node_app");
        let go_dir = tmp.join("my_go_app");
        for d in [&rust_dir, &py_dir, &node_dir, &go_dir] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(rust_dir.join("Cargo.toml"), "[package]\nname=\"x\"\n").unwrap();
        fs::write(py_dir.join("test_math.py"), "import unittest\n").unwrap();
        fs::write(node_dir.join("package.json"), "{}").unwrap();
        fs::write(go_dir.join("go.mod"), "module x\n").unwrap();

        assert_eq!(detect_default_test_command(&rust_dir).1, "cargo test");
        assert_eq!(
            detect_default_test_command(&py_dir).1,
            "python3 -B -m unittest"
        );
        assert_eq!(detect_default_test_command(&node_dir).1, "npm test");
        assert_eq!(detect_default_test_command(&go_dir).1, "go test ./...");

        let (state_p, mem_p) = default_artifact_paths_for_repo(&rust_dir);
        assert!(!state_p.starts_with(&rust_dir));
        assert!(!mem_p.starts_with(&rust_dir));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn studio_presets_and_validation_enforce_protocols_fail_closed() {
        let tmp = make_temp_dir("omega-studio-presets");
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git_ok(&repo, &["init", "-q"]);

        let mut studio = StudioPanelState::default();
        // Empty repo fails closed.
        assert!(studio.build_goal_request().is_err());

        studio.set_repo_path(&repo);
        studio.objective = "Fix failing test".into();
        studio.test_cmd = "cargo test".into();

        studio.apply_preset(ProviderPreset::Anthropic);
        let (_, _, ant_opts) = studio.build_goal_request().expect("anthropic request");
        assert_eq!(
            ant_opts.base.llm.as_ref().unwrap().protocol,
            LlmApiProtocol::AnthropicMessages
        );

        studio.apply_preset(ProviderPreset::Gemini);
        let (_, _, gem_opts) = studio.build_goal_request().expect("gemini request");
        assert_eq!(
            gem_opts.base.llm.as_ref().unwrap().protocol,
            LlmApiProtocol::GoogleGemini
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn studio_background_worker_runs_goal_fix_and_returns_hitl_report() {
        let tmp = make_temp_dir("omega-studio-bg");
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join(".gitignore"), "__pycache__/\n*.pyc\n").unwrap();
        fs::write(repo.join("calc.py"), "def add_one(x):\n    return x + 2\n").unwrap();
        fs::write(
            repo.join("test_calc.py"),
            "import unittest\nfrom calc import add_one\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add_one(3), 4)\n\nif __name__ == '__main__':\n    unittest.main()\n",
        )
        .unwrap();
        git_ok(&repo, &["init", "-q"]);
        git_ok(&repo, &["config", "user.email", "studio@example.com"]);
        git_ok(&repo, &["config", "user.name", "Omega Studio"]);
        git_ok(&repo, &["add", "."]);
        git_ok(&repo, &["commit", "-q", "-m", "initial buggy repo"]);

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let completion = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": serde_json::json!({
                        "summary": "Fix add_one",
                        "patches": [{
                            "relative_path": "calc.py",
                            "search": "return x + 2",
                            "replace": "return x + 1"
                        }]
                    }).to_string()
                }
            }],
            "usage": {"prompt_tokens": 80, "completion_tokens": 40, "total_tokens": 120}
        })
        .to_string();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{completion}",
                completion.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        });

        let mut studio = StudioPanelState::default();
        studio.set_repo_path(&repo);
        studio.objective = "Fix add_one off-by-one bug".into();
        studio.test_cmd = "python3 -B -m unittest test_calc.py".into();
        studio.base_url = format!("http://{addr}/v1");
        studio.model = "mock-studio".into();
        studio.include_git_push = true;
        studio.auto_commit_verified = true;
        studio.use_memory = false;

        studio
            .start_background_run()
            .expect("launch background job");
        assert!(studio.is_running());

        let deadline = Instant::now() + Duration::from_secs(15);
        let completed = loop {
            if let Some(done) = studio.poll_job() {
                break done;
            }
            assert!(Instant::now() < deadline, "background job timed out");
            thread::sleep(Duration::from_millis(25));
        };
        server.join().expect("server");

        assert!(!studio.is_running());
        assert!(matches!(
            completed.2.outcome,
            PlanRunOutcome::PausedForHitl { ref node_id, .. } if node_id == "git_push"
        ));
        assert!(fs::read_to_string(repo.join("calc.py"))
            .unwrap()
            .contains("return x + 1"));
        // Verify Studio streamed live progress events and isolated onto an `omega/fix-*` branch.
        assert!(studio.live_log.iter().any(|e| e.event == "planning"));
        assert!(studio.live_log.iter().any(|e| e.event == "plan_ready"));
        assert!(studio.live_log.iter().any(|e| e.event == "node_started"));
        assert!(studio.live_log.iter().any(|e| e.event == "paused_hitl"));
        assert!(studio
            .repo_summary
            .as_ref()
            .is_some_and(|s| s.branch.starts_with("omega/fix-")));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn studio_cancel_kill_switch_halts_background_run_fail_closed() {
        let tmp = make_temp_dir("omega-studio-cancel");
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(repo.join(".gitignore"), "__pycache__/\n*.pyc\n").unwrap();
        fs::write(repo.join("calc.py"), "def add_one(x):\n    return x + 2\n").unwrap();
        fs::write(
            repo.join("test_calc.py"),
            "import unittest\nfrom calc import add_one\n\nclass T(unittest.TestCase):\n    def test_add(self):\n        self.assertEqual(add_one(3), 4)\n\nif __name__ == '__main__':\n    unittest.main()\n",
        )
        .unwrap();
        git_ok(&repo, &["init", "-q"]);
        git_ok(&repo, &["config", "user.email", "studio@example.com"]);
        git_ok(&repo, &["config", "user.name", "Omega Studio"]);
        git_ok(&repo, &["add", "."]);
        git_ok(&repo, &["commit", "-q", "-m", "initial buggy repo"]);

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("addr");
        let completion = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": serde_json::json!({
                        "summary": "Fix add_one",
                        "patches": [{
                            "relative_path": "calc.py",
                            "search": "return x + 2",
                            "replace": "return x + 1"
                        }]
                    }).to_string()
                }
            }],
            "usage": {"prompt_tokens": 20, "completion_tokens": 20, "total_tokens": 40}
        })
        .to_string();

        // Delay response slightly so Studio can trigger Cancel / KillSwitch while worker is in-flight.
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            thread::sleep(Duration::from_millis(250));
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{completion}",
                completion.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        });

        let mut studio = StudioPanelState::default();
        studio.set_repo_path(&repo);
        studio.objective = "Fix add_one".into();
        studio.test_cmd = "python3 -B -m unittest test_calc.py".into();
        studio.base_url = format!("http://{addr}/v1");
        studio.model = "mock-slow".into();
        studio.use_memory = false;

        studio.start_background_run().expect("start slow job");
        // Wait until the worker reaches the planning stage, then trip KillSwitch.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut cancelled = false;
        while studio.is_running() && Instant::now() < deadline {
            let _ = studio.poll_job();
            if !cancelled && studio.live_log.iter().any(|e| e.event == "planning") {
                assert!(studio.cancel_active_run());
                assert!(!studio.cancel_active_run(), "second cancel must be no-op");
                cancelled = true;
            }
            thread::sleep(Duration::from_millis(15));
        }
        server.join().expect("server");

        assert!(cancelled, "expected to trip KillSwitch during planning");
        assert!(!studio.is_running());
        assert!(studio
            .last_error
            .as_deref()
            .unwrap_or_default()
            .contains("cancelled by operator KillSwitch"));
        // Original buggy file must remain untouched!
        assert!(fs::read_to_string(repo.join("calc.py"))
            .unwrap()
            .contains("return x + 2"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn studio_session_key_and_keyring_enforce_precedence_isolation_and_no_disk_leaks() {
        use crate::keyring_store::test_support::MockSecretVault;

        let tmp = make_temp_dir("omega-studio-keyring");
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git_ok(&repo, &["init", "-q"]);

        let vault = MockSecretVault::new();
        let mut studio = StudioPanelState::default().with_secret_vault(vault.clone());
        studio.set_repo_path(&repo);
        studio.objective = "Fix bug".into();
        studio.test_cmd = "cargo test".into();

        // 1. Custom provider: save key to OS Keyring -> plaintext session buffer cleared,
        //    status becomes Saved, and build_goal_request injects the keyring secret.
        studio.apply_preset(ProviderPreset::CustomOpenAi);
        studio.api_key_env = "OMEGA_TEST_NONEXISTENT_KEY_ENV".into();
        studio.session_api_key = "sk-keyring-custom-123".into();
        studio
            .save_session_key_to_keyring()
            .expect("save to mock keyring");
        assert!(
            studio.session_api_key.is_empty(),
            "plaintext UI buffer must be wiped after saving to OS keyring"
        );
        assert_eq!(studio.keyring_status, KeyringSlotState::Saved);

        let (_, _, custom_opts) = studio.build_goal_request().expect("custom goal request");
        assert_eq!(
            custom_opts
                .base
                .llm
                .as_ref()
                .and_then(|l| l.api_key.as_deref()),
            Some("sk-keyring-custom-123")
        );

        // 2. Session memory key overrides OS Keyring without modifying vault.
        studio.session_api_key = "sk-session-override-456".into();
        let (_, _, override_opts) = studio.build_goal_request().expect("override goal request");
        assert_eq!(
            override_opts
                .base
                .llm
                .as_ref()
                .and_then(|l| l.api_key.as_deref()),
            Some("sk-session-override-456")
        );

        // 3. Exported preferences MUST NEVER contain the session or keyring secret.
        let exported = studio.export_prefs(&crate::prefs::StudioPrefs::default());
        let json = serde_json::to_string(&exported).expect("serialize prefs");
        assert!(!json.contains("sk-keyring-custom-123"));
        assert!(!json.contains("sk-session-override-456"));

        // 4. Provider isolation: switching to OpenAI does NOT inherit Custom's keyring slot.
        studio.apply_preset(ProviderPreset::OpenAi);
        assert!(studio.session_api_key.is_empty());
        assert_eq!(studio.keyring_status, KeyringSlotState::NotSaved);
        assert_eq!(studio.resolve_direct_api_key().unwrap(), None);

        // 5. Switch back to Custom with same env slot -> Saved detected automatically, then delete.
        studio.apply_preset(ProviderPreset::CustomOpenAi);
        studio.api_key_env = "OMEGA_TEST_NONEXISTENT_KEY_ENV".into();
        studio.sync_keyring_for_current_provider();
        assert_eq!(studio.keyring_status, KeyringSlotState::Saved);
        assert!(studio.delete_current_keyring_entry().unwrap());
        assert_eq!(studio.keyring_status, KeyringSlotState::NotSaved);
        assert_eq!(studio.resolve_direct_api_key().unwrap(), None);

        // 6. Unavailable OS keyring degrades gracefully while session memory still works.
        let broken_vault = MockSecretVault::unavailable("no dbus session");
        let mut fallback_studio = StudioPanelState::default().with_secret_vault(broken_vault);
        fallback_studio.set_repo_path(&repo);
        fallback_studio.objective = "Fix bug".into();
        fallback_studio.test_cmd = "cargo test".into();
        fallback_studio.apply_preset(ProviderPreset::Anthropic);
        assert!(matches!(
            fallback_studio.keyring_status,
            KeyringSlotState::Unavailable(_)
        ));
        fallback_studio.session_api_key = "sk-ant-memory-only".into();
        let (_, _, ant_opts) = fallback_studio
            .build_goal_request()
            .expect("session key works without keyring");
        assert_eq!(
            ant_opts
                .base
                .llm
                .as_ref()
                .and_then(|l| l.api_key.as_deref()),
            Some("sk-ant-memory-only")
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn studio_phase2_init_git_follow_up_budget_and_pr_summary() {
        let tmp = make_temp_dir("omega-studio-p2");
        let raw_dir = tmp.join("raw-project");
        fs::create_dir_all(raw_dir.join("svc")).unwrap();
        fs::write(
            raw_dir.join("svc").join("app.py"),
            "def ok():\n    return 1\n",
        )
        .unwrap();

        let mut studio = StudioPanelState::default();
        studio.set_repo_path(&raw_dir);
        assert!(studio.repo_summary.as_ref().is_some_and(|s| !s.is_git_repo));

        // 1. One-click Init Git Repo converts raw directory into a Git repo ready for rollback.
        let branch = studio
            .init_git_repo_from_studio()
            .expect("init git repo from studio");
        assert!(!branch.is_empty());
        assert!(studio.repo_summary.as_ref().is_some_and(|s| s.is_git_repo));

        // 2. Budget & monorepo subdir flow into GoalFixOptions and follow-up stays on current branch.
        studio.objective = "Initial fix".into();
        studio.test_cmd = "pytest".into();
        studio.repo_subdir = "svc".into();
        studio.max_tokens_budget = 25_000;
        studio.max_cost_cents = 150;
        studio.create_isolated_branch = true;
        studio.follow_up_input = "Add negative input edge-case test".into();

        let (_, _, follow_opts) = studio
            .build_follow_up_request()
            .expect("build follow-up request");
        assert_eq!(follow_opts.objective, "Add negative input edge-case test");
        assert_eq!(follow_opts.create_branch, None);
        assert_eq!(follow_opts.repo_subdir.as_deref(), Some("svc"));
        assert_eq!(follow_opts.max_tokens, Some(25_000));
        assert_eq!(follow_opts.max_cost_micros, Some(1_500_000));
        assert!(follow_opts
            .follow_up_context
            .as_deref()
            .unwrap_or_default()
            .contains("Current branch:"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
