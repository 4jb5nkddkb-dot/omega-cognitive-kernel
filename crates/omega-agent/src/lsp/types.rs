//! Data models, allowlists, and hard DoS bounds for the `v9.0` Stdio LSP Semantic Bridge.

use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};

/// Maximum single LSP JSON-RPC payload size accepted (`2 MiB`).
pub const MAX_LSP_MESSAGE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum locations, symbols, or diagnostics returned per LSP query.
pub const MAX_LSP_RESULTS: usize = 64;
/// Default wall-clock timeout per LSP RPC roundtrip (`8 seconds`).
pub const DEFAULT_LSP_TIMEOUT_MS: u64 = 8_000;

/// Explicit executable allowlist for production LSP servers (never invoked via a shell).
pub const ALLOWED_LSP_SERVERS: &[&str] = &[
    "rust-analyzer",
    "basedpyright-langserver",
    "pyright-langserver",
    "pylsp",
    "typescript-language-server",
    "gopls",
    "clangd",
];

/// Minimal non-secret environment variables forwarded to spawned LSP server subprocesses.
/// Ambient LLM API keys, GitHub tokens, and cloud credentials are scrubbed via `env_clear()`.
pub const ALLOWED_LSP_ENV_VARS: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LANG",
    "LC_ALL",
    "TMPDIR",
    "TEMP",
    "TMP",
    "SYSTEMROOT",
    "WINDIR",
    "PATHEXT",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "VIRTUAL_ENV",
    "NODE_PATH",
    "GOPATH",
    "GOMODCACHE",
];

/// Primary repository programming language detected for LSP auto-selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LspLanguage {
    /// Rust (`Cargo.toml` / `rust-analyzer`).
    Rust,
    /// Python (`pyproject.toml` / `requirements.txt` / `pyright-langserver` / `pylsp`).
    Python,
    /// TypeScript or JavaScript (`tsconfig.json` / `package.json` / `typescript-language-server`).
    TypeScript,
    /// Go (`go.mod` / `gopls`).
    Go,
    /// C or C++ (`CMakeLists.txt` / `compile_commands.json` / `clangd`).
    Cpp,
    /// Generic / custom LSP language server.
    Generic,
}

impl LspLanguage {
    /// Returns the LSP `languageId` string expected by `textDocument/didOpen`.
    #[must_use]
    pub fn language_id(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::TypeScript => "typescript",
            Self::Go => "go",
            Self::Cpp => "cpp",
            Self::Generic => "plaintext",
        }
    }

    /// Infers an LSP `languageId` from a repository-relative file path extension.
    #[must_use]
    pub fn infer_language_id_for_path(relative_path: &str, fallback: Self) -> &'static str {
        let lower = relative_path.to_ascii_lowercase();
        if lower.ends_with(".rs") {
            "rust"
        } else if lower.ends_with(".py") || lower.ends_with(".pyi") {
            "python"
        } else if lower.ends_with(".ts") || lower.ends_with(".tsx") {
            "typescript"
        } else if lower.ends_with(".js") || lower.ends_with(".jsx") || lower.ends_with(".mjs") {
            "javascript"
        } else if lower.ends_with(".go") {
            "go"
        } else if lower.ends_with(".c") || lower.ends_with(".h") {
            "c"
        } else if lower.ends_with(".cc")
            || lower.ends_with(".cpp")
            || lower.ends_with(".cxx")
            || lower.ends_with(".hpp")
        {
            "cpp"
        } else {
            fallback.language_id()
        }
    }
}

/// Validated launch specification for a local stdio LSP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspServerSpec {
    /// Target programming language.
    pub language: LspLanguage,
    /// Direct executable name or path (never executed through a shell).
    pub program: String,
    /// Direct argument vector passed to `std::process::Command::args`.
    #[serde(default)]
    pub args: Vec<String>,
    /// Per-RPC wall-clock timeout in milliseconds (`500..=60_000`).
    #[serde(default = "default_lsp_timeout_ms")]
    pub timeout_ms: u64,
    /// Whether non-default allowlisted binaries (e.g. local test harnesses) are explicitly permitted.
    #[serde(default)]
    pub allow_custom_binary: bool,
}

fn default_lsp_timeout_ms() -> u64 {
    DEFAULT_LSP_TIMEOUT_MS
}

impl LspServerSpec {
    /// Constructs an [`LspServerSpec`] strictly validated against [`ALLOWED_LSP_SERVERS`].
    pub fn for_allowlisted(
        language: LspLanguage,
        program: impl Into<String>,
        args: Vec<String>,
    ) -> Result<Self> {
        let spec = Self {
            language,
            program: program.into(),
            args,
            timeout_ms: DEFAULT_LSP_TIMEOUT_MS,
            allow_custom_binary: false,
        };
        spec.validate()?;
        Ok(spec)
    }

    /// Constructs a custom [`LspServerSpec`] (e.g. for custom language servers or stdio test harnesses).
    /// Still enforces strict metacharacter, empty-string, and non-shell direct-argv validation.
    pub fn custom(
        language: LspLanguage,
        program: impl Into<String>,
        args: Vec<String>,
    ) -> Result<Self> {
        let spec = Self {
            language,
            program: program.into(),
            args,
            timeout_ms: DEFAULT_LSP_TIMEOUT_MS,
            allow_custom_binary: true,
        };
        spec.validate()?;
        Ok(spec)
    }

    /// Sets the per-RPC wall-clock timeout in milliseconds (clamped to `500..=60_000`).
    #[must_use]
    pub fn with_timeout_ms(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms.clamp(500, 60_000);
        self
    }

    /// Validates executable name, argument hygiene, and allowlist compliance fail-closed.
    pub fn validate(&self) -> Result<()> {
        validate_lsp_program(&self.program, self.allow_custom_binary)?;
        if self.args.len() > 32 {
            return Err(OmegaError::Config(
                "LSP server spec exceeds max 32 arguments".into(),
            ));
        }
        for arg in &self.args {
            if arg.contains('\0') || arg.contains('\r') || arg.contains('\n') {
                return Err(OmegaError::SandboxRejection(
                    "LSP server argument contains forbidden control characters".into(),
                ));
            }
        }
        Ok(())
    }
}

/// Validates an LSP server executable name or path against shell-injection tokens and allowlists.
pub fn validate_lsp_program(program: &str, allow_custom_binary: bool) -> Result<()> {
    let trimmed = program.trim();
    if trimmed.is_empty() {
        return Err(OmegaError::Config(
            "LSP server program must not be empty".into(),
        ));
    }
    if trimmed != program {
        return Err(OmegaError::SandboxRejection(
            "LSP server program must not have leading or trailing whitespace".into(),
        ));
    }
    for forbidden in [
        '\0', '\r', '\n', ';', '&', '|', '`', '$', '(', ')', '<', '>',
    ] {
        if program.contains(forbidden) {
            return Err(OmegaError::SandboxRejection(format!(
                "LSP server program contains forbidden shell metacharacter '{forbidden}'"
            )));
        }
    }
    let basename = std::path::Path::new(program)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(program);
    let normalized = basename.strip_suffix(".exe").unwrap_or(basename);
    if matches!(
        normalized,
        "sh" | "bash" | "zsh" | "dash" | "cmd" | "powershell" | "pwsh"
    ) {
        return Err(OmegaError::SandboxRejection(format!(
            "shell executable '{normalized}' is forbidden as an LSP server"
        )));
    }
    if !allow_custom_binary && !ALLOWED_LSP_SERVERS.contains(&normalized) {
        return Err(OmegaError::SandboxRejection(format!(
            "LSP server '{normalized}' is not in ALLOWED_LSP_SERVERS ({})",
            ALLOWED_LSP_SERVERS.join(", ")
        )));
    }
    Ok(())
}

/// Indicates whether a semantic query was served by a live LSP server or deterministic static fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LspSemanticBackend {
    /// Answered by a live stdio LSP 3.17 language server process.
    LspLive,
    /// Answered by Omega's zero-dependency static symbol index fallback (no LSP server installed).
    StaticFallback,
}

/// Host probe report returned by [`super::detect_lsp_server_for_repo`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspProbeReport {
    /// Canonical or normalized repository root probed.
    pub repo_root: String,
    /// Detected primary language for the repository.
    pub detected_language: Option<LspLanguage>,
    /// Candidate allowlisted LSP server executable name.
    pub server_program: Option<String>,
    /// Default launch arguments for the detected server.
    #[serde(default)]
    pub server_args: Vec<String>,
    /// Whether the candidate executable was found on `PATH`.
    pub server_available: bool,
    /// Resolved executable path on disk when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    /// Human-readable description of fallback behavior when unavailable.
    pub fallback_mode: String,
}

/// Zero-based LSP document position (`line`, UTF-16 `character` offset).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LspPosition {
    /// Zero-based line number.
    pub line: u32,
    /// Zero-based UTF-16 character offset.
    pub character: u32,
}

/// Zero-based LSP document range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LspRange {
    /// Inclusive start position.
    pub start: LspPosition,
    /// Exclusive end position.
    pub end: LspPosition,
}

/// Repository-confined semantic location returned by `goto_definition` or `find_references`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspLocation {
    /// Repository-relative POSIX-normalized path (guaranteed inside `repo_root`).
    pub relative_path: String,
    /// Zero-based LSP range in the target document.
    pub range: LspRange,
    /// Optional single-line source snippet at `range.start.line`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// Semantic symbol entry returned by `textDocument/documentSymbol`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDocumentSymbol {
    /// Symbol name.
    pub name: String,
    /// Human-readable LSP SymbolKind label (`function`, `struct`, `class`, `method`, etc.).
    pub kind: String,
    /// Repository-relative path containing this symbol.
    pub relative_path: String,
    /// Zero-based LSP range of the symbol declaration.
    pub range: LspRange,
    /// Optional signature or detail string provided by the LSP server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Semantic diagnostic entry returned by pull (`textDocument/diagnostic`) or push (`publishDiagnostics`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspDiagnosticItem {
    /// Repository-relative path containing this diagnostic.
    pub relative_path: String,
    /// Severity label (`error`, `warning`, `information`, `hint`).
    pub severity: String,
    /// Diagnostic message text.
    pub message: String,
    /// Optional compiler/linter diagnostic code (e.g. `E0425`, `reportUndefinedVariable`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Zero-based LSP range of the diagnostic.
    pub range: LspRange,
}

/// Maximum number of distinct files a single atomic `textDocument/rename` may modify.
pub const MAX_LSP_RENAME_FILES: usize = 32;
/// Maximum total [`LspTextEdit`] operations accepted in a single workspace edit.
pub const MAX_LSP_RENAME_EDITS: usize = 256;
/// Maximum UTF-8 byte length retained from an LSP `textDocument/hover` response.
pub const MAX_LSP_HOVER_BYTES: usize = 8 * 1024;

/// Validates a target symbol identifier for `textDocument/rename` fail-closed.
///
/// Requires a non-empty ASCII identifier (`[A-Za-z_][A-Za-z0-9_]*`, max 128 bytes)
/// to prevent syntax injection, whitespace corruption, or control-character smuggling.
pub fn validate_rename_identifier(new_name: &str) -> Result<()> {
    if new_name.is_empty() || new_name.len() > 128 {
        return Err(OmegaError::ConstraintViolation(
            "LSP rename target identifier must be 1..=128 ASCII characters".into(),
        ));
    }
    let bytes = new_name.as_bytes();
    let first = bytes[0];
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return Err(OmegaError::ConstraintViolation(format!(
            "LSP rename identifier '{new_name}' must start with an ASCII letter or '_'"
        )));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return Err(OmegaError::ConstraintViolation(format!(
            "LSP rename identifier '{new_name}' contains invalid characters"
        )));
    }
    Ok(())
}

/// Hover type signature and documentation payload returned by `textDocument/hover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspHoverInfo {
    /// Repository-relative path queried.
    pub relative_path: String,
    /// Rendered markdown or plain-text hover contents (bounded to [`MAX_LSP_HOVER_BYTES`]).
    pub contents: String,
    /// Optional highlighted range returned by the language server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<LspRange>,
}

/// Single UTF-16 range replacement inside a document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspTextEdit {
    /// Zero-based LSP range to replace.
    pub range: LspRange,
    /// Replacement UTF-8 text.
    pub new_text: String,
}

/// Collection of non-overlapping text edits scoped to a single repository-confined file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspFileEdit {
    /// Repository-relative POSIX-normalized path (guaranteed inside `repo_root`, never `.git/`).
    pub relative_path: String,
    /// Ordered text edits for this file.
    pub edits: Vec<LspTextEdit>,
}

/// Repository-confined multi-file workspace edit returned by `textDocument/rename`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LspWorkspaceEdit {
    /// Per-file edit bundles.
    pub changes: Vec<LspFileEdit>,
    /// Total edit count across all files.
    pub total_edits: usize,
}

/// Validation receipt returned by `textDocument/prepareRename`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspPrepareRenameResult {
    /// Range of the identifier that can be renamed.
    pub range: LspRange,
    /// Optional placeholder symbol name advertised by the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
}

/// Summary report returned after previewing or atomically applying a semantic rename.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspRenameApplyReport {
    /// Whether the rename plan was computed by a live LSP server or static fallback.
    pub backend: LspSemanticBackend,
    /// Original symbol name detected or prepared for rename, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_symbol: Option<String>,
    /// Validated replacement identifier.
    pub new_name: String,
    /// Repository-relative files modified (or targeted when `dry_run == true`).
    pub files_modified: Vec<String>,
    /// Total text edits applied (or planned when `dry_run == true`).
    pub edits_applied: usize,
    /// Whether edits were previewed without modifying disk.
    pub dry_run: bool,
    /// Detailed repo-confined workspace edit plan.
    pub workspace_edit: LspWorkspaceEdit,
}

/// Workspace-wide semantic symbol entry returned by `workspace/symbol`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspWorkspaceSymbol {
    /// Symbol name.
    pub name: String,
    /// Human-readable LSP SymbolKind label.
    pub kind: String,
    /// Repository-relative POSIX path containing this symbol.
    pub relative_path: String,
    /// Zero-based LSP range of the symbol location.
    pub range: LspRange,
    /// Optional enclosing container (module, struct, class, namespace).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_name: Option<String>,
}
