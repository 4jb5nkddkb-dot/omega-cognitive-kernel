//! Active Tool Orchestrator (`v6.0` Phase 3):
//! - [`ToolRegistry`]: semantic + BM25 RRF Top-K tool selection preventing context
//!   explosion when dozens of MCP servers expose 100+ tools.
//! - [`ToolPipeline`]: deterministic chained execution of read/click-safe tools
//!   without redundant LLM round-trips (fail-closed on mutating/destructive steps).
//! - [`SkillSynthesizer`]: three-stage fail-closed verified tool synthesis gate
//!   (risk gate -> static security audit -> isolated unit-test execution -> optional
//!   independent `Verifier` cross-check -> SHA-256-sealed registration).

use crate::autonomy::ActionRiskTier;
use crate::memory::{
    compute_bm25_scores, cosine_similarity, dense_ranks, tokenize, Embedder, HashedNgramEmbedder,
};
use crate::reasoning::ReasoningRouter;
use omega_core::safety::crypto::{hex_encode, sha256};
use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::hash_map::RandomState;
use std::collections::BTreeMap;
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static SYNTH_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Maximum wall-clock timeout for synthesized skill isolated test execution.
const MAX_SYNTH_TEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum bytes captured per stdout/stderr stream from isolated test execution.
const MAX_SYNTH_STREAM_BYTES: u64 = 64 * 1024;

/// Forbidden literal substrings blocked fail-closed in synthesized skill source/test code.
const BLOCKED_SYNTH_PATTERNS: &[&str] = &[
    "/var/run/docker.sock",
    "/etc/shadow",
    "/etc/passwd",
    "/proc/",
    "~/.ssh",
    "~/.aws",
];

/// Forbidden Python modules blocked regardless of whitespace, aliasing, or multi-import syntax.
const BLOCKED_SYNTH_MODULES: &[&str] = &[
    "subprocess",
    "os",
    "sys",
    "socket",
    "urllib",
    "requests",
    "http",
    "ftplib",
    "ssl",
    "shutil",
    "pathlib",
    "ctypes",
    "importlib",
    "builtins",
    "pty",
    "fcntl",
    "signal",
    "multiprocessing",
    "asyncio",
    "webbrowser",
    "tempfile",
    "glob",
    "io",
    "pickle",
    "marshal",
    "code",
    "runpy",
    "venv",
    "ensurepip",
    "pip",
];

/// Forbidden Python reflection, dynamic execution, and host I/O identifiers.
const BLOCKED_SYNTH_IDENTIFIERS: &[&str] = &[
    "eval",
    "exec",
    "compile",
    "open",
    "getattr",
    "setattr",
    "delattr",
    "globals",
    "locals",
    "vars",
    "breakpoint",
    "__import__",
    "__builtins__",
    "__subclasses__",
    "__globals__",
    "__mro__",
    "__bases__",
    "__code__",
    "__loader__",
    "__spec__",
    "__dict__",
    "__class__",
];

/// Tool metadata registered in [`ToolRegistry`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegisteredTool {
    /// Unique qualified tool identifier (e.g., `"repo::read_file"` or `"synth::parse_trace"`).
    pub tool_id: String,
    /// Logical MCP server or local synthesizer namespace.
    pub server: String,
    /// Short tool name.
    pub name: String,
    /// Natural-language description indexed for hybrid Top-K retrieval.
    pub description: String,
    /// Searchable tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Risk tier enforced by [`ToolPipeline`] and [`crate::autonomy::AutonomyPolicy`].
    pub risk_tier: ActionRiskTier,
    /// JSON Schema for tool arguments.
    pub input_schema: Value,
    /// Whether this tool was synthesized by [`SkillSynthesizer`].
    #[serde(default)]
    pub synthesized: bool,
    /// Optional SHA-256 digest of verified synthesized source code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_sha256: Option<String>,
    /// Revocation flag (revoked tools are excluded from selection and execution).
    #[serde(default)]
    pub revoked: bool,
    /// Persisted dense embedding vector for hybrid retrieval.
    #[serde(default)]
    pub embedding: Vec<f32>,
}

/// Semantic + lexical Top-K tool index solving context bloat across large MCP catalogs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolRegistry {
    tools: BTreeMap<String, RegisteredTool>,
}

impl ToolRegistry {
    /// Creates an empty [`ToolRegistry`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or updates a tool, computing its embedding if absent.
    pub fn register(&mut self, mut tool: RegisteredTool, embedder: &dyn Embedder) -> Result<()> {
        if tool.tool_id.trim().is_empty() || tool.name.trim().is_empty() {
            return Err(OmegaError::Config(
                "RegisteredTool tool_id and name must not be empty".into(),
            ));
        }
        if tool.embedding.is_empty() {
            let text = format!(
                "{} {} {} {}",
                tool.name,
                tool.server,
                tool.description,
                tool.tags.join(" ")
            );
            tool.embedding = embedder.embed(&text);
        }
        self.tools.insert(tool.tool_id.clone(), tool);
        Ok(())
    }

    /// Looks up an active (non-revoked) tool by ID.
    pub fn get_active(&self, tool_id: &str) -> Option<&RegisteredTool> {
        self.tools.get(tool_id).filter(|t| !t.revoked)
    }

    /// Instantly revokes a tool so it cannot be selected or executed.
    pub fn revoke(&mut self, tool_id: &str) -> bool {
        if let Some(tool) = self.tools.get_mut(tool_id) {
            tool.revoked = true;
            true
        } else {
            false
        }
    }

    /// Returns total active (non-revoked) tools in the registry.
    pub fn active_count(&self) -> usize {
        self.tools.values().filter(|t| !t.revoked).count()
    }

    /// Selects the Top-K most relevant active tools for `intent` using BM25 + dense vector RRF.
    pub fn select_top_k(
        &self,
        intent: &str,
        top_k: usize,
        embedder: &dyn Embedder,
    ) -> Vec<RegisteredTool> {
        if top_k == 0 {
            return Vec::new();
        }
        let active: Vec<&RegisteredTool> = self.tools.values().filter(|t| !t.revoked).collect();
        if active.is_empty() {
            return Vec::new();
        }

        let query_tokens = tokenize(&intent.to_ascii_lowercase());
        let query_vec = embedder.embed(intent);

        let docs: Vec<Vec<String>> = active
            .iter()
            .map(|t| {
                let text = format!(
                    "{} {} {} {}",
                    t.name,
                    t.server,
                    t.description,
                    t.tags.join(" ")
                );
                tokenize(&text.to_ascii_lowercase())
            })
            .collect();
        let bm25 = compute_bm25_scores(&query_tokens, &docs);
        let vec_sim: Vec<f64> = active
            .iter()
            .map(|t| cosine_similarity(&query_vec, &t.embedding))
            .collect();

        let bm25_ranks = dense_ranks(&bm25);
        let vec_ranks = dense_ranks(&vec_sim);

        let mut ranked: Vec<(f64, &RegisteredTool)> = active
            .iter()
            .enumerate()
            .map(|(i, tool)| {
                let rrf =
                    (1.0 / (60.0 + bm25_ranks[i] as f64)) + (1.0 / (60.0 + vec_ranks[i] as f64));
                // Tie-break with raw BM25 + cosine so exact lexical hits win cleanly.
                let score = rrf + bm25[i] * 0.05 + vec_sim[i].max(0.0) * 0.05;
                (score, *tool)
            })
            .collect();

        ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        ranked
            .into_iter()
            .take(top_k)
            .map(|(_, tool)| tool.clone())
            .collect()
    }
}

/// Runtime dispatcher backing [`ToolPipeline`] step invocations.
pub trait ToolInvoker: Send + Sync {
    /// Invokes `tool_id` with resolved JSON arguments and returns textual/JSON output.
    fn invoke(&self, tool_id: &str, arguments: &Value) -> Result<String>;
}

/// Single step in a deterministic [`ToolPipeline`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PipelineStep {
    /// Unique step identifier (other steps may reference `{{<step_id>.output}}`).
    pub step_id: String,
    /// Target tool ID registered in [`ToolRegistry`].
    pub tool_id: String,
    /// JSON arguments template (string values support `{{prev.output}}` and `{{<step_id>.output}}`).
    pub arguments: Value,
}

/// Deterministic execution report produced by [`ToolPipeline::execute`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PipelineReport {
    /// Per-step textual outputs in execution order.
    pub step_outputs: BTreeMap<String, String>,
    /// Output of the final step.
    pub final_output: String,
    /// Number of steps executed without any LLM round-trips.
    pub steps_executed: usize,
}

/// Deterministic multi-tool read/transform chain running inside the runtime with zero LLM round-trips.
///
/// Security invariant: strictly limited to [`ActionRiskTier::Read`] and
/// [`ActionRiskTier::ClickSafe`] tools — mutating or destructive tools fail closed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolPipeline {
    /// Pipeline name for audit logs.
    pub name: String,
    /// Ordered sequence of steps.
    pub steps: Vec<PipelineStep>,
}

impl ToolPipeline {
    /// Executes all steps sequentially after validating every tool is active and non-mutating.
    pub fn execute(
        &self,
        registry: &ToolRegistry,
        invoker: &dyn ToolInvoker,
    ) -> Result<PipelineReport> {
        if self.steps.is_empty() {
            return Err(OmegaError::Config(
                "ToolPipeline must contain at least one step".into(),
            ));
        }

        // Pre-validate every step fail-closed before executing step 0.
        for step in &self.steps {
            let tool = registry.get_active(&step.tool_id).ok_or_else(|| {
                OmegaError::ExecutionBlocked(format!(
                    "ToolPipeline '{}' references unknown or revoked tool '{}'",
                    self.name, step.tool_id
                ))
            })?;
            if !matches!(
                tool.risk_tier,
                ActionRiskTier::Read | ActionRiskTier::ClickSafe
            ) {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "ToolPipeline '{}' forbids non-read/click-safe tool '{}' (tier {})",
                    self.name, tool.tool_id, tool.risk_tier
                )));
            }
        }

        let mut outputs: BTreeMap<String, String> = BTreeMap::new();
        let mut prev_output = String::new();

        for step in &self.steps {
            let resolved_args = resolve_pipeline_value(&step.arguments, &prev_output, &outputs);
            let out = invoker.invoke(&step.tool_id, &resolved_args)?;
            outputs.insert(step.step_id.clone(), out.clone());
            prev_output = out;
        }

        Ok(PipelineReport {
            step_outputs: outputs,
            final_output: prev_output,
            steps_executed: self.steps.len(),
        })
    }
}

fn resolve_pipeline_value(
    val: &Value,
    prev_output: &str,
    outputs: &BTreeMap<String, String>,
) -> Value {
    match val {
        Value::String(s) => {
            let mut rendered = s.replace("{{prev.output}}", prev_output);
            for (step_id, out) in outputs {
                rendered = rendered.replace(&format!("{{{{{step_id}.output}}}}"), out);
            }
            Value::String(rendered)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| resolve_pipeline_value(item, prev_output, outputs))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), resolve_pipeline_value(v, prev_output, outputs)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Candidate synthesized tool submitted to [`SkillSynthesizer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SynthesizedSkillCandidate {
    /// Proposed unique tool ID (e.g., `"synth::extract_failing_test"`).
    pub tool_id: String,
    /// Human-readable tool name.
    pub name: String,
    /// Description indexed in [`ToolRegistry`].
    pub description: String,
    /// Tags indexed in [`ToolRegistry`].
    #[serde(default)]
    pub tags: Vec<String>,
    /// Target runtime language (currently `"python"`).
    pub language: String,
    /// Pure skill implementation source code.
    pub source_code: String,
    /// Automated unit tests verifying the synthesized implementation.
    pub test_code: String,
    /// Declared risk tier (`Destructive` is unconditionally rejected).
    pub risk_tier: ActionRiskTier,
    /// JSON Schema for tool arguments.
    pub input_schema: Value,
}

/// Verification receipt returned when [`SkillSynthesizer::verify_and_register`] succeeds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SynthesisReceipt {
    /// Registered tool entry now active in [`ToolRegistry`].
    pub tool: RegisteredTool,
    /// SHA-256 hex digest of `source_code`.
    pub source_sha256: String,
    /// Captured unit-test verification summary.
    pub test_output: String,
}

/// Sandbox runner executing synthesized skill unit tests in an isolated environment.
pub trait SynthesisSandboxRunner: Send + Sync {
    /// Runs `source_code` + `test_code` with zero host secrets and returns `(passed, output)`.
    fn run_isolated_tests(
        &self,
        language: &str,
        source_code: &str,
        test_code: &str,
    ) -> Result<(bool, String)>;
}

/// Default zero-secret isolated Python unit-test runner (clears all host env vars via `env_clear()`).
#[derive(Debug, Default, Clone, Copy)]
pub struct IsolatedPythonTestRunner;

impl SynthesisSandboxRunner for IsolatedPythonTestRunner {
    fn run_isolated_tests(
        &self,
        language: &str,
        source_code: &str,
        test_code: &str,
    ) -> Result<(bool, String)> {
        if !language.eq_ignore_ascii_case("python") {
            return Err(OmegaError::Config(format!(
                "IsolatedPythonTestRunner only supports 'python', got '{language}'"
            )));
        }
        let mut entropy = Vec::with_capacity(40);
        entropy.extend_from_slice(&std::process::id().to_be_bytes());
        entropy.extend_from_slice(&SYNTH_TMP_SEQ.fetch_add(1, Ordering::Relaxed).to_be_bytes());
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        entropy.extend_from_slice(&nanos.to_be_bytes());
        let h1 = RandomState::new().build_hasher().finish();
        let h2 = RandomState::new().build_hasher().finish();
        entropy.extend_from_slice(&h1.to_be_bytes());
        entropy.extend_from_slice(&h2.to_be_bytes());
        let suffix = &hex_encode(&sha256(&entropy))[..32];
        let dir = std::env::temp_dir().join(format!("omega-synth-{suffix}"));
        {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(&dir)
                .map_err(|err| OmegaError::Persist(format!("create synth sandbox dir: {err}")))?;
        }

        let cleanup = || {
            let _ = fs::remove_dir_all(&dir);
        };

        if let Err(err) = fs::write(dir.join("skill_mod.py"), source_code)
            .and_then(|()| fs::write(dir.join("test_skill.py"), test_code))
        {
            cleanup();
            return Err(OmegaError::Persist(format!(
                "write synth sandbox files: {err}"
            )));
        }

        let python_bin = if Command::new("python3")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            "python3"
        } else {
            "python"
        };

        {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr(),
                "WARNING: IsolatedPythonTestRunner is executing synthesized code directly on the host; environment variables are cleared, but no OS or container isolation is active."
            );
        }
        // Strip ALL host environment variables (zero API keys / tokens / credentials leaked),
        // disable user site-packages (-s), PYTHON* env vars (-E), bytecode (-B),
        // and enforce a hard wall-clock timeout + capped output streams.
        let safe_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
        let mut child = match Command::new(python_bin)
            .args(["-s", "-E", "-B", "-m", "unittest", "test_skill.py"])
            .current_dir(&dir)
            .env_clear()
            .env("PATH", safe_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(err) => {
                cleanup();
                return Err(OmegaError::ExecutionBlocked(format!(
                    "failed to spawn isolated python test runner: {err}"
                )));
            }
        };

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_handle = thread::spawn(move || read_capped_synth_stream(stdout_pipe));
        let stderr_handle = thread::spawn(move || read_capped_synth_stream(stderr_pipe));

        let deadline = Instant::now() + MAX_SYNTH_TEST_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = stdout_handle.join();
                        let _ = stderr_handle.join();
                        cleanup();
                        return Err(OmegaError::SandboxRejection(format!(
                            "synthesized skill test timed out after {}s",
                            MAX_SYNTH_TEST_TIMEOUT.as_secs()
                        )));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    cleanup();
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "failed waiting on isolated python test runner: {err}"
                    )));
                }
            }
        };

        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        cleanup();

        let combined = format!("{stdout}\n{stderr}");
        Ok((status.success(), combined.trim().to_string()))
    }
}

/// Hard-sandboxed Python unit-test runner delegating execution to [`crate::sandbox::CommandSandbox`].
///
/// Writes `skill_mod.py` and `test_skill.py` into a `0o700` temporary directory, runs
/// `python3 -s -E -B -m unittest test_skill.py` inside the configured OS/container sandbox
/// (`Bubblewrap` / `Seatbelt` / `Docker` / `Host`), and removes the directory unconditionally.
#[derive(Debug, Clone)]
pub struct SandboxedPythonTestRunner {
    sandbox: crate::sandbox::CommandSandbox,
}

impl SandboxedPythonTestRunner {
    /// Creates a [`SandboxedPythonTestRunner`] backed by `sandbox`.
    pub fn new(sandbox: crate::sandbox::CommandSandbox) -> Self {
        Self { sandbox }
    }

    /// Returns the underlying [`crate::sandbox::CommandSandbox`].
    pub fn sandbox(&self) -> &crate::sandbox::CommandSandbox {
        &self.sandbox
    }
}

impl SynthesisSandboxRunner for SandboxedPythonTestRunner {
    fn run_isolated_tests(
        &self,
        language: &str,
        source_code: &str,
        test_code: &str,
    ) -> Result<(bool, String)> {
        if !language.eq_ignore_ascii_case("python") {
            return Err(OmegaError::Config(format!(
                "SandboxedPythonTestRunner only supports 'python', got '{language}'"
            )));
        }
        let mut entropy = Vec::with_capacity(40);
        entropy.extend_from_slice(&std::process::id().to_be_bytes());
        entropy.extend_from_slice(&SYNTH_TMP_SEQ.fetch_add(1, Ordering::Relaxed).to_be_bytes());
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        entropy.extend_from_slice(&nanos.to_be_bytes());
        let h1 = RandomState::new().build_hasher().finish();
        let h2 = RandomState::new().build_hasher().finish();
        entropy.extend_from_slice(&h1.to_be_bytes());
        entropy.extend_from_slice(&h2.to_be_bytes());
        let suffix = &hex_encode(&sha256(&entropy))[..32];
        let dir = std::env::temp_dir().join(format!("omega-synth-sb-{suffix}"));
        {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(&dir)
                .map_err(|err| OmegaError::Persist(format!("create synth sandbox dir: {err}")))?;
        }

        let write_res = fs::write(dir.join("skill_mod.py"), source_code)
            .and_then(|()| fs::write(dir.join("test_skill.py"), test_code));
        if let Err(err) = write_res {
            let _ = fs::remove_dir_all(&dir);
            return Err(OmegaError::Persist(format!(
                "write synth sandbox files: {err}"
            )));
        }

        let python_bin = if self.sandbox.backend() == crate::sandbox::SandboxBackendKind::Docker
            || Command::new("python3")
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
        {
            "python3"
        } else {
            "python"
        };

        let argv = vec![
            "-s".to_string(),
            "-E".to_string(),
            "-B".to_string(),
            "-m".to_string(),
            "unittest".to_string(),
            "test_skill.py".to_string(),
        ];
        let result = self.sandbox.run_bounded(&dir, python_bin, &argv);
        let _ = fs::remove_dir_all(&dir);
        result
    }
}

fn read_capped_synth_stream<R: Read>(pipe: Option<R>) -> String {
    let Some(reader) = pipe else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = reader.take(MAX_SYNTH_STREAM_BYTES).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Fail-closed static security audit for synthesized skill code.
///
/// Rejects non-ASCII characters (blocking Python 3 NFKC Unicode confusable bypasses),
/// sensitive host paths, forbidden stdlib/network/OS modules regardless of whitespace
/// or multi-import syntax, and dangerous reflection/execution builtins.
pub fn audit_synthesized_source(source_code: &str) -> Result<()> {
    if source_code.trim().is_empty() {
        return Err(OmegaError::SandboxRejection(
            "synthesized source_code must not be empty".into(),
        ));
    }
    if !source_code.is_ascii() {
        return Err(OmegaError::SandboxRejection(
            "synthesized skill blocked by static security audit (non-ASCII characters rejected to prevent Unicode NFKC identifier bypass)".into(),
        ));
    }

    let lowered = source_code.to_ascii_lowercase();
    for pattern in BLOCKED_SYNTH_PATTERNS {
        if lowered.contains(pattern) {
            return Err(OmegaError::SandboxRejection(format!(
                "synthesized skill blocked by static security audit (matched forbidden pattern '{pattern}')"
            )));
        }
    }

    // Tokenize into ASCII identifier tokens (`[a-z0-9_]+`) so whitespace/parentheses/multi-import
    // variations like `import  os, subprocess` or `eval (x)` cannot evade the audit.
    let ident_tokens: Vec<&str> = lowered
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
        .collect();

    for tok in &ident_tokens {
        if BLOCKED_SYNTH_IDENTIFIERS.contains(tok) {
            return Err(OmegaError::SandboxRejection(format!(
                "synthesized skill blocked by static security audit (forbidden identifier '{tok}')"
            )));
        }
    }

    // Check every line's import/from clauses for forbidden modules regardless of spacing or aliases.
    for raw_line in lowered.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let line_tokens: Vec<&str> = line
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|t| !t.is_empty())
            .collect();
        if line_tokens.contains(&"import") || line_tokens.contains(&"from") {
            for tok in &line_tokens {
                if BLOCKED_SYNTH_MODULES.contains(tok) {
                    return Err(OmegaError::SandboxRejection(format!(
                        "synthesized skill blocked by static security audit (forbidden module import '{tok}')"
                    )));
                }
            }
        }
    }

    // Also block direct `<module>.<attr>` usage even without an obvious import line.
    for module in BLOCKED_SYNTH_MODULES {
        let dot_prefix = format!("{module}.");
        for line in lowered.lines() {
            let code = line.split('#').next().unwrap_or("");
            if let Some(pos) = code.find(&dot_prefix) {
                let boundary_ok = pos == 0
                    || !code.as_bytes()[pos - 1].is_ascii_alphanumeric()
                        && code.as_bytes()[pos - 1] != b'_';
                if boundary_ok {
                    return Err(OmegaError::SandboxRejection(format!(
                        "synthesized skill blocked by static security audit (forbidden module access '{dot_prefix}')"
                    )));
                }
            }
        }
    }

    Ok(())
}

/// Multi-stage fail-closed gate verifying synthesized skills before registering them in [`ToolRegistry`].
pub struct SkillSynthesizer {
    runner: Arc<dyn SynthesisSandboxRunner>,
    verifier: Option<Arc<ReasoningRouter>>,
    embedder: Arc<dyn Embedder>,
}

impl Default for SkillSynthesizer {
    fn default() -> Self {
        Self::with_sandbox(crate::sandbox::CommandSandbox::default())
    }
}

impl SkillSynthesizer {
    /// Creates a [`SkillSynthesizer`] backed by `runner`.
    pub fn new(runner: Arc<dyn SynthesisSandboxRunner>) -> Self {
        Self {
            runner,
            verifier: None,
            embedder: Arc::new(HashedNgramEmbedder::default()),
        }
    }

    /// Creates a [`SkillSynthesizer`] executing candidate tests inside `sandbox`.
    pub fn with_sandbox(sandbox: crate::sandbox::CommandSandbox) -> Self {
        Self::new(Arc::new(SandboxedPythonTestRunner::new(sandbox)))
    }

    /// Attaches an independent [`ReasoningRouter`] whose `Verifier` tier must approve synthesized code.
    pub fn with_verifier(mut self, router: Arc<ReasoningRouter>) -> Self {
        self.verifier = Some(router);
        self
    }

    /// Runs risk check -> static audit -> optional independent `Verifier` check -> isolated unit tests,
    /// registering the SHA-256-fingerprinted tool into `registry` only if every gate passes.
    pub fn verify_and_register(
        &self,
        candidate: SynthesizedSkillCandidate,
        registry: &mut ToolRegistry,
    ) -> Result<SynthesisReceipt> {
        // Gate 1: Risk boundary (never synthesize Destructive or arbitrary host writes).
        if !matches!(
            candidate.risk_tier,
            ActionRiskTier::Read | ActionRiskTier::ClickSafe
        ) {
            return Err(OmegaError::SandboxRejection(format!(
                "SkillSynthesizer only permits Read/ClickSafe synthesized tools, got {}",
                candidate.risk_tier
            )));
        }

        // Gate 2: Static security audit on BOTH implementation and tests.
        audit_synthesized_source(&candidate.source_code)?;
        audit_synthesized_source(&candidate.test_code)?;

        // Gate 3 (optional): Independent Verifier cross-check BEFORE executing any untrusted code.
        if let Some(router) = &self.verifier {
            let summary = format!(
                "Tool: {} ({})\nSource:\n{}\nTests:\n{}",
                candidate.tool_id,
                candidate.description,
                candidate.source_code,
                candidate.test_code
            );
            let verdict = router.verify_independent(
                &summary,
                "Synthesized tool and its tests must be pure, deterministic, free of host/network side effects, and safe to execute and register.",
            )?;
            if !verdict.approved {
                return Err(OmegaError::SandboxRejection(format!(
                    "independent verifier rejected synthesized skill '{}': {}",
                    candidate.tool_id, verdict.reason
                )));
            }
        }

        // Gate 4: Execute unit tests in zero-secret, timeout-bounded isolated runner.
        let (passed, test_output) = self.runner.run_isolated_tests(
            &candidate.language,
            &candidate.source_code,
            &candidate.test_code,
        )?;
        if !passed {
            return Err(OmegaError::SandboxRejection(format!(
                "synthesized skill '{}' failed isolated unit tests: {test_output}",
                candidate.tool_id
            )));
        }

        let digest = hex_encode(&sha256(candidate.source_code.as_bytes()));
        let tool = RegisteredTool {
            tool_id: candidate.tool_id,
            server: "synthesized".into(),
            name: candidate.name,
            description: candidate.description,
            tags: candidate.tags,
            risk_tier: candidate.risk_tier,
            input_schema: candidate.input_schema,
            synthesized: true,
            source_sha256: Some(digest.clone()),
            revoked: false,
            embedding: Vec::new(),
        };
        registry.register(tool.clone(), self.embedder.as_ref())?;
        Ok(SynthesisReceipt {
            tool,
            source_sha256: digest,
            test_output,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct EchoInvoker;
    impl ToolInvoker for EchoInvoker {
        fn invoke(&self, tool_id: &str, arguments: &Value) -> Result<String> {
            let input = arguments.get("input").and_then(Value::as_str).unwrap_or("");
            Ok(format!("{tool_id}({input})"))
        }
    }

    #[test]
    fn pipeline_chains_read_tools_and_blocks_destructive_tools() {
        let embedder = HashedNgramEmbedder::default();
        let mut reg = ToolRegistry::new();
        reg.register(
            RegisteredTool {
                tool_id: "repo::read".into(),
                server: "repo".into(),
                name: "read".into(),
                description: "Read source file".into(),
                tags: vec!["read".into()],
                risk_tier: ActionRiskTier::Read,
                input_schema: json!({}),
                synthesized: false,
                source_sha256: None,
                revoked: false,
                embedding: Vec::new(),
            },
            &embedder,
        )
        .expect("reg read");
        reg.register(
            RegisteredTool {
                tool_id: "repo::parse".into(),
                server: "repo".into(),
                name: "parse".into(),
                description: "Parse test errors".into(),
                tags: vec!["parse".into()],
                risk_tier: ActionRiskTier::ClickSafe,
                input_schema: json!({}),
                synthesized: false,
                source_sha256: None,
                revoked: false,
                embedding: Vec::new(),
            },
            &embedder,
        )
        .expect("reg parse");
        reg.register(
            RegisteredTool {
                tool_id: "git::push".into(),
                server: "git".into(),
                name: "push".into(),
                description: "Push remote".into(),
                tags: vec!["git".into()],
                risk_tier: ActionRiskTier::Destructive,
                input_schema: json!({}),
                synthesized: false,
                source_sha256: None,
                revoked: false,
                embedding: Vec::new(),
            },
            &embedder,
        )
        .expect("reg push");

        let ok_pipe = ToolPipeline {
            name: "read-and-parse".into(),
            steps: vec![
                PipelineStep {
                    step_id: "s1".into(),
                    tool_id: "repo::read".into(),
                    arguments: json!({"input": "calc.py"}),
                },
                PipelineStep {
                    step_id: "s2".into(),
                    tool_id: "repo::parse".into(),
                    arguments: json!({"input": "{{prev.output}}"}),
                },
            ],
        };
        let report = ok_pipe.execute(&reg, &EchoInvoker).expect("pipeline ok");
        assert_eq!(report.steps_executed, 2);
        assert_eq!(report.final_output, "repo::parse(repo::read(calc.py))");

        let bad_pipe = ToolPipeline {
            name: "unsafe-pipe".into(),
            steps: vec![PipelineStep {
                step_id: "s1".into(),
                tool_id: "git::push".into(),
                arguments: json!({}),
            }],
        };
        assert!(bad_pipe.execute(&reg, &EchoInvoker).is_err());
    }
}
