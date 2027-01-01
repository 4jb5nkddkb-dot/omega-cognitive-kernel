//! Host-side hard-isolated multi-sandbox fleet orchestrator (native Rust port).
//!
//! Enforces the three core isolation invariants of `v5.0` Contract 2:
//! 1. **Hard Isolation**: ephemeral non-root Docker containers (`--rm`,
//!    `--cap-drop=ALL`, `--security-opt=no-new-privileges:true`, `--read-only`,
//!    `--pids-limit`) with `tmpfs` `/tmp` and `/dev/shm`.
//! 2. **Zero-Credential Separation**: [`audit_no_secret_leak`] fails closed
//!    before any container launch if a secret-like env var or sensitive host
//!    mount appears in Docker arguments.
//! 3. **Loopback-Only Concurrent Workshop**: launches `1..=8` isolated workers
//!    bound strictly to `127.0.0.1:<port>` with guaranteed teardown on batch exit.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const EMBEDDED_DOCKERFILE_BROWSER: &str = include_str!("../../../deploy/sandbox/Dockerfile");
const EMBEDDED_DOCKERFILE_DESKTOP_ENG: &str =
    include_str!("../../../deploy/sandbox/Dockerfile.desktop-eng");
const EMBEDDED_WORKER_ENTRYPOINT: &str =
    include_str!("../../../deploy/sandbox/worker-entrypoint.sh");

/// Default browser-isolation Docker image tag (matches deployed ARM64 image).
pub(crate) const DEFAULT_IMAGE: &str = "omega-sandbox:v4.4.0";

/// Default desktop-engineering Docker image tag (OpenSCAD, SolveSpace, KiCad).
pub(crate) const DESKTOP_ENG_IMAGE: &str = "omega-sandbox-eng:v4.4.0";

/// Managed container name prefix for fleet workers.
pub(crate) const WORKER_CONTAINER_PREFIX: &str = "omega-sandbox-w";

/// Minimum supported fleet worker count.
pub(crate) const MIN_WORKERS: usize = 1;

/// Maximum supported fleet worker count.
pub(crate) const MAX_WORKERS: usize = 8;

const FORBIDDEN_ENV_SUBSTRINGS: &[&str] = &[
    "API_KEY",
    "SECRET",
    "TOKEN",
    "PASSWORD",
    "CREDENTIAL",
    "PRIVATE_KEY",
];

const FORBIDDEN_MOUNT_SUBSTRINGS: &[&str] = &[
    "/.ssh",
    "/.aws",
    "/.gnupg",
    "/.kube",
    "/.config/gh",
    "/.docker",
    "/var/run/docker.sock",
    "/etc/shadow",
    "/etc/omega-runtime",
];

/// Supported container image profiles under `deploy/sandbox/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SandboxProfile {
    Browser,
    DesktopEng,
}

impl SandboxProfile {
    pub(crate) fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "browser" => Ok(Self::Browser),
            "desktop-eng" => Ok(Self::DesktopEng),
            other => {
                bail!("unsupported sandbox profile {other:?}; expected 'browser' or 'desktop-eng'")
            }
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::DesktopEng => "desktop-eng",
        }
    }

    pub(crate) fn default_image(self) -> &'static str {
        match self {
            Self::Browser => DEFAULT_IMAGE,
            Self::DesktopEng => DESKTOP_ENG_IMAGE,
        }
    }

    pub(crate) fn dockerfile_name(self) -> &'static str {
        match self {
            Self::Browser => "Dockerfile",
            Self::DesktopEng => "Dockerfile.desktop-eng",
        }
    }
}

/// Validates that `workers` is within `1..=8`.
pub(crate) fn validate_worker_count(workers: usize) -> Result<usize> {
    if !(MIN_WORKERS..=MAX_WORKERS).contains(&workers) {
        bail!("workers must be between {MIN_WORKERS} and {MAX_WORKERS} (got {workers})");
    }
    Ok(workers)
}

/// Allocates `count` distinct free loopback TCP ports on `127.0.0.1`.
pub(crate) fn allocate_loopback_ports(count: usize, start_port: u16) -> Result<Vec<u16>> {
    validate_worker_count(count)?;
    if start_port > 0 {
        let mut ports = Vec::with_capacity(count);
        for offset in 0..count {
            let port = start_port
                .checked_add(offset as u16)
                .ok_or_else(|| anyhow::anyhow!("port overflow starting at {start_port}"))?;
            ports.push(port);
        }
        return Ok(ports);
    }

    let mut listeners = Vec::with_capacity(count);
    let mut ports = Vec::with_capacity(count);
    for _ in 0..count {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .context("failed to bind ephemeral loopback port on 127.0.0.1")?;
        let port = listener
            .local_addr()
            .context("failed to read bound loopback port")?
            .port();
        ports.push(port);
        listeners.push(listener);
    }
    drop(listeners);
    Ok(ports)
}

fn contains_forbidden_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    FORBIDDEN_ENV_SUBSTRINGS
        .iter()
        .any(|pat| upper.contains(pat))
}

fn check_mount_spec(mount_spec: &str) -> Result<()> {
    for bad in FORBIDDEN_MOUNT_SUBSTRINGS {
        if mount_spec.contains(bad) {
            bail!("refusing to mount sensitive host path into sandbox: {mount_spec}");
        }
    }
    Ok(())
}

/// Fail-closed invariant: rejects any Docker command carrying secret-like env
/// variables, env-files, sensitive host bind mounts, or host-escape flags.
pub(crate) fn audit_no_secret_leak(cmd: &[String]) -> Result<()> {
    for (idx, token) in cmd.iter().enumerate() {
        let lower = token.to_ascii_lowercase();
        if lower == "--privileged"
            || lower.starts_with("--privileged=")
            || lower == "--cap-add"
            || lower.starts_with("--cap-add=")
            || lower == "--env-file"
            || lower.starts_with("--env-file=")
            || lower == "--pid=host"
            || lower == "--network=host"
            || lower == "--net=host"
        {
            bail!("refusing unsafe Docker isolation flag in sandbox command: {token}");
        }
        if matches!(lower.as_str(), "--pid" | "--network" | "--net")
            && cmd
                .get(idx + 1)
                .is_some_and(|v| v.eq_ignore_ascii_case("host"))
        {
            bail!("refusing host namespace sharing in sandbox command: {token} host");
        }
        if (token == "-e" || token == "--env") && idx + 1 < cmd.len() {
            let env_spec = &cmd[idx + 1];
            let key = env_spec.split('=').next().unwrap_or("");
            if contains_forbidden_env_key(key) {
                bail!("refusing to pass secret-like env var into sandbox: {key}");
            }
        } else if let Some(rest) = token
            .strip_prefix("--env=")
            .or_else(|| token.strip_prefix("-e").filter(|r| !r.is_empty()))
        {
            let key = rest.split('=').next().unwrap_or("");
            if contains_forbidden_env_key(key) {
                bail!("refusing to pass secret-like env var into sandbox: {key}");
            }
        }
        if (token == "-v" || token == "--volume" || token == "--mount") && idx + 1 < cmd.len() {
            check_mount_spec(&cmd[idx + 1])?;
        } else if let Some(mount_spec) = token
            .strip_prefix("--volume=")
            .or_else(|| token.strip_prefix("--mount="))
            .or_else(|| token.strip_prefix("-v").filter(|r| !r.is_empty()))
        {
            check_mount_spec(mount_spec)?;
        }
    }
    Ok(())
}

/// Options for building one hardened `docker run` command.
#[derive(Debug, Clone)]
pub(crate) struct DockerRunSpec {
    pub(crate) worker_id: usize,
    pub(crate) host_cdp_port: u16,
    pub(crate) image: String,
    pub(crate) memory: String,
    pub(crate) cpus: String,
    pub(crate) pids_limit: u32,
    pub(crate) record_video: bool,
    pub(crate) network: String,
}

impl Default for DockerRunSpec {
    fn default() -> Self {
        Self {
            worker_id: 1,
            host_cdp_port: 9222,
            image: DEFAULT_IMAGE.to_string(),
            memory: "1536m".to_string(),
            cpus: "1.0".to_string(),
            pids_limit: 256,
            record_video: false,
            network: "bridge".to_string(),
        }
    }
}

/// Builds a hardened, zero-credential `docker run` invocation for one worker.
pub(crate) fn build_docker_run_cmd(spec: &DockerRunSpec) -> Result<Vec<String>> {
    let name = format!(
        "{WORKER_CONTAINER_PREFIX}{}-{}",
        spec.worker_id, spec.host_cdp_port
    );
    let cmd = vec![
        "docker".to_string(),
        "run".to_string(),
        "-d".to_string(),
        "--rm".to_string(),
        "--name".to_string(),
        name,
        "--label".to_string(),
        "omega.managed=true".to_string(),
        "--label".to_string(),
        format!("omega.worker_id={}", spec.worker_id),
        "--cap-drop=ALL".to_string(),
        "--security-opt=no-new-privileges:true".to_string(),
        "--read-only".to_string(),
        "--tmpfs".to_string(),
        "/tmp:rw,noexec,nosuid,size=512m,mode=1777".to_string(),
        "--tmpfs".to_string(),
        "/dev/shm:rw,noexec,nosuid,size=512m,mode=1777".to_string(),
        "--memory".to_string(),
        spec.memory.clone(),
        "--cpus".to_string(),
        spec.cpus.clone(),
        "--pids-limit".to_string(),
        spec.pids_limit.to_string(),
        "--network".to_string(),
        spec.network.clone(),
        "-p".to_string(),
        format!("127.0.0.1:{}:9222", spec.host_cdp_port),
        "-e".to_string(),
        "OMEGA_SANDBOX_CDP_PORT=9222".to_string(),
        "-e".to_string(),
        format!(
            "OMEGA_RECORD_VIDEO={}",
            if spec.record_video { "1" } else { "0" }
        ),
        spec.image.clone(),
    ];
    audit_no_secret_leak(&cmd)?;
    Ok(cmd)
}

fn container_name_from_cmd(cmd: &[String]) -> String {
    cmd.iter()
        .position(|t| t == "--name")
        .and_then(|idx| cmd.get(idx + 1))
        .cloned()
        .unwrap_or_default()
}

fn run_command(cmd: &[String]) -> Result<std::process::Output> {
    if cmd.is_empty() {
        bail!("cannot execute empty command");
    }
    Command::new(&cmd[0])
        .args(&cmd[1..])
        .output()
        .with_context(|| format!("failed to execute `{}`", cmd[0]))
}

pub(crate) fn resolve_profile_image(
    profile: SandboxProfile,
    explicit_image: Option<&str>,
    docker_dir: &Path,
) -> (String, PathBuf) {
    let image = explicit_image
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| profile.default_image().to_string());
    let dockerfile = docker_dir.join(profile.dockerfile_name());
    (image, dockerfile)
}

/// Ensures `deploy/sandbox` build context files exist in `docker_dir`,
/// materializing the embedded assets when running from a standalone binary outside a repo.
pub(crate) fn ensure_embedded_sandbox_assets(
    docker_dir: &Path,
    profile: SandboxProfile,
) -> Result<bool> {
    let target_dockerfile = docker_dir.join(profile.dockerfile_name());
    let entrypoint = docker_dir.join("worker-entrypoint.sh");
    if target_dockerfile.is_file() && entrypoint.is_file() {
        return Ok(false);
    }
    fs::create_dir_all(docker_dir).with_context(|| {
        format!(
            "failed to create sandbox docker context directory {}",
            docker_dir.display()
        )
    })?;
    let browser_df = docker_dir.join("Dockerfile");
    if !browser_df.is_file() {
        fs::write(&browser_df, EMBEDDED_DOCKERFILE_BROWSER)?;
    }
    let eng_df = docker_dir.join("Dockerfile.desktop-eng");
    if !eng_df.is_file() {
        fs::write(&eng_df, EMBEDDED_DOCKERFILE_DESKTOP_ENG)?;
    }
    if !entrypoint.is_file() {
        fs::write(&entrypoint, EMBEDDED_WORKER_ENTRYPOINT)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&entrypoint, fs::Permissions::from_mode(0o755)).with_context(
                || {
                    format!(
                        "failed to set executable permissions on {}",
                        entrypoint.display()
                    )
                },
            )?;
        }
    }
    Ok(true)
}

pub(crate) fn cmd_build(
    profile_raw: &str,
    explicit_image: Option<&str>,
    docker_dir: &Path,
    dry_run: bool,
) -> Result<()> {
    let profile = SandboxProfile::parse(profile_raw)?;
    let (image, dockerfile) = resolve_profile_image(profile, explicit_image, docker_dir);
    let needs_embedded =
        !dockerfile.is_file() || !docker_dir.join("worker-entrypoint.sh").is_file();
    let cmd = vec![
        "docker".to_string(),
        "build".to_string(),
        "-f".to_string(),
        dockerfile.display().to_string(),
        "-t".to_string(),
        image.clone(),
        docker_dir.display().to_string(),
    ];
    if dry_run {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "dry_run": true,
                "profile": profile.as_str(),
                "image": image,
                "embedded_fallback": needs_embedded,
                "command": cmd,
            }))?
        );
        return Ok(());
    }
    if needs_embedded {
        let _ = ensure_embedded_sandbox_assets(docker_dir, profile)?;
    }
    let status = Command::new(&cmd[0])
        .args(&cmd[1..])
        .status()
        .context("failed to invoke `docker build`")?;
    if !status.success() {
        bail!("docker build failed with status {status}");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn cmd_up(
    profile_raw: &str,
    workers: usize,
    start_port: u16,
    explicit_image: Option<&str>,
    memory: &str,
    cpus: &str,
    network: &str,
    record_video: bool,
    manifest_path: &Path,
    docker_dir: &Path,
    dry_run: bool,
) -> Result<()> {
    validate_worker_count(workers)?;
    let profile = SandboxProfile::parse(profile_raw)?;
    let (resolved_image, _) = resolve_profile_image(profile, explicit_image, docker_dir);
    let ports = allocate_loopback_ports(workers, start_port)?;
    let mut launched = Vec::with_capacity(workers);

    for (idx, port) in ports.into_iter().enumerate() {
        let worker_id = idx + 1;
        let docker_cmd = build_docker_run_cmd(&DockerRunSpec {
            worker_id,
            host_cdp_port: port,
            image: resolved_image.clone(),
            memory: memory.to_string(),
            cpus: cpus.to_string(),
            pids_limit: 256,
            record_video,
            network: network.to_string(),
        })?;
        let name = container_name_from_cmd(&docker_cmd);
        let mut entry = json!({
            "worker_id": worker_id,
            "container_name": name,
            "cdp_url": format!("http://127.0.0.1:{port}"),
            "host_cdp_port": port,
            "record_video": record_video,
            "command": docker_cmd,
        });
        if dry_run {
            entry["status"] = json!("dry_run");
        } else {
            let out = run_command(&docker_cmd)?;
            if !out.status.success() {
                bail!(
                    "failed launching worker {worker_id}: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            entry["container_id"] = json!(String::from_utf8_lossy(&out.stdout).trim());
            entry["status"] = json!("running");
        }
        launched.push(entry);
    }

    let manifest = json!({
        "ts": omega_cognitive_kernel::UtcTimestamp::now().to_rfc3339(),
        "image": resolved_image,
        "workers": launched,
    });
    if !dry_run {
        if let Some(parent) = manifest_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(
            manifest_path,
            format!("{}\n", serde_json::to_string_pretty(&manifest)?),
        )?;
    }

    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "dry_run": dry_run,
            "fleet": manifest,
        }))?
    );
    Ok(())
}

pub(crate) fn cmd_status(manifest_path: &Path, dry_run: bool) -> Result<()> {
    if dry_run {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "dry_run": true,
                "manifest_exists": manifest_path.exists(),
            }))?
        );
        return Ok(());
    }
    let out = run_command(&[
        "docker".to_string(),
        "ps".to_string(),
        "--filter".to_string(),
        "label=omega.managed=true".to_string(),
        "--format".to_string(),
        "{{.Names}}\t{{.Status}}\t{{.Ports}}".to_string(),
    ])?;
    if !out.status.success() {
        bail!(
            "docker ps failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut rows = Vec::new();
    for line in stdout.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        rows.push(json!({
            "name": parts.next().unwrap_or(""),
            "status": parts.next().unwrap_or(""),
            "ports": parts.next().unwrap_or(""),
        }));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "active_workers": rows.len(),
            "workers": rows,
        }))?
    );
    Ok(())
}

pub(crate) fn cmd_down(manifest_path: &Path, dry_run: bool) -> Result<()> {
    if dry_run {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "ok": true,
                "dry_run": true,
                "action": "stop_all_omega_managed",
            }))?
        );
        return Ok(());
    }
    let ps = run_command(&[
        "docker".to_string(),
        "ps".to_string(),
        "-q".to_string(),
        "--filter".to_string(),
        "label=omega.managed=true".to_string(),
    ])?;
    let ids: Vec<String> = String::from_utf8_lossy(&ps.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    let removed = ids.len();
    if !ids.is_empty() {
        let mut rm_cmd = vec!["docker".to_string(), "rm".to_string(), "-f".to_string()];
        rm_cmd.extend(ids);
        let _ = run_command(&rm_cmd);
    }
    if manifest_path.exists() {
        let _ = fs::remove_file(manifest_path);
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "removed_containers": removed,
        }))?
    );
    Ok(())
}

#[derive(Debug, Clone, Deserialize)]
struct BatchTask {
    id: Option<String>,
    #[allow(dead_code)]
    goal: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct BatchTaskResult {
    task_id: String,
    worker_slot: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    container_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cdp_url: Option<String>,
    status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    elapsed_ms: Option<f64>,
    zero_credential_verified: bool,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn cmd_run(
    profile_raw: &str,
    tasks_json: Option<&Path>,
    workers: usize,
    explicit_image: Option<&str>,
    memory: &str,
    cpus: &str,
    record_video: bool,
    docker_dir: &Path,
    dry_run: bool,
) -> Result<()> {
    validate_worker_count(workers)?;
    let profile = SandboxProfile::parse(profile_raw)?;
    let (image, _) = resolve_profile_image(profile, explicit_image, docker_dir);

    let tasks: Vec<BatchTask> = match tasks_json {
        Some(path) => {
            let raw = fs::read_to_string(path)
                .with_context(|| format!("failed to read tasks JSON {}", path.display()))?;
            serde_json::from_str(&raw)?
        }
        None => (1..=workers)
            .map(|i| BatchTask {
                id: Some(format!("sandbox_slot_{i}")),
                goal: Some(format!("isolated verification slot {i}")),
            })
            .collect(),
    };

    let effective_workers = workers.min(tasks.len().max(1));
    let ports = allocate_loopback_ports(effective_workers, 0)?;

    let mut results: Vec<BatchTaskResult> = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(tasks.len());
        for (slot, task) in tasks.iter().enumerate() {
            let port = ports[slot % effective_workers];
            let image_ref = &image;
            let tid = task
                .id
                .clone()
                .unwrap_or_else(|| format!("task_{}", slot + 1));
            handles.push(scope.spawn(move || -> Result<BatchTaskResult> {
                let docker_cmd = build_docker_run_cmd(&DockerRunSpec {
                    worker_id: slot + 1,
                    host_cdp_port: port,
                    image: image_ref.clone(),
                    memory: memory.to_string(),
                    cpus: cpus.to_string(),
                    pids_limit: 256,
                    record_video,
                    network: "bridge".to_string(),
                })?;
                let started = Instant::now();
                if dry_run {
                    return Ok(BatchTaskResult {
                        task_id: tid,
                        worker_slot: slot + 1,
                        container_name: None,
                        cdp_url: Some(format!("http://127.0.0.1:{port}")),
                        status: "dry_run_ok".to_string(),
                        error: None,
                        elapsed_ms: Some(
                            (started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0,
                        ),
                        zero_credential_verified: true,
                    });
                }
                let cname = container_name_from_cmd(&docker_cmd);
                let up_out = run_command(&docker_cmd)?;
                if !up_out.status.success() {
                    return Ok(BatchTaskResult {
                        task_id: tid,
                        worker_slot: slot + 1,
                        container_name: None,
                        cdp_url: None,
                        status: "launch_failed".to_string(),
                        error: Some(String::from_utf8_lossy(&up_out.stderr).trim().to_string()),
                        elapsed_ms: None,
                        zero_credential_verified: true,
                    });
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
                let _ = run_command(&[
                    "docker".to_string(),
                    "rm".to_string(),
                    "-f".to_string(),
                    cname.clone(),
                ]);
                Ok(BatchTaskResult {
                    task_id: tid,
                    worker_slot: slot + 1,
                    container_name: Some(cname),
                    cdp_url: Some(format!("http://127.0.0.1:{port}")),
                    status: "sandbox_ready".to_string(),
                    error: None,
                    elapsed_ms: Some(
                        (started.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0,
                    ),
                    zero_credential_verified: true,
                })
            }));
        }
        let mut collected = Vec::with_capacity(handles.len());
        for handle in handles {
            let res = handle
                .join()
                .map_err(|_| anyhow::anyhow!("sandbox worker thread panicked"))??;
            collected.push(res);
        }
        Ok::<Vec<BatchTaskResult>, anyhow::Error>(collected)
    })?;

    results.sort_by_key(|r| r.worker_slot);
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "dry_run": dry_run,
            "workers": effective_workers,
            "total_tasks": tasks.len(),
            "results": results,
        }))?
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn worker_count_validation_enforces_bounds() {
        assert!(validate_worker_count(0).is_err());
        assert_eq!(validate_worker_count(1).unwrap(), 1);
        assert_eq!(validate_worker_count(8).unwrap(), 8);
        assert!(validate_worker_count(9).is_err());
    }

    #[test]
    fn allocate_loopback_ports_returns_distinct_ports() {
        let ports = allocate_loopback_ports(4, 0).expect("allocate 4 ports");
        assert_eq!(ports.len(), 4);
        let unique: BTreeSet<u16> = ports.iter().copied().collect();
        assert_eq!(unique.len(), 4);
    }

    #[test]
    fn audit_no_secret_leak_blocks_env_keys_and_sensitive_mounts() {
        let bad_env = vec![
            "docker".into(),
            "run".into(),
            "-e".into(),
            "OPENAI_API_KEY=sk-test".into(),
        ];
        assert!(audit_no_secret_leak(&bad_env).is_err());

        let bad_inline = vec![
            "docker".into(),
            "run".into(),
            "--env=GH_TOKEN=ghp_123".into(),
        ];
        assert!(audit_no_secret_leak(&bad_inline).is_err());

        let bad_ssh = vec![
            "docker".into(),
            "run".into(),
            "-v".into(),
            "/home/user/.ssh:/root/.ssh:ro".into(),
        ];
        assert!(audit_no_secret_leak(&bad_ssh).is_err());

        let bad_sock = vec![
            "docker".into(),
            "run".into(),
            "--mount=/var/run/docker.sock:/var/run/docker.sock".into(),
        ];
        assert!(audit_no_secret_leak(&bad_sock).is_err());

        for bad_cmd in [
            vec!["docker", "run", "-eOPENAI_API_KEY=sk-attached"],
            vec![
                "docker",
                "run",
                "-v/var/run/docker.sock:/var/run/docker.sock",
            ],
            vec![
                "docker",
                "run",
                "--env-file",
                "/etc/omega-runtime/omega.env",
            ],
            vec!["docker", "run", "--env-file=/tmp/secrets.env"],
            vec!["docker", "run", "--privileged", "omega-sandbox:v4.4.0"],
            vec![
                "docker",
                "run",
                "--cap-add=SYS_ADMIN",
                "omega-sandbox:v4.4.0",
            ],
            vec!["docker", "run", "--pid=host", "omega-sandbox:v4.4.0"],
            vec!["docker", "run", "--network", "host", "omega-sandbox:v4.4.0"],
            vec!["docker", "run", "-v", "/etc/omega-runtime:/mnt:ro"],
        ] {
            let owned: Vec<String> = bad_cmd.into_iter().map(String::from).collect();
            assert!(
                audit_no_secret_leak(&owned).is_err(),
                "expected blocked docker cmd: {owned:?}"
            );
        }
    }

    #[test]
    fn build_docker_run_cmd_enforces_hard_isolation_flags() {
        let cmd = build_docker_run_cmd(&DockerRunSpec {
            worker_id: 2,
            host_cdp_port: 19222,
            record_video: true,
            ..Default::default()
        })
        .expect("hardened docker run cmd");

        assert!(cmd.contains(&"--rm".to_string()));
        assert!(cmd.contains(&"--cap-drop=ALL".to_string()));
        assert!(cmd.contains(&"--security-opt=no-new-privileges:true".to_string()));
        assert!(cmd.contains(&"--read-only".to_string()));
        assert!(cmd.contains(&"127.0.0.1:19222:9222".to_string()));
        assert!(cmd.contains(&"omega.managed=true".to_string()));
        assert!(cmd.contains(&"OMEGA_RECORD_VIDEO=1".to_string()));
    }

    #[test]
    fn ensure_embedded_sandbox_assets_materializes_standalone_dockerfiles() {
        let tmp = std::env::temp_dir().join(format!("omega-fleet-embedded-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let materialized =
            ensure_embedded_sandbox_assets(&tmp, SandboxProfile::DesktopEng).unwrap();
        assert!(materialized);
        assert!(tmp.join("Dockerfile").is_file());
        assert!(tmp.join("Dockerfile.desktop-eng").is_file());
        assert!(tmp.join("worker-entrypoint.sh").is_file());
        let second = ensure_embedded_sandbox_assets(&tmp, SandboxProfile::DesktopEng).unwrap();
        assert!(!second);
        let _ = fs::remove_dir_all(&tmp);
    }
}
