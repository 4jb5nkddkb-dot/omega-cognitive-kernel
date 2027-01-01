//! Pluggable OS and container hard-sandbox execution layer (`v6.7` Phase 1).
//!
//! Provides fail-closed subprocess isolation for repository test verification
//! (`GitRepoHandler`) and synthesized code testing (`SandboxedPythonTestRunner`),
//! unlocking [`omega_core::AutonomyLevel::L4SandboxUnattended`] only when a true
//! OS or container hard sandbox is active with network egress disabled.
//!
//! Supported backends (zero new third-party dependencies, pure Rust `std`):
//! - [`SandboxMode::Strict`]: default; probes hard-sandbox backends in deterministic order
//!   (`Bubblewrap` -> `Seatbelt` -> `Docker`) and fails closed if none is available.
//! - [`SandboxMode::Host`]: explicit opt-in direct host execution
//!   (`is_hard_sandbox() == false`); emits a warning on execution.
//! - [`SandboxMode::Auto`]: explicit opt-in probing that may fall back to `Host`, emitting a
//!   warning when unisolated code is executed.
//! - [`SandboxMode::Bubblewrap`]: Linux `bwrap` user/PID/network namespace isolation with
//!   read-only system binds, `--clearenv`, and writable workspace-only mount.
//! - [`SandboxMode::Seatbelt`]: macOS `sandbox-exec` kernel MAC profile restricting writes
//!   strictly to the workspace + `/tmp`, blocking sensitive credential directories, and
//!   denying network egress by default.
//! - [`SandboxMode::Docker`]: ephemeral container (`--rm --init --network=none --read-only
//!   --cap-drop=ALL --security-opt=no-new-privileges:true --pids-limit --memory`) with
//!   automatic container cleanup on wall-clock timeout.

use omega_core::{OmegaError, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use spec::{read_capped_stream, truncate_tail};

/// Default wall-clock timeout in seconds for sandboxed commands.
pub const DEFAULT_SANDBOX_TIMEOUT_SECS: u64 = 120;
/// Maximum allowed wall-clock timeout in seconds.
pub const MAX_SANDBOX_TIMEOUT_SECS: u64 = 1800;
/// Default container memory limit in MiB.
pub const DEFAULT_SANDBOX_MEMORY_MB: u64 = 1024;
/// Default container PID limit.
pub const DEFAULT_SANDBOX_PIDS_LIMIT: u32 = 256;
/// Default Docker image used when [`SandboxMode::Docker`] is active.
pub const DEFAULT_SANDBOX_DOCKER_IMAGE: &str = "python:3.12-slim";
/// Maximum stdout/stderr bytes captured per stream to prevent memory DoS.
pub const MAX_SANDBOX_STREAM_BYTES: usize = 256 * 1024;

/// Requested execution sandbox mode.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMode {
    /// Default: select an available OS/container hard sandbox, failing closed if none exists.
    #[default]
    Strict,
    /// Explicit opt-in direct host subprocess execution (`in_hard_sandbox = false`).
    Host,
    /// Explicit opt-in automatic selection, falling back to `Host` with a warning.
    Auto,
    /// Linux Bubblewrap (`bwrap`) namespace hard sandbox (fails closed if unavailable).
    Bubblewrap,
    /// macOS Seatbelt (`sandbox-exec`) kernel MAC hard sandbox (fails closed if unavailable).
    Seatbelt,
    /// Docker ephemeral container hard sandbox (fails closed if daemon/binary unavailable).
    Docker,
}

impl SandboxMode {
    /// Parses a CLI/config sandbox mode identifier (`strict`, `host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "strict" => Ok(Self::Strict),
            "host" | "none" => Ok(Self::Host),
            "auto" => Ok(Self::Auto),
            "bwrap" | "bubblewrap" => Ok(Self::Bubblewrap),
            "seatbelt" | "macos" | "sandbox-exec" => Ok(Self::Seatbelt),
            "docker" | "container" => Ok(Self::Docker),
            other => Err(OmegaError::Config(format!(
                "unsupported sandbox mode '{other}' (expected strict|host|auto|bwrap|seatbelt|docker)"
            ))),
        }
    }

    /// Canonical `snake_case` string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Host => "host",
            Self::Auto => "auto",
            Self::Bubblewrap => "bwrap",
            Self::Seatbelt => "seatbelt",
            Self::Docker => "docker",
        }
    }
}

impl std::fmt::Display for SandboxMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Concrete resolved sandbox backend after host capability probing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxBackendKind {
    /// Unisolated host process execution.
    Host,
    /// Linux `bwrap` namespace isolation.
    Bubblewrap,
    /// macOS `sandbox-exec` profile isolation.
    Seatbelt,
    /// Docker container isolation.
    Docker,
}

impl SandboxBackendKind {
    /// Canonical string name for diagnostics, traces, and JSON reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Bubblewrap => "bwrap",
            Self::Seatbelt => "seatbelt",
            Self::Docker => "docker",
        }
    }

    /// Returns `true` when this backend provides OS- or container-level isolation.
    pub const fn provides_isolation(self) -> bool {
        matches!(self, Self::Bubblewrap | Self::Seatbelt | Self::Docker)
    }
}

impl std::fmt::Display for SandboxBackendKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Configuration for [`CommandSandbox`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxConfig {
    /// Requested sandbox mode (defaults to [`SandboxMode::Strict`]).
    #[serde(default)]
    pub mode: SandboxMode,
    /// Whether network egress is permitted inside the sandbox (defaults to `false`).
    ///
    /// Note: enabling network egress disqualifies `is_hard_sandbox()`, keeping
    /// [`omega_core::AutonomyLevel::L4SandboxUnattended`] fail-closed.
    #[serde(default)]
    pub allow_network: bool,
    /// Wall-clock command timeout in seconds (clamped to `1..=1800`).
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
    /// Container memory limit in MiB (Docker backend; clamped to `64..=65536`).
    #[serde(default = "default_memory_mb")]
    pub memory_limit_mb: u64,
    /// Container PID limit (Docker backend; clamped to `16..=4096`).
    #[serde(default = "default_pids_limit")]
    pub pids_limit: u32,
    /// Container image used by [`SandboxMode::Docker`].
    #[serde(default = "default_docker_image")]
    pub docker_image: String,
}

const fn default_timeout_secs() -> u64 {
    DEFAULT_SANDBOX_TIMEOUT_SECS
}

const fn default_memory_mb() -> u64 {
    DEFAULT_SANDBOX_MEMORY_MB
}

const fn default_pids_limit() -> u32 {
    DEFAULT_SANDBOX_PIDS_LIMIT
}

fn default_docker_image() -> String {
    DEFAULT_SANDBOX_DOCKER_IMAGE.to_string()
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            mode: SandboxMode::Strict,
            ..Self::host()
        }
    }
}

impl SandboxConfig {
    /// Explicit host execution configuration (`in_hard_sandbox = false`).
    pub fn host() -> Self {
        Self {
            mode: SandboxMode::Host,
            allow_network: false,
            timeout_secs: DEFAULT_SANDBOX_TIMEOUT_SECS,
            memory_limit_mb: DEFAULT_SANDBOX_MEMORY_MB,
            pids_limit: DEFAULT_SANDBOX_PIDS_LIMIT,
            docker_image: DEFAULT_SANDBOX_DOCKER_IMAGE.to_string(),
        }
    }

    /// Auto-probing configuration that picks the strongest available hard sandbox.
    pub fn auto() -> Self {
        Self {
            mode: SandboxMode::Auto,
            ..Self::host()
        }
    }

    /// Creates a configuration targeting a specific [`SandboxMode`].
    pub fn with_mode(mode: SandboxMode) -> Self {
        Self {
            mode,
            ..Self::host()
        }
    }

    /// Overrides the Docker image used when [`SandboxMode::Docker`] is active.
    pub fn with_docker_image(mut self, image: impl Into<String>) -> Self {
        self.docker_image = image.into();
        self
    }

    /// Overrides wall-clock timeout in seconds (clamped to `1..=1800`).
    pub fn with_timeout_secs(mut self, secs: u64) -> Self {
        self.timeout_secs = secs.clamp(1, MAX_SANDBOX_TIMEOUT_SECS);
        self
    }

    /// Overrides container memory limit in MiB (clamped to `64..=65536`).
    pub fn with_memory_limit_mb(mut self, mb: u64) -> Self {
        self.memory_limit_mb = mb.clamp(64, 65_536);
        self
    }

    /// Overrides whether network egress is permitted inside the sandbox.
    pub fn with_allow_network(mut self, allow: bool) -> Self {
        self.allow_network = allow;
        self
    }

    /// Validates sandbox configuration parameters fail-closed.
    pub fn validate(&self) -> Result<()> {
        if self.timeout_secs == 0 || self.timeout_secs > MAX_SANDBOX_TIMEOUT_SECS {
            return Err(OmegaError::Config(format!(
                "sandbox timeout_secs {} must be within 1..={MAX_SANDBOX_TIMEOUT_SECS}",
                self.timeout_secs
            )));
        }
        if self.memory_limit_mb < 64 || self.memory_limit_mb > 65_536 {
            return Err(OmegaError::Config(format!(
                "sandbox memory_limit_mb {} must be within 64..=65536",
                self.memory_limit_mb
            )));
        }
        if self.pids_limit < 16 || self.pids_limit > 4096 {
            return Err(OmegaError::Config(format!(
                "sandbox pids_limit {} must be within 16..=4096",
                self.pids_limit
            )));
        }
        if matches!(
            self.mode,
            SandboxMode::Docker | SandboxMode::Auto | SandboxMode::Strict
        ) {
            validate_docker_image_name(&self.docker_image)?;
        }
        Ok(())
    }
}

pub(super) fn no_hard_sandbox_error() -> OmegaError {
    OmegaError::ExecutionBlocked(
        "a hard sandbox is required, but no usable isolation is selected or available; install Bubblewrap (Linux), Seatbelt (macOS), or Docker, or explicitly choose 'auto' (allows host fallback) or 'host' for unisolated execution".into(),
    )
}

/// Validates a Docker image reference (rejects flags, whitespace, NUL, and shell metacharacters).
pub fn validate_docker_image_name(image: &str) -> Result<()> {
    let trimmed = image.trim();
    if trimmed.is_empty() || trimmed.len() > 256 {
        return Err(OmegaError::Config(
            "sandbox docker_image must be 1..=256 characters".into(),
        ));
    }
    if trimmed.starts_with('-') {
        return Err(OmegaError::Config(format!(
            "sandbox docker_image '{trimmed}' must not start with '-'"
        )));
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | ':' | '@' | '-'))
    {
        return Err(OmegaError::Config(format!(
            "sandbox docker_image '{trimmed}' contains unsafe characters"
        )));
    }
    Ok(())
}

/// Host capability report produced by [`probe_available_sandboxes`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxProbeReport {
    /// `true` when Linux `bwrap` is installed and executable.
    pub bwrap_available: bool,
    /// `true` when macOS `/usr/bin/sandbox-exec` is available.
    pub seatbelt_available: bool,
    /// `true` when Docker CLI is installed and the Docker daemon responds.
    pub docker_available: bool,
    /// Recommended backend selected by [`SandboxMode::Auto`].
    pub recommended: SandboxBackendKind,
    /// Whether `recommended` satisfies hard-sandbox isolation (with `allow_network = false`).
    pub hard_sandbox_ready: bool,
}

/// Probes the current host for supported OS/container hard-sandbox backends.
pub fn probe_available_sandboxes() -> SandboxProbeReport {
    let bwrap_available = probe_bwrap();
    let seatbelt_available = probe_seatbelt();
    let docker_available = probe_docker();
    let recommended = if bwrap_available {
        SandboxBackendKind::Bubblewrap
    } else if seatbelt_available {
        SandboxBackendKind::Seatbelt
    } else if docker_available {
        SandboxBackendKind::Docker
    } else {
        SandboxBackendKind::Host
    };
    SandboxProbeReport {
        bwrap_available,
        seatbelt_available,
        docker_available,
        recommended,
        hard_sandbox_ready: recommended.provides_isolation(),
    }
}

fn probe_bwrap() -> bool {
    #[cfg(target_os = "linux")]
    {
        Command::new("bwrap")
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

fn probe_seatbelt() -> bool {
    #[cfg(target_os = "macos")]
    {
        Path::new("/usr/bin/sandbox-exec").is_file()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

fn probe_docker() -> bool {
    // Bounded probe: use lightweight `docker version` RPC (much faster than `docker info`, which
    // scans storage drivers/plugins and can exceed 3s under concurrent CI load) with an 8s cap.
    let Ok(mut child) = Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return false;
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Fully constructed OS command specification produced by [`CommandSandbox::build_command_spec`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxedCommandSpec {
    /// Executable invoked on the host (`bwrap`, `/usr/bin/sandbox-exec`, `docker`, or target program).
    pub program: String,
    /// Exact direct argv (never passed through a shell).
    pub args: Vec<String>,
    /// Working directory on the host when spawning.
    pub cwd: Option<PathBuf>,
    /// Whether host environment variables are stripped via `Command::env_clear()`.
    pub clear_env: bool,
    /// Minimal safe environment variables injected when `clear_env` is `true`.
    pub env: Vec<(String, String)>,
    /// Optional ephemeral Docker container name for timeout cleanup.
    pub docker_container_name: Option<String>,
}

/// Resolved command execution sandbox enforcing OS/container isolation and resource bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSandbox {
    pub(super) backend: SandboxBackendKind,
    pub(super) config: SandboxConfig,
}

impl Default for CommandSandbox {
    fn default() -> Self {
        Self::resolve(SandboxConfig::default()).unwrap_or_else(|_| Self {
            // No hard sandbox is available. Command construction rejects this placeholder.
            backend: SandboxBackendKind::Host,
            config: SandboxConfig::default(),
        })
    }
}

impl CommandSandbox {
    /// Returns an explicit host-execution sandbox (`is_hard_sandbox() == false`).
    pub fn host() -> Self {
        Self {
            backend: SandboxBackendKind::Host,
            config: SandboxConfig::host(),
        }
    }

    /// Resolves `config` against available host backends, failing closed if an explicitly
    /// requested hard sandbox (`bwrap`, `seatbelt`, `docker`) is not available on this host.
    pub fn resolve(config: SandboxConfig) -> Result<Self> {
        config.validate()?;
        let backend = match config.mode {
            SandboxMode::Strict => {
                if probe_bwrap() {
                    SandboxBackendKind::Bubblewrap
                } else if probe_seatbelt() {
                    SandboxBackendKind::Seatbelt
                } else if probe_docker() {
                    SandboxBackendKind::Docker
                } else {
                    return Err(no_hard_sandbox_error());
                }
            }
            SandboxMode::Host => SandboxBackendKind::Host,
            SandboxMode::Auto => probe_available_sandboxes().recommended,
            SandboxMode::Bubblewrap => {
                if !probe_bwrap() {
                    return Err(OmegaError::Config(
                        "sandbox mode 'bwrap' requested, but 'bwrap' (Bubblewrap) is not available on this host".into(),
                    ));
                }
                SandboxBackendKind::Bubblewrap
            }
            SandboxMode::Seatbelt => {
                if !probe_seatbelt() {
                    return Err(OmegaError::Config(
                        "sandbox mode 'seatbelt' requested, but '/usr/bin/sandbox-exec' is only available on macOS".into(),
                    ));
                }
                SandboxBackendKind::Seatbelt
            }
            SandboxMode::Docker => {
                if !probe_docker() {
                    return Err(OmegaError::Config(
                        "sandbox mode 'docker' requested, but Docker CLI/daemon is not reachable on this host".into(),
                    ));
                }
                SandboxBackendKind::Docker
            }
        };
        Ok(Self { backend, config })
    }

    /// Constructs a [`CommandSandbox`] with a pre-selected backend (useful for deterministic
    /// cross-platform command-spec auditing and offline policy tests).
    pub fn from_resolved(backend: SandboxBackendKind, config: SandboxConfig) -> Result<Self> {
        config.validate()?;
        Ok(Self { backend, config })
    }

    /// Returns the active resolved [`SandboxBackendKind`].
    pub const fn backend(&self) -> SandboxBackendKind {
        self.backend
    }

    /// Returns the validated [`SandboxConfig`].
    pub fn config(&self) -> &SandboxConfig {
        &self.config
    }

    /// Returns `true` only when a real OS/container hard sandbox is active **and**
    /// network egress is disabled (`!allow_network`).
    pub const fn is_hard_sandbox(&self) -> bool {
        self.backend.provides_isolation() && !self.config.allow_network
    }

    /// Executes `program` with `args` inside the configured sandbox, enforcing wall-clock
    /// timeout and bounded stdout/stderr capture.
    pub fn run_bounded(
        &self,
        workspace: &Path,
        program: &str,
        args: &[String],
    ) -> Result<(bool, String)> {
        let spec = self.build_command_spec(workspace, program, args)?;
        if self.backend == SandboxBackendKind::Host {
            use std::io::Write;
            let reason = if self.config.mode == SandboxMode::Auto {
                "auto fallback"
            } else {
                "host mode"
            };
            let _ = writeln!(
                std::io::stderr(),
                "WARNING: executing agent command '{program}' directly on the host ({reason}); no OS or container isolation is active."
            );
        }
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(ref cwd) = spec.cwd {
            cmd.current_dir(cwd);
        }
        if spec.clear_env {
            cmd.env_clear();
            for (k, v) in &spec.env {
                cmd.env(k, v);
            }
        }

        let mut child = cmd.spawn().map_err(|err| {
            OmegaError::ExecutionBlocked(format!(
                "failed to spawn sandboxed command '{}' (backend={}): {err}",
                spec.program, self.backend
            ))
        })?;

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_handle = thread::spawn(move || read_capped_stream(stdout_pipe));
        let stderr_handle = thread::spawn(move || read_capped_stream(stderr_pipe));

        let timeout = Duration::from_secs(self.config.timeout_secs);
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        if let Some(ref cname) = spec.docker_container_name {
                            let _ = Command::new("docker")
                                .args(["rm", "-f", cname])
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .status();
                        }
                        let _ = stdout_handle.join();
                        let _ = stderr_handle.join();
                        return Err(OmegaError::ExecutionBlocked(format!(
                            "command '{program}' (sandbox={}) timed out after {}s",
                            self.backend, self.config.timeout_secs
                        )));
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "failed waiting for command '{program}' (sandbox={}): {err}",
                        self.backend
                    )));
                }
            }
        };

        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        let raw_combined = format!("{stdout}\n{stderr}");
        let combined = truncate_tail(raw_combined.trim(), 4096);
        Ok((status.success(), combined))
    }
}

mod spec;
#[cfg(test)]
mod tests;
