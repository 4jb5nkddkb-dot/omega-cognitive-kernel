//! Non-secret UI preferences persistence for `omega-dashboard` (`v6.4` Phase 3).
//!
//! Stores strictly non-secret operator convenience fields (recent repo paths,
//! selected provider preset, model name, sanitized base URL, env-var *name*,
//! and last artifact paths). Never persists API key values, tokens, URL query
//! parameters, or URL userinfo credentials.

use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_RECENT_REPOS: usize = 8;
const MAX_MCP_SERVERS: usize = 16;
const MAX_PREFS_FILE_BYTES: u64 = 64 * 1024;
static PREFS_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Non-secret persisted configuration for a single MCP server in `Agent Studio`.
///
/// Bearer token values are NEVER stored here — they live exclusively in OS Keyring
/// or session memory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct McpServerPref {
    #[serde(default)]
    pub server_name: String,
    #[serde(default)]
    pub enabled: bool,
    /// `"stdio"` or `"http"`.
    #[serde(default = "default_mcp_transport")]
    pub transport: String,
    #[serde(default)]
    pub stdio_command: String,
    #[serde(default)]
    pub stdio_args: String,
    #[serde(default)]
    pub http_url: String,
    #[serde(default)]
    pub bearer_env_name: String,
    #[serde(default)]
    pub allow_read_tools: Vec<String>,
    #[serde(default)]
    pub deny_tools: Vec<String>,
    #[serde(default)]
    pub trust_read_only_hint: bool,
    #[serde(default)]
    pub allow_insecure_http: bool,
}

fn default_mcp_transport() -> String {
    "stdio".into()
}

impl Default for McpServerPref {
    fn default() -> Self {
        Self {
            server_name: "docs".into(),
            enabled: true,
            transport: default_mcp_transport(),
            stdio_command: String::new(),
            stdio_args: String::new(),
            http_url: String::new(),
            bearer_env_name: String::new(),
            allow_read_tools: Vec::new(),
            deny_tools: Vec::new(),
            trust_read_only_hint: false,
            allow_insecure_http: false,
        }
    }
}

impl McpServerPref {
    pub(crate) fn sanitized(&self) -> Self {
        let transport = if self.transport.trim().eq_ignore_ascii_case("http") {
            "http".to_string()
        } else {
            "stdio".to_string()
        };
        Self {
            server_name: self.server_name.trim().chars().take(64).collect(),
            enabled: self.enabled,
            transport,
            stdio_command: self.stdio_command.trim().to_string(),
            stdio_args: self.stdio_args.trim().to_string(),
            http_url: sanitize_base_url(&self.http_url),
            bearer_env_name: sanitize_env_var_name(&self.bearer_env_name),
            allow_read_tools: self
                .allow_read_tools
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(128)
                .collect(),
            deny_tools: self
                .deny_tools
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(128)
                .collect(),
            trust_read_only_hint: self.trust_read_only_hint,
            allow_insecure_http: self.allow_insecure_http,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StudioPrefs {
    /// Most recently used Git repository paths (newest first, max 8).
    #[serde(default)]
    pub recent_repos: Vec<String>,
    /// Selected provider preset key (`ollama`, `openai`, `anthropic`, `gemini`, `custom`).
    #[serde(default)]
    pub provider_preset: String,
    /// Last model identifier (e.g., `qwen2.5-coder:7b`, `gpt-4o`, `claude-sonnet-4-5`).
    #[serde(default)]
    pub model: String,
    /// Last sanitized base URL (userinfo and query string stripped).
    #[serde(default)]
    pub base_url: String,
    /// Environment variable *name* holding the API key (never the secret value itself).
    #[serde(default)]
    pub api_key_env_name: String,
    /// Last autonomy level (`l0`, `l1`, `l2`, `l3`).
    #[serde(default)]
    pub autonomy_level: String,
    /// Last PlanGraph state JSON path.
    #[serde(default)]
    pub last_state_path: String,
    /// Last HybridMemoryStore JSON path.
    #[serde(default)]
    pub last_memory_path: String,
    /// Non-secret MCP server configurations attached to `Agent Studio`.
    #[serde(default)]
    pub mcp_servers: Vec<McpServerPref>,
    /// Selected execution sandbox mode (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    #[serde(default)]
    pub sandbox_mode: String,
    /// Non-secret Docker image reference used when Docker sandbox is selected.
    #[serde(default)]
    pub sandbox_image: String,
    /// Execution engine mode (`plan_graph` or `react`).
    #[serde(default)]
    pub execution_mode: String,
    /// Max multi-turn iterations for ReAct mode (`0` means default `8`).
    #[serde(default)]
    pub react_max_turns: usize,
    /// Enable Dual-Model Cascade (local/fast model -> strong Planner escalation).
    #[serde(default)]
    pub cascade_enabled: bool,
    /// Sanitized fast-tier base URL (userinfo and query stripped; never stores secrets).
    #[serde(default)]
    pub fast_base_url: String,
    /// Fast-tier model name (e.g., `qwen2.5-coder:7b`).
    #[serde(default)]
    pub fast_model: String,
}

impl StudioPrefs {
    /// Returns the OS-appropriate non-secret preferences file path without requiring
    /// any extra crate dependencies.
    pub(crate) fn default_path() -> PathBuf {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed)
                    .join("omega-studio")
                    .join("prefs.json");
            }
        }
        #[cfg(windows)]
        if let Ok(appdata) = std::env::var("APPDATA") {
            let trimmed = appdata.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed)
                    .join("omega-studio")
                    .join("prefs.json");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed)
                    .join(".config")
                    .join("omega-studio")
                    .join("prefs.json");
            }
        }
        std::env::temp_dir().join("omega-studio").join("prefs.json")
    }

    pub(crate) fn push_recent_repo(&mut self, repo_path: &str) {
        let trimmed = repo_path.trim();
        if trimmed.is_empty() {
            return;
        }
        self.recent_repos.retain(|p| p != trimmed);
        self.recent_repos.insert(0, trimmed.to_string());
        self.recent_repos.truncate(MAX_RECENT_REPOS);
    }

    /// Sanitizes every field before serialization so credentials can never be written to disk.
    pub(crate) fn sanitized(&self) -> Self {
        let mut out = self.clone();
        out.base_url = sanitize_base_url(&self.base_url);
        out.fast_base_url = sanitize_base_url(&self.fast_base_url);
        out.fast_model = self.fast_model.trim().chars().take(128).collect();
        out.api_key_env_name = sanitize_env_var_name(&self.api_key_env_name);
        out.recent_repos.truncate(MAX_RECENT_REPOS);
        out.mcp_servers = self
            .mcp_servers
            .iter()
            .map(McpServerPref::sanitized)
            .filter(|s| !s.server_name.is_empty())
            .take(MAX_MCP_SERVERS)
            .collect();
        out
    }

    /// Loads preferences from `path`, returning `Default` on missing/corrupt files fail-safely.
    pub(crate) fn load_from(path: &Path) -> Self {
        let file = match File::open(path) {
            Ok(f) => f,
            Err(err) if err.kind() == ErrorKind::NotFound => return Self::default(),
            Err(_) => return Self::default(),
        };
        let mut buf = Vec::new();
        if file
            .take(MAX_PREFS_FILE_BYTES + 1)
            .read_to_end(&mut buf)
            .is_err()
        {
            return Self::default();
        }
        if buf.len() as u64 > MAX_PREFS_FILE_BYTES {
            return Self::default();
        }
        serde_json::from_slice::<Self>(&buf)
            .map(|p| p.sanitized())
            .unwrap_or_default()
    }

    /// Atomically saves sanitized non-secret preferences to `path`.
    pub(crate) fn save_to(&self, path: &Path) -> Result<(), String> {
        let clean = self.sanitized();
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)
            .map_err(|e| format!("create prefs dir '{}': {e}", parent.display()))?;

        let payload = serde_json::to_vec_pretty(&clean)
            .map_err(|e| format!("serialize studio prefs: {e}"))?;
        let seq = PREFS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(".prefs.json.tmp.{}.{seq}", std::process::id()));

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        let mut file = opts
            .open(&tmp_path)
            .map_err(|e| format!("create temp prefs file: {e}"))?;
        if let Err(err) = file
            .write_all(&payload)
            .and_then(|()| file.flush())
            .and_then(|()| file.sync_all())
        {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("write temp prefs file: {err}"));
        }
        drop(file);

        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("replace prefs file '{}': {err}", path.display()));
        }
        Ok(())
    }

    pub(crate) fn delete_file(path: &Path) -> Result<(), String> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("remove prefs file '{}': {err}", path.display())),
        }
    }
}

/// Strips any embedded `user:pass@` userinfo, `?query`, and `#fragment` from a URL
/// so accidentally pasted tokens or query keys are never written to preferences.
pub(crate) fn sanitize_base_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let without_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed).trim();

    if let Some((scheme, rest)) = without_query.split_once("://") {
        let authority_end = rest.find('/').unwrap_or(rest.len());
        let (authority, path_part) = rest.split_at(authority_end);
        let clean_authority = authority.rsplit('@').next().unwrap_or(authority);
        format!("{scheme}://{clean_authority}{path_part}")
    } else {
        without_query.to_string()
    }
}

/// Accepts only valid POSIX environment variable identifiers (e.g., `OPENAI_API_KEY`),
/// rejecting anything that looks like a pasted API key or token (`sk-...`, dashes, spaces).
pub(crate) fn sanitize_env_var_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return String::new();
    }
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return String::new();
    }
    if chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        trimmed.to_string()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_prefs_path(prefix: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "{prefix}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let path = dir.join("prefs.json");
        (dir, path)
    }

    #[test]
    fn prefs_round_trip_dedupes_recent_repos_and_strips_accidental_secrets() {
        let (dir, path) = temp_prefs_path("omega-gui-prefs");
        let mut prefs = StudioPrefs {
            provider_preset: "gemini".into(),
            model: "gemini-2.5-pro".into(),
            base_url: "https://user:supersecret@generativelanguage.googleapis.com/v1?key=AIzaSecret123#frag"
                .into(),
            api_key_env_name: "sk-live-secret-should-be-dropped".into(),
            autonomy_level: "l2".into(),
            last_state_path: "/tmp/plan_state.json".into(),
            last_memory_path: "/tmp/memory.json".into(),
            ..Default::default()
        };
        for i in 0..10 {
            prefs.push_recent_repo(&format!("/repo/{i}"));
        }
        prefs.push_recent_repo("/repo/3"); // moves to front without duplicating

        prefs.save_to(&path).expect("save prefs");
        let raw_on_disk = fs::read_to_string(&path).expect("read raw prefs");
        assert!(!raw_on_disk.contains("supersecret"));
        assert!(!raw_on_disk.contains("AIzaSecret123"));
        assert!(!raw_on_disk.contains("sk-live-secret"));

        let loaded = StudioPrefs::load_from(&path);
        assert_eq!(
            loaded.base_url,
            "https://generativelanguage.googleapis.com/v1"
        );
        assert_eq!(loaded.api_key_env_name, "");
        assert_eq!(loaded.recent_repos.len(), MAX_RECENT_REPOS);
        assert_eq!(loaded.recent_repos[0], "/repo/3");
        assert_eq!(loaded.recent_repos[1], "/repo/9");

        // Valid env var names are preserved.
        let mut prefs2 = loaded;
        prefs2.api_key_env_name = "GEMINI_API_KEY".into();
        prefs2.save_to(&path).expect("save prefs2");
        assert_eq!(
            StudioPrefs::load_from(&path).api_key_env_name,
            "GEMINI_API_KEY"
        );

        StudioPrefs::delete_file(&path).expect("delete prefs");
        assert!(!path.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
