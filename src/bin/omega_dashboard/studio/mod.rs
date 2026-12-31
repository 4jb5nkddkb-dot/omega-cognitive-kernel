//! `Agent Studio` one-click repository bug-fix launcher (`v6.4` Phase 1).
//!
//! Lets operators select a local Git repository, auto-detect its test command,
//! pick a local or cloud LLM provider (`Ollama`, `OpenAI`, `Anthropic`, `Gemini`),
//! and run `omega-agent`'s bounded `--goal` loop on a background worker thread
//! without freezing the GUI.

use crate::keyring_store::{self, SecretVault};
use omega_cognitive_kernel::agent::{
    build_pr_summary_markdown, collect_follow_up_context, init_git_repository,
    resolve_cli_llm_options, run_repo_fix_goal_with_hooks, AutonomyLevel, GoalFixOptions,
    PlanExecutionTraceEntry, PlanRunReport, RepoFixOptions, RepoFixRunHooks, SandboxConfig,
    SandboxMode, DEFAULT_SANDBOX_DOCKER_IMAGE,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

mod helpers;
mod pr_modal;
#[cfg(test)]
mod tests;
mod ui;
mod v7_cascade;
mod v8_fleet;

#[cfg(test)]
pub(crate) use helpers::detect_default_test_command;
pub(crate) use helpers::{default_artifact_paths_for_repo, detect_repo_summary};
use helpers::{short_outcome, truncate_text};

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

/// Hard byte cap retained in the rolling live LLM token stream console (`16 KiB`).
const MAX_LIVE_TOKEN_STREAM_BYTES: usize = 16 * 1024;

pub(crate) struct StudioJob {
    pub started_at: Instant,
    pub goal_preview: String,
    pub cancel_requested: bool,
    cancel_flag: Arc<AtomicBool>,
    progress_rx: Receiver<PlanExecutionTraceEntry>,
    token_rx: Receiver<String>,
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
    pub sandbox_mode: SandboxMode,
    pub sandbox_image: String,
    pub mcp_panel: crate::mcp_panel::McpPanelState,
    pub v7_cascade: v7_cascade::V7CascadeState,
    pub v8_fleet: v8_fleet::V8FleetPanelState,
    pub follow_up_input: String,
    pub pr_summary_markdown: Option<String>,
    pub pr_modal: pr_modal::PrCreateModalState,
    pub active_job: Option<StudioJob>,
    pub live_log: Vec<PlanExecutionTraceEntry>,
    pub live_token_stream: String,
    pub live_stream_chunks: usize,
    pub live_tokens_reported: u64,
    pub live_cost_micros_reported: u64,
    pub live_phase: String,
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
            sandbox_mode: SandboxMode::Host,
            sandbox_image: DEFAULT_SANDBOX_DOCKER_IMAGE.to_string(),
            mcp_panel: crate::mcp_panel::McpPanelState::default(),
            v7_cascade: v7_cascade::V7CascadeState::default(),
            v8_fleet: v8_fleet::V8FleetPanelState::default(),
            follow_up_input: String::new(),
            pr_summary_markdown: None,
            pr_modal: pr_modal::PrCreateModalState::default(),
            active_job: None,
            live_log: Vec::new(),
            live_token_stream: String::new(),
            live_stream_chunks: 0,
            live_tokens_reported: 0,
            live_cost_micros_reported: 0,
            live_phase: "idle".into(),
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
        if let Ok(mode) = SandboxMode::parse(&prefs.sandbox_mode) {
            self.sandbox_mode = mode;
        }
        if !prefs.sandbox_image.trim().is_empty() {
            self.sandbox_image = prefs.sandbox_image.trim().to_string();
        }
        self.mcp_panel.apply_prefs(&prefs.mcp_servers);
        self.v7_cascade.apply_prefs(prefs);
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
        out.sandbox_mode = self.sandbox_mode.as_str().to_string();
        out.sandbox_image = self.sandbox_image.trim().to_string();
        out.mcp_servers = self.mcp_panel.export_prefs();
        self.v7_cascade.export_prefs(&mut out);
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
        if summary.is_git_repo {
            self.v7_cascade.refresh_ecosystem_badge(path);
        } else {
            self.v7_cascade.ecosystem_badge = None;
        }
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

        let sandbox_cfg = SandboxConfig::with_mode(self.sandbox_mode).with_docker_image(
            if self.sandbox_image.trim().is_empty() {
                DEFAULT_SANDBOX_DOCKER_IMAGE.to_string()
            } else {
                self.sandbox_image.trim().to_string()
            },
        );
        sandbox_cfg
            .validate()
            .map_err(|e| format!("Invalid sandbox configuration: {e}"))?;

        let fast_tier = self.v7_cascade.build_fast_tier(self.allow_insecure_http)?;
        let llm = llm.map(|mut primary| {
            primary.fast_tier = fast_tier;
            primary
        });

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
                    sandbox: sandbox_cfg,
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
        let (token_tx, token_rx) = mpsc::channel::<String>();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel_flag);
        let started_at = Instant::now();
        let goal_preview = opts.objective.clone();

        self.live_log.clear();
        self.live_token_stream.clear();
        self.live_stream_chunks = 0;
        self.live_tokens_reported = 0;
        self.live_cost_micros_reported = 0;
        self.live_phase = "starting".into();
        self.push_live_entry(PlanExecutionTraceEntry {
            node_id: "studio".into(),
            event: "started".into(),
            detail: format!("launching {label} on {}", repo_root.display()),
        });

        let exec_mode = self.v7_cascade.execution_mode;
        let max_turns = self.v7_cascade.react_max_turns;
        let mr_visual_slot = Arc::clone(&self.v7_cascade.last_multi_role);

        thread::spawn(move || {
            let run_start = Instant::now();
            let hooks = RepoFixRunHooks {
                cancel_flag: Some(worker_cancel),
                on_progress: Some(Arc::new(move |entry| {
                    let _ = prog_tx.send(entry.clone());
                })),
                on_token: Some(Arc::new(move |delta| {
                    let _ = token_tx.send(delta.to_string());
                })),
            };
            let result = match exec_mode {
                v7_cascade::StudioExecutionMode::PlanGraph => {
                    run_repo_fix_goal_with_hooks(&repo_root, &state_path, &opts, &hooks)
                        .map_err(|e| format!("{e}"))
                }
                v7_cascade::StudioExecutionMode::ReactMultiTurn => {
                    v7_cascade::run_react_as_plan_report(&repo_root, &opts, max_turns, &hooks)
                }
                v7_cascade::StudioExecutionMode::MultiRoleAudited => {
                    v7_cascade::run_multi_role_as_plan_report(
                        &repo_root,
                        &opts,
                        max_turns,
                        &hooks,
                        &mr_visual_slot,
                    )
                }
            };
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
            token_rx,
            rx,
        });
    }

    /// Appends a streamed LLM token delta into the bounded UTF-8 rolling tail buffer.
    pub(crate) fn push_live_token_chunk(&mut self, chunk: &str) {
        if chunk.is_empty() {
            return;
        }
        self.live_stream_chunks = self.live_stream_chunks.saturating_add(1);
        self.live_token_stream.push_str(chunk);
        if self.live_token_stream.len() > MAX_LIVE_TOKEN_STREAM_BYTES {
            let mut cut = self.live_token_stream.len() - MAX_LIVE_TOKEN_STREAM_BYTES;
            while cut < self.live_token_stream.len()
                && !self.live_token_stream.is_char_boundary(cut)
            {
                cut += 1;
            }
            self.live_token_stream.drain(..cut);
        }
    }

    /// Extracts active phase and live token/cost usage counters from structured trace events.
    pub(crate) fn ingest_live_progress_telemetry(&mut self, ev: &PlanExecutionTraceEntry) {
        if ev.node_id == "budget" && ev.event == "usage" {
            for part in ev.detail.split(',') {
                let trimmed = part.trim();
                if let Some(toks) = trimmed.strip_prefix("tokens=") {
                    if let Ok(parsed) = toks.trim().parse::<u64>() {
                        self.live_tokens_reported = parsed;
                    }
                } else if let Some(cost_s) = trimmed.strip_prefix("cost=$") {
                    if let Ok(dollars) = cost_s.trim().parse::<f64>() {
                        if dollars.is_finite() && dollars >= 0.0 {
                            self.live_cost_micros_reported = (dollars * 1_000_000.0).round() as u64;
                        }
                    }
                }
            }
        } else {
            self.live_phase = format!("{}:{}", ev.node_id, ev.event);
        }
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
        // Drain newly streamed progress events and LLM token deltas so the HUD stays real-time.
        let mut drained = Vec::new();
        let mut token_chunks = Vec::new();
        if let Some(ref job) = self.active_job {
            while let Ok(ev) = job.progress_rx.try_recv() {
                drained.push(ev);
            }
            while let Ok(chunk) = job.token_rx.try_recv() {
                token_chunks.push(chunk);
            }
        }
        for chunk in token_chunks {
            self.push_live_token_chunk(&chunk);
        }
        for ev in drained {
            self.ingest_live_progress_telemetry(&ev);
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
                    self.live_phase = "disconnected".into();
                    self.last_error = Some("Background worker thread exited unexpectedly.".into());
                    self.last_status = "Run failed (worker disconnected).".into();
                    return None;
                }
            }
        };

        // Drain any final progress entries & token deltas emitted just before completion.
        if let Some(job) = self.active_job.take() {
            while let Ok(ev) = job.progress_rx.try_recv() {
                self.ingest_live_progress_telemetry(&ev);
                self.push_live_entry(ev);
            }
            while let Ok(chunk) = job.token_rx.try_recv() {
                self.push_live_token_chunk(&chunk);
            }
        }
        let done = finished?;
        self.last_elapsed = Some(done.elapsed);
        self.refresh_repo_summary();

        match done.result {
            Ok(report) => {
                self.last_error = None;
                self.live_tokens_reported = report.reasoning_ledger.total_tokens;
                self.live_cost_micros_reported = report.reasoning_ledger.total_cost_micros;
                self.live_phase = short_outcome(&report.outcome).to_string();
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
                self.live_phase = "failed".into();
                self.last_error = Some(err);
                self.last_status = format!("Run failed after {:.1}s.", done.elapsed.as_secs_f64());
                None
            }
        }
    }
}
