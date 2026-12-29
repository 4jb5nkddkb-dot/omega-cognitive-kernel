//! Pluggable OS and container hard-sandbox execution layer (`v6.7` Phase 1).
//!
//! Provides fail-closed subprocess isolation for repository test verification
//! (`GitRepoHandler`) and synthesized code testing (`SandboxedPythonTestRunner`),
//! unlocking [`omega_core::AutonomyLevel::L4SandboxUnattended`] only when a true
//! OS or container hard sandbox is active with network egress disabled.
//!
//! Supported backends (zero new third-party dependencies, pure Rust `std`):
//! - [`SandboxMode::Host`]: direct host execution (default for backwards compatibility;
//!   `is_hard_sandbox() == false`).
//! - [`SandboxMode::Auto`]: probes available OS/container backends in deterministic order
//!   (`Bubblewrap` -> `Seatbelt` -> `Docker` -> `Host`).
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
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static DOCKER_NAME_SEQ: AtomicU64 = AtomicU64::new(1);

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
    /// Direct host subprocess execution (`in_hard_sandbox = false`).
    #[default]
    Host,
    /// Automatically select the strongest available OS/container sandbox, falling back to `Host`.
    Auto,
    /// Linux Bubblewrap (`bwrap`) namespace hard sandbox (fails closed if unavailable).
    Bubblewrap,
    /// macOS Seatbelt (`sandbox-exec`) kernel MAC hard sandbox (fails closed if unavailable).
    Seatbelt,
    /// Docker ephemeral container hard sandbox (fails closed if daemon/binary unavailable).
    Docker,
}

impl SandboxMode {
    /// Parses a CLI/config sandbox mode identifier (`host`, `auto`, `bwrap`, `seatbelt`, `docker`).
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "host" | "none" => Ok(Self::Host),
            "auto" => Ok(Self::Auto),
            "bwrap" | "bubblewrap" => Ok(Self::Bubblewrap),
            "seatbelt" | "macos" | "sandbox-exec" => Ok(Self::Seatbelt),
            "docker" | "container" => Ok(Self::Docker),
            other => Err(OmegaError::Config(format!(
                "unsupported sandbox mode '{other}' (expected host|auto|bwrap|seatbelt|docker)"
            ))),
        }
    }

    /// Canonical `snake_case` string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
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
    /// Requested sandbox mode (defaults to [`SandboxMode::Host`]).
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
        Self::host()
    }
}

impl SandboxConfig {
    /// Default host execution configuration (`in_hard_sandbox = false`).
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
        if matches!(self.mode, SandboxMode::Docker | SandboxMode::Auto) {
            validate_docker_image_name(&self.docker_image)?;
        }
        Ok(())
    }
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
    // Bounded probe: check `docker info` with a short timeout so an unresponsive daemon never hangs.
    let Ok(mut child) = Command::new("docker")
        .args(["info", "--format", "{{.ServerVersion}}"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    let deadline = Instant::now() + Duration::from_secs(3);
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
    backend: SandboxBackendKind,
    config: SandboxConfig,
}

impl Default for CommandSandbox {
    fn default() -> Self {
        Self::host()
    }
}

impl CommandSandbox {
    /// Returns a default host-execution sandbox (`is_hard_sandbox() == false`).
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

    /// Builds the exact direct-argv [`SandboxedCommandSpec`] without spawning a child process.
    pub fn build_command_spec(
        &self,
        workspace: &Path,
        program: &str,
        args: &[String],
    ) -> Result<SandboxedCommandSpec> {
        validate_workspace_for_sandbox(workspace)?;
        if program.trim().is_empty() || program.contains('\0') {
            return Err(OmegaError::ExecutionBlocked(
                "sandbox target program must be non-empty and free of NUL bytes".into(),
            ));
        }
        for arg in args {
            if arg.contains('\0') {
                return Err(OmegaError::ExecutionBlocked(
                    "sandbox command arguments must not contain NUL bytes".into(),
                ));
            }
        }

        match self.backend {
            SandboxBackendKind::Host => Ok(SandboxedCommandSpec {
                program: program.to_string(),
                args: args.to_vec(),
                cwd: Some(workspace.to_path_buf()),
                clear_env: false,
                env: Vec::new(),
                docker_container_name: None,
            }),
            SandboxBackendKind::Bubblewrap => self.build_bwrap_spec(workspace, program, args, None),
            SandboxBackendKind::Seatbelt => self.build_seatbelt_spec(workspace, program, args),
            SandboxBackendKind::Docker => self.build_docker_spec(workspace, program, args),
        }
    }

    fn build_bwrap_spec(
        &self,
        workspace: &Path,
        program: &str,
        args: &[String],
        ro_roots_override: Option<&[&str]>,
    ) -> Result<SandboxedCommandSpec> {
        let ws = path_to_utf8_no_nul(workspace)?;
        let mut bwrap_args: Vec<String> = Vec::new();
        if self.config.allow_network {
            bwrap_args.extend(
                [
                    "--unshare-user",
                    "--unshare-pid",
                    "--unshare-ipc",
                    "--unshare-uts",
                    "--unshare-cgroup",
                ]
                .into_iter()
                .map(String::from),
            );
        } else {
            bwrap_args.push("--unshare-all".into());
        }
        bwrap_args.push("--die-with-parent".into());
        bwrap_args.push("--new-session".into());

        let default_ro_roots = [
            "/usr",
            "/lib",
            "/lib64",
            "/bin",
            "/sbin",
            "/etc/alternatives",
            "/etc/ssl",
            "/etc/ld.so.cache",
        ];
        let roots = ro_roots_override.unwrap_or(&default_ro_roots);
        for root in roots {
            if ro_roots_override.is_some() || Path::new(root).exists() {
                bwrap_args.push("--ro-bind".into());
                bwrap_args.push((*root).to_string());
                bwrap_args.push((*root).to_string());
            }
        }

        bwrap_args.extend(
            [
                "--proc",
                "/proc",
                "--dev",
                "/dev",
                "--tmpfs",
                "/tmp",
                "--bind",
                ws,
                ws,
                "--chdir",
                ws,
                "--clearenv",
                "--setenv",
                "PATH",
                "/usr/local/bin:/usr/bin:/bin",
                "--setenv",
                "HOME",
                "/tmp",
                "--setenv",
                "TMPDIR",
                "/tmp",
                "--setenv",
                "LANG",
                "C.UTF-8",
                "--setenv",
                "PYTHONDONTWRITEBYTECODE",
                "1",
                "--",
            ]
            .into_iter()
            .map(String::from),
        );
        bwrap_args.push(program.to_string());
        bwrap_args.extend(args.iter().cloned());

        Ok(SandboxedCommandSpec {
            program: "bwrap".into(),
            args: bwrap_args,
            cwd: Some(workspace.to_path_buf()),
            clear_env: true,
            env: minimal_host_wrapper_env(),
            docker_container_name: None,
        })
    }

    fn build_seatbelt_spec(
        &self,
        workspace: &Path,
        program: &str,
        args: &[String],
    ) -> Result<SandboxedCommandSpec> {
        let ws = validate_seatbelt_path(workspace)?;
        let mut profile = String::from(
            "(version 1)\n\
             (deny default)\n\
             (allow process*)\n\
             (allow sysctl-read)\n\
             (allow mach-lookup)\n\
             (allow file-read*)\n",
        );

        // Block reads of common user credential stores even when file-read* is permitted for toolchains.
        if let Ok(home) = std::env::var("HOME") {
            let home_path = Path::new(&home);
            if let Ok(safe_home) = validate_seatbelt_path(home_path) {
                for secret_rel in [".ssh", ".aws", ".gnupg", ".kube", ".config/gh", ".netrc"] {
                    profile.push_str(&format!(
                        "(deny file-read* (subpath \"{safe_home}/{secret_rel}\"))\n"
                    ));
                }
            }
        }

        profile.push_str(&format!(
            "(allow file-write*\n  (subpath \"{ws}\")\n  (subpath \"/tmp\")\n  (subpath \"/private/tmp\")\n  (literal \"/dev/null\"))\n"
        ));
        if self.config.allow_network {
            profile.push_str("(allow network*)\n");
        } else {
            profile.push_str("(deny network*)\n");
        }

        let mut sb_args = vec![
            "-p".to_string(),
            profile,
            "--".to_string(),
            program.to_string(),
        ];
        sb_args.extend(args.iter().cloned());

        Ok(SandboxedCommandSpec {
            program: "/usr/bin/sandbox-exec".into(),
            args: sb_args,
            cwd: Some(workspace.to_path_buf()),
            clear_env: true,
            env: minimal_host_wrapper_env(),
            docker_container_name: None,
        })
    }

    fn build_docker_spec(
        &self,
        workspace: &Path,
        program: &str,
        args: &[String],
    ) -> Result<SandboxedCommandSpec> {
        validate_docker_image_name(&self.config.docker_image)?;
        let ws = path_to_utf8_no_nul(workspace)?;
        let seq = DOCKER_NAME_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let container_name = format!("omega-sb-{}-{seq}-{nanos}", std::process::id());

        let mut docker_args: Vec<String> = vec![
            "run".into(),
            "--rm".into(),
            "--init".into(),
            "--name".into(),
            container_name.clone(),
            "--read-only".into(),
            "--tmpfs".into(),
            "/tmp:rw,nosuid,nodev,size=256m".into(),
            "--cap-drop=ALL".into(),
            "--security-opt=no-new-privileges:true".into(),
            format!("--pids-limit={}", self.config.pids_limit),
            format!("--memory={}m", self.config.memory_limit_mb),
        ];
        if !self.config.allow_network {
            docker_args.push("--network=none".into());
        }
        docker_args.extend([
            "-v".into(),
            format!("{ws}:/workspace:rw"),
            "-w".into(),
            "/workspace".into(),
            "-e".into(),
            "HOME=/tmp".into(),
            "-e".into(),
            "TMPDIR=/tmp".into(),
            "-e".into(),
            "PYTHONDONTWRITEBYTECODE=1".into(),
            self.config.docker_image.trim().to_string(),
            program.to_string(),
        ]);
        docker_args.extend(args.iter().cloned());

        Ok(SandboxedCommandSpec {
            program: "docker".into(),
            args: docker_args,
            cwd: Some(workspace.to_path_buf()),
            clear_env: true,
            env: minimal_docker_cli_env(),
            docker_container_name: Some(container_name),
        })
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

fn minimal_host_wrapper_env() -> Vec<(String, String)> {
    let safe_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
    vec![
        ("PATH".into(), safe_path),
        ("HOME".into(), "/tmp".into()),
        ("TMPDIR".into(), "/tmp".into()),
        ("LANG".into(), "C.UTF-8".into()),
    ]
}

fn minimal_docker_cli_env() -> Vec<(String, String)> {
    let mut env = minimal_host_wrapper_env();
    // Preserve DOCKER_HOST / DOCKER_CERT_PATH / DOCKER_TLS_VERIFY if explicitly configured
    // so rootless / Colima / OrbStack / remote daemon sockets continue to work without leaking API keys.
    for key in ["DOCKER_HOST", "DOCKER_CERT_PATH", "DOCKER_TLS_VERIFY"] {
        if let Ok(val) = std::env::var(key) {
            if !val.trim().is_empty() {
                env.push((key.into(), val));
            }
        }
    }
    env
}

fn validate_workspace_for_sandbox(workspace: &Path) -> Result<()> {
    if !workspace.is_dir() {
        return Err(OmegaError::Config(format!(
            "sandbox workspace '{}' does not exist or is not a directory",
            workspace.display()
        )));
    }
    let _ = path_to_utf8_no_nul(workspace)?;
    Ok(())
}

fn path_to_utf8_no_nul(path: &Path) -> Result<&str> {
    let s = path.to_str().ok_or_else(|| {
        OmegaError::Config(format!(
            "sandbox path '{}' is not valid UTF-8",
            path.display()
        ))
    })?;
    if s.is_empty() || s.contains('\0') {
        return Err(OmegaError::Config(
            "sandbox path must be non-empty and free of NUL bytes".into(),
        ));
    }
    Ok(s)
}

fn validate_seatbelt_path(path: &Path) -> Result<&str> {
    let s = path_to_utf8_no_nul(path)?;
    if s.chars()
        .any(|c| matches!(c, '"' | '\\' | '\n' | '\r' | '(' | ')' | '\0'))
    {
        return Err(OmegaError::Config(format!(
            "sandbox path '{s}' contains characters disallowed in Seatbelt SBPL profiles"
        )));
    }
    Ok(s)
}

fn read_capped_stream<R: Read>(pipe: Option<R>) -> String {
    let Some(mut reader) = pipe else {
        return String::new();
    };
    let mut buf = Vec::new();
    let mut ring_pos = 0usize;
    let mut wrapped = false;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut src = &chunk[..n];
                while !src.is_empty() {
                    if !wrapped && buf.len() < MAX_SANDBOX_STREAM_BYTES {
                        let space = MAX_SANDBOX_STREAM_BYTES - buf.len();
                        let take = src.len().min(space);
                        buf.extend_from_slice(&src[..take]);
                        src = &src[take..];
                        if buf.len() == MAX_SANDBOX_STREAM_BYTES {
                            wrapped = true;
                            ring_pos = 0;
                        }
                    } else {
                        let space = MAX_SANDBOX_STREAM_BYTES - ring_pos;
                        let take = src.len().min(space);
                        buf[ring_pos..ring_pos + take].copy_from_slice(&src[..take]);
                        ring_pos = (ring_pos + take) % MAX_SANDBOX_STREAM_BYTES;
                        src = &src[take..];
                    }
                }
            }
        }
    }
    if !wrapped {
        String::from_utf8_lossy(&buf).into_owned()
    } else {
        let mut ordered = Vec::with_capacity(MAX_SANDBOX_STREAM_BYTES);
        ordered.extend_from_slice(&buf[ring_pos..]);
        ordered.extend_from_slice(&buf[..ring_pos]);
        String::from_utf8_lossy(&ordered).into_owned()
    }
}

fn truncate_tail(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut start = s.len().saturating_sub(max_bytes);
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    s[start..].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::UNIX_EPOCH;

    fn make_temp_ws(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "omega-sandbox-{prefix}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).expect("create temp ws");
        dir
    }

    #[test]
    fn sandbox_mode_parsing_and_config_validation_fail_closed() {
        assert_eq!(SandboxMode::parse("host").unwrap(), SandboxMode::Host);
        assert_eq!(SandboxMode::parse("auto").unwrap(), SandboxMode::Auto);
        assert_eq!(
            SandboxMode::parse("bwrap").unwrap(),
            SandboxMode::Bubblewrap
        );
        assert_eq!(
            SandboxMode::parse("seatbelt").unwrap(),
            SandboxMode::Seatbelt
        );
        assert_eq!(SandboxMode::parse("docker").unwrap(), SandboxMode::Docker);
        assert!(SandboxMode::parse("privileged-root").is_err());

        // Unsafe docker images fail closed.
        assert!(validate_docker_image_name("python:3.12-slim").is_ok());
        assert!(validate_docker_image_name("ghcr.io/org/img:v1.2@sha256:abcdef01").is_ok());
        assert!(validate_docker_image_name("").is_err());
        assert!(validate_docker_image_name("--privileged").is_err());
        assert!(validate_docker_image_name("python:3.12; rm -rf /").is_err());

        // Invalid limits fail closed.
        let mut bad = SandboxConfig::host();
        bad.timeout_secs = 0;
        assert!(bad.validate().is_err());
        let mut bad_mem = SandboxConfig::host();
        bad_mem.memory_limit_mb = 16;
        assert!(bad_mem.validate().is_err());
    }

    #[test]
    fn hard_sandbox_requires_isolation_and_no_network() {
        let host = CommandSandbox::host();
        assert!(!host.is_hard_sandbox());

        let bwrap_net_off = CommandSandbox::from_resolved(
            SandboxBackendKind::Bubblewrap,
            SandboxConfig::with_mode(SandboxMode::Bubblewrap),
        )
        .expect("bwrap");
        assert!(bwrap_net_off.is_hard_sandbox());

        // Allowing network egress MUST disqualify is_hard_sandbox() for L4!
        let bwrap_net_on = CommandSandbox::from_resolved(
            SandboxBackendKind::Bubblewrap,
            SandboxConfig::with_mode(SandboxMode::Bubblewrap).with_allow_network(true),
        )
        .expect("bwrap net on");
        assert!(!bwrap_net_on.is_hard_sandbox());

        let docker_net_off = CommandSandbox::from_resolved(
            SandboxBackendKind::Docker,
            SandboxConfig::with_mode(SandboxMode::Docker),
        )
        .expect("docker");
        assert!(docker_net_off.is_hard_sandbox());

        let seatbelt_net_off = CommandSandbox::from_resolved(
            SandboxBackendKind::Seatbelt,
            SandboxConfig::with_mode(SandboxMode::Seatbelt),
        )
        .expect("seatbelt");
        assert!(seatbelt_net_off.is_hard_sandbox());
    }

    #[test]
    fn bwrap_seatbelt_and_docker_specs_enforce_isolation_and_env_clearing() {
        let ws = make_temp_ws("specs");
        let argv = vec!["-B".into(), "-m".into(), "unittest".into()];

        // 1) Bubblewrap spec
        let bwrap = CommandSandbox::from_resolved(
            SandboxBackendKind::Bubblewrap,
            SandboxConfig::with_mode(SandboxMode::Bubblewrap),
        )
        .unwrap();
        let bspec = bwrap
            .build_bwrap_spec(&ws, "python3", &argv, Some(&["/usr", "/lib"]))
            .unwrap();
        assert_eq!(bspec.program, "bwrap");
        assert!(bspec.clear_env);
        assert!(bspec.args.contains(&"--unshare-all".to_string()));
        assert!(bspec.args.contains(&"--clearenv".to_string()));
        assert!(bspec.args.contains(&"--die-with-parent".to_string()));
        assert!(bspec.args.ends_with(&[
            "--".to_string(),
            "python3".to_string(),
            "-B".to_string(),
            "-m".to_string(),
            "unittest".to_string()
        ]));

        // 2) Seatbelt spec
        let seatbelt = CommandSandbox::from_resolved(
            SandboxBackendKind::Seatbelt,
            SandboxConfig::with_mode(SandboxMode::Seatbelt),
        )
        .unwrap();
        let sspec = seatbelt.build_command_spec(&ws, "python3", &argv).unwrap();
        assert_eq!(sspec.program, "/usr/bin/sandbox-exec");
        assert!(sspec.clear_env);
        assert_eq!(sspec.args[0], "-p");
        let profile = &sspec.args[1];
        assert!(profile.contains("(deny default)"));
        assert!(profile.contains("(deny network*)"));
        assert!(profile.contains(&format!("(subpath \"{}\")", ws.display())));

        // 3) Docker spec
        let docker = CommandSandbox::from_resolved(
            SandboxBackendKind::Docker,
            SandboxConfig::with_mode(SandboxMode::Docker)
                .with_docker_image("python:3.12-slim")
                .with_memory_limit_mb(512),
        )
        .unwrap();
        let dspec = docker.build_command_spec(&ws, "python3", &argv).unwrap();
        assert_eq!(dspec.program, "docker");
        assert!(dspec.clear_env);
        assert!(dspec.docker_container_name.is_some());
        assert!(dspec.args.contains(&"--network=none".to_string()));
        assert!(dspec.args.contains(&"--read-only".to_string()));
        assert!(dspec.args.contains(&"--cap-drop=ALL".to_string()));
        assert!(dspec
            .args
            .contains(&"--security-opt=no-new-privileges:true".to_string()));
        assert!(dspec.args.contains(&"--memory=512m".to_string()));
        assert!(dspec
            .args
            .contains(&format!("{}:/workspace:rw", ws.display())));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn seatbelt_rejects_sbpl_injection_characters_in_workspace_path() {
        assert!(validate_seatbelt_path(Path::new("/tmp/safe-repo_1")).is_ok());
        assert!(validate_seatbelt_path(Path::new("/tmp/bad\"(allow network*)")).is_err());
        assert!(validate_seatbelt_path(Path::new("/tmp/bad\nline")).is_err());
    }
}
