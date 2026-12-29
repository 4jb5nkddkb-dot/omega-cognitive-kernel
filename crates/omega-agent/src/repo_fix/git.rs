//! Bounded subprocess invocation and Git ref / branch / command allowlist validators.

use omega_core::{OmegaError, Result};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Maximum wall-clock timeout for a single test/git subprocess in [`super::GitRepoHandler`].
pub(super) const MAX_REPO_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// Maximum bytes buffered per stdout/stderr stream from a subprocess.
pub(super) const MAX_SUBPROCESS_STREAM_BYTES: u64 = 64 * 1024;
/// Maximum commit message length accepted by `GitCommitLocal`.
pub(super) const MAX_COMMIT_MESSAGE_BYTES: usize = 4096;

/// Explicit allowlist of bare test/build/git executables permitted by [`super::GitRepoHandler`].
const ALLOWED_REPO_BINARIES: &[&str] = &[
    "cargo", "python3", "python", "pytest", "npm", "node", "go", "git",
];

/// Safe environment variables forwarded to repository test/git subprocesses.
const ALLOWED_SUBPROCESS_ENV_VARS: &[&str] = &[
    "PATH",
    "HOME",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
    "LC_ALL",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "VIRTUAL_ENV",
];

/// Read-only `git` subcommands allowed when invoked via `ReproduceBug`/`RunTests`.
const ALLOWED_READONLY_GIT_SUBCOMMANDS: &[&str] =
    &["status", "diff", "log", "rev-parse", "show", "branch"];

/// Protected branch names that `CreateBranch` refuses to create or clobber fail-closed.
const PROTECTED_BRANCH_NAMES: &[&str] = &["main", "master", "head", "develop", "release"];

pub(super) fn spawn_bounded_command(
    repo_root: &Path,
    program: &str,
    args: &[String],
) -> Result<(bool, String)> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .current_dir(repo_root)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for var in ALLOWED_SUBPROCESS_ENV_VARS {
        if let Ok(val) = std::env::var(var) {
            cmd.env(var, val);
        }
    }

    let mut child = cmd.spawn().map_err(|err| {
        OmegaError::ExecutionBlocked(format!(
            "failed to spawn command '{program} {}': {err}",
            args.join(" ")
        ))
    })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = thread::spawn(move || read_capped_stream(stdout_pipe));
    let stderr_handle = thread::spawn(move || read_capped_stream(stderr_pipe));

    let deadline = Instant::now() + MAX_REPO_COMMAND_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "command '{program}' timed out after {}s",
                        MAX_REPO_COMMAND_TIMEOUT.as_secs()
                    )));
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(OmegaError::ExecutionBlocked(format!(
                    "failed waiting for command '{program}': {err}"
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

pub(super) fn run_allowed_command_with_sandbox(
    repo_root: &Path,
    argv: &[String],
    sandbox: &crate::sandbox::CommandSandbox,
) -> Result<(bool, String)> {
    let Some((program, args)) = argv.split_first() else {
        return Err(OmegaError::ExecutionBlocked(
            "command argv must not be empty".into(),
        ));
    };
    if program.contains('/')
        || program.contains('\\')
        || !ALLOWED_REPO_BINARIES.contains(&program.as_str())
    {
        return Err(OmegaError::ExecutionBlocked(format!(
            "binary '{program}' must be a bare executable name in ALLOWED_REPO_BINARIES"
        )));
    }

    validate_test_command_args(program, args)?;
    sandbox.run_bounded(repo_root, program, args)
}

fn read_capped_stream<R: Read>(pipe: Option<R>) -> String {
    let Some(reader) = pipe else {
        return String::new();
    };
    let mut buf = Vec::new();
    let _ = reader
        .take(MAX_SUBPROCESS_STREAM_BYTES)
        .read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

pub(super) fn validate_test_command_args(program: &str, args: &[String]) -> Result<()> {
    match program {
        "python" | "python3" => {
            for arg in args {
                if matches!(arg.as_str(), "-c" | "-" | "--command") || arg.starts_with("-c") {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "inline code execution flag '{arg}' is blocked for '{program}' test commands"
                    )));
                }
            }
        }
        "node" => {
            for arg in args {
                if matches!(
                    arg.as_str(),
                    "-e" | "--eval" | "-p" | "--print" | "-r" | "--require"
                ) || arg.starts_with("--eval=")
                    || arg.starts_with("--print=")
                    || arg.starts_with("--require=")
                {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "inline/preload execution flag '{arg}' is blocked for 'node' test commands"
                    )));
                }
            }
        }
        "git" => {
            let Some(subcmd) = args.first() else {
                return Err(OmegaError::ExecutionBlocked(
                    "git test command must specify an allowed read-only subcommand".into(),
                ));
            };
            if !ALLOWED_READONLY_GIT_SUBCOMMANDS.contains(&subcmd.as_str()) {
                return Err(OmegaError::ExecutionBlocked(format!(
                    "git subcommand '{subcmd}' is not allowed in ClickSafe test commands"
                )));
            }
            for arg in args {
                if matches!(
                    arg.as_str(),
                    "-c" | "--config-env" | "--exec-path" | "--git-dir" | "--work-tree"
                ) || arg.starts_with("--upload-pack")
                    || arg.starts_with("--receive-pack")
                    || arg.starts_with("--exec-path=")
                    || arg.starts_with("--git-dir=")
                    || arg.starts_with("--work-tree=")
                {
                    return Err(OmegaError::ExecutionBlocked(format!(
                        "git configuration/override flag '{arg}' is blocked in test commands"
                    )));
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validates a Git remote, branch, or commit identifier fail-closed against option injection
/// and unsafe ref characters.
pub fn validate_safe_git_ref(label: &str, value: &str) -> Result<()> {
    if value.trim().is_empty()
        || value.starts_with('-')
        || value.contains("..")
        || value.contains(':')
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(OmegaError::ExecutionBlocked(format!(
            "unsafe git {label} '{value}' rejected fail-closed"
        )));
    }
    Ok(())
}

/// Validates a brand-new Git branch name for [`super::RepoFixAction::CreateBranch`],
/// rejecting protected branches (`main`, `master`, `HEAD`, `develop`, `release`),
/// option prefixes, Git ref metacharacters, and invalid path segments.
pub fn validate_safe_new_branch_name(branch: &str) -> Result<()> {
    validate_safe_git_ref("branch", branch)?;
    if branch.len() > 128
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch.starts_with('.')
        || branch.ends_with('.')
        || branch.ends_with(".lock")
        || branch.contains("//")
        || branch.contains("@{")
        || branch.contains("/.")
        || branch
            .chars()
            .any(|c| matches!(c, '~' | '^' | '?' | '*' | '[' | '\\'))
    {
        return Err(OmegaError::ExecutionBlocked(format!(
            "invalid new git branch name '{branch}' rejected fail-closed"
        )));
    }
    if PROTECTED_BRANCH_NAMES.contains(&branch.to_ascii_lowercase().as_str()) {
        return Err(OmegaError::ExecutionBlocked(format!(
            "protected branch name '{branch}' cannot be created by CreateBranch"
        )));
    }
    Ok(())
}

/// Sanitizes an arbitrary goal ID into a safe `omega/fix-<slug>` branch name.
pub fn default_isolated_branch_name(goal_id: &str) -> String {
    let mut slug = String::new();
    for ch in goal_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= 48 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "omega/fix-auto".into()
    } else {
        format!("omega/fix-{trimmed}")
    }
}

pub(super) fn truncate_tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut start = text.len().saturating_sub(max_bytes);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}
